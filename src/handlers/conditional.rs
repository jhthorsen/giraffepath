//! ETags in responses, and the request headers that refer to them.

use crate::models::precondition::matches_weakly;
use crate::models::{FileEntry, Preconditions};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

pub(super) fn insert_etag(headers: &mut HeaderMap, file: &FileEntry) {
    if let Some(etag) = &file.etag
        && let Ok(value) = HeaderValue::from_str(etag)
    {
        headers.insert(header::ETAG, value);
    }
}

/// The response to a read by a client that already has this version of the file.
pub(super) fn not_modified(request: &HeaderMap, file: &FileEntry) -> Option<Response> {
    let etag = file.etag.as_deref()?;
    let tags = joined(request, header::IF_NONE_MATCH)?;
    if !matches_weakly(&tags, etag) {
        return None;
    }
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    insert_etag(response.headers_mut(), file);
    Some(response)
}

/// The conditions for changing the requested file.
pub(super) fn preconditions(request: &HeaderMap) -> Preconditions {
    Preconditions::new(
        joined(request, header::IF_MATCH).as_deref(),
        joined(request, header::IF_NONE_MATCH).as_deref(),
    )
}

/// Joins repeated headers. A value that is not text becomes empty, which matches no ETag.
fn joined(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    let values: Vec<_> = headers
        .get_all(name)
        .iter()
        .map(|value| value.to_str().unwrap_or_default())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}
