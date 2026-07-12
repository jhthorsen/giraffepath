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

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorTemplate {
    friendly: String,
    redirect: Option<String>,
    status: StatusCode,
}

pub fn err(status: StatusCode, friendly: &str) -> ErrorTemplate {
    ErrorTemplate {
        friendly: friendly.to_string(),
        redirect: None,
        status,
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
            models::error::Error::Auth(_) => StatusCode::FORBIDDEN,
            models::error::Error::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
            models::error::Error::Ssh(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };

        if status == StatusCode::INTERNAL_SERVER_ERROR {}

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
            match self.render().map(axum::response::Html) {
                Ok(html) => (self.status, html).into_response(),
                Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
            }
        }
    }
}

pub fn env_or(key: &str, fallback: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| fallback.to_string())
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

pub fn login(uri: &OriginalUri) -> HttpResult {
    let path = urlencoding::encode(uri.path());
    Ok(Redirect::to(&format!("/auth/login?redirect_to={path}")).into_response())
}
