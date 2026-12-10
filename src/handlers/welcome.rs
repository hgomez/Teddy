use axum::response::IntoResponse;
use log::info;

pub async fn handler() -> impl IntoResponse {
    info!("GET / - Welcome to Teddy, see ya !");
    "Welcome to Teddy, see ya !"
}

#[cfg(test)]
mod tests {
    use super::*;

    use tower::ServiceExt;

    #[tokio::test]
    async fn test_index_get() {
        let app = axum::Router::new().route("/", axum::routing::get(handler));
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"Welcome to Teddy, see ya !");
    }
}
