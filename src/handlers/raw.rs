use crate::AppState;
use crate::helpers::*;
use axum::http::{HeaderMap, StatusCode, header};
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
        let (directory, archive) = ssh.create_directory_zip(&PathBuf::from(&rel_path)).await?;
        let mut response = (StatusCode::OK, archive).into_response();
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
        Some((start, end)) => (start, Some(end.unwrap_or(start + MAX_CHUNK_SIZE))),
        None => (0, None),
    };
    let (file, content) = ssh
        .read_chunk(&PathBuf::from(&rel_path), start, end)
        .await?;

    let status = match range.is_some() {
        true => StatusCode::PARTIAL_CONTENT,
        false => StatusCode::OK,
    };

    let content_len = content.len() as u64;
    let mut response = (status, content).into_response();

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

    Ok(response)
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
