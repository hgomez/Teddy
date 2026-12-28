use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::{Engine as _, engine::general_purpose};
use log::info;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::AppState;
use crate::conf::Credentials;

#[derive(Clone)]
pub struct Authorization {
    /// Explicit bearer token (`TEDDY_TOKEN` / config `token`). When set it is
    /// the only accepted credential (token-only mode, D-015).
    pub explicit: Option<String>,
    /// Derived Base64(`user:password`) token, accepted bare or as `Bearer`
    /// when no explicit token is set (legacy form + migration, D-015).
    pub derived: Option<String>,
}

impl Authorization {
    pub fn new(credentials: &Credentials) -> Authorization {
        let (explicit, derived) = match credentials {
            Credentials::Token(token) => (Some(token.clone()), None),
            Credentials::Basic { user, password } => (
                None,
                Some(general_purpose::STANDARD.encode(format!("{}:{}", user, password))),
            ),
        };
        Authorization { explicit, derived }
    }
}

/// Constant-time byte comparison: accumulates the XOR of all bytes instead
/// of returning early on the first mismatch, so the comparison does not leak
/// the position of the first differing byte (D-013). A length mismatch still
/// short-circuits, but the token length is public information (it is derived
/// from `user:password`). Hand-rolled to avoid a new dependency (spirit of
/// the hand-rolled metrics, D-012).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        difference |= x ^ y;
    }
    difference == 0
}

/// Strip a leading `Bearer ` scheme (case-insensitive, RFC 7235). A bare token
/// (the legacy form) is returned unchanged.
fn strip_bearer_scheme(header_value: &[u8]) -> &[u8] {
    const SCHEME: &[u8] = b"Bearer ";
    if header_value.len() > SCHEME.len()
        && header_value[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
    {
        &header_value[SCHEME.len()..]
    } else {
        header_value
    }
}

/// Accept the header when it matches any expected token. All candidates are
/// compared in constant time without early exit across candidates (D-015).
fn authenticate(header_value: &[u8], authorization: &Authorization) -> bool {
    let token = strip_bearer_scheme(header_value);
    let mut matched = false;
    for expected in [
        authorization.explicit.as_deref(),
        authorization.derived.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        // `|=` evaluates every candidate (no short-circuit), so the set of
        // expected tokens is not revealed by timing.
        matched |= constant_time_eq(token, expected.as_bytes());
    }
    matched
}

/// Global rate limiter for `/admin/*` authorization failures (D-015).
///
/// Deliberately global rather than per-IP: behind a reverse proxy (the
/// documented deployment, D-001) the socket address is the proxy's, so a
/// per-IP limiter would lock out every legitimate client. The threat model is
/// credential brute-forcing on a trusted-network agent, not DoS resistance.
/// Hand-rolled (`Mutex` + `Instant`) to avoid a new dependency (spirit of
/// D-012).
pub struct AuthLimiter {
    max_failures: u32,
    window: Duration,
    cooldown: Duration,
    state: Mutex<LimiterState>,
}

#[derive(Default)]
struct LimiterState {
    failures: u32,
    window_start: Option<Instant>,
    locked_until: Option<Instant>,
}

impl AuthLimiter {
    /// Production defaults: 10 failures in 5 minutes -> 5-minute lockout (D-015).
    pub fn new() -> Self {
        Self::with_thresholds(10, Duration::from_secs(300), Duration::from_secs(300))
    }

    /// Constructor with explicit thresholds (used by the tests).
    pub fn with_thresholds(max_failures: u32, window: Duration, cooldown: Duration) -> Self {
        AuthLimiter {
            max_failures,
            window,
            cooldown,
            state: Mutex::new(LimiterState::default()),
        }
    }

    /// If currently locked out, returns the remaining lockout duration in
    /// seconds (at least 1, rounded up) for the `Retry-After` header;
    /// otherwise `None`. An expired lockout resets the counters so the next
    /// attempt starts fresh.
    pub fn locked_out_for(&self) -> Option<u64> {
        let mut state = self.state.lock().unwrap();
        match state.locked_until {
            Some(until) => {
                let now = Instant::now();
                if now < until {
                    let remaining = until - now;
                    Some(remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0))
                } else {
                    // lockout expired: start fresh
                    state.failures = 0;
                    state.window_start = None;
                    state.locked_until = None;
                    None
                }
            }
            None => None,
        }
    }

    /// Record one failed authorization attempt; locks out once the threshold
    /// is reached within the window.
    pub fn record_failure(&self) {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        match state.window_start {
            Some(start) if now.duration_since(start) < self.window => state.failures += 1,
            _ => {
                state.failures = 1;
                state.window_start = Some(now);
            }
        }
        if state.failures >= self.max_failures {
            state.locked_until = Some(now + self.cooldown);
            state.failures = 0;
            state.window_start = None;
        }
    }

    /// A successful authorization resets the failure counter.
    pub fn record_success(&self) {
        let mut state = self.state.lock().unwrap();
        state.failures = 0;
        state.window_start = None;
    }
}

impl Default for AuthLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// Middleware guarding `/admin/*`: the `Authorization` header must carry a
/// `Bearer <token>` (recommended) or the legacy bare Base64(`user:password`)
/// form. Failed attempts are rate limited (D-015).
pub async fn authorization_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    // Rate limiting first (D-015): locked-out clients get 429 regardless of token.
    if let Some(retry_after) = state.auth_limiter.locked_out_for() {
        info!("Rate limited: too many failed authorization attempts");
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::RETRY_AFTER, retry_after.to_string())
            .body(Body::from("Too many failed authorization attempts"))
            .unwrap();
    }

    match req.headers().get(header::AUTHORIZATION) {
        Some(token) if authenticate(token.as_bytes(), &state.authorization) => {
            state.auth_limiter.record_success();
            next.run(req).await
        }
        _ => {
            state.auth_limiter.record_failure();
            state.metrics.record_auth_failure();
            info!("Invalid or missing authorization token");
            StatusCode::UNAUTHORIZED.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::constant_time_eq;
    use axum::Router;
    use axum::http::{Request as HttpRequest, StatusCode};
    use axum::routing::get;
    use std::sync::Arc;
    use std::time::Duration;
    use tower::ServiceExt;

    fn test_router(
        authorization: crate::guards::Authorization,
        limiter: crate::guards::AuthLimiter,
    ) -> Router {
        let state = crate::AppState {
            authorization,
            auth_limiter: Arc::new(limiter),
            metrics: Arc::new(crate::metrics::RequestMetrics::default()),
        };
        Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                crate::guards::authorization_middleware,
            ))
            .with_state(state)
    }

    /// Basic-mode authorization: derived token `foo`, no explicit token.
    fn basic_auth() -> crate::guards::Authorization {
        crate::guards::Authorization {
            explicit: None,
            derived: Some("foo".to_owned()),
        }
    }

    /// Token-only authorization: explicit token, no derived token.
    fn token_only_auth() -> crate::guards::Authorization {
        crate::guards::Authorization {
            explicit: Some("explicit-token-12345678".to_owned()),
            derived: None,
        }
    }

    fn request(authorization: Option<&str>) -> HttpRequest<axum::body::Body> {
        let mut builder = HttpRequest::builder().uri("/");
        if let Some(token) = authorization {
            builder = builder.header("Authorization", token);
        }
        builder.body(axum::body::Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn valid_legacy_token_is_accepted() {
        let response = test_router(basic_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("foo")))
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn bearer_derived_token_is_accepted() {
        let response = test_router(basic_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("Bearer foo")))
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn bearer_scheme_is_case_insensitive() {
        let response = test_router(basic_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("bearer foo")))
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn invalid_token_is_rejected() {
        let response = test_router(basic_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("bar")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn missing_token_is_rejected() {
        let response = test_router(basic_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn token_only_mode_accepts_explicit_bearer() {
        let response = test_router(token_only_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("Bearer explicit-token-12345678")))
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn token_only_mode_accepts_bare_explicit_token() {
        // The `Bearer ` prefix is optional everywhere (D-015): the bare token
        // value is compared directly, so a bare explicit token is accepted.
        let response = test_router(token_only_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("explicit-token-12345678")))
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn token_only_mode_rejects_non_explicit_tokens() {
        // In token-only mode there is no derived token, so any other value
        // (legacy Base64(user:password) included) is rejected.
        let response = test_router(token_only_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("foo")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn token_only_mode_rejects_wrong_token() {
        let response = test_router(token_only_auth(), crate::guards::AuthLimiter::new())
            .oneshot(request(Some("Bearer wrong-token-12345678")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn rate_limit_locks_out_after_threshold() {
        let limiter = crate::guards::AuthLimiter::with_thresholds(
            2,
            Duration::from_secs(300),
            Duration::from_secs(60),
        );
        let router = test_router(basic_auth(), limiter);
        // two failures -> 401, 401
        for _ in 0..2 {
            let response = router.clone().oneshot(request(Some("bar"))).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        // third failure -> 429 with Retry-After
        let response = router.oneshot(request(Some("bar"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().contains_key("retry-after"));
    }

    #[tokio::test]
    async fn rate_limit_success_resets_counter() {
        let limiter = crate::guards::AuthLimiter::with_thresholds(
            2,
            Duration::from_secs(300),
            Duration::from_secs(60),
        );
        let router = test_router(basic_auth(), limiter);
        // fail, success, fail, success -> counter never reaches 2 consecutively
        let response = router.clone().oneshot(request(Some("bar"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = router.clone().oneshot(request(Some("foo"))).await.unwrap();
        assert!(response.status().is_success());
        let response = router.clone().oneshot(request(Some("bar"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = router.oneshot(request(Some("foo"))).await.unwrap();
        assert!(response.status().is_success());
    }

    #[tokio::test]
    async fn rate_limit_lockout_expires() {
        let limiter = crate::guards::AuthLimiter::with_thresholds(
            2,
            Duration::from_secs(300),
            Duration::from_millis(50),
        );
        let router = test_router(basic_auth(), limiter);
        for _ in 0..2 {
            let response = router.clone().oneshot(request(Some("bar"))).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let response = router.clone().oneshot(request(Some("bar"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        // wait for the lockout to expire
        tokio::time::sleep(Duration::from_millis(80)).await;
        let response = router.oneshot(request(Some("foo"))).await.unwrap();
        assert!(response.status().is_success());
    }

    #[test]
    fn constant_time_eq_equal_bytes() {
        assert!(constant_time_eq(b"foo", b"foo"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn constant_time_eq_different_bytes() {
        assert!(!constant_time_eq(b"foo", b"bar"));
        assert!(!constant_time_eq(b"foobar", b"foobaz"));
    }

    #[test]
    fn constant_time_eq_different_lengths() {
        assert!(!constant_time_eq(b"foo", b"fo"));
        assert!(!constant_time_eq(b"", b"x"));
    }
}
