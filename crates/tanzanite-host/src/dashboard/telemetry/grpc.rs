//! Native OTLP/gRPC services. Keep decoding limits and conversion identical
//! to the HTTP receiver without re-encoding request messages.
use axum::http::StatusCode;
use opentelemetry_proto::tonic::collector::{
    logs::v1::{
        logs_service_server::{LogsService, LogsServiceServer},
        ExportLogsServiceRequest, ExportLogsServiceResponse,
    },
    metrics::v1::{
        metrics_service_server::{MetricsService, MetricsServiceServer},
        ExportMetricsServiceRequest, ExportMetricsServiceResponse,
    },
    trace::v1::{
        trace_service_server::{TraceService, TraceServiceServer},
        ExportTraceServiceRequest, ExportTraceServiceResponse,
    },
};
use tonic::{codec::CompressionEncoding, service::Routes, Request, Response, Status};

use super::{
    commit,
    convert::{self, Batch},
    Collector, Signal, MAX_BYTES,
};

pub(super) fn routes(collector: Collector) -> axum::Router {
    Routes::new(
        LogsServiceServer::new(collector.clone())
            .accept_compressed(CompressionEncoding::Gzip)
            .max_decoding_message_size(MAX_BYTES),
    )
    .add_service(
        TraceServiceServer::new(collector.clone())
            .accept_compressed(CompressionEncoding::Gzip)
            .max_decoding_message_size(MAX_BYTES),
    )
    .add_service(
        MetricsServiceServer::new(collector)
            .accept_compressed(CompressionEncoding::Gzip)
            .max_decoding_message_size(MAX_BYTES),
    )
    .into_axum_router()
    .reset_fallback()
}

macro_rules! receiver {
    ($service:ident, $signal:ident, $request:ty, $response:ty) => {
        #[tonic::async_trait]
        impl $service for Collector {
            async fn export(
                &self,
                request: Request<$request>,
            ) -> Result<Response<$response>, Status> {
                let batch = Batch::$signal(request.into_inner());
                let mask = self.redactor.clone();
                let records = tokio::task::spawn_blocking(move || convert::project(batch, &mask))
                    .await
                    .map_err(|_| Status::internal("collector unavailable"))?
                    .map_err(|status| match status {
                        StatusCode::PAYLOAD_TOO_LARGE => {
                            Status::resource_exhausted("batch too large")
                        }
                        _ => Status::invalid_argument("invalid OTLP payload"),
                    })?;
                commit(&self.store, Signal::$signal, records);
                Ok(Response::new(Default::default()))
            }
        }
    };
}

receiver!(
    LogsService,
    Logs,
    ExportLogsServiceRequest,
    ExportLogsServiceResponse
);
receiver!(
    MetricsService,
    Metrics,
    ExportMetricsServiceRequest,
    ExportMetricsServiceResponse
);
receiver!(
    TraceService,
    Traces,
    ExportTraceServiceRequest,
    ExportTraceServiceResponse
);
