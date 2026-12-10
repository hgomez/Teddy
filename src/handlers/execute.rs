use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::{env, ffi::OsString, process::Command};

#[derive(Serialize, Deserialize)]
pub struct CommandQuery {
    command: String,
    parameters: String,
}

#[derive(Serialize)]
pub struct CommandResponse {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs the command with `parameters` as a single argument (no shell, no
/// multi-args) — see docs/DECISIONS.md. Uses `axum::Json`'s FromRequest directly
/// to keep the error mapping explicit (400 on malformed JSON).
pub async fn handler(request: Request) -> Response {
    let query = match axum::Json::<CommandQuery>::from_request(request, &()).await {
        Ok(query) => query.0,
        Err(rejection) => return json_rejection_response(rejection),
    };

    match Command::new(query.command.replace('"', ""))
        .env(
            "PATH",
            env::var_os("PATH").unwrap_or_else(|| OsString::from("")),
        )
        .arg(query.parameters.replace('"', ""))
        .output()
    {
        Ok(output) => axum::Json(CommandResponse {
            status: output.status.code(),
            stdout: String::from_utf8(output.stdout)
                .unwrap_or_else(|_| String::from("Can't parse command stdout")),
            stderr: String::from_utf8(output.stderr)
                .unwrap_or_else(|_| String::from("Can't parse command stderr")),
        })
        .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Can't execute command: {error}"),
        )
            .into_response(),
    }
}

fn json_rejection_response(rejection: JsonRejection) -> Response {
    let status = match rejection {
        JsonRejection::JsonDataError(_) | JsonRejection::JsonSyntaxError(_) => {
            StatusCode::BAD_REQUEST
        }
        JsonRejection::MissingJsonContentType(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, rejection.body_text()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    use tower::ServiceExt;

    use memchr::memmem::find;

    fn request(json: &str, content_type: bool) -> axum::http::Request<axum::body::Body> {
        let mut builder = axum::http::Request::builder().method(axum::http::Method::POST);
        if content_type {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
        }
        builder
            .body(axum::body::Body::from(json.to_owned()))
            .unwrap()
    }

    #[tokio::test]
    async fn test_exec() {
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app
            .oneshot(request(
                r#"{"command": "echo", "parameters": "coucou"}"#,
                true,
            ))
            .await
            .unwrap();
        assert!(response.status().is_success());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(find(&body, b"coucou").is_some());
    }

    #[tokio::test]
    async fn test_exec_missing_content_type() {
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app
            .oneshot(request(
                r#"{"command": "echo", "parameters": "coucou"}"#,
                false,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[tokio::test]
    async fn test_exec_command_failure() {
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let response = app
            .oneshot(request(
                r#"{"command": "no-such-binary", "parameters": ""}"#,
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
