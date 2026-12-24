use std::io::Write;

use axum::body::{to_bytes, Body};
use axum::http::Request;
use flate2::{write::GzEncoder, Compression};
use opentelemetry_proto::tonic::collector::{
    logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest,
    trace::v1::ExportTraceServiceRequest,
};
use serde_json::json;
use tower::ServiceExt;

use super::*;

const TRACE: &str = "1234567890abcdef1234567890abcdef";
const SPAN: &str = "1234567890abcdef";

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

async fn post_batch(
    app: &Router,
    signal: &str,
    format: &str,
    encoding: &str,
    body: Vec<u8>,
) -> Response {
    let request = Request::post(format!("/v1/{signal}"))
        .header(header::CONTENT_TYPE, format)
        .header(header::CONTENT_ENCODING, encoding)
        .body(Body::from(body))
        .unwrap();
    app.clone().oneshot(request).await.unwrap()
}

async fn read(app: &Router, query: &str) -> Value {
    let request = Request::get(format!("/api/telemetry{query}"))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(response.into_body(), MAX_BYTES).await.unwrap()).unwrap()
}

fn logs(records: Value) -> Value {
    json!({"resourceLogs": [{
        "resource": {"attributes": [{"key":"service.name","value":{"stringValue":"checkout"}}]},
        "scopeLogs": [{"logRecords": records}]
    }]})
}

#[tokio::test]
async fn json_and_gzipped_protobuf_correlate_spans_and_structured_logs() {
    let events = logs(json!([{
        "timeUnixNano":"0", "observedTimeUnixNano":"1741234567123000000",
        "severityNumber":17, "traceId":TRACE.to_uppercase(), "spanId":SPAN,
        "body":{"kvlistValue":{"values":[{"key":"ok","value":{"boolValue":false}}]}},
        "attributes":[{"key":"products","value":{"arrayValue":{"values":[{"stringValue":"p1"}]}}}]
    }]));
    let traces = json!({"resourceSpans":[{"scopeSpans":[{"spans":[{
        "name":"GET /orders", "traceId": TRACE, "spanId": SPAN, "parentSpanId":"4444555566667777",
        "startTimeUnixNano":"1741234567123000000", "endTimeUnixNano":"1741234567123000500",
        "status":{"code":2, "message":"timeout"}
    }]}]}]});
    let metrics = json!({"resourceMetrics":[{"scopeMetrics":[{"metrics":[{
        "name":"jobs", "sum":{"dataPoints":[{"asInt":"9", "timeUnixNano":1000000}]}
    }]}]}]});
    for binary in [false, true] {
        let app = router(Redactor::default());
        for (signal, body) in [
            ("logs", &events),
            ("traces", &traces),
            ("metrics", &metrics),
        ] {
            let response = if binary {
                let bytes = match signal {
                    "logs" => serde_json::from_value::<ExportLogsServiceRequest>(body.clone())
                        .unwrap()
                        .encode_to_vec(),
                    "traces" => serde_json::from_value::<ExportTraceServiceRequest>(body.clone())
                        .unwrap()
                        .encode_to_vec(),
                    _ => serde_json::from_value::<ExportMetricsServiceRequest>(body.clone())
                        .unwrap()
                        .encode_to_vec(),
                };
                post_batch(&app, signal, PROTOBUF, "gzip", gzip(&bytes)).await
            } else {
                post_batch(
                    &app,
                    signal,
                    "application/json; charset=utf-8",
                    "identity",
                    body.to_string().into_bytes(),
                )
                .await
            };
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                if binary { PROTOBUF } else { JSON }
            );
            let result = to_bytes(response.into_body(), 16).await.unwrap();
            assert_eq!(&result[..], if binary { &b""[..] } else { &b"{}"[..] });
        }
        let data = read(&app, "").await;
        let event = &data["logs"][0];
        assert_eq!(event["service"], "checkout");
        assert_eq!(event["time"], 1741234567123.0);
        assert_eq!(event["severity"], "ERROR");
        assert_eq!(event["message"], r#"{"ok":false}"#);
        assert_eq!(event["attributes"]["products"], r#"["p1"]"#);
        assert_eq!(event["traceId"], TRACE);
        let span = &data["spans"][0];
        assert_eq!(span["traceId"], event["traceId"]);
        assert_eq!(span["spanId"], event["spanId"]);
        assert_eq!(span["parentSpanId"], "4444555566667777");
        assert_eq!(span["start"], event["time"]);
        assert_eq!(span["duration"], 0.0005);
        assert_eq!(span["error"], true);
        assert_eq!(span["attributes"]["otel.status_description"], "timeout");
        assert_eq!(data["metrics"][0]["value"], 9.0);
    }
}

#[tokio::test]
async fn metrics_are_sorted_and_filtered_and_report_distributions() {
    let app = router(Redactor::default());
    let mut metrics = vec![
        json!({"name":"cpu","gauge":{"dataPoints":[
            {"timeUnixNano":"3000000","asDouble":0}, {"asDouble":99,"flags":1}
        ]}}),
        json!({"name":"jobs","sum":{"dataPoints":[{"timeUnixNano":1000000,"asInt":"9"}]}}),
    ];
    for kind in ["histogram", "exponentialHistogram", "summary"] {
        metrics.push(json!({"name":kind, "unit":"ms", (kind):{"dataPoints":[{
            "timeUnixNano":"2000000","count":"3","sum":21,
            "attributes":[{"key":"route","value":{"stringValue":"/orders"}}]
        }]}}));
    }
    let batch = json!({"resourceMetrics":[{"scopeMetrics":[{"metrics":metrics}]}]});
    let response = post_batch(
        &app,
        "metrics",
        JSON,
        "gzip",
        gzip(batch.to_string().as_bytes()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let data = read(&app, "?since=2").await;
    let points = data["metrics"].as_array().unwrap();
    assert_eq!(points.len(), 7);
    assert_eq!(points[0]["name"], "histogram.count");
    assert_eq!(points[0]["value"], 3.0);
    assert_eq!(points[1]["name"], "histogram.mean");
    assert_eq!(points[1]["value"], 7.0);
    assert_eq!(points[1]["unit"], "ms");
    assert_eq!(points[1]["attributes"]["route"], "/orders");
    assert_eq!(points[6]["value"], 0.0);
}

#[tokio::test]
async fn histories_are_bounded_atomic_and_private_to_each_router() {
    let app = router(Redactor::default());
    let rows: Vec<_> = (1..=2001u64)
        .map(|i| json!({"timeUnixNano": i * 1_000_000}))
        .collect();
    let batch = logs(Value::Array(rows)).to_string().into_bytes();
    assert_eq!(
        post_batch(&app, "logs", JSON, "identity", batch)
            .await
            .status(),
        StatusCode::OK
    );
    let bad = logs(json!([{"timeUnixNano":"1"},{"timeUnixNano":"oops"}]))
        .to_string()
        .into_bytes();
    assert_eq!(
        post_batch(&app, "logs", JSON, "identity", bad)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let data = read(&app, "").await;
    assert_eq!(data["logs"].as_array().unwrap().len(), 2000);
    assert_eq!(data["logs"][0]["time"], 2.0);
    assert_eq!(
        read(&app, "?since=2001").await["logs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        read(&router(Redactor::default()), "").await["logs"],
        json!([])
    );
}

#[tokio::test]
async fn rejects_oversized_batches_and_unknown_media_types() {
    let app = router(Redactor::default());
    let huge = vec![0; MAX_BYTES + 1];
    for (encoding, bytes) in [("gzip", gzip(&huge)), ("identity", huge)] {
        let response = post_batch(&app, "logs", PROTOBUF, encoding, bytes).await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
    let response = post_batch(&app, "logs", "text/plain", "identity", vec![]).await;
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let response = post_batch(&app, "profiles", JSON, "identity", vec![]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let rows = logs(json!([[]])).to_string().into_bytes();
    let response = post_batch(&app, "logs", JSON, "identity", rows).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(read(&app, "").await["logs"], json!([]));
}

#[tokio::test]
async fn masks_value_fields_before_projection_and_preserves_trace_links() {
    let app = router(Redactor::new(
        ["checkout", "sensitive", "a\"b", "abcd"].map(str::to_owned),
    ));
    let events = logs(json!([
        {
            "timeUnixNano": "1000000",
            "body": { "kvlistValue": {"values":[{"key":"sensitive", "value":{"stringValue":"a\"b"}}]}},
            "attributes":[{"key":"sensitive-id","value":{"stringValue":"prefix-sensitive"}}]
        },
        {"timeUnixNano":"2000000", "body":{"stringValue":format!("{}sensitive", "x".repeat(8190))}},
        {"timeUnixNano":"3000000", "eventName":"sensitive", "severityText":"sensitive"},
        {"timeUnixNano":"4000000", "body":{"bytesValue":"c2Vuc2l0aXZl"}}
    ]));
    let traces = json!({"resourceSpans":[{"scopeSpans":[{"spans":[{
        "name":"GET /sensitive", "traceId":TRACE, "spanId":SPAN,
        "status":{"message":"sensitive"}
    }]}]}]});
    let metrics = json!({"resourceMetrics":[{"scopeMetrics":[{"metrics":[{
        "name":"sensitive", "unit":"sensitive", "sum":{"dataPoints":[{"asInt":"9"}]}
    }]}]}]});
    for (signal, batch) in [("logs", events), ("traces", traces), ("metrics", metrics)] {
        let response = post_batch(
            &app,
            signal,
            JSON,
            "identity",
            batch.to_string().into_bytes(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let data = read(&app, "").await;
    let log = &data["logs"][0];
    assert_eq!(log["service"], "***");
    assert_eq!(log["message"], r#"{"***":"***"}"#);
    assert_eq!(log["attributes"]["***-id"], "prefix-***");
    assert!(data["logs"][1]["message"].as_str().unwrap().ends_with("**"));
    assert_eq!(data["logs"][2]["message"], "***");
    assert_eq!(data["logs"][2]["severity"], "***");
    assert_eq!(data["logs"][3]["message"], "Kioq"); // base64 of "***"
    let span = &data["spans"][0];
    assert_eq!(span["name"], "GET /***");
    assert_eq!(span["traceId"], TRACE);
    assert_eq!(span["spanId"], SPAN);
    assert_eq!(span["attributes"]["otel.status_description"], "***");
    assert_eq!(data["metrics"][0]["name"], "***");
    assert_eq!(data["metrics"][0]["unit"], "***");
    assert_eq!(data["metrics"][0]["value"], 9.0);
}

/// A real HTTP/2 connection catches accidental HTTP/1-only axum builds.
#[tokio::test]
#[ignore = "requires a local listener"]
async fn all_grpc_services_feed_the_same_redacted_history() -> anyhow::Result<()> {
    use opentelemetry_proto::tonic::collector::{
        logs::v1::logs_service_client::LogsServiceClient,
        metrics::v1::metrics_service_client::MetricsServiceClient,
        trace::v1::trace_service_client::TraceServiceClient,
    };
    let collector = Collector::new(Redactor::new(["synthetic-password".to_owned()]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let ingestion = collector.ingestion();
    let server = tokio::spawn(async move { axum::serve(listener, ingestion).await });
    let channel = tonic::transport::Endpoint::from_shared(address.clone())?
        .connect()
        .await?;
    LogsServiceClient::new(channel.clone())
        .send_compressed(tonic::codec::CompressionEncoding::Gzip)
        .export(serde_json::from_value::<ExportLogsServiceRequest>(logs(
            json!([{"body":{"stringValue":"masked synthetic-password"}}]),
        ))?)
        .await?;
    TraceServiceClient::new(channel.clone()).export(serde_json::from_value::<ExportTraceServiceRequest>(
        json!({"resourceSpans":[{"scopeSpans":[{"spans":[{"name":"GET /","traceId":TRACE,"spanId":SPAN,"startTimeUnixNano":"1000000","endTimeUnixNano":"2000000"}]}]}]})
    )?).await?;
    MetricsServiceClient::new(channel).export(serde_json::from_value::<ExportMetricsServiceRequest>(
        json!({"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"total","gauge":{"dataPoints":[{"asInt":"42"}]}}]}]}]})
    )?).await?;
    let snapshot = read(&collector.dashboard(), "").await;
    assert_eq!(snapshot["logs"][0]["service"], "checkout");
    assert!(!snapshot.to_string().contains("synthetic-password"));
    assert_eq!(snapshot["spans"][0]["traceId"], TRACE);
    assert_eq!(snapshot["metrics"][0]["value"], 42.0);
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .get(format!("{address}/api/telemetry"))
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn histogram_buckets_round_trip_and_inconsistent_totals_fail_atomically() {
    let app = router(Redactor::default());
    let body = |total| {
        json!({"resourceMetrics":[{"scopeMetrics":[{"metrics":[
        {"name":"requests","unit":"ms","histogram":{"dataPoints":[{
            "count":total,"explicitBounds":[5.0,15.0],"bucketCounts":["1","2","3"]
        }]}},
        {"name":"rate","exponentialHistogram":{"dataPoints":[{
            "count":"6","zeroCount":"3","scale":0,
            "negative":{"offset":0,"bucketCounts":["1"]},"positive":{"offset":1,"bucketCounts":["2"]}
        }]}}
    ]}]}]}).to_string().into_bytes()
    };
    let response = post_batch(&app, "metrics", JSON, "identity", body("8")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(read(&app, "").await["metrics"], json!([]));
    let response = post_batch(&app, "metrics", JSON, "identity", body("6")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let data = read(&app, "").await;
    let buckets = &data["metrics"][0]["distribution"]["buckets"];
    assert_eq!(buckets[1], json!({"lower":5.0,"upper":15.0,"count":2}));
    assert!(buckets[0]["lower"].is_null());
    assert!(buckets[2]["upper"].is_null());
    let buckets = &data["metrics"][1]["distribution"]["buckets"];
    assert_eq!(buckets[0]["lower"], -2.0);
    assert_eq!(buckets[1]["count"], 3);
    assert_eq!(buckets[2]["upper"], 4.0);
}

#[tokio::test]
async fn histogram_limits_span_metrics_and_evict_in_arrival_order() {
    let app = router(Redactor::default());
    let histogram = json!({"name":"latency","histogram":{"dataPoints":[{
        "count":"0","explicitBounds":(0..511).collect::<Vec<_>>(),
        "bucketCounts":vec!["0";512]
    }]}});
    let body = json!({"resourceMetrics":[{"scopeMetrics":[{
        "metrics":vec![histogram; BUCKET_CAPACITY / 512 + 1]
    }]}]})
    .to_string()
    .into_bytes();
    let result = post_batch(&app, "metrics", JSON, "identity", body).await;
    assert_eq!(result.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(read(&app, "").await["metrics"], json!([]));

    let mut history = History::default();
    for i in 0..=(BUCKET_CAPACITY / 512) {
        history.push(Record {
            time: i as f64,
            value: json!({"distribution":{"buckets":vec![0;512]}}),
        });
    }
    assert_eq!(history.buckets, BUCKET_CAPACITY);
    assert_eq!(history.rows.front().unwrap().time, 1.0);
}
