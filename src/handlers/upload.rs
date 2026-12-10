use axum::extract::multipart::Multipart;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::io::Write;

/// Stores the uploaded file in a temp file and reports name + size
/// (replaces `actix_multipart::form::TempFile`, 100 MB limit enforced by
/// `DefaultBodyLimit` on the router).
pub async fn handler(mut multipart: Multipart) -> Response {
    let mut size: u64 = 0;
    let mut filename = None;

    while let Ok(Some(mut field)) = multipart.next_field().await {
        if field.file_name().is_none() {
            continue;
        }
        filename = field.file_name().map(str::to_owned);
        let temp_file = match tempfile::Builder::new().tempfile() {
            Ok(file) => file,
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Can't create temporary file: {error}"),
                )
                    .into_response();
            }
        };
        while let Ok(Some(chunk)) = field.chunk().await {
            if temp_file.as_file().write_all(&chunk).is_err() {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Can't write temporary file".to_owned(),
                )
                    .into_response();
            }
            size += chunk.len() as u64;
        }
    }

    match filename {
        Some(filename) => (
            StatusCode::OK,
            format!("Uploaded file {filename}, with size: {size}"),
        )
            .into_response(),
        None => (
            StatusCode::BAD_REQUEST,
            "No file field in multipart body".to_owned(),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tower::ServiceExt;

    use memchr::memmem::find;
    use tokio_util::io::ReaderStream;

    /// Builds a multipart/form-data body + content type, like the former
    /// `actix_multipart::test::create_form_data_payload_and_headers`.
    fn multipart_body(field_name: &str, filename: &str, content: &[u8]) -> (String, String) {
        let boundary = "X-Teddy-Test-Boundary";
        let body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\n\
             Content-Type: text/plain\r\n\
             \r\n",
        );
        let mut body = body.into_bytes();
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        (
            String::from_utf8(body).unwrap(),
            format!("multipart/form-data; boundary={boundary}"),
        )
    }

    #[tokio::test]
    async fn test_upload() {
        let (body, content_type) = multipart_body("uploaded_file", "lorem.txt", b"Lorem ipsum.");

        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method(axum::http::Method::POST)
                    .header(axum::http::header::CONTENT_TYPE, content_type)
                    .body(axum::body::Body::from_stream(ReaderStream::new(
                        std::io::Cursor::new(body),
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let response_body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(find(&response_body, b"Uploaded file lorem.txt, with size: 12").is_some());
    }

    #[tokio::test]
    async fn test_upload_without_file() {
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method(axum::http::Method::POST)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
