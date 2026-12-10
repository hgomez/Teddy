use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::{Engine as _, engine::general_purpose};
use log::info;

use crate::AppState;
use crate::conf::Configuration;

#[derive(Clone)]
pub struct Authorization {
    pub token: String,
}

impl Authorization {
    pub fn new(configuration: &Configuration) -> Authorization {
        Authorization {
            token: general_purpose::STANDARD
                .encode(format!("{}:{}", configuration.user, configuration.password)),
        }
    }
}

/// Middleware guarding `/admin/*`: the `Authorization` header must equal
/// Base64(`user:password`) (same semantics as the former actix guard).
pub async fn authorization_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    match req.headers().get(header::AUTHORIZATION) {
        Some(token) if token == state.authorization.token.as_bytes() => next.run(req).await,
        _ => {
            info!("Invalid or missing authorization token");
            StatusCode::UNAUTHORIZED.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::{Request as HttpRequest, StatusCode};
    use axum::routing::get;
    use tower::ServiceExt;

    fn test_router() -> Router {
        let state = crate::AppState {
            authorization: crate::guards::Authorization {
                token: "foo".to_owned(),
            },
            metrics: std::sync::Arc::new(crate::metrics::RequestMetrics::default()),
        };
        Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                crate::guards::authorization_middleware,
            ))
            .with_state(state)
    }

    #[tokio::test]
    async fn valid_token_is_accepted() {
        let response = test_router()
            .oneshot(
                HttpRequest::builder()
                    .header("Authorization", "foo")
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn invalid_token_is_rejected() {
        let response = test_router()
            .oneshot(
                HttpRequest::builder()
                    .header("Authorization", "bar")
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn missing_token_is_rejected() {
        let response = test_router()
            .oneshot(
                HttpRequest::builder()
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
