use crate::app_state::Office;
use crate::helpers::script_json;
use crate::helpers::*;
use crate::models::acl::{Access, Acl};
use axum::Json;
use axum::body::Body;
use axum::http::{HeaderMap, header};
use futures_util::stream;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path as FilePath;

/// (Document type, extension, editable), sorted by document type, extension and editability.
/// Viewing coverage follows Euro-Office/document-formats; local previews take priority.
pub(super) const FORMATS: &[(&str, &str, bool)] = &[
    ("cell", "csv", true),
    ("cell", "et", true),
    ("cell", "ett", true),
    ("cell", "fods", true),
    ("cell", "gsheet", false),
    ("cell", "numbers", true),
    ("cell", "ods", true),
    ("cell", "ots", true),
    ("cell", "sxc", true),
    ("cell", "tsv", true),
    ("cell", "xls", true),
    ("cell", "xlsb", true),
    ("cell", "xlsm", true),
    ("cell", "xlsx", true),
    ("cell", "xlt", true),
    ("cell", "xltm", true),
    ("cell", "xltx", true),
    ("diagram", "vsdm", false),
    ("diagram", "vsdx", false),
    ("diagram", "vssm", false),
    ("diagram", "vssx", false),
    ("diagram", "vstm", false),
    ("diagram", "vstx", false),
    ("pdf", "djvu", false),
    ("pdf", "docxf", false),
    ("pdf", "oform", false),
    ("pdf", "oxps", false),
    ("pdf", "pdf", false),
    ("pdf", "xps", false),
    ("slide", "dps", true),
    ("slide", "dpt", true),
    ("slide", "fodp", true),
    ("slide", "gslides", false),
    ("slide", "key", true),
    ("slide", "odg", true),
    ("slide", "odp", true),
    ("slide", "otp", true),
    ("slide", "pot", true),
    ("slide", "potm", true),
    ("slide", "potx", true),
    ("slide", "pps", true),
    ("slide", "ppsm", true),
    ("slide", "ppsx", true),
    ("slide", "ppt", true),
    ("slide", "pptm", true),
    ("slide", "pptx", true),
    ("slide", "sxi", true),
    ("word", "doc", true),
    ("word", "docm", true),
    ("word", "docx", true),
    ("word", "dot", true),
    ("word", "dotm", true),
    ("word", "dotx", true),
    ("word", "epub", true),
    ("word", "fb2", true),
    ("word", "fodt", true),
    ("word", "gdoc", false),
    ("word", "hml", true),
    ("word", "htm", true),
    ("word", "html", true),
    ("word", "hwp", true),
    ("word", "hwpx", true),
    ("word", "md", true),
    ("word", "mht", true),
    ("word", "mhtml", true),
    ("word", "odt", true),
    ("word", "ott", true),
    ("word", "pages", true),
    ("word", "rtf", true),
    ("word", "stw", true),
    ("word", "sxw", true),
    ("word", "txt", true),
    ("word", "wps", true),
    ("word", "wpt", true),
    ("word", "xml", true),
];

const MAX_DOCUMENT_SIZE: u64 = 100 * 1024 * 1024;

#[derive(Template)]
#[template(path = "office/editor.html")]
struct Editor {
    api_url: String,
    config: String,
    ctx: RequestContext,
    name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Grant {
    exp: u64,
    key: String,
    path: String,
    purpose: Purpose,
    sub: String,
    write: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Purpose {
    Callback,
    File,
}

#[derive(Deserialize)]
/// The signed callback fields used to identify the document and, for save statuses,
/// locate the returned document-server file.
struct CallbackPayload {
    /// Identifier bound to the editor configuration.
    key: String,
    /// ONLYOFFICE callback status code: 1, 2, 3, 4, 6, or 7.
    status: u64,
    /// Saved file extension, required for statuses 2 and 6.
    filetype: Option<String>,
    /// Document-server download URL, required for statuses 2 and 6.
    url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CallbackStatus {
    Editing,
    Save,
    ClosedUnchanged,
    ForceSave,
    Error,
    ForceSaveError,
    Unknown,
}

impl From<u64> for CallbackStatus {
    fn from(value: u64) -> Self {
        match value {
            1 => Self::Editing,
            2 => Self::Save,
            3 => Self::Error,
            4 => Self::ClosedUnchanged,
            6 => Self::ForceSave,
            7 => Self::ForceSaveError,
            _ => Self::Unknown,
        }
    }
}

#[derive(Deserialize)]
pub struct TokenQuery {
    token: String,
}

/// Handles signed ONLYOFFICE status notifications and saves edited documents over SFTP.
///
/// Statuses 1 and 4 need no save; statuses 2 and 6 download and persist the document.
/// Verifies the callback capability, server JWT, download origin, ACLs and size limit
/// before acknowledging success with `{"error": 0}`. Failures return HTTP 400 and
/// `{"error": 1}` so the document server does not consider the save successful.
pub async fn callback(
    State(app): State<AppState>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    #[rustfmt::skip]
    let secret = app.office.document_server_secret.as_ref()
        .ok_or_else(|| bad_request("GIRAFFEPATH_DOCUMENT_SERVER_JWT is not configured"))?;

    let jwt = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| body.get("token").and_then(Value::as_str))
        .ok_or_else(|| bad_request("Missing document server signature"))?;

    // Outbox JWTs may omit exp; use only their verified, signed payload.
    let mut validation = Validation::new(Algorithm::HS256);
    validation.required_spec_claims.clear();

    #[rustfmt::skip]
    let signed = jsonwebtoken::decode::<Value>(jwt, &DecodingKey::from_secret(secret.as_bytes()), &validation)
        .map_err(|_| bad_request("Invalid document server signature"))?.claims;

    let grant = grant(&app.office, &query.token, Purpose::Callback)
        .ok_or_else(|| bad_request("Invalid callback capability"))?;
    let payload = signed.get("payload").cloned().unwrap_or(signed);
    let payload: CallbackPayload = serde_json::from_value(payload)
        .map_err(|_| bad_request("Invalid document server callback payload"))?;
    if payload.key != grant.key {
        return Err(bad_request("Document key mismatch"));
    }

    match CallbackStatus::from(payload.status) {
        CallbackStatus::Editing | CallbackStatus::ClosedUnchanged => {
            return Ok(Json(json!({"error": 0})).into_response());
        }
        CallbackStatus::Save | CallbackStatus::ForceSave => {}
        CallbackStatus::Error | CallbackStatus::ForceSaveError => {
            tracing::warn!(
                status = payload.status,
                "Document server reported callback failure"
            );
            return Err(bad_request("Document server reported an error"));
        }
        CallbackStatus::Unknown => {
            tracing::warn!(
                status = payload.status,
                "Document server reported unknown callback status"
            );
            return Err(bad_request("Document server reported an unknown status"));
        }
    }

    if !grant.write {
        return Err(bad_request("Document is read-only"));
    }

    let output = payload
        .filetype
        .as_deref()
        .ok_or_else(|| bad_request("Missing output format"))?;
    #[rustfmt::skip]
    let save_path = save_path(&grant.path, output)
        .ok_or_else(|| bad_request("Unexpected output format"))?;
    let url = payload
        .url
        .as_deref()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .ok_or_else(|| bad_request("Untrusted document download URL"))?;
    valid_path(FilePath::new(&grant.path)).map_err(|_| bad_request("Invalid source path"))?;
    valid_path(FilePath::new(&save_path)).map_err(|_| bad_request("Invalid destination path"))?;

    if url.origin() != app.office.document_server_url.origin()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(bad_request("Untrusted document download URL"));
    }

    #[rustfmt::skip]
    let ssh = app.ssh_connection_pool.open(&grant.sub, "web").await
        .map_err(|err| bad_request(&err.to_string()))?;

    // Re-check both source and destination ACLs, including converted sibling files.
    #[rustfmt::skip]
    let acl = ssh.read_acl().await.map_err(|_| bad_request("Cannot read ACL"))?;

    check_callback_acl(&acl, &grant.path, &save_path)?;

    #[rustfmt::skip]
    let mut response = app.office.client.get(url).send().await
        .map_err(|error| {
            tracing::warn!(timeout = error.is_timeout(), connect = error.is_connect(), "Cannot download saved document");
            bad_request("Cannot download saved document")
        })?
        .error_for_status()
        .map_err(|error| {
            tracing::warn!(status = error.status().map(|status| status.as_u16()), "Document server returned an unsuccessful download response");
            bad_request("Document download failed")
        })?;

    if response
        .content_length()
        .is_some_and(|size| size > MAX_DOCUMENT_SIZE)
    {
        return Err(bad_request("Saved document exceeds 100 MiB"));
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| bad_request("Document download interrupted"))?
    {
        if bytes.len() as u64 + chunk.len() as u64 > MAX_DOCUMENT_SIZE {
            return Err(bad_request("Saved document exceeds 100 MiB"));
        }
        bytes.extend_from_slice(&chunk);
    }

    ssh.write_file(FilePath::new(&save_path), bytes)
        .await
        .map_err(|_| bad_request("SFTP save failed"))?;

    Ok(Json(json!({"error": 0})).into_response())
}

/// Renders the authenticated editor host with signed, file-scoped download and callback URLs.
///
/// Editing requires both format support and write access; otherwise the editor is read-only.
/// Rejects missing JWT configuration, unsupported formats, directories and oversized files.
pub async fn editor(
    State(app): State<AppState>,
    Path((username, path)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    ctx: RequestContext,
) -> HttpResult {
    let secret = app
        .office
        .document_server_secret
        .as_deref()
        .ok_or_else(|| {
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "Document server integration is not set up",
            )
        })?;

    let username = get_username_from_session(&session, &username, &url).await?;
    valid_path(FilePath::new(&path))?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let file = ssh.stat_file(FilePath::new(&path)).await?;

    #[rustfmt::skip]
    let Some((kind, _, can_edit)) = file.extension().and_then(|extension| {
        FORMATS.iter().find(|(_, ext, _)| ext.eq_ignore_ascii_case(extension))
    }) else {
        return Err(err(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported office format"));
    };

    if file.is_dir || file.size > MAX_DOCUMENT_SIZE {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Office document exceeds 100 MiB or is not a file",
        ));
    }

    let acl = ssh.read_acl().await?;
    let editable = *can_edit
        && acl
            .find_rule(FilePath::new(&file.rel_path))
            .check(Access::WriteFile);

    let key = document_key(&username, &file);
    let mut grant = Grant {
        exp: (time::OffsetDateTime::now_utc().unix_timestamp() + 7 * 86400) as u64,
        key: key.clone(),
        path: file.rel_path.clone(),
        purpose: Purpose::File,
        sub: username.clone(),
        write: editable,
    };

    let file_token = sign(secret, &grant).map_err(|_| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot sign office access",
        )
    })?;

    grant.purpose = Purpose::Callback;
    #[rustfmt::skip]
    let callback_token = sign(secret, &grant)
        .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "Cannot sign office callback"))?;

    #[rustfmt::skip]
    let mut file_url = app.office.internal_url.join("office/file").expect("validated base URL");
    file_url.query_pairs_mut().append_pair("token", &file_token);

    #[rustfmt::skip]
    let mut callback_url = app.office.internal_url.join("office/callback").expect("validated base URL");
    callback_url
        .query_pairs_mut()
        .append_pair("token", &callback_token);

    let mut config = json!({
        // Optional configuration examples:
        // "lang": "en",
        // "region": "en-US",
        "documentType": kind, "type": "desktop", "width": "100%", "height": "100%",
        "document": {
            "fileType": file.extension().unwrap_or_default().to_ascii_lowercase(),
            "key": key,
            "permissions": { "edit": editable, "review": editable, "comment": editable, "fillForms": false },
            "title": file.name,
            "url": file_url.as_str(),
        },
        "editorConfig": {
            "callbackUrl": callback_url.as_str(),
            "mode": if editable { "edit" } else { "view" },
            "user": {"id": username, "name": username},
            "customization": {
                // "uiTheme": "theme-dark",
                // "zoom": 100,
                "close": { "visible": false },
                "feedback": false,
                "forcesave": true,
                "help": true,
                "macros": false,
                "plugins": false,
                "showHorizontalScroll": true,
                "showVerticalScroll": true,
                "toolbarHideFileName": true,
            },
        }
    });

    config["token"] = sign(secret, &config)
        .map_err(|_| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Cannot sign office configuration",
            )
        })?
        .into();

    // Configuration is embedded as JSON, never executable document-controlled markup.
    let config = script_json(&config);
    let page = Editor {
        config,
        ctx,
        name: file.name,
        api_url: app
            .office
            .document_server_url
            .join("web-apps/apps/api/documents/api.js")
            .unwrap()
            .into(),
    };

    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(page.render()?),
    )
        .into_response())
}

/// Serves binary document contents to the document server using a download capability.
///
/// Does not require a browser session. Verifies the token and current read ACL, enforces
/// the document size limit, and disables response caching.
pub async fn file(State(app): State<AppState>, Query(query): Query<TokenQuery>) -> HttpResult {
    if app.office.document_server_secret.is_none() {
        #[rustfmt::skip]
        return Err(err(StatusCode::SERVICE_UNAVAILABLE, "Document server integration is not set up"));
    }

    let grant = grant(&app.office, &query.token, Purpose::File)
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "Invalid office file token"))?;
    valid_path(FilePath::new(&grant.path))?;

    let ssh = app.ssh_connection_pool.open(&grant.sub, "web").await?;
    if !ssh
        .read_acl()
        .await?
        .find_rule(FilePath::new(&grant.path))
        .check(Access::ReadFile)
    {
        return Err(err(StatusCode::FORBIDDEN, "Read access denied"));
    }

    let metadata = ssh.stat_file(FilePath::new(&grant.path)).await?;
    if metadata.is_dir || metadata.size > MAX_DOCUMENT_SIZE {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Office document exceeds 100 MiB or is not a file",
        ));
    }

    let (metadata, chunks) = ssh
        .read_file_stream(FilePath::new(&grant.path), 0, None)
        .await?;
    if metadata.is_dir || metadata.size > MAX_DOCUMENT_SIZE {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Office document exceeds 100 MiB or is not a file",
        ));
    }

    let body = Body::from_stream(stream::unfold(chunks, |mut chunks| async move {
        chunks.recv().await.map(|chunk| {
            let chunk = chunk.map_err(|error| {
                tracing::error!(%error, "Office download stream failed");
                std::io::Error::other("Document changed or download was interrupted; reopen it")
            });
            (chunk, chunks)
        })
    }));
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(metadata.guess_mime().as_ref())
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Ok(value) = metadata.size.to_string().parse() {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    Ok(response)
}

/// Selects supported office documents without replacing native browser or text previews.
pub(super) fn handles_preview(file: &crate::models::FileEntry) -> bool {
    let mime = file.guess_mime();
    !file.is_dir
        && !file.is_markdown()
        && !matches!(mime.type_().as_str(), "audio" | "image" | "text" | "video")
        && mime.subtype() != "pdf"
        && file.extension().is_some_and(|extension| {
            FORMATS
                .iter()
                .any(|(_, ext, _)| ext.eq_ignore_ascii_case(extension))
        })
}

/// Logs a callback failure and builds the document server's required error response.
fn bad_request(message: &str) -> (StatusCode, Json<Value>) {
    tracing::warn!(office_bad_request = message);
    (StatusCode::BAD_REQUEST, Json(json!({"error": 1})))
}

/// Requires source read/write and destination write access before saving a callback document.
#[rustfmt::skip]
fn check_callback_acl(
    acl: &Acl,
    source: &str,
    destination: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    valid_path(FilePath::new(source)).map_err(|_| bad_request("Invalid source path"))?;
    valid_path(FilePath::new(destination)).map_err(|_| bad_request("Invalid destination path"))?;
    if !acl.find_rule(FilePath::new(source)).check(Access::ReadFile) {
        return Err(bad_request("Source read access denied"));
    }
    if !acl.find_rule(FilePath::new(source)).check(Access::WriteFile) {
        return Err(bad_request("Source write access denied"));
    }
    if !acl.find_rule(FilePath::new(destination)).check(Access::WriteFile) {
        return Err(bad_request("Destination write access denied"));
    }
    Ok(())
}

/// Derives a document-server key from the user, relative path, modification time and size.
///
/// Unchanged metadata produces the same key; this is not a content hash or conflict check.
fn document_key(username: &str, file: &crate::models::FileEntry) -> String {
    let identity = serde_json::json!([username, file.rel_path, file.mtime, file.size]);
    format!("{:x}", Sha256::digest(identity.to_string()))
}

/// Verifies an HS256 capability's signature, expiry and expected purpose.
/// Returns `None` for invalid tokens or missing JWT configuration.
fn grant(office: &Office, token: &str, purpose: Purpose) -> Option<Grant> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 0;

    let grant = jsonwebtoken::decode::<Grant>(
        token,
        &DecodingKey::from_secret(office.document_server_secret.as_ref()?.as_bytes()),
        &validation,
    )
    .ok()?
    .claims;

    (grant.purpose == purpose).then_some(grant)
}

/// Selects the destination for a saved document based on its returned format.
///
/// Matching extensions retain the original path. Conversion to the document type's native
/// Office format appends that extension, preserving the original; other conversions fail.
fn save_path(path: &str, output: &str) -> Option<String> {
    let ext = FilePath::new(path).extension()?.to_str()?;
    if output.eq_ignore_ascii_case(ext) {
        Some(path.into())
    } else {
        let (kind, _, _) = FORMATS
            .iter()
            .find(|(_, extension, _)| extension.eq_ignore_ascii_case(ext))?;

        let native = match *kind {
            "word" => "docx",
            "cell" => "xlsx",
            "slide" => "pptx",
            _ => return None,
        };

        output
            .eq_ignore_ascii_case(native)
            .then(|| format!("{path}.{native}"))
    }
}

/// Signs serializable editor configuration or capability claims with the shared HS256 secret.
/// Returns an error if JWT encoding fails.
fn sign(secret: &str, value: &impl Serialize) -> Result<String, jsonwebtoken::errors::Error> {
    jsonwebtoken::encode(
        &Header::default(),
        value,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::FileEntry;

    /// Builds test application state and an unexpired, writable callback capability.
    fn callback_app() -> (AppState, String) {
        let office = office();
        let token = sign(
            office.document_server_secret.as_deref().unwrap(),
            &Grant {
                sub: "alice".into(),
                path: "report.docx".into(),
                key: "document".into(),
                write: true,
                purpose: Purpose::Callback,
                exp: (time::OffsetDateTime::now_utc().unix_timestamp() + 60) as u64,
            },
        )
        .unwrap();
        let app = AppState {
            credentials: crate::models::credentials::CredentialStore::new("unused-test-data"),
            office,
            ssh_connection_pool: crate::models::ssh::SshConnectionPool::new("unused-test-users"),
            oauth_client: oauth2::basic::BasicClient::new(oauth2::ClientId::new("test".into()))
                .set_auth_uri(
                    oauth2::AuthUrl::new("https://auth.example.com/authorize".into()).unwrap(),
                )
                .set_token_uri(
                    oauth2::TokenUrl::new("https://auth.example.com/token".into()).unwrap(),
                ),
            userinfo_url: "https://auth.example.com/userinfo".into(),
            ssh_connection_lifecycle: Default::default(),
        };
        (app, token)
    }

    /// Checks signed status notifications without expiry and rejection of unsigned payloads.
    #[tokio::test]
    async fn callbacks_accept_signed_outbox_payload_without_expiry() {
        let (app, token) = callback_app();
        for payload in [
            json!({"payload": {"key": "document", "status": 1}}),
            json!({"key": "document", "status": 4}),
        ] {
            let jwt = sign(
                app.office.document_server_secret.as_deref().unwrap(),
                &payload,
            )
            .unwrap();
            let response = callback(
                State(app.clone()),
                Query(TokenQuery {
                    token: token.clone(),
                }),
                HeaderMap::new(),
                Json(json!({"token": jwt})),
            )
            .await
            .into_response();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"error": 0})
            );
        }
        let response = callback(
            State(app),
            Query(TokenQuery { token }),
            HeaderMap::new(),
            Json(json!({"token": "unsigned"})),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"error": 1})
        );
    }

    #[tokio::test]
    async fn callbacks_reject_document_server_failures_and_unknown_statuses() {
        let (app, token) = callback_app();
        for status in [3, 7, 8] {
            let jwt = sign(
                app.office.document_server_secret.as_deref().unwrap(),
                &json!({"key": "document", "status": status}),
            )
            .unwrap();
            let response = callback(
                State(app.clone()),
                Query(TokenQuery {
                    token: token.clone(),
                }),
                HeaderMap::new(),
                Json(json!({"token": jwt})),
            )
            .await
            .into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{status}");
        }
    }

    /// Checks capability scope, expiry and signature enforcement, including tampered tokens.
    #[test]
    fn capabilities_require_signature_expiry_and_purpose() {
        let office = office();
        let mut claims = Grant {
            sub: "alice".into(),
            path: "private/report.docx".into(),
            key: "key".into(),
            write: true,
            purpose: Purpose::File,
            exp: (time::OffsetDateTime::now_utc().unix_timestamp() + 60) as u64,
        };
        let token = sign(office.document_server_secret.as_deref().unwrap(), &claims).unwrap();
        assert_eq!(
            grant(&office, &token, Purpose::File).unwrap().path,
            claims.path
        );
        assert!(grant(&office, &token, Purpose::Callback).is_none());
        assert!(grant(&office, &format!("{token}tampered"), Purpose::File).is_none());
        claims.exp = 1;
        assert!(
            grant(
                &office,
                &sign(office.document_server_secret.as_deref().unwrap(), &claims).unwrap(),
                Purpose::File
            )
            .is_none()
        );
        let forged = jsonwebtoken::encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(b"wrong-secret"),
        )
        .unwrap();
        assert!(grant(&office, &forged, Purpose::File).is_none());
    }

    /// Checks that native conversions use sibling paths and unexpected formats are rejected.
    #[test]
    fn converted_files_never_overwrite_original_with_wrong_format() {
        assert_eq!(save_path("report.DOCX", "docx"), Some("report.DOCX".into()));
        assert_eq!(
            save_path("report.doc", "docx"),
            Some("report.doc.docx".into())
        );
        assert_eq!(
            save_path("sheet.xls", "xlsx"),
            Some("sheet.xls.xlsx".into())
        );
        assert_eq!(
            save_path("slides.ppt", "pptx"),
            Some("slides.ppt.pptx".into())
        );
        assert_eq!(save_path("report.odt", "odt"), Some("report.odt".into()));
        assert_eq!(
            save_path("report.odt", "docx"),
            Some("report.odt.docx".into())
        );
        assert_eq!(
            save_path("report.odt", "DOCX"),
            Some("report.odt.docx".into())
        );
        assert!(save_path("report.docx", "exe").is_none());
        assert!(save_path("report.docx", "xlsx").is_none());
    }

    /// Checks that document keys are stable, user-scoped and sensitive to revision metadata.
    #[test]
    fn document_keys_are_scoped_and_change_with_revision() {
        let mut file = FileEntry {
            rel_path: "report.docx".into(),
            size: 100,
            mtime: Some(1),
            ..Default::default()
        };
        let key = document_key("alice", &file);
        assert_eq!(key, document_key("alice", &file));
        assert_ne!(key, document_key("bob", &file));
        file.mtime = Some(2);
        assert_ne!(key, document_key("alice", &file));
    }

    /// Checks rejection of signed download URLs with foreign origins or embedded credentials.
    #[tokio::test]
    async fn downloads_must_use_configured_origin_and_no_credentials() {
        let (app, token) = callback_app();
        for url in [
            "http://office.example.com/file",
            "https://evil.example.com/file",
            "https://office.example.com.evil/file",
            "https://user@office.example.com/file",
            "https://office.example.com:8443/file",
            "file:///etc/passwd",
            "not a URL",
        ] {
            let payload = json!({"key": "document", "status": 6, "filetype": "docx", "url": url});
            let jwt = sign(
                app.office.document_server_secret.as_deref().unwrap(),
                &payload,
            )
            .unwrap();
            let response = callback(
                State(app.clone()),
                Query(TokenQuery {
                    token: token.clone(),
                }),
                HeaderMap::new(),
                Json(json!({"token": jwt})),
            )
            .await
            .into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{url}");
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"error": 1}),
                "{url}"
            );
        }
    }

    /// Checks that untrusted document names cannot become markup or script.
    #[test]
    fn editor_template_escapes_document_names_and_uses_nonce() {
        let name = "</script><script>alert('bad')</script>.docx";
        let html = Editor {
            ctx: RequestContext {
                csr: false,
                nonce: "test-nonce".into(),
            },
            api_url: "https://office.example.com/web-apps/apps/api/documents/api.js".into(),
            config: "{}".into(),
            name: name.into(),
        }
        .render()
        .unwrap();
        assert!(!html.contains(name));
        assert!(!html.contains("<script>alert('bad')</script>"));
        assert!(html.contains("script-src 'nonce-test-nonce'"));
    }

    /// Ensures the table stays sorted by its tuple fields and has no duplicate extensions.
    #[test]
    fn formats_are_sorted_and_unique() {
        assert!(FORMATS.windows(2).all(|pair| pair[0] < pair[1]));
        let extensions: std::collections::HashSet<_> =
            FORMATS.iter().map(|(_, ext, _)| ext).collect();
        assert_eq!(extensions.len(), FORMATS.len());
    }

    #[test]
    fn handles_preview_preserves_local_previews_and_excludes_directories() {
        for name in [
            "README.md",
            "notes.markdown",
            "notes.txt",
            "data.csv",
            "page.html",
            "image.png",
            "audio.mp3",
            "video.mp4",
            "report.pdf",
            "program.exe",
        ] {
            assert!(
                !handles_preview(&FileEntry {
                    name: name.into(),
                    ..Default::default()
                }),
                "{name}"
            );
        }
        assert!(!handles_preview(&FileEntry {
            name: "folder.odt".into(),
            is_dir: true,
            ..Default::default()
        }));
    }

    #[test]
    fn handles_preview_recognizes_office_documents() {
        for name in [
            "report.odt",
            "report.ODT",
            "report.docx",
            "sheet.ods",
            "slides.odp",
        ] {
            assert!(
                handles_preview(&FileEntry {
                    name: name.into(),
                    ..Default::default()
                }),
                "{name}"
            );
        }
    }

    /// Checks that missing JWT configuration rejects signing, validation and storage requests.
    #[tokio::test]
    async fn missing_jwt_rejects_office_requests_without_accessing_sftp() {
        let (mut app, token) = callback_app();
        app.office.document_server_secret = None;
        assert!(grant(&app.office, &token, Purpose::Callback).is_none());
        let response = callback(
            State(app.clone()),
            Query(TokenQuery {
                token: token.clone(),
            }),
            HeaderMap::new(),
            Json(json!({})),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"error": 1})
        );
        let response = file(State(app), Query(TokenQuery { token }))
            .await
            .expect_err("Missing JWT must reject file downloads")
            .into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// Builds Office settings with fixed test URLs and a test-only shared secret.
    fn office() -> Office {
        Office {
            document_server_url: reqwest::Url::parse("https://office.example.com/").unwrap(),
            internal_url: reqwest::Url::parse("http://host.containers.internal:3000/").unwrap(),
            document_server_secret: Some("test-only-secret".into()),
            client: reqwest::Client::new(),
        }
    }

    /// Checks that the real router exposes all office endpoints and enforces their guards.
    #[tokio::test]
    async fn routes_expose_editor_download_and_callback() {
        use axum::body::Body;
        use axum::http::{Method, Request};
        use tower::ServiceExt;

        let (mut app, _) = callback_app();
        app.office.document_server_secret = None;
        let router = super::super::routes(app).layer(tower_sessions::SessionManagerLayer::new(
            tower_sessions::MemoryStore::default(),
        ));
        for (method, path, expected) in [
            (
                Method::GET,
                "/alice/office/report.odt",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Method::GET,
                "/office/file?token=invalid",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Method::POST,
                "/office/callback?token=invalid",
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from("{}"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path}");
        }
    }

    /// Checks case-insensitive table lookups, unsupported extensions and read-only diagram metadata.
    #[test]
    fn supported_formats_are_recognized_case_insensitively() {
        for name in [
            "file.DOCX",
            "file.doc",
            "file.xlsx",
            "file.pptx",
            "file.odt",
            "file.epub",
            "file.vsdx",
            "file.djvu",
            "file.xps",
        ] {
            let file = FileEntry {
                name: name.into(),
                ..Default::default()
            };
            assert!(
                FORMATS
                    .iter()
                    .any(|(_, ext, _)| ext.eq_ignore_ascii_case(file.extension().unwrap())),
                "{name}"
            );
        }
        assert!(!FORMATS.iter().any(|(_, ext, _)| *ext == "exe"));
        assert_eq!(
            FORMATS
                .iter()
                .find(|(_, ext, _)| ext.eq_ignore_ascii_case("VSDX")),
            Some(&("diagram", "vsdx", false))
        );
    }
}
