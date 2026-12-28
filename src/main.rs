mod conf;
mod guards;
mod handlers;
mod metrics;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use log::info;
use std::sync::Arc;
use std::time::Instant;

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    pub authorization: guards::Authorization,
    pub auth_limiter: Arc<guards::AuthLimiter>,
    pub metrics: Arc<metrics::RequestMetrics>,
}

/// Log every request.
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

/// Record per-request metrics (replaces `actix-web-metrics`, see D-012).
async fn record_metrics(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let method = req.method().to_string();
    let start = Instant::now();
    let response = next.run(req).await;
    state.metrics.record(
        &method,
        &response.status().as_u16().to_string(),
        start.elapsed().as_secs_f64(),
    );
    response
}

/// Metrics endpoint served on `127.0.0.1:9000/metrics`.
async fn metrics_handler(State(state): State<AppState>) -> String {
    state.metrics.render()
}

/// API routes shared by the server and the tests.
fn build_router(state: &AppState) -> Router {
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
                    state.clone(),
                    guards::authorization_middleware,
                ))
                .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .layer(middleware::from_fn(log_requests))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            record_metrics,
        ))
        .with_state(state.clone())
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    simple_logger::init_with_level(log::Level::Info).unwrap();

    info!("Starting Teddy");
    // Fail-closed (D-013/D-014/D-015): a missing, broken or insecure
    // config.json is fatal, and the auth material (explicit token via
    // TEDDY_TOKEN/`token`, or credentials via TEDDY_USER/TEDDY_PASSWORD) must
    // be present and strong.
    let configuration = match conf::load_config() {
        Ok(configuration) => configuration,
        Err(error) => {
            log::error!("Fatal: {}", error);
            std::process::exit(1);
        }
    };
    let credentials = match configuration.credentials() {
        Ok(credentials) => credentials,
        Err(error) => {
            log::error!("Fatal: {}", error);
            std::process::exit(1);
        }
    };
    let address = conf::get_address(&configuration);
    info!("Listening on {}", address);

    let state = AppState {
        authorization: guards::Authorization::new(&credentials),
        auth_limiter: Arc::new(guards::AuthLimiter::new()),
        metrics: Arc::new(metrics::RequestMetrics::default()),
    };

    // Metrics server on 127.0.0.1:9000 (was the PrometheusBuilder exporter).
    let metrics_listener = tokio::net::TcpListener::bind("127.0.0.1:9000").await?;
    let metrics_router = Router::new()
        .route("/metrics", get(metrics_handler))
        .with_state(state.clone());
    tokio::spawn(async move {
        if let Err(error) = axum::serve(metrics_listener, metrics_router).await {
            log::error!("Metrics server failed: {}", error);
        }
    });

    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, build_router(&state)).await
}
