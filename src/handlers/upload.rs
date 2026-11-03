use crate::helpers::*;
use crate::models::error::Error as ModelError;
use crate::models::ssh::{SshCommander, UploadChunk, UploadOutcome, UploadPolicy};
use axum::body::Body;
use axum::http::header;
use futures_util::StreamExt;
use serde::Deserialize;
use std::path::{Path as FsPath, PathBuf};
use tokio::sync::mpsc;

const MAX_FILENAME_BYTES: usize = 255;
const DEFAULT_MAX_UPLOAD_BYTES: u64 = 1_000_000_000;
const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;
const UPLOAD_CHANNEL_CAPACITY: usize = 4;

#[derive(Deserialize)]
pub struct UploadQuery {
    name: String,
    #[serde(default)]
    conflict: UploadPolicy,
}

struct UploadRequest {
    username: String,
    directory: String,
    session: Session,
    url: OriginalUri,
    csrf: String,
    query: UploadQuery,
}

#[derive(Debug)]
pub(super) enum UploadError {
    TooLarge,
    Body,
    Ssh(ModelError),
}

pub async fn check(
    State(app): State<AppState>,
    Path((username, directory)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    headers: axum::http::HeaderMap,
    Query(query): Query<UploadQuery>,
) -> HttpResult {
    check_request(
        app,
        make_request(username, directory, session, url, headers, query),
    )
    .await
}

pub async fn check_from_root(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    headers: axum::http::HeaderMap,
    Query(query): Query<UploadQuery>,
) -> HttpResult {
    check_request(
        app,
        make_request(username, String::new(), session, url, headers, query),
    )
    .await
}

pub(super) fn max_upload_size() -> u64 {
    static MAX_UPLOAD_SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MAX_UPLOAD_SIZE.get_or_init(|| match std::env::var("GIRAFFEPATH_MAX_UPLOAD_BYTES") {
        Ok(value) => match value.parse::<u64>() {
            Ok(size) => size,
            Err(error) => {
                tracing::warn!(%error, "Invalid GIRAFFEPATH_MAX_UPLOAD_BYTES; using default");
                DEFAULT_MAX_UPLOAD_BYTES
            }
        },
        Err(_) => DEFAULT_MAX_UPLOAD_BYTES,
    })
}

pub(super) async fn stream_upload(
    ssh: &SshCommander,
    target: &FsPath,
    body: Body,
    policy: UploadPolicy,
) -> Result<UploadOutcome, UploadError> {
    let (sender, receiver) = mpsc::channel(UPLOAD_CHANNEL_CAPACITY);
    let mut upload = Box::pin(ssh.write_file_stream(target, receiver, policy));
    let mut body = body.into_data_stream();
    let mut total_bytes = 0u64;

    loop {
        tokio::select! {
            outcome = &mut upload => return outcome.map_err(UploadError::Ssh),
            chunk = body.next() => match chunk {
                Some(Ok(chunk)) => {
                    total_bytes = total_bytes.saturating_add(chunk.len() as u64);
                    if total_bytes > max_upload_size() {
                        let _ = sender.send(UploadChunk::Abort).await;
                        let _ = upload.await;
                        return Err(UploadError::TooLarge);
                    }
                    for part in chunk.chunks(UPLOAD_CHUNK_BYTES) {
                        if sender.send(UploadChunk::Data(part.to_vec())).await.is_err() {
                            return upload.await.map_err(UploadError::Ssh);
                        }
                    }
                }
                Some(Err(_)) => {
                    let _ = sender.send(UploadChunk::Abort).await;
                    let _ = upload.await;
                    return Err(UploadError::Body);
                }
                None => {
                    if sender.send(UploadChunk::Complete).await.is_err() {
                        return upload.await.map_err(UploadError::Ssh);
                    }
                    return upload.await.map_err(UploadError::Ssh);
                }
            }
        }
    }
}

pub async fn upload(
    State(app): State<AppState>,
    Path((username, directory)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    headers: axum::http::HeaderMap,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> HttpResult {
    upload_request(
        app,
        make_request(username, directory, session, url, headers, query),
        body,
    )
    .await
}

pub async fn upload_from_root(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    headers: axum::http::HeaderMap,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> HttpResult {
    upload_request(
        app,
        make_request(username, String::new(), session, url, headers, query),
        body,
    )
    .await
}

async fn check_request(app: AppState, request: UploadRequest) -> HttpResult {
    let (ssh, target) = prepare_request(app, request).await?;
    let conflict = ssh.check_upload_conflict(&target).await?;
    let status = if conflict {
        StatusCode::CONFLICT
    } else {
        StatusCode::NO_CONTENT
    };
    Ok(status.into_response())
}

fn make_request(
    username: String,
    directory: String,
    session: Session,
    url: OriginalUri,
    headers: axum::http::HeaderMap,
    query: UploadQuery,
) -> UploadRequest {
    let csrf = headers
        .get("x-upload-csrf")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    UploadRequest {
        username,
        directory,
        session,
        url,
        csrf,
        query,
    }
}

async fn prepare_request(
    app: AppState,
    request: UploadRequest,
) -> Result<(SshCommander, PathBuf), ErrorTemplate> {
    let username =
        get_username_from_session(&request.session, &request.username, &request.url).await?;
    let csrf = request
        .session
        .get::<String>("upload_csrf")
        .await
        .ok()
        .flatten();
    if csrf.as_deref() != Some(request.csrf.as_str()) || request.csrf.is_empty() {
        return Err(err(StatusCode::FORBIDDEN, "Invalid upload session"));
    }

    let directory = PathBuf::from(&request.directory);
    if !request.directory.is_empty() {
        valid_path(&directory)?;
    }
    validate_filename(&request.query.name)?;
    let target = directory.join(request.query.name);
    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    Ok((ssh, target))
}

async fn upload_request(app: AppState, request: UploadRequest, body: Body) -> HttpResult {
    let policy = request.query.conflict;
    let (ssh, target) = prepare_request(app, request).await?;
    let outcome =
        stream_upload(&ssh, &target, body, policy)
            .await
            .map_err(|error| match error {
                UploadError::TooLarge => err(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Upload exceeds configured size limit",
                ),
                UploadError::Body => err(StatusCode::BAD_REQUEST, "Unable to read upload body"),
                UploadError::Ssh(error) => error.into(),
            })?;
    upload_response(outcome)
}

fn upload_response(outcome: UploadOutcome) -> HttpResult {
    let (status, message) = match outcome {
        UploadOutcome::Uploaded(_) => (StatusCode::CREATED, "uploaded"),
        UploadOutcome::Conflict => (StatusCode::CONFLICT, "conflict"),
        UploadOutcome::Skipped => (StatusCode::OK, "skipped"),
    };
    let mut response = axum::Json(serde_json::json!({"status": message})).into_response();
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

fn validate_filename(name: &str) -> Result<(), ErrorTemplate> {
    let path = FsPath::new(name);
    if name.is_empty()
        || name.len() > MAX_FILENAME_BYTES
        || name == "."
        || name == ".."
        || path.components().count() != 1
        || !matches!(
            path.components().next(),
            Some(std::path::Component::Normal(_))
        )
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid upload filename"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_filename;

    #[test]
    fn upload_filenames_must_be_single_safe_path_components() {
        for name in ["", ".", "..", "../secret", "folder/file", "folder\\file"] {
            assert!(validate_filename(name).is_err(), "accepted {name:?}");
        }
        assert!(validate_filename("report.pdf").is_ok());
        assert!(validate_filename("my report (final).pdf").is_ok());
    }
}
