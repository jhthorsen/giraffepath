use crate::AppState;
use crate::helpers::*;
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode, header};
use futures_util::stream;
use std::io;
use std::path::PathBuf;

const MAX_CHUNK_SIZE: u64 = 2 * 1024 * 1024;

#[derive(Debug, serde::Deserialize)]
pub struct QueryParams {
    dl: Option<bool>,
}

pub async fn get(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    Query(query): Query<QueryParams>,
    headers: HeaderMap,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    valid_path(PathBuf::from(&rel_path).as_path())?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let target = ssh.download_target(&PathBuf::from(&rel_path)).await?;
    if target.is_dir {
        let (directory, chunks) = ssh
            .create_directory_zip_stream(&PathBuf::from(&rel_path))
            .await?;
        let body = Body::from_stream(stream::unfold(chunks, |mut chunks| async move {
            chunks.recv().await.map(|chunk| (map_chunk(chunk), chunks))
        }));
        let mut response = (StatusCode::OK, body).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/zip"),
        );
        let disposition = format!(
            "attachment; filename*=UTF-8''{}",
            urlencoding::encode(&format!("{}.zip", directory.name))
        );
        if let Ok(value) = disposition.parse() {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, value);
        }
        return Ok(response);
    }

    let range = parse_range_header(&headers);
    let (start, end) = match range {
        Some((start, end)) => (
            start,
            end.unwrap_or_else(|| start.saturating_add(MAX_CHUNK_SIZE)),
        ),
        None => (0, target.size),
    };
    if range.is_some() && (start >= target.size || end <= start) {
        let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(value) = format!("bytes */{}", target.size).parse() {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        return Ok(response);
    }
    let (file, chunks) = ssh
        .read_file_stream(&PathBuf::from(&rel_path), start, Some(end))
        .await?;
    if range.is_some() && start >= file.size {
        let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(value) = format!("bytes */{}", file.size).parse() {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        return Ok(response);
    }
    let end = end.min(file.size);

    let status = match range.is_some() {
        true => StatusCode::PARTIAL_CONTENT,
        false => StatusCode::OK,
    };

    let content_len = end.saturating_sub(start);
    let body = Body::from_stream(stream::unfold(chunks, |mut chunks| async move {
        chunks.recv().await.map(|chunk| (map_chunk(chunk), chunks))
    }));
    let mut response = (status, body).into_response();

    if let Ok(ct) = header::HeaderValue::from_str(file.guess_mime().as_ref()) {
        response.headers_mut().insert(header::CONTENT_TYPE, ct);
    }

    if query.dl.unwrap_or(false) {
        let cd = format!("attachment; filename=\"{}\"", file.name);
        if let Ok(val) = cd.parse() {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, val);
        }
    }

    #[rustfmt::skip]
    response.headers_mut().insert(header::ACCEPT_RANGES, header::HeaderValue::from_static("bytes"));

    if range.is_some() && content_len > 0 {
        let end_inclusive = start + content_len - 1;
        let cr = format!("bytes {}-{}/{}", start, end_inclusive, file.size);
        if let Ok(val) = cr.parse() {
            response.headers_mut().insert(header::CONTENT_RANGE, val);
        }
    }
    if let Ok(value) = content_len.to_string().parse() {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }

    Ok(response)
}

fn map_chunk(
    chunk: std::result::Result<Vec<u8>, crate::models::error::Error>,
) -> io::Result<Vec<u8>> {
    chunk.map_err(|error| {
        tracing::error!(%error, "Download stream failed");
        io::Error::other(error.to_string())
    })
}

fn parse_range_header(headers: &HeaderMap) -> Option<(u64, Option<u64>)> {
    let value = headers.get(header::RANGE)?.to_str().ok()?;
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let start = start.parse().unwrap_or(0);
    if end.is_empty() {
        Some((start, None))
    } else {
        Some((start, end.parse::<u64>().map(|v| v + 1).ok()))
    }
}
