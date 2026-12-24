//! Local OTLP/HTTP and OTLP/gRPC receivers. Each dashboard keeps its own short history.
mod convert;
mod grpc;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use flate2::read::MultiGzDecoder;
use prost::Message;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::redaction::Redactor;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const CAPACITY: usize = 2_000;
// A compact binary histogram can expand to hundreds of JSON objects.
// Bound both a single export and the retained distributions across exports.
const BUCKET_CAPACITY: usize = 32_768;
const JSON: &str = "application/json";
const PROTOBUF: &str = "application/x-protobuf";

struct Record {
    time: f64,
    value: Value,
}

impl Record {
    fn buckets(&self) -> usize {
        self.value
            .get("distribution")
            .and_then(|d| d.get("buckets"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }
}

#[derive(Clone, Default)]
struct History {
    rows: VecDeque<Arc<Record>>,
    buckets: usize,
}

impl History {
    fn push(&mut self, record: Record) {
        self.buckets += record.buckets();
        self.rows.push_back(Arc::new(record));
        while self.rows.len() > CAPACITY || self.buckets > BUCKET_CAPACITY {
            self.buckets -= self.rows.pop_front().expect("nonempty history").buckets();
        }
    }
}

type Shared = Arc<Mutex<Store>>;

#[derive(Clone, Default)]
struct Store {
    logs: History,
    spans: History,
    metrics: History,
}

/// Both transports write to the same bounded histories. The listener forwarded
/// to containers has no access to snapshots or to dashboard/control routes.
#[derive(Clone)]
pub(super) struct Collector {
    store: Shared,
    redactor: Redactor,
}

impl Collector {
    pub fn new(redactor: Redactor) -> Self {
        Self {
            store: Shared::default(),
            redactor,
        }
    }

    pub fn dashboard(&self) -> Router {
        Router::new()
            .route("/api/telemetry", get(snapshot))
            .with_state(self.store.clone())
            .merge(self.http())
    }

    fn http(&self) -> Router {
        Router::new()
            .route("/v1/{signal}", post(receive))
            .layer(Extension(self.redactor.clone()))
            .layer(DefaultBodyLimit::max(MAX_BYTES))
            .with_state(self.store.clone())
    }
    pub fn ingestion(&self) -> Router {
        self.http().merge(grpc::routes(self.clone()))
    }
}

#[cfg(test)]
fn router(redactor: Redactor) -> Router {
    Collector::new(redactor).dashboard()
}

#[derive(Deserialize)]
struct Filter {
    #[serde(default)]
    since: f64,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    logs: Vec<&'a Value>,
    spans: Vec<&'a Value>,
    metrics: Vec<&'a Value>,
}

async fn snapshot(
    State(store): State<Shared>,
    Query(Filter { since }): Query<Filter>,
) -> Result<Response, StatusCode> {
    if !since.is_finite() || since < 0.0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Clone references only. Sorting and serializing large snapshots must not
    // block incoming exporters or the Host's other async tasks.
    let data = store.lock().unwrap().clone();
    tokio::task::spawn_blocking(move || {
        fn recent(series: &History, since: f64) -> Vec<&Value> {
            let mut rows: Vec<_> = series.rows.iter().filter(|row| row.time >= since).collect();
            rows.sort_by(|a, b| a.time.total_cmp(&b.time));
            rows.into_iter().map(|row| &row.value).collect()
        }
        Json(Snapshot {
            logs: recent(&data.logs, since),
            spans: recent(&data.spans, since),
            metrics: recent(&data.metrics, since),
        })
        .into_response()
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

// OTLP/HTTP failures use the google.rpc.Status wire format.
#[derive(Message, Serialize)]
struct Failure {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
}

#[derive(Clone, Copy)]
enum Signal {
    Logs,
    Traces,
    Metrics,
}

async fn receive(
    State(store): State<Shared>,
    Extension(redactor): Extension<Redactor>,
    Path(signal): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, StatusCode> {
    let signal = match signal.as_str() {
        "logs" => Signal::Logs,
        "traces" => Signal::Traces,
        "metrics" => Signal::Metrics,
        _ => return Err(StatusCode::NOT_FOUND),
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let binary = match content_type.as_str() {
        PROTOBUF => true,
        JSON => false,
        _ => return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    };
    let compressed = match headers.get(header::CONTENT_ENCODING) {
        None => false,
        Some(v) if v.as_bytes().eq_ignore_ascii_case(b"identity") => false,
        Some(v) if v.as_bytes().eq_ignore_ascii_case(b"gzip") => true,
        _ => return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    };

    let batch = tokio::task::spawn_blocking(move || {
        let mut expanded = Vec::new();
        let body = if compressed {
            MultiGzDecoder::new(&bytes[..])
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut expanded)
                .map_err(|_| StatusCode::BAD_REQUEST)?;
            if expanded.len() > MAX_BYTES {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            &expanded[..]
        } else {
            &bytes[..]
        };
        convert::decode(signal, binary, body, &redactor)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let batch = match batch {
        Ok(rows) => rows,
        Err(status) => {
            let (code, message) = if status == StatusCode::PAYLOAD_TOO_LARGE {
                (8, "Batch too large")
            } else {
                (3, "Invalid OTLP payload")
            };
            let failure = Failure {
                code,
                message: message.into(),
            };
            return Ok(if binary {
                (
                    status,
                    [(header::CONTENT_TYPE, PROTOBUF)],
                    failure.encode_to_vec(),
                )
                    .into_response()
            } else {
                (status, Json(failure)).into_response()
            });
        }
    };
    commit(&store, signal, batch);
    Ok(if binary {
        ([(header::CONTENT_TYPE, PROTOBUF)], ()).into_response()
    } else {
        ([(header::CONTENT_TYPE, JSON)], "{}").into_response()
    })
}

fn commit(store: &Shared, signal: Signal, batch: Vec<Record>) {
    // Commit only complete batches. Eviction uses arrival order even if clocks differ.
    let mut data = store.lock().unwrap();
    let history = match signal {
        Signal::Logs => &mut data.logs,
        Signal::Traces => &mut data.spans,
        Signal::Metrics => &mut data.metrics,
    };
    for row in batch {
        history.push(row);
    }
}
