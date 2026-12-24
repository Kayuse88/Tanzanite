//! Decode each wire format to the same generated OTLP types before projecting
//! only the fields used by the dashboard.
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use base64::{engine::general_purpose::STANDARD, Engine};
use opentelemetry_proto::tonic::{
    collector::{
        logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest,
        trace::v1::ExportTraceServiceRequest,
    },
    common::v1::{any_value::Value as Any, AnyValue, KeyValue},
    logs::v1::LogRecord,
    metrics::v1::{metric::Data, number_data_point::Value as Number, Gauge, Metric, Sum},
    resource::v1::Resource,
    trace::v1::{status::StatusCode as SpanStatus, Span},
};
use prost::Message;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use super::{Record, Redactor, Signal};

const MAX_RECORDS: usize = 16_000;

fn request<T: DeserializeOwned + Message + Default>(
    binary: bool,
    bytes: &[u8],
    path: &[&str],
) -> Result<T, StatusCode> {
    if binary {
        return T::decode(bytes).map_err(|_| StatusCode::BAD_REQUEST);
    }
    // Serde also accepts positional arrays for structs. In OTLP an empty
    // array in place of a record must not become a fabricated, timestamped row.
    fn validate(value: &Value, path: &[&str]) -> Result<(), StatusCode> {
        let object = value.as_object().ok_or(StatusCode::BAD_REQUEST)?;
        if let Some((field, rest)) = path.split_first() {
            if let Some(children) = object.get(*field) {
                let children = children.as_array().ok_or(StatusCode::BAD_REQUEST)?;
                if children.len() > MAX_RECORDS {
                    return Err(StatusCode::PAYLOAD_TOO_LARGE);
                }
                for child in children {
                    validate(child, rest)?;
                }
            }
        }
        Ok(())
    }
    let json = serde_json::from_slice(bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    validate(&json, path)?;
    serde_json::from_value(json).map_err(|_| StatusCode::BAD_REQUEST)
}

pub(super) fn decode(
    signal: Signal,
    binary: bool,
    bytes: &[u8],
    mask: &Redactor,
) -> Result<Vec<Record>, StatusCode> {
    let mut out = Vec::new();
    match signal {
        Signal::Logs => {
            let batch: ExportLogsServiceRequest =
                request(binary, bytes, &["resourceLogs", "scopeLogs", "logRecords"])?;
            for group in batch.resource_logs {
                let service = service_name(group.resource, mask);
                for row in group.scope_logs.into_iter().flat_map(|s| s.log_records) {
                    push(&mut out, log(&service, row, mask))?;
                }
            }
        }
        Signal::Traces => {
            let batch: ExportTraceServiceRequest =
                request(binary, bytes, &["resourceSpans", "scopeSpans", "spans"])?;
            for group in batch.resource_spans {
                let service = service_name(group.resource, mask);
                for row in group.scope_spans.into_iter().flat_map(|s| s.spans) {
                    push(&mut out, span(&service, row, mask)?)?;
                }
            }
        }
        Signal::Metrics => {
            let batch: ExportMetricsServiceRequest = request(
                binary,
                bytes,
                &["resourceMetrics", "scopeMetrics", "metrics"],
            )?;
            for group in batch.resource_metrics {
                let service = service_name(group.resource, mask);
                for row in group.scope_metrics.into_iter().flat_map(|s| s.metrics) {
                    metrics(&service, row, &mut out, mask)?;
                }
            }
        }
    }
    Ok(out)
}

fn push(out: &mut Vec<Record>, record: Record) -> Result<(), StatusCode> {
    if out.len() >= MAX_RECORDS {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    out.push(record);
    Ok(())
}

fn text(value: &str, limit: usize) -> &str {
    let mut end = limit.min(value.len());
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

// Mask before escaping, encoding or truncating. A cut-off value could
// otherwise leave a prefix of the secret in the retained dashboard history.
fn unpack(value: Option<&AnyValue>, depth: usize, mask: &Redactor) -> Value {
    if depth > 12 {
        return Value::Null;
    }
    match value.and_then(|v| v.value.as_ref()) {
        Some(Any::StringValue(s)) => Value::String(mask.redact(s)),
        Some(Any::BoolValue(b)) => json!(b),
        Some(Any::DoubleValue(n)) => json!(n),
        Some(Any::IntValue(n)) => json!(n),
        Some(Any::BytesValue(bytes)) => Value::String(STANDARD.encode(mask.redact_bytes(bytes))),
        Some(Any::ArrayValue(a)) => a
            .values
            .iter()
            .map(|v| unpack(Some(v), depth + 1, mask))
            .collect(),
        Some(Any::KvlistValue(kv)) => Value::Object(
            kv.values
                .iter()
                .map(|a| {
                    (
                        mask.redact(&a.key),
                        unpack(a.value.as_ref(), depth + 1, mask),
                    )
                })
                .collect(),
        ),
        _ => Value::Null,
    }
}

fn display(value: Option<&AnyValue>, mask: &Redactor) -> String {
    match unpack(value, 0, mask) {
        Value::Null => String::new(),
        Value::String(s) => s,
        other => mask.redact(&other.to_string()),
    }
}

fn service_name(resource: Option<Resource>, mask: &Redactor) -> String {
    let name = resource
        .and_then(|r| r.attributes.into_iter().find(|a| a.key == "service.name"))
        .and_then(|a| a.value);
    let name = display(name.as_ref(), mask);
    if name.is_empty() {
        "unknown_service".into()
    } else {
        text(&name, 256).into()
    }
}

fn attributes(items: &[KeyValue], mask: &Redactor) -> Map<String, Value> {
    let mut attrs = Map::new();
    let mut remaining = 4096usize;
    for item in items.iter().take(64) {
        let key = mask.redact(&item.key);
        let key = text(&key, 256);
        if key.len() >= remaining {
            break;
        }
        let value = display(item.value.as_ref(), mask);
        let value = text(&value, remaining - key.len());
        attrs.insert(key.into(), json!(value));
        remaining -= key.len() + value.len();
    }
    attrs
}

fn id(bytes: &[u8], size: usize) -> Option<String> {
    if bytes.len() != size || bytes.iter().all(|&b| b == 0) {
        return None;
    }
    let mut hex = String::with_capacity(size * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").unwrap();
    }
    Some(hex)
}

fn milliseconds(nanos: u64) -> f64 {
    if nanos == 0 {
        return SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as f64;
    }
    nanos as f64 / 1e6
}

fn log(service: &str, row: LogRecord, mask: &Redactor) -> Record {
    let time = milliseconds(if row.time_unix_nano == 0 {
        row.observed_time_unix_nano
    } else {
        row.time_unix_nano
    });
    let label = text(&mask.redact(&row.severity_text), 32).to_ascii_uppercase();
    let severity = match row.severity_number {
        1..=4 => "TRACE",
        5..=8 => "DEBUG",
        9..=12 => "INFO",
        13..=16 => "WARN",
        17..=20 => "ERROR",
        21..=24 => "FATAL",
        _ => match label.as_str() {
            "WARNING" => "WARN",
            "INFORMATION" | "" => "INFO",
            "CRITICAL" => "FATAL",
            other => other,
        },
    };
    let body = display(row.body.as_ref(), mask);
    let message = if body.is_empty() {
        text(&mask.redact(&row.event_name), 256).to_owned()
    } else {
        text(&body, 8192).to_owned()
    };
    let mut value = json!({
        "service": service, "time": time, "severity": severity,
        "message": message, "attributes": attributes(&row.attributes, mask)
    });
    if let Some(trace) = id(&row.trace_id, 16) {
        value["traceId"] = trace.into();
    }
    if let Some(span) = id(&row.span_id, 8) {
        value["spanId"] = span.into();
    }
    Record { time, value }
}

fn span(service: &str, row: Span, mask: &Redactor) -> Result<Record, StatusCode> {
    let trace = id(&row.trace_id, 16).ok_or(StatusCode::BAD_REQUEST)?;
    let span = id(&row.span_id, 8).ok_or(StatusCode::BAD_REQUEST)?;
    let time = milliseconds(row.start_time_unix_nano);
    // Subtract before converting to a float to preserve sub-microsecond spans.
    let duration = if row.start_time_unix_nano == 0 {
        0
    } else {
        row.end_time_unix_nano
            .saturating_sub(row.start_time_unix_nano)
    };
    let status = row.status.unwrap_or_default();
    let mut attrs = attributes(&row.attributes, mask);
    if !status.message.is_empty() {
        attrs.insert(
            "otel.status_description".into(),
            text(&mask.redact(&status.message), 1024).into(),
        );
    }
    let name = mask.redact(&row.name);
    let mut value = json!({
        "service": service, "traceId": trace, "spanId": span, "start": time,
        "name": if name.is_empty() { "Unnamed span" } else { text(&name, 512) },
        "duration": duration as f64 / 1e6, "error": status.code() == SpanStatus::Error,
        "attributes": attrs
    });
    if let Some(parent) = id(&row.parent_span_id, 8) {
        value["parentSpanId"] = parent.into();
    }
    Ok(Record { time, value })
}

fn metrics(
    service: &str,
    metric: Metric,
    out: &mut Vec<Record>,
    mask: &Redactor,
) -> Result<(), StatusCode> {
    let name = mask.redact(&metric.name);
    let name = text(&name, 256);
    let unit = mask.redact(&metric.unit);
    let unit = text(&unit, 64);
    let mut point = |time: f64, attrs: &[KeyValue], name: &str, unit: &str, value: f64| {
        if !value.is_finite() {
            return Ok(());
        }
        let value = json!({
            "service": service, "time": time, "name": name, "unit": unit,
            "value": value, "attributes": attributes(attrs, mask)
        });
        push(out, Record { time, value })
    };
    let mut distribution = |ts, attrs: &[KeyValue], flags: u32, count: u64, sum: Option<f64>| {
        if flags & 1 != 0 {
            return Ok(());
        }
        let time = milliseconds(ts);
        point(time, attrs, &format!("{name}.count"), "1", count as f64)?;
        if let Some(sum) = sum.filter(|_| count != 0) {
            point(
                time,
                attrs,
                &format!("{name}.mean"),
                unit,
                sum / count as f64,
            )?;
        }
        Ok::<_, StatusCode>(())
    };
    match metric.data {
        Some(Data::Gauge(Gauge { data_points }) | Data::Sum(Sum { data_points, .. })) => {
            for p in data_points {
                if p.flags & 1 != 0 {
                    // NO_RECORDED_VALUE
                    continue;
                }
                let value = match p.value {
                    Some(Number::AsDouble(n)) => n,
                    Some(Number::AsInt(n)) => n as f64,
                    None => continue,
                };
                point(
                    milliseconds(p.time_unix_nano),
                    &p.attributes,
                    name,
                    unit,
                    value,
                )?;
            }
        }
        Some(Data::Histogram(series)) => {
            for p in series.data_points {
                distribution(p.time_unix_nano, &p.attributes, p.flags, p.count, p.sum)?;
            }
        }
        Some(Data::ExponentialHistogram(series)) => {
            for p in series.data_points {
                distribution(p.time_unix_nano, &p.attributes, p.flags, p.count, p.sum)?;
            }
        }
        Some(Data::Summary(series)) => {
            for p in series.data_points {
                distribution(
                    p.time_unix_nano,
                    &p.attributes,
                    p.flags,
                    p.count,
                    Some(p.sum),
                )?;
            }
        }
        None => {}
    }
    Ok(())
}
