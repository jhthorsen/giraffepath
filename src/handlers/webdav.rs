use super::conditional::{insert_etag, not_modified, preconditions};
use super::upload::{UploadError, stream_upload};
use crate::helpers::*;
use crate::models::home::{UploadOutcome, UploadPolicy, UserHome};
use crate::models::{Preconditions, error::Error};
use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, header};
use futures_util::stream;
use std::io;
use std::path::{Path as FsPath, PathBuf};

type DavResult = Result<Response, Response>;

#[derive(Template)]
#[template(path = "webdav/propfind.xml")]
pub struct PropFind {
    files: Vec<crate::models::FileEntry>,
    base_path: String,
}

macro_rules! err {
    ($friendly:expr) => {
        |err| {
            tracing::error!(friendly = $friendly.to_string(), error = err.to_string());
            (StatusCode::INTERNAL_SERVER_ERROR, $friendly.to_string()).into_response()
        }
    };
}

pub async fn serve(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> DavResult {
    authorize_and_serve(app, username, rel_path, method, headers, body).await
}

pub async fn serve_from_root(
    State(app): State<AppState>,
    Path(username): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> DavResult {
    authorize_and_serve(app, username, String::new(), method, headers, body).await
}

async fn authorize_and_serve(
    app: AppState,
    username: String,
    rel_path: String,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> DavResult {
    if !rel_path.is_empty() {
        valid_path(FsPath::new(&rel_path)).map_err(IntoResponse::into_response)?;
    } else if !matches!(method.as_str(), "OPTIONS" | "GET" | "HEAD" | "PROPFIND") {
        return Err((StatusCode::BAD_REQUEST, "Invalid path").into_response());
    }

    if method.as_str() == "OPTIONS" {
        let dav = (header::HeaderName::from_static("dav"), "1, 2");
        let allow = (
            header::ALLOW,
            "OPTIONS, GET, HEAD, PUT, DELETE, MKCOL, MOVE, COPY, PROPFIND",
        );
        return Ok((StatusCode::OK, [allow, dav], "").into_response());
    }

    let base_path = format!("/{}/webdav", urlencoding::encode(&username));
    let (basic_username, password) = extract_basic_auth(&headers).unwrap_or_default();
    let connection_id = app
        .credentials
        .authenticate(&username, &basic_username, password)
        .await
        .unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::InvalidInput {
                tracing::error!(%error, "Could not check WebDAV credentials");
            }
            None
        });
    let Some(connection_id) = connection_id else {
        return Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Basic realm=\"giraffepath\"")],
            "Invalid username or password",
        )
            .into_response());
    };

    let home = app
        .homes
        .open(&username, &connection_id)
        .map_err(err!("Can't open home directory"))?;

    match method.as_str() {
        "PROPFIND" => respond_to_propfind(&home, &headers, &rel_path, &base_path).await,
        "GET" => respond_to_get(&home, &headers, &rel_path).await,
        "HEAD" => respond_to_head(&home, &headers, &rel_path).await,
        "COPY" => respond_to_copy(&home, &headers, &rel_path, &base_path).await,
        "DELETE" => respond_to_delete(&home, &headers, &rel_path).await,
        "MKCOL" => respond_to_mkcol(&home, &rel_path).await,
        "MOVE" => respond_to_move(&home, &headers, &rel_path, &base_path).await,
        "PUT" => respond_to_put(&home, &headers, &rel_path, body).await,
        #[rustfmt::skip]
        method => Ok((StatusCode::METHOD_NOT_ALLOWED, format!("Method {} not allowed", method)).into_response()),
    }
}

fn destination(headers: &HeaderMap, base_path: &str) -> Option<String> {
    let dest = headers.get("Destination")?.to_str().ok()?;
    let uri = dest.parse::<axum::http::Uri>().ok()?;
    let prefix = format!("{base_path}/");
    let rel = uri.path().strip_prefix(&prefix)?;
    let dest = urlencoding::decode(rel).ok()?.into_owned();
    valid_path(FsPath::new(&dest)).ok()?;
    Some(dest)
}

/// The conditions for the destination of a request: `Overwrite: F` only allows a new file.
fn destination_preconditions(headers: &HeaderMap) -> Preconditions {
    match headers.get("Overwrite") {
        Some(value) if value.as_bytes().eq_ignore_ascii_case(b"F") => {
            Preconditions::must_not_exist()
        }
        _ => Preconditions::default(),
    }
}

fn error_response(friendly: &str, error: Error) -> Response {
    if let Error::Precondition(message) = error {
        return (StatusCode::PRECONDITION_FAILED, message).into_response();
    }
    tracing::error!(friendly, error = error.to_string());
    (StatusCode::INTERNAL_SERVER_ERROR, friendly.to_string()).into_response()
}

async fn respond_to_copy(
    home: &UserHome,
    headers: &HeaderMap,
    rel_path: &str,
    base_path: &str,
) -> DavResult {
    let dest =
        destination(headers, base_path).ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
    #[rustfmt::skip]
    let src = home.stat(&PathBuf::from(rel_path)).await
        .map_err(|_| StatusCode::NOT_FOUND.into_response())?;

    if src.is_dir {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "Directory copy is not supported",
        )
            .into_response());
    }

    let (file, content) = home
        .read_chunk(&PathBuf::from(rel_path), 0, None)
        .await
        .map_err(err!("Can't read source file"))?;
    // Checks the version that was just read, so a later change to the source does not matter.
    preconditions(headers)
        .check(Some(&file))
        .map_err(|error| error_response("Can't copy", error))?;

    let existed = home.stat(&PathBuf::from(&dest)).await.is_ok();
    let conditions = destination_preconditions(headers);
    home.write_file_if(&PathBuf::from(&dest), content, conditions)
        .await
        .map_err(|error| error_response("Can't write destination", error))?;
    Ok(written(existed))
}

async fn respond_to_delete(home: &UserHome, headers: &HeaderMap, rel_path: &str) -> DavResult {
    home.check_preconditions(&PathBuf::from(rel_path), &preconditions(headers))
        .await
        .map_err(|error| error_response("Can't delete", error))?;
    home.send_to_trash(&PathBuf::from(rel_path))
        .await
        .map_err(err!("Can't delete"))?;
    Ok((StatusCode::NO_CONTENT, "").into_response())
}

async fn respond_to_get(home: &UserHome, headers: &HeaderMap, rel_path: &str) -> DavResult {
    let Ok((file, chunks)) = home
        .read_file_stream(&PathBuf::from(rel_path), 0, None)
        .await
    else {
        return Ok((StatusCode::NOT_FOUND, "File not found").into_response());
    };
    if let Some(response) = not_modified(headers, &file) {
        return Ok(response);
    }

    let body = Body::from_stream(stream::unfold(chunks, |mut chunks| async move {
        chunks
            .recv()
            .await
            .map(|chunk| (map_download_chunk(chunk), chunks))
    }));
    let mut response = (StatusCode::OK, body).into_response();
    if let Ok(ct) = header::HeaderValue::from_str(file.guess_mime().as_ref()) {
        response.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cd) = header::HeaderValue::from_str(&format!("inline; filename=\"{}\"", file.name)) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(value) = file.size.to_string().parse() {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    insert_etag(response.headers_mut(), &file);
    Ok(response)
}

async fn respond_to_head(home: &UserHome, headers: &HeaderMap, rel_path: &str) -> DavResult {
    let Ok(file) = home.stat_file(&PathBuf::from(rel_path)).await else {
        return Ok((StatusCode::NOT_FOUND, "File not found").into_response());
    };
    if let Some(response) = not_modified(headers, &file) {
        return Ok(response);
    }

    let mut response = StatusCode::OK.into_response();
    if let Ok(ct) = header::HeaderValue::from_str(file.guess_mime().as_ref()) {
        response.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cd) = header::HeaderValue::from_str(&format!("inline; filename=\"{}\"", file.name)) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(value) = file.size.to_string().parse() {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    insert_etag(response.headers_mut(), &file);
    Ok(response)
}

fn map_download_chunk(
    chunk: std::result::Result<Vec<u8>, crate::models::error::Error>,
) -> io::Result<Vec<u8>> {
    chunk.map_err(|error| {
        tracing::error!(%error, "WebDAV download stream failed");
        io::Error::other(error.to_string())
    })
}

async fn respond_to_mkcol(home: &UserHome, rel_path: &str) -> DavResult {
    home.make_dir(&PathBuf::from(rel_path), 0o755)
        .await
        .map_err(err!("Can't create directory"))?;
    Ok((StatusCode::CREATED, "").into_response())
}

async fn respond_to_move(
    home: &UserHome,
    headers: &HeaderMap,
    rel_path: &str,
    base_path: &str,
) -> DavResult {
    let dest = destination(headers, base_path).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            "Missing or invalid Destination header",
        )
            .into_response()
    })?;

    let existed = home.stat(&PathBuf::from(&dest)).await.is_ok();
    for (path, conditions) in [
        (rel_path, preconditions(headers)),
        (&dest, destination_preconditions(headers)),
    ] {
        home.check_preconditions(&PathBuf::from(path), &conditions)
            .await
            .map_err(|error| error_response("Can't move", error))?;
    }

    // Prefix dest with '/' so move_to resolves it relative to home,
    // not relative to the source directory.
    home.move_to(&PathBuf::from(rel_path), &PathBuf::from(format!("/{dest}")))
        .await
        .map_err(err!("Can't move"))?;

    Ok(written(existed))
}

async fn respond_to_propfind(
    home: &UserHome,
    headers: &HeaderMap,
    rel_path: &str,
    base_path: &str,
) -> DavResult {
    let depth = headers
        .get("Depth")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(1)
        .min(1);

    let entry = home
        .stat(&PathBuf::from(rel_path))
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Not found").into_response())?;

    let mut resources = vec![entry.clone()];

    if depth >= 1 && entry.is_dir {
        let mut children = home
            .read_dir(&PathBuf::from(rel_path))
            .await
            .map_err(err!("Can't read directory"))?;
        children.sort_by(|a, b| {
            (b.is_dir, a.name.to_lowercase()).cmp(&(a.is_dir, b.name.to_lowercase()))
        });
        for child in children {
            resources.push(child);
        }
    }

    let xml = PropFind {
        files: resources,
        base_path: base_path.to_owned(),
    };
    let body = xml.render().map_err(err!("Can't render XML"))?;
    let ct = header::HeaderValue::from_static("application/xml; charset=\"utf-8\"");
    Ok((StatusCode::MULTI_STATUS, [(header::CONTENT_TYPE, ct)], body).into_response())
}

async fn respond_to_put(
    home: &UserHome,
    headers: &HeaderMap,
    rel_path: &str,
    body: Body,
) -> DavResult {
    let path = PathBuf::from(rel_path);
    let existed = home.stat(&path).await.is_ok();
    let conditions = preconditions(headers);
    let outcome = stream_upload(home, &path, body, UploadPolicy::Replace, conditions)
        .await
        .map_err(|error| match error {
            UploadError::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Upload exceeds configured size limit",
            )
                .into_response(),
            UploadError::Body => {
                (StatusCode::BAD_REQUEST, "Unable to read upload body").into_response()
            }
            UploadError::Fs(error) => error_response("Can't write file", error),
        })?;
    let mut response = written(existed);
    if let UploadOutcome::Uploaded(file) = outcome {
        insert_etag(response.headers_mut(), &file);
    }
    Ok(response)
}

/// The response after writing to a path that `existed` or not.
fn written(existed: bool) -> Response {
    if existed {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::CREATED.into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::TestApp;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    struct Client {
        authorization: String,
        server: TestApp,
    }

    impl Client {
        async fn new() -> Self {
            let server = TestApp::new();
            let credentials = &server.app.credentials;
            let password = credentials.create("alice", "finder").await.unwrap();
            let authorization = STANDARD.encode(format!("finder:{password}"));
            Self {
                authorization: format!("Basic {authorization}"),
                server,
            }
        }

        fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.server.path(path)).unwrap()
        }

        async fn send(
            &self,
            method: &str,
            path: &str,
            headers: &[(&'static str, &str)],
            body: &'static str,
        ) -> Reply {
            let mut all = HeaderMap::new();
            all.insert("authorization", self.authorization.parse().unwrap());
            for (name, value) in headers {
                all.append(*name, value.parse().unwrap());
            }
            let response = authorize_and_serve(
                self.server.app.clone(),
                "alice".into(),
                path.into(),
                method.parse().unwrap(),
                all,
                Body::from(body),
            )
            .await
            .unwrap_or_else(|response| response);
            let status = response.status().as_u16();
            let etag = response.headers().get(header::ETAG);
            let etag = etag.map(|etag| etag.to_str().unwrap().to_owned());
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
            Reply {
                status,
                etag: etag.unwrap_or_default(),
                body: String::from_utf8(body.unwrap().into()).unwrap(),
            }
        }
    }

    #[derive(Debug)]
    struct Reply {
        status: u16,
        etag: String,
        body: String,
    }

    #[tokio::test]
    async fn delete_move_and_copy_check_the_source() {
        let client = Client::new().await;
        let etag = client.send("PUT", "a.txt", &[], "a").await.etag;
        let to_b = ("destination", "/alice/webdav/b.txt");
        let stale = ("if-match", "\"stale\"");
        for method in ["DELETE", "MOVE", "COPY"] {
            let reply = client.send(method, "a.txt", &[to_b, stale], "").await;
            assert_eq!(reply.status, 412, "{method}");
            assert_eq!(client.read("a.txt"), "a");
            assert!(!client.server.path("b.txt").exists());
        }
        let current = ("if-match", etag.as_str());
        let reply = client.send("COPY", "a.txt", &[to_b, current], "").await;
        assert_eq!(reply.status, 201);
        let reply = client.send("DELETE", "a.txt", &[current], "").await;
        assert_eq!(reply.status, 204);
    }

    #[test]
    fn destinations_must_remain_in_the_same_account_namespace() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "destination",
            "https://files.example/alice/webdav/new%20file.txt"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            destination(&headers, "/alice/webdav").as_deref(),
            Some("new file.txt")
        );
        assert!(destination(&headers, "/bob/webdav").is_none());
        headers.insert("destination", "/webdav/file".parse().unwrap());
        assert!(destination(&headers, "/alice/webdav").is_none());
        headers.insert(
            "destination",
            "/alice/webdav/%2e%2e/secret".parse().unwrap(),
        );
        assert!(destination(&headers, "/alice/webdav").is_none());
    }

    #[tokio::test]
    async fn overwrite_f_keeps_the_destination() {
        let client = Client::new().await;
        client.send("PUT", "a.txt", &[], "a").await;
        client.send("PUT", "b.txt", &[], "b").await;
        std::fs::create_dir(client.server.path("dir")).unwrap();
        let to_b = ("destination", "/alice/webdav/b.txt");
        let to_dir = ("destination", "/alice/webdav/dir");
        for method in ["MOVE", "COPY"] {
            for to in [to_b, to_dir] {
                let headers = [to, ("overwrite", "F")];
                let reply = client.send(method, "a.txt", &headers, "").await;
                assert_eq!(reply.status, 412, "{method}");
                assert_eq!(client.read("a.txt"), "a");
                assert_eq!(client.read("b.txt"), "b");
            }
        }
        let reply = client.send("COPY", "a.txt", &[to_b], "").await;
        assert_eq!(reply.status, 204);
        assert_eq!(client.read("b.txt"), "a");
    }

    #[test]
    fn propfind_resources_use_the_account_namespace() {
        let xml = PropFind {
            files: vec![crate::models::FileEntry {
                name: "notes.txt".to_owned(),
                rel_path: "notes.txt".to_owned(),
                ..Default::default()
            }],
            base_path: "/alice/webdav".to_owned(),
        };
        let body = xml.render().unwrap();
        assert!(body.contains("/alice/webdav/notes.txt"));
        assert!(!body.contains(">/webdav/"));
    }

    #[tokio::test]
    async fn put_rejects_stale_and_unwanted_replacements() {
        let client = Client::new().await;
        let put = async |path, headers: &[_], body| client.send("PUT", path, headers, body).await;
        let first = put("a.txt", &[], "one").await;
        assert_eq!(first.status, 201);
        assert!(first.etag.len() > 2);
        for method in ["GET", "HEAD"] {
            let reply = client.send(method, "a.txt", &[], "").await;
            assert_eq!(reply.etag, first.etag, "{method}");
        }

        // PROPFIND holds the same ETag, possibly with escaped quotes.
        let listing = client
            .send("PROPFIND", "", &[("depth", "1")], "")
            .await
            .body;
        assert!(listing.contains("getetag"));
        assert!(listing.contains(first.etag.trim_matches('"')));

        let current = [("if-match", first.etag.as_str())];
        let second = put("a.txt", &current, "two").await;
        assert_eq!(second.status, 204);
        assert_ne!(second.etag, first.etag);
        assert_eq!(put("a.txt", &current, "three").await.status, 412);
        let new = [("if-none-match", "*")];
        assert_eq!(put("a.txt", &new, "three").await.status, 412);
        assert_eq!(client.read("a.txt"), "two");

        assert_eq!(put("new.txt", &new, "new").await.status, 201);
        assert_eq!(put("a.txt", &[], "four").await.status, 204);
        assert_eq!(client.read("a.txt"), "four");
    }

    #[tokio::test]
    async fn reads_return_304_for_the_current_etag() {
        let client = Client::new().await;
        let etag = client.send("PUT", "a.txt", &[], "a").await.etag;
        for method in ["GET", "HEAD"] {
            let headers = [("if-none-match", etag.as_str())];
            let reply = client.send(method, "a.txt", &headers, "").await;
            assert_eq!((reply.status, reply.etag), (304, etag.clone()));
            assert_eq!(reply.body, "");
            let headers = [("if-none-match", "\"other\"")];
            let reply = client.send(method, "a.txt", &headers, "").await;
            assert_eq!(reply.status, 200);
        }
    }
}
