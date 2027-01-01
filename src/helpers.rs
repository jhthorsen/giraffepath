use crate::models;
pub use crate::{AppState, request_context::RequestContext};
pub use askama::Template;
pub use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::HeaderMap;
pub use axum::http::StatusCode;
pub use axum::response::{Html, IntoResponse, Redirect, Response};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use reqwest::header;
pub use serde::Deserialize;
pub use serde_qs::axum::QsForm;
pub use tower_sessions::Session;

pub type HttpResult = Result<Response, ErrorTemplate>;

#[derive(Debug, Clone, Template)]
#[template(path = "error.html")]
pub struct ErrorTemplate {
    friendly: String,
    redirect: Option<String>,
    status: StatusCode,
}

#[derive(Debug, Template)]
#[template(path = "error_notification.html")]
struct ErrorNotificationTemplate<'a> {
    friendly: &'a str,
    status: StatusCode,
}

#[derive(Debug, Clone, Copy)]
enum ErrorPresentation {
    Page,
    Notification,
    ServerSentEvent,
}

impl ErrorPresentation {
    fn from_headers(headers: &HeaderMap) -> Self {
        let accept = headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let accepts = |mime: &str| accept.split(',').any(|part| part.trim().starts_with(mime));
        if accepts("text/event-stream") {
            Self::ServerSentEvent
        } else if accepts("text/html") || !headers.contains_key("x-nonce") {
            Self::Page
        } else {
            Self::Notification
        }
    }
}

impl ErrorTemplate {
    pub(crate) fn status_code(&self) -> StatusCode {
        self.status
    }

    fn present(&self, presentation: ErrorPresentation) -> Response {
        let html = match presentation {
            ErrorPresentation::Page => self.render(),
            ErrorPresentation::Notification => ErrorNotificationTemplate {
                friendly: &self.friendly,
                status: self.status,
            }
            .render(),
            ErrorPresentation::ServerSentEvent => return self.server_sent_event(),
        };
        match html {
            Ok(html) => (self.status, Html(html)).into_response(),
            Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
        }
    }

    /// Delivered with 200 so EventSource clients dispatch it instead of failing the connection.
    fn server_sent_event(&self) -> Response {
        let event = serde_json::json!({
            "op": "show",
            "id": "request_error",
            "text": self.friendly,
            "status": self.status.as_u16(),
            "timeout": 0
        });
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("event: sse-notification\ndata: {event}\n\n"),
        )
            .into_response()
    }
}

impl From<askama::Error> for ErrorTemplate {
    fn from(err: askama::Error) -> Self {
        tracing::error!(friendly = err.to_string(), error = err.to_string());
        ErrorTemplate {
            friendly: err.to_string(),
            redirect: None,
            status: StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<models::error::Error> for crate::helpers::ErrorTemplate {
    fn from(err: models::error::Error) -> Self {
        let status = match err {
            models::error::Error::Acl(_) => StatusCode::FORBIDDEN,
            models::error::Error::Fs(_) => StatusCode::INTERNAL_SERVER_ERROR,
            models::error::Error::NotFound(_) => StatusCode::NOT_FOUND,
            models::error::Error::Precondition(_) => StatusCode::PRECONDITION_FAILED,
        };

        tracing::error!(friendly = err.to_string(), error = err.to_string());
        crate::helpers::ErrorTemplate {
            friendly: err.to_string(),
            redirect: None,
            status,
        }
    }
}

impl IntoResponse for ErrorTemplate {
    fn into_response(self) -> axum::response::Response {
        if let Some(url) = self.redirect.as_ref() {
            Redirect::to(url).into_response()
        } else {
            let status = self.status;
            let mut response = (status, ()).into_response();
            response.extensions_mut().insert(self);
            response
        }
    }
}

pub fn env_or(key: &str, fallback: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| fallback.to_string())
}

pub fn err(status: StatusCode, friendly: &str) -> ErrorTemplate {
    ErrorTemplate {
        friendly: friendly.to_string(),
        redirect: None,
        status,
    }
}

/// Chooses an error representation only after the handler has returned its response.
pub async fn error_response_middleware(
    request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let presentation = ErrorPresentation::from_headers(request.headers());
    let mut response = next.run(request).await;
    let Some(error) = response.extensions_mut().remove::<ErrorTemplate>() else {
        return response;
    };

    let mut response = error.present(presentation);
    response.headers_mut().insert(
        header::VARY,
        axum::http::HeaderValue::from_static("accept, x-nonce"),
    );
    response
}

pub fn extract_basic_auth(headers: &HeaderMap) -> Option<(String, String)> {
    let basic_auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))?;
    let basic_auth = B64.decode(basic_auth).ok()?;
    let basic_auth = String::from_utf8_lossy(&basic_auth);
    basic_auth
        .split_once(":")
        .map(|(u, p)| (u.to_string(), p.to_string()))
}

pub(crate) async fn get_or_create_csrf_token(
    session: &Session,
    key: &str,
    error_message: &str,
) -> Result<String, ErrorTemplate> {
    match session.get::<String>(key).await {
        Ok(Some(token)) => Ok(token),
        _ => {
            let token = format!("{:032x}", rand::random::<u128>());
            session
                .insert(key, &token)
                .await
                .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, error_message))?;
            Ok(token)
        }
    }
}

/// Serializes JSON for embedding in a script without allowing HTML markup or closing tags.
pub(crate) fn script_json(value: &serde_json::Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

pub async fn get_username_from_session(
    session: &Session,
    username: &str,
    uri: &OriginalUri,
) -> Result<String, ErrorTemplate> {
    let Ok(Some(session_username)) = session.get::<String>("username").await else {
        let path = urlencoding::encode(uri.path());
        return Err(ErrorTemplate {
            friendly: "Session expired; please sign in".to_string(),
            redirect: Some(format!(
                "/{}/auth/login?redirect_to={path}",
                urlencoding::encode(username)
            )),
            status: StatusCode::UNAUTHORIZED,
        });
    };
    if username != session_username {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid user path"));
    }
    Ok(session_username)
}

/// Only allow redirecting to same-origin relative paths.
pub fn is_safe_redirect(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && !path.contains('\n')
        && !path.contains('\r')
}

/// Whether a username is safe to use as a URL segment and path component. Names starting
/// with '.' are rejected, which also excludes "." and "..".
pub fn is_valid_username(username: &str) -> bool {
    !username.is_empty()
        && !username.starts_with('.')
        && username.len() <= 64
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// Refuses requests that change something when a browser sends them for a page of another origin.
/// Session cookies are also sent for pages on sibling domains, and on other ports of this host,
/// since those are the same site. Requests from other programs have neither header.
pub async fn same_origin_middleware(
    request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    if request.method().is_safe() || is_same_origin(&request) {
        return next.run(request).await;
    }
    tracing::warn!(method = %request.method(), path = request.uri().path(), "Refused a request from another origin");
    err(
        StatusCode::FORBIDDEN,
        "Requests from other websites are not allowed",
    )
    .into_response()
}

/// Adds security headers to every response, except those the handler has set itself.
pub async fn security_headers_middleware(
    request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    for (name, value) in [
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // The office preview is shown in a frame by GiraffePath itself.
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
    ] {
        response
            .headers_mut()
            .entry(name)
            .or_insert(axum::http::HeaderValue::from_static(value));
    }
    response
}

pub fn valid_path(path: &std::path::Path) -> Result<(), ErrorTemplate> {
    if !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        Ok(())
    } else {
        Err(err(StatusCode::BAD_REQUEST, "Invalid path"))
    }
}

pub(crate) async fn verify_csrf(
    session: &Session,
    key: &str,
    submitted_token: &str,
    error_message: &str,
) -> Result<(), ErrorTemplate> {
    let expected = session.get::<String>(key).await.ok().flatten();
    if submitted_token.is_empty() || expected.as_deref() != Some(submitted_token) {
        return Err(err(StatusCode::FORBIDDEN, error_message));
    }
    Ok(())
}

fn is_same_origin<B>(request: &axum::http::Request<B>) -> bool {
    let headers = request.headers();
    // Set by the browser, and out of reach of scripts. "none" is for requests made by the user.
    if let Some(site) = headers.get("sec-fetch-site") {
        return site == "same-origin" || site == "none";
    }
    // For older browsers, and for plain HTTP, where browsers leave out the header above. The
    // scheme is not compared, since it is not known behind a reverse proxy.
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = match headers.get(header::HOST) {
        Some(host) => host.to_str().ok(),
        None => request.uri().authority().map(|host| host.as_str()),
    };
    let origin = origin.to_str().ok().and_then(|origin| {
        origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))
    });
    matches!((origin, host), (Some(origin), Some(host)) if origin.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn csrf_tokens_are_created_and_reused_per_session_key() {
        let first_session = session();
        let token = get_or_create_csrf_token(&first_session, "upload_csrf", "test error")
            .await
            .unwrap();
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            get_or_create_csrf_token(&first_session, "upload_csrf", "test error")
                .await
                .unwrap(),
            token
        );
        assert_ne!(
            get_or_create_csrf_token(&first_session, "other_csrf", "test error")
                .await
                .unwrap(),
            token
        );
        assert_ne!(
            get_or_create_csrf_token(&session(), "upload_csrf", "test error")
                .await
                .unwrap(),
            token
        );
    }

    #[tokio::test]
    async fn errors_are_presented_according_to_request_headers() {
        use axum::{Router, body::Body, http::Request, routing::get};
        use tower::ServiceExt;

        async fn fail() -> HttpResult {
            Err(err(StatusCode::FORBIDDEN, "No <access>"))
        }
        let send = |headers: &'static [(&'static str, &'static str)]| async move {
            let app = Router::new()
                .route("/", get(fail))
                .layer(axum::middleware::from_fn(error_response_middleware));
            let mut request = Request::builder().uri("/");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let response = app
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (
                status,
                content_type,
                String::from_utf8(body.to_vec()).unwrap(),
            )
        };

        let (status, _, body) = send(&[]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!body.contains("<access>"));

        for headers in [
            &[("x-nonce", "abc")][..],
            &[("x-nonce", "abc"), ("accept", "*/*")][..],
        ] {
            let (status, _, body) = send(headers).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(body.contains("notification:show"));
            assert!(!body.contains("<access>"));
        }

        let (status, _, body) = send(&[("x-nonce", "abc"), ("accept", "text/html")]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body.contains("<body"));
        assert!(!body.contains("notification:show"));
        assert!(!body.contains("<access>"));

        let (status, content_type, body) = send(&[("accept", "text/event-stream")]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type.unwrap(), "text/event-stream");
        assert!(body.starts_with("event: sse-notification\ndata: "));
        assert!(body.contains("No <access>"));
    }

    #[test]
    fn requests_must_come_from_the_same_origin() {
        let check = |headers: &[(&str, &str)]| {
            let mut request = axum::http::Request::builder().uri("/");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            is_same_origin(&request.body(()).unwrap())
        };
        let host = ("host", "files.example.com");
        for headers in [
            &[host][..],
            &[host, ("sec-fetch-site", "same-origin")],
            &[host, ("sec-fetch-site", "none")],
            &[host, ("origin", "https://files.example.com")],
            &[
                ("host", "LOCALHOST:3000"),
                ("origin", "http://localhost:3000"),
            ],
            // A reverse proxy may change the host, but not this header.
            &[
                ("host", "127.0.0.1:3000"),
                ("origin", "https://files.example.com"),
                ("sec-fetch-site", "same-origin"),
            ],
        ] {
            assert!(check(headers), "{headers:?}");
        }
        for headers in [
            &[host, ("sec-fetch-site", "cross-site")][..],
            &[host, ("sec-fetch-site", "same-site")],
            &[host, ("sec-fetch-site", "")],
            &[host, ("origin", "https://www.example.com")],
            &[host, ("origin", "https://files.example.com.evil.com")],
            &[host, ("origin", "https://files.example.com:8443")],
            &[host, ("origin", "null")],
            &[
                ("host", "localhost:3000"),
                ("origin", "http://localhost:4000"),
            ],
            &[("origin", "https://files.example.com")],
        ] {
            assert!(!check(headers), "{headers:?}");
        }
    }

    #[test]
    fn script_json_escapes_script_sensitive_characters_and_round_trips() {
        let value = serde_json::json!({
            "value": "</script><script>alert('&')</script>"
        });
        let encoded = script_json(&value);

        assert!(!encoded.contains('<'));
        assert!(!encoded.contains('>'));
        assert!(!encoded.contains('&'));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&encoded).unwrap(),
            value
        );
    }

    fn session() -> Session {
        Session::new(
            None,
            std::sync::Arc::new(tower_sessions::MemoryStore::default()),
            None,
        )
    }

    #[tokio::test]
    async fn username_from_session_requires_route_and_session_to_match() {
        let session = session();
        let uri = OriginalUri(axum::http::Uri::from_static("/alice/browse"));
        let missing = get_username_from_session(&session, "alice", &uri)
            .await
            .unwrap_err();
        assert_eq!(missing.status_code(), StatusCode::UNAUTHORIZED);
        assert!(missing.redirect.is_some());

        session.insert("username", "alice").await.unwrap();
        assert_eq!(
            get_username_from_session(&session, "alice", &uri)
                .await
                .unwrap(),
            "alice"
        );
        assert_eq!(
            get_username_from_session(&session, "bob", &uri)
                .await
                .unwrap_err()
                .status_code(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn valid_path_rejects_empty_absolute_and_parent_paths() {
        assert!(valid_path(std::path::Path::new("file.txt")).is_ok());
        assert!(valid_path(std::path::Path::new("directory/file.txt")).is_ok());
        assert!(valid_path(std::path::Path::new("")).is_err());
        assert!(valid_path(std::path::Path::new("/etc/passwd")).is_err());
        assert!(valid_path(std::path::Path::new("../secret")).is_err());
    }

    #[tokio::test]
    async fn verify_csrf_requires_a_nonempty_token_for_the_requested_session_key() {
        let session = session();
        session.insert("account_csrf", "expected").await.unwrap();
        session.insert("empty_csrf", "").await.unwrap();
        session.insert("invalid_csrf", 123).await.unwrap();

        for (key, token) in [
            ("account_csrf", "wrong"),
            ("empty_csrf", ""),
            ("upload_csrf", "expected"),
            ("invalid_csrf", "123"),
        ] {
            let error = verify_csrf(&session, key, token, "Invalid form token")
                .await
                .unwrap_err();
            assert_eq!(error.status_code(), StatusCode::FORBIDDEN);
        }

        assert!(
            verify_csrf(&session, "account_csrf", "expected", "Invalid form token")
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn security_headers_keep_what_the_handler_set() {
        use axum::{Router, body::Body, http::Request, routing::get};
        use tower::ServiceExt;

        let app = Router::new()
            .route("/", get(|| async { "" }))
            .route(
                "/own",
                get(|| async { ([(header::REFERRER_POLICY, "no-referrer")], "") }),
            )
            .layer(axum::middleware::from_fn(security_headers_middleware));
        for (uri, referrer_policy) in [
            ("/", "same-origin"),
            ("/own", "no-referrer"),
            ("/missing", "same-origin"),
        ] {
            let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let headers = response.headers();
            assert_eq!(headers[header::X_FRAME_OPTIONS], "SAMEORIGIN");
            assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            assert_eq!(headers[header::REFERRER_POLICY], referrer_policy, "{uri}");
        }
    }
}
