use axum::body::Body;
use axum::extract::Query;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio_util::io::ReaderStream;

#[derive(Deserialize)]
pub struct DownloadQueryParams {
    filename: String,
}

/// Streams the requested file back to the client (replaces `actix_files::NamedFile`).
pub async fn handler(Query(params): Query<DownloadQueryParams>) -> Response {
    let file = match tokio::fs::File::open(&params.filename).await {
        Ok(file) => file,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Can't open file {}: {}", params.filename, error),
            )
                .into_response();
        }
    };
    let content_type = mime_guess::from_path(&params.filename).first_or_octet_stream();
    let headers = [
        (header::CONTENT_TYPE, content_type.to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", params.filename),
        ),
    ];
    (headers, Body::from_stream(ReaderStream::new(file))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    use tower::ServiceExt;

    use memchr::memmem::find;

    fn request(filename: &str) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .method(axum::http::Method::POST)
            .uri(format!("/?filename={filename}"))
            .body(axum::body::Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn test_download() {
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app.oneshot(request("README.md")).await.unwrap();
        assert!(response.status().is_success());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(find(&body, b"Teddy").is_some());
    }

    #[tokio::test]
    async fn test_download_missing_file() {
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app.oneshot(request("no-such-file.txt")).await.unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
