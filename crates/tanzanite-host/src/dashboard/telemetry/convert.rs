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
    let batch = match signal {
        Signal::Logs => Batch::Logs(request(
            binary,
            bytes,
            &["resourceLogs", "scopeLogs", "logRecords"],
        )?),
        Signal::Traces => Batch::Traces(request(
            binary,
            bytes,
            &["resourceSpans", "scopeSpans", "spans"],
        )?),
        Signal::Metrics => Batch::Metrics(request(
            binary,
            bytes,
            &["resourceMetrics", "scopeMetrics", "metrics"],
        )?),
    };
    project(batch, mask)
}

pub(super) enum Batch {
    Logs(ExportLogsServiceRequest),
    Traces(ExportTraceServiceRequest),
    Metrics(ExportMetricsServiceRequest),
}

pub(super) fn project(batch: Batch, mask: &Redactor) -> Result<Vec<Record>, StatusCode> {
    let mut out = Vec::new();
    match batch {
        Batch::Logs(batch) => {
            for group in batch.resource_logs {
                let service = service_name(group.resource, mask);
                for row in group.scope_logs.into_iter().flat_map(|s| s.log_records) {
                    push(&mut out, log(&service, row, mask))?;
                }
            }
        }
        Batch::Traces(batch) => {
            for group in batch.resource_spans {
                let service = service_name(group.resource, mask);
                for row in group.scope_spans.into_iter().flat_map(|s| s.spans) {
                    push(&mut out, span(&service, row, mask)?)?;
                }
            }
        }
        Batch::Metrics(batch) => {
            let mut remaining_buckets = super::BUCKET_CAPACITY;
            for group in batch.resource_metrics {
                let service = service_name(group.resource, mask);
                for row in group.scope_metrics.into_iter().flat_map(|s| s.metrics) {
                    metrics(&service, row, &mut out, mask, &mut remaining_buckets)?;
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
    remaining_buckets: &mut usize,
) -> Result<(), StatusCode> {
    let name = mask.redact(&metric.name);
    let name = text(&name, 256);
    let unit = mask.redact(&metric.unit);
    let unit = text(&unit, 64);
    let mut point = |time: f64,
                     attrs: &[KeyValue],
                     name: &str,
                     unit: &str,
                     value: f64,
                     buckets: Option<Value>| {
        if !value.is_finite() {
            return Ok(());
        }
        let mut value = json!({
            "service": service, "time": time, "name": name, "unit": unit,
            "value": value, "attributes": attributes(attrs, mask)
        });
        if let Some(buckets) = buckets {
            value["distribution"] = buckets;
        }
        push(out, Record { time, value })
    };
    let mut distribution =
        |ts, attrs: &[KeyValue], flags: u32, count: u64, sum: Option<f64>, buckets: Vec<Value>| {
            if flags & 1 != 0 {
                return Ok(());
            }
            *remaining_buckets = remaining_buckets
                .checked_sub(buckets.len())
                .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
            let time = milliseconds(ts);
            let data = (!buckets.is_empty()).then(|| json!({"unit":unit,"buckets":buckets}));
            point(
                time,
                attrs,
                &format!("{name}.count"),
                "1",
                count as f64,
                data,
            )?;
            if let Some(sum) = sum.filter(|_| count != 0) {
                point(
                    time,
                    attrs,
                    &format!("{name}.mean"),
                    unit,
                    sum / count as f64,
                    None,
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
                    None,
                )?;
            }
        }
        Some(Data::Histogram(series)) => {
            for p in series.data_points {
                let buckets = explicit_buckets(&p.explicit_bounds, &p.bucket_counts, p.count)?;
                distribution(
                    p.time_unix_nano,
                    &p.attributes,
                    p.flags,
                    p.count,
                    p.sum,
                    buckets,
                )?;
            }
        }
        Some(Data::ExponentialHistogram(series)) => {
            for p in series.data_points {
                let buckets = exponential_buckets(&p)?;
                distribution(
                    p.time_unix_nano,
                    &p.attributes,
                    p.flags,
                    p.count,
                    p.sum,
                    buckets,
                )?;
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
                    Vec::new(),
                )?;
            }
        }
        None => {}
    }
    Ok(())
}

// Keep one distribution on the count data point, preserving the existing
// count/mean series and their timestamps. None denotes an open-ended bound.
const MAX_BUCKETS: usize = 512;

fn explicit_buckets(bounds: &[f64], counts: &[u64], total: u64) -> Result<Vec<Value>, StatusCode> {
    if counts.is_empty() && bounds.is_empty() {
        return Ok(Vec::new());
    }
    if counts.len() > MAX_BUCKETS {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if counts.len() != bounds.len() + 1
        || bounds.iter().any(|v| !v.is_finite())
        || bounds.windows(2).any(|w| w[0] >= w[1])
        || counts.iter().try_fold(0u64, |a, b| a.checked_add(*b)) != Some(total)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(counts
        .iter()
        .enumerate()
        .map(|(i, count)| {
            let lower = i.checked_sub(1).and_then(|index| bounds.get(index));
            json!({"lower":lower,"upper":bounds.get(i),"count":count})
        })
        .collect())
}

fn exponential_buckets(
    p: &opentelemetry_proto::tonic::metrics::v1::ExponentialHistogramDataPoint,
) -> Result<Vec<Value>, StatusCode> {
    if p.positive.is_none() && p.negative.is_none() && p.zero_count == 0 {
        return Ok(Vec::new());
    }
    let size = [&p.negative, &p.positive]
        .into_iter()
        .flatten()
        .map(|b| b.bucket_counts.len())
        .sum::<usize>();
    if size + 1 > MAX_BUCKETS {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if !(-10..=20).contains(&p.scale) || p.zero_threshold < 0.0 || !p.zero_threshold.is_finite() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut result = Vec::new();
    let mut total = p.zero_count;
    let step = 2f64.powi(-p.scale);
    for (side, negative) in [(&p.negative, true), (&p.positive, false)] {
        if !negative {
            result.push(
                json!({"lower":-p.zero_threshold,"upper":p.zero_threshold,"count":p.zero_count}),
            );
        }
        if let Some(side) = side {
            for (i, count) in side.bucket_counts.iter().enumerate() {
                let index = f64::from(side.offset) + i as f64;
                let lo = (index * step).exp2().max(p.zero_threshold);
                let hi = ((index + 1.0) * step).exp2();
                let (lower, upper) = if negative { (-hi, -lo) } else { (lo, hi) };
                result.push(json!({"lower":lower,"upper":upper,"count":count}));
                total = total.checked_add(*count).ok_or(StatusCode::BAD_REQUEST)?;
            }
        }
        if negative {
            result.reverse();
        }
    }
    if total != p.count {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(result)
}
