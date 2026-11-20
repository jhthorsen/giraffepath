use super::upload::{UploadError, stream_upload};
use crate::helpers::*;
use crate::models::ssh::{SshCommander, UploadPolicy};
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
    let lifecycle = app.ssh_connection_lifecycle.read().await;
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

    let ssh = app
        .ssh_connection_pool
        .open(&username, &connection_id)
        .await
        .map_err(err!("Can't open connection"))?;
    drop(lifecycle);

    match method.as_str() {
        "PROPFIND" => respond_to_propfind(&ssh, &headers, &rel_path, &base_path).await,
        "GET" => respond_to_get(&ssh, &rel_path).await,
        "HEAD" => respond_to_head(&ssh, &rel_path).await,
        "COPY" => respond_to_copy(&ssh, &headers, &rel_path, &base_path).await,
        "DELETE" => respond_to_delete(&ssh, &rel_path).await,
        "MKCOL" => respond_to_mkcol(&ssh, &rel_path).await,
        "MOVE" => respond_to_move(&ssh, &headers, &rel_path, &base_path).await,
        "PUT" => respond_to_put(&ssh, &rel_path, body).await,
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

async fn respond_to_copy(
    ssh: &SshCommander,
    headers: &HeaderMap,
    rel_path: &str,
    base_path: &str,
) -> DavResult {
    let dest =
        destination(headers, base_path).ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
    #[rustfmt::skip]
    let src = ssh.stat(&PathBuf::from(rel_path)).await
        .map_err(|_| StatusCode::NOT_FOUND.into_response())?;

    if src.is_dir {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "Directory copy is not supported",
        )
            .into_response());
    }

    let (_, content) = ssh
        .read_chunk(&PathBuf::from(rel_path), 0, None)
        .await
        .map_err(err!("Can't read source file"))?;

    let existed = ssh.stat(&PathBuf::from(&dest)).await.is_ok();
    ssh.write_file(&PathBuf::from(&dest), content)
        .await
        .map_err(err!("Can't write destination"))?;

    let status = if existed {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CREATED
    };

    Ok((status, "").into_response())
}

async fn respond_to_delete(ssh: &SshCommander, rel_path: &str) -> DavResult {
    ssh.send_to_trash(&PathBuf::from(rel_path))
        .await
        .map_err(err!("Can't delete"))?;
    Ok((StatusCode::NO_CONTENT, "").into_response())
}

async fn respond_to_get(ssh: &SshCommander, rel_path: &str) -> DavResult {
    let Ok((file, chunks)) = ssh
        .read_file_stream(&PathBuf::from(rel_path), 0, None)
        .await
    else {
        return Ok((StatusCode::NOT_FOUND, "File not found").into_response());
    };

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
    Ok(response)
}

async fn respond_to_head(ssh: &SshCommander, rel_path: &str) -> DavResult {
    let Ok(file) = ssh.stat_file(&PathBuf::from(rel_path)).await else {
        return Ok((StatusCode::NOT_FOUND, "File not found").into_response());
    };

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

async fn respond_to_mkcol(ssh: &SshCommander, rel_path: &str) -> DavResult {
    ssh.make_dir(&PathBuf::from(rel_path), 0o755)
        .await
        .map_err(err!("Can't create directory"))?;
    Ok((StatusCode::CREATED, "").into_response())
}

async fn respond_to_move(
    ssh: &SshCommander,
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

    let existed = ssh.stat(&PathBuf::from(&dest)).await.is_ok();

    // Prefix dest with '/' so move_to resolves it relative to home,
    // not relative to the source directory.
    ssh.move_to(&PathBuf::from(rel_path), &PathBuf::from(format!("/{dest}")))
        .await
        .map_err(err!("Can't move"))?;

    let status = if existed {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CREATED
    };
    Ok((status, "").into_response())
}

async fn respond_to_propfind(
    ssh: &SshCommander,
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

    let entry = ssh
        .stat(&PathBuf::from(rel_path))
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Not found").into_response())?;

    let mut resources = vec![entry.clone()];

    if depth >= 1 && entry.is_dir {
        let mut children = ssh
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

async fn respond_to_put(ssh: &SshCommander, rel_path: &str, body: Body) -> DavResult {
    let existed = ssh.stat(&PathBuf::from(rel_path)).await.is_ok();
    stream_upload(ssh, &PathBuf::from(rel_path), body, UploadPolicy::Replace)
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
            UploadError::Ssh(error) => {
                tracing::error!(friendly = "Can't write file", error = %error);
                (StatusCode::INTERNAL_SERVER_ERROR, "Can't write file").into_response()
            }
        })?;
    let status = if existed {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CREATED
    };
    Ok((status, "").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
