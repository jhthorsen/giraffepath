use super::conditional::{insert_etag, not_modified};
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

    let home = app.homes.open(&username, "web")?;
    let target = home.download_target(&PathBuf::from(&rel_path)).await?;
    if target.is_dir {
        let (directory, chunks) = home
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

    if let Some(mut response) = not_modified(&headers, &target) {
        set_cache_control(response.headers_mut());
        return Ok(response);
    }

    let mut range = parse_range_header(&headers).filter(|_| range_applies(&headers, &target));
    let (mut start, mut end) = match range {
        Some((start, end)) => (
            start,
            Some(end.unwrap_or_else(|| start.saturating_add(MAX_CHUNK_SIZE))),
        ),
        None => (0, None),
    };
    if range.is_some() && (start >= target.size || end <= Some(start)) {
        let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(value) = format!("bytes */{}", target.size).parse() {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        return Ok(response);
    }
    let path = PathBuf::from(&rel_path);
    let (mut file, mut chunks) = home.read_file_stream(&path, start, end).await?;
    if range.is_some() && file.etag != target.etag {
        // The file changed just now, so the range may not be of this version. Send all of it.
        (range, start, end) = (None, 0, None);
        (file, chunks) = home.read_file_stream(&path, start, end).await?;
    }
    let end = end.unwrap_or(file.size).min(file.size);

    let status = match range.is_some() {
        true => StatusCode::PARTIAL_CONTENT,
        false => StatusCode::OK,
    };

    let content_len = end.saturating_sub(start);
    let body = Body::from_stream(stream::unfold(chunks, |mut chunks| async move {
        chunks.recv().await.map(|chunk| (map_chunk(chunk), chunks))
    }));
    let mut response = (status, body).into_response();

    set_content_headers(response.headers_mut(), &file.guess_mime());
    set_cache_control(response.headers_mut());
    insert_etag(response.headers_mut(), &file);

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

/// Whether a requested range is of this version of the file, going by `If-Range`.
fn range_applies(headers: &HeaderMap, file: &crate::models::FileEntry) -> bool {
    headers.get(header::IF_RANGE).is_none_or(|value| {
        file.etag
            .as_ref()
            .is_some_and(|etag| value.as_bytes() == etag.as_bytes())
    })
}

/// Lets the browser keep a file, but not use it without asking whether it has changed.
fn set_cache_control(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-cache"),
    );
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

/// Sets the content type of a file, so that scripts in it can never run with the user's session.
///
/// HTML is served as plain text, since batsignal patches HTML responses into the page whatever
/// their other headers are. Other XML, such as SVG, can still be shown, but is sandboxed.
fn set_content_headers(headers: &mut HeaderMap, mime: &mime_guess::Mime) {
    use mime_guess::mime;
    let is_html = (mime.type_() == mime::TEXT && mime.subtype() == mime::HTML)
        || (mime.type_() == mime::APPLICATION && mime.subtype() == "xhtml");
    let content_type = if is_html {
        mime::TEXT_PLAIN.as_ref()
    } else {
        mime.as_ref()
    };
    if let Ok(value) = header::HeaderValue::from_str(content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    if !is_html && (mime.subtype() == mime::XML || mime.suffix() == Some(mime::XML)) {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            header::HeaderValue::from_static("sandbox"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::TestApp;

    async fn download(server: &TestApp, headers: &[(&'static str, &str)]) -> Response {
        let mut all = HeaderMap::new();
        for (name, value) in headers {
            all.insert(*name, value.parse().unwrap());
        }
        get(
            State(server.app.clone()),
            Path(("alice".into(), "a.txt".into())),
            Query(QueryParams { dl: None }),
            all,
            server.session().await,
            OriginalUri(axum::http::Uri::from_static("/alice/raw/a.txt")),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn downloads_are_revalidated() {
        let server = TestApp::new();
        std::fs::write(server.path("a.txt"), "content").unwrap();
        let response = download(&server, &[]).await;
        assert_eq!(response.status(), 200);
        let cache = &response.headers()[header::CACHE_CONTROL];
        assert_eq!(cache, "private, no-cache");
        let etag = response.headers()[header::ETAG].to_str().unwrap();

        let response = download(&server, &[("if-none-match", etag)]).await;
        assert_eq!(response.status(), 304);
        assert_eq!(response.headers()[header::ETAG], etag);

        let range = ("range", "bytes=2-3");
        let response = download(&server, &[range, ("if-range", etag)]).await;
        assert_eq!(response.status(), 206);
        // A resumed download of a changed file starts over.
        let response = download(&server, &[range, ("if-range", "\"old\"")]).await;
        assert_eq!(response.status(), 200);
        let body = axum::body::to_bytes(response.into_body(), 100).await;
        assert_eq!(body.unwrap(), "content");
    }

    /// Replaces the file constantly, so that it often changes while a download starts.
    #[tokio::test]
    async fn downloads_never_mix_versions() {
        let server = TestApp::new();
        let (path, next) = (server.path("a.txt"), server.path("next"));
        let versions = ["a".repeat(10), "b".repeat(1000)];
        std::fs::write(&path, &versions[0]).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = std::thread::spawn({
            let (stop, versions) = (stop.clone(), versions.clone());
            move || {
                for content in versions.iter().cycle() {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    std::fs::write(&next, content).unwrap();
                    std::fs::rename(&next, &path).unwrap();
                }
            }
        });
        let mut mixed = 0;
        for _ in 0..500 {
            let response = download(&server, &[]).await;
            let body = axum::body::to_bytes(response.into_body(), 10_000).await;
            if !body.is_ok_and(|body| versions.iter().any(|version| body == version.as_bytes())) {
                mixed += 1;
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        writer.join().unwrap();
        assert_eq!(mixed, 0);
    }

    fn headers_for(name: &str) -> HeaderMap {
        let file = crate::models::FileEntry {
            name: name.into(),
            ..Default::default()
        };
        let mut headers = HeaderMap::new();
        set_content_headers(&mut headers, &file.guess_mime());
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{name}");
        headers
    }

    #[test]
    fn html_is_served_as_plain_text() {
        for name in ["a.html", "a.HTM", "a.shtml", "a.xhtml", "a.xht"] {
            assert_eq!(
                headers_for(name)[header::CONTENT_TYPE],
                "text/plain",
                "{name}"
            );
        }
    }

    #[test]
    fn other_files_keep_their_type_without_a_sandbox() {
        for (name, content_type) in [
            ("a.png", "image/png"),
            ("a.pdf", "application/pdf"),
            ("a.mp4", "video/mp4"),
            ("a.txt", "text/plain"),
        ] {
            let headers = headers_for(name);
            assert_eq!(headers[header::CONTENT_TYPE], content_type, "{name}");
            assert!(
                !headers.contains_key(header::CONTENT_SECURITY_POLICY),
                "{name}"
            );
        }
    }

    #[test]
    fn ranges_only_apply_to_the_version_they_were_requested_for() {
        let file = crate::models::FileEntry {
            etag: Some("\"a\"".into()),
            ..Default::default()
        };
        let mut headers = HeaderMap::new();
        assert!(range_applies(&headers, &file));
        headers.insert(header::IF_RANGE, "\"a\"".parse().unwrap());
        assert!(range_applies(&headers, &file));
        for value in ["\"b\"", "W/\"a\"", "Mon, 28 Dec 2026 00:00:00 GMT"] {
            headers.insert(header::IF_RANGE, value.parse().unwrap());
            assert!(!range_applies(&headers, &file), "{value}");
        }
    }

    #[test]
    fn xml_keeps_its_type_in_a_sandbox() {
        for (name, content_type) in [
            ("a.svg", "image/svg+xml"),
            ("a.xml", "text/xml"),
            ("a.wsdl", "text/xml"),
            ("a.rdf", "application/rdf+xml"),
        ] {
            let headers = headers_for(name);
            assert_eq!(headers[header::CONTENT_TYPE], content_type, "{name}");
            assert_eq!(
                headers[header::CONTENT_SECURITY_POLICY],
                "sandbox",
                "{name}"
            );
        }
    }
}
