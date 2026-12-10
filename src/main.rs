mod conf;
mod guards;
mod handlers;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use log::info;
use metrics::histogram;
use metrics_exporter_prometheus::PrometheusBuilder;
use std::time::Instant;

/// Log every request (replaces actix-web's `middleware::Logger`).
async fn log_requests(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let start = Instant::now();
    let response = next.run(req).await;
    info!(
        "{} {} {} in {} ms",
        method,
        uri,
        response.status().as_u16(),
        start.elapsed().as_millis()
    );
    response
}

/// Export per-request metrics (replaces `actix-web-metrics`).
async fn record_metrics(req: Request, next: Next) -> Response {
    let method = req.method().to_string();
    let start = Instant::now();
    let response = next.run(req).await;
    histogram!("http_requests_duration_seconds", "method" => method, "status" => response.status().as_u16().to_string())
        .record(start.elapsed().as_secs_f64());
    response
}

/// Routes shared by the server and the tests.
fn build_router(configuration: &conf::Configuration) -> Router {
    let authorization = guards::Authorization::new(configuration);

    Router::new()
        .route("/", get(handlers::welcome::handler))
        .route("/ping", get(handlers::ping::handler))
        .nest(
            "/admin",
            Router::new()
                .route("/download", post(handlers::download::handler))
                .route("/upload", post(handlers::upload::handler))
                .route("/exec", post(handlers::execute::handler))
                .layer(middleware::from_fn_with_state(
                    authorization.clone(),
                    guards::authorization_middleware,
                ))
                .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .layer(middleware::from_fn(log_requests))
        .layer(middleware::from_fn(record_metrics))
        .with_state(authorization)
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Install Prometheus recorder; the exporter serves GET 127.0.0.1:9000/metrics
    PrometheusBuilder::new().install().unwrap();

    simple_logger::init_with_level(log::Level::Info).unwrap();

    info!("Starting Teddy");
    let configuration = conf::load_config();
    let address = conf::get_address(&configuration);
    info!("Listening on {}", address);

    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, build_router(&configuration)).await
}
