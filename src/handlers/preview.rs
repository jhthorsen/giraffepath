//! Previews of images that are large, or that browsers cannot show, made by an imagor server.

use super::conditional::{insert_etag, not_modified};
use crate::app_state::Imagor;
use crate::helpers::*;
use crate::models::home::ChunkReceiver;
use crate::models::{FileEntry, ImageConversion};
use axum::http::{HeaderMap, HeaderValue, header};
use futures_util::stream;

const MAX_INPUT_SIZE: u64 = 256 * 1024 * 1024;
const MAX_OUTPUT_SIZE: usize = 64 * 1024 * 1024;

/// Fills a file in the grid on screens with many pixels.
pub(super) const THUMBNAIL_SIZE: u32 = 400;

/// The largest width and height of a preview, in pixels. There are only a few, so that the browser
/// can reuse them.
const SIZES: [u32; 4] = [THUMBNAIL_SIZE, 1600, 2560, 4096];

#[derive(Deserialize)]
pub struct PreviewQuery {
    size: u32,
}

pub async fn get(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    Query(PreviewQuery { size }): Query<PreviewQuery>,
    headers: HeaderMap,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let path = std::path::Path::new(&rel_path);
    valid_path(path)?;
    if !SIZES.contains(&size) {
        return Err(err(StatusCode::BAD_REQUEST, "Unknown preview size"));
    }

    let home = app.homes.open(&username, "web")?;
    let file = with_preview_etag(home.stat_file(path).await?);
    let (Some(imagor), Some(conversion)) = (&app.imagor, file.image_conversion()) else {
        return Err(err(StatusCode::NOT_FOUND, "This file has no preview"));
    };
    if let Some(mut response) = not_modified(&headers, &file) {
        set_cache_control(response.headers_mut());
        return Ok(response);
    }

    let is_thumbnail = size == THUMBNAIL_SIZE;
    if is_thumbnail && let Some(webp) = home.read_thumbnail(&file).await {
        return Ok(webp_response(webp, &file));
    }

    let permit = imagor.limiter.acquire().await.map_err(|_| {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "Image previews are unavailable",
        )
    })?;
    // This describes the version of the file that is converted, which may be newer.
    let (file, chunks) = home.read_file_stream(path, 0, None).await?;
    if file.size > MAX_INPUT_SIZE {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Image previews are limited to files up to 256 MiB",
        ));
    }
    let content_type = match conversion {
        // imagor recognizes the format by the content, but only accepts image types.
        ImageConversion::Heic => "image/heic".to_string(),
        ImageConversion::Raw => "image/x-raw".to_string(),
        ImageConversion::Scale | ImageConversion::Tiff => file.guess_mime().to_string(),
    };
    let url = imagor.convert_url(size);
    let webp = convert(imagor, url, &content_type, file.size, chunks).await?;
    drop(permit);

    let file = with_preview_etag(file);
    if is_thumbnail {
        home.store_thumbnail(&file, webp.clone()).await;
    }
    Ok(webp_response(webp, &file))
}

fn bad_gateway() -> ErrorTemplate {
    err(StatusCode::BAD_GATEWAY, "The image could not be converted")
}

/// Sends an image of `size` bytes to imagor, and returns it as WebP.
async fn convert(
    imagor: &Imagor,
    url: reqwest::Url,
    content_type: &str,
    size: u64,
    chunks: ChunkReceiver,
) -> Result<Vec<u8>, ErrorTemplate> {
    let body = reqwest::Body::wrap_stream(stream::unfold(chunks, |mut chunks| async move {
        let chunk = chunks.recv().await?;
        let chunk = chunk.map_err(|error| std::io::Error::other(error.to_string()));
        Some((chunk, chunks))
    }));
    let mut response = imagor
        .client
        .post(url)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, size)
        .body(body)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!(
                timeout = error.is_timeout(),
                connect = error.is_connect(),
                "Cannot send an image to imagor"
            );
            bad_gateway()
        })?;

    let status = response.status();
    if matches!(status.as_u16(), 400 | 406 | 413 | 415 | 422) {
        tracing::info!(status = status.as_u16(), "imagor refused an image");
        return Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The image could not be converted",
        ));
    }
    let is_webp = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"image/webp"));
    if status != StatusCode::OK || !is_webp {
        tracing::warn!(
            status = status.as_u16(),
            is_webp,
            "Unexpected response from imagor"
        );
        return Err(bad_gateway());
    }

    let mut webp = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| {
        tracing::warn!("The response from imagor was interrupted");
        bad_gateway()
    })? {
        if webp.len() + chunk.len() > MAX_OUTPUT_SIZE {
            tracing::warn!("The response from imagor is too large");
            return Err(bad_gateway());
        }
        webp.extend_from_slice(&chunk);
    }
    Ok(webp)
}

/// Lets the browser keep a preview, but not use it without asking whether the file has changed.
fn set_cache_control(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
}

/// Gives the preview another ETag than the file itself. Change the suffix when previews are
/// made in another way, so that browsers fetch them again, and stored thumbnails are not used.
fn with_preview_etag(mut file: FileEntry) -> FileEntry {
    file.etag = file
        .etag
        .and_then(|etag| Some(format!("{}-preview2\"", etag.strip_suffix('"')?)));
    file
}

/// Responds with a preview of `file`, which has the ETag of the preview.
fn webp_response(webp: Vec<u8>, file: &FileEntry) -> Response {
    let mut response = webp.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/webp"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    set_cache_control(headers);
    insert_etag(headers, file);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::TestApp;
    use axum::body::Bytes;
    use std::num::NonZeroU16;
    use std::sync::{Arc, Mutex};

    type Received = Arc<Mutex<Vec<(String, HeaderMap, Bytes)>>>;

    /// Starts a server that gives every request the same response, and uses it as imagor.
    async fn app_with_imagor(
        status: u16,
        content_type: &'static str,
        body: Vec<u8>,
    ) -> (TestApp, Received) {
        let received = Received::default();
        let requests = received.clone();
        let router = axum::Router::new()
            .fallback(
                move |uri: axum::http::Uri, headers: HeaderMap, content: Bytes| async move {
                    let request = (uri.path().to_string(), headers, content);
                    requests.lock().unwrap().push(request);
                    let status = StatusCode::from_u16(status).unwrap();
                    (status, [(header::CONTENT_TYPE, content_type)], body)
                },
            )
            .layer(axum::extract::DefaultBodyLimit::disable());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });
        let mut server = TestApp::new();
        server.app.imagor =
            Some(Imagor::new(&format!("http://{address}/"), NonZeroU16::MIN).unwrap());
        (server, received)
    }

    async fn preview(server: &TestApp, rel_path: &str, etag: Option<&HeaderValue>) -> HttpResult {
        preview_of_size(server, rel_path, etag, 2560).await
    }

    async fn preview_of_size(
        server: &TestApp,
        rel_path: &str,
        etag: Option<&HeaderValue>,
        size: u32,
    ) -> HttpResult {
        let mut headers = HeaderMap::new();
        if let Some(etag) = etag {
            headers.insert(header::IF_NONE_MATCH, etag.clone());
        }
        get(
            State(server.app.clone()),
            Path(("alice".into(), rel_path.into())),
            Query(PreviewQuery { size }),
            headers,
            server.session().await,
            OriginalUri(axum::http::Uri::from_static("/alice/preview/image")),
        )
        .await
    }

    #[tokio::test]
    async fn converts_the_whole_file_once_per_version() {
        let (server, received) = app_with_imagor(200, "image/webp", b"webp".to_vec()).await;
        let content: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        std::fs::write(server.path("secret name.HEIC"), &content).unwrap();

        let response = preview(&server, "secret name.HEIC", None).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/webp");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        let etag = response.headers()[header::ETAG].clone();
        let home = server.app.homes.open("alice", "web").unwrap();
        let file = home.stat_file("secret name.HEIC".as_ref()).await.unwrap();
        assert_ne!(etag.to_str().unwrap(), file.etag.unwrap());
        let body = axum::body::to_bytes(response.into_body(), 100).await;
        assert_eq!(body.unwrap(), "webp");

        let response = preview(&server, "secret name.HEIC", Some(&etag)).await;
        assert_eq!(response.unwrap().status(), 304);
        {
            let received = received.lock().unwrap();
            assert_eq!(received.len(), 1);
            let (path, headers, body) = &received[0];
            assert!(
                path.starts_with("/unsafe/") && path.ends_with('/'),
                "{path}"
            );
            assert!(!format!("{path} {headers:?}").contains("secret"));
            assert_eq!(headers[header::CONTENT_LENGTH], "300000");
            assert!(
                headers[header::CONTENT_TYPE]
                    .as_bytes()
                    .starts_with(b"image/")
            );
            assert_eq!(body, &content);
        }

        std::fs::write(server.path("secret name.HEIC"), "changed").unwrap();
        let response = preview(&server, "secret name.HEIC", Some(&etag)).await;
        assert_eq!(response.unwrap().status(), 200);
    }

    #[tokio::test]
    async fn denied_files_are_not_sent() {
        let (server, received) = app_with_imagor(200, "image/webp", b"webp".to_vec()).await;
        let acl = server
            .path(crate::models::home::USER_DATA_DIR)
            .join("acl/base.acl");
        std::fs::write(&acl, "rw /**\n- /private\n- /private/**\n").unwrap();
        std::fs::create_dir(server.path("private")).unwrap();
        for name in ["private/a.heic", ".hidden.heic"] {
            std::fs::write(server.path(name), "content").unwrap();
        }
        std::os::unix::fs::symlink(server.path("private/a.heic"), server.path("link.heic"))
            .unwrap();
        for name in ["private/a.heic", ".hidden.heic", "link.heic", "../a.heic"] {
            assert!(preview(&server, name, None).await.is_err(), "{name}");
        }
        assert!(received.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_conversions_are_reported() {
        let too_large = vec![0; MAX_OUTPUT_SIZE + 1];
        for (status, content_type, body, expected) in [
            (406, "application/json", b"{}".to_vec(), 422),
            (422, "application/json", b"{}".to_vec(), 422),
            (429, "application/json", b"{}".to_vec(), 502),
            (500, "image/webp", b"webp".to_vec(), 502),
            (200, "text/html", b"<script>".to_vec(), 502),
            (200, "image/webp", too_large, 502),
        ] {
            let (server, _) = app_with_imagor(status, content_type, body).await;
            std::fs::write(server.path("a.dng"), "raw").unwrap();
            let error = preview(&server, "a.dng", None).await.unwrap_err();
            assert_eq!(error.status_code(), expected, "{status} {content_type}");
        }

        let mut server = TestApp::new();
        std::fs::write(server.path("a.dng"), "raw").unwrap();
        // Nothing listens on this port.
        server.app.imagor = Some(Imagor::new("http://127.0.0.1:1", NonZeroU16::MIN).unwrap());
        let error = preview(&server, "a.dng", None).await.unwrap_err();
        assert_eq!(error.status_code(), 502);
    }

    #[tokio::test]
    async fn images_wait_for_their_turn() {
        let (server, received) = app_with_imagor(200, "image/webp", b"webp".to_vec()).await;
        std::fs::write(server.path("a.heic"), "heic").unwrap();
        let limiter = server.app.imagor.as_ref().unwrap().limiter.clone();
        let permit = limiter.acquire().await.unwrap();
        let wait = std::time::Duration::from_millis(100);
        let waiting = tokio::time::timeout(wait, preview(&server, "a.heic", None)).await;
        assert!(waiting.is_err());
        assert!(received.lock().unwrap().is_empty());

        drop(permit);
        let response = preview(&server, "a.heic", None).await.unwrap();
        assert_eq!(response.status(), 200);
    }

    #[tokio::test]
    async fn only_images_that_need_it_have_previews() {
        let (server, received) = app_with_imagor(200, "image/webp", b"webp".to_vec()).await;
        for name in ["notes.txt", "logo.svg"] {
            std::fs::write(server.path(name), "text").unwrap();
            let error = preview(&server, name, None).await.unwrap_err();
            assert_eq!(error.status_code(), 404, "{name}");
        }
        assert!(received.lock().unwrap().is_empty());

        let server = TestApp::new();
        std::fs::write(server.path("a.heic"), "heic").unwrap();
        let error = preview(&server, "a.heic", None).await.unwrap_err();
        assert_eq!(error.status_code(), 404);
    }

    #[tokio::test]
    async fn only_thumbnails_are_stored() {
        let (server, received) = app_with_imagor(200, "image/webp", b"webp".to_vec()).await;
        let requests = || std::mem::take(&mut *received.lock().unwrap()).len();
        std::fs::write(server.path("a.png"), "png").unwrap();
        for (size, expected) in [(1600, 2), (THUMBNAIL_SIZE, 1)] {
            for _ in 0..2 {
                let response = preview_of_size(&server, "a.png", None, size).await.unwrap();
                assert_eq!(response.headers()[header::CONTENT_TYPE], "image/webp");
                assert!(response.headers().contains_key(header::ETAG));
                let body = axum::body::to_bytes(response.into_body(), 100).await;
                assert_eq!(body.unwrap(), "webp");
            }
            assert_eq!(requests(), expected, "{size}");
        }

        std::fs::write(server.path("a.png"), "changed").unwrap();
        let response = preview_of_size(&server, "a.png", None, THUMBNAIL_SIZE).await;
        assert_eq!(response.unwrap().status(), 200);
        assert_eq!(requests(), 1);

        let acl = server
            .path(crate::models::home::USER_DATA_DIR)
            .join("acl/base.acl");
        std::fs::write(&acl, "- /**\n").unwrap();
        let response = preview_of_size(&server, "a.png", None, THUMBNAIL_SIZE).await;
        assert!(response.is_err());
    }

    #[tokio::test]
    async fn previews_have_one_of_the_known_sizes() {
        let (server, received) = app_with_imagor(200, "image/webp", b"webp".to_vec()).await;
        std::fs::write(server.path("a.png"), "png").unwrap();
        for size in SIZES {
            let response = preview_of_size(&server, "a.png", None, size).await;
            assert_eq!(response.unwrap().status(), 200);
            let (path, headers, _) = received.lock().unwrap().pop().unwrap();
            assert!(path.contains(&format!("/{size}x{size}/")), "{path}");
            assert_eq!(headers[header::CONTENT_TYPE], "image/png");
        }
        for size in [0, 1601, u32::MAX] {
            let error = preview_of_size(&server, "a.png", None, size).await;
            assert_eq!(error.unwrap_err().status_code(), 400, "{size}");
        }
        assert!(received.lock().unwrap().is_empty());
    }
}
