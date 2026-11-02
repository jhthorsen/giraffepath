use crate::helpers::*;
use crate::models::acl::Access;
use crate::models::ssh::SshCommander;
use crate::models::text::{self, MAX_BYTES, TextEncoding};
use axum::{Form, extract::rejection::FormRejection, http::header};
use serde::Deserialize;
use std::path::Path as FilePath;

#[derive(Deserialize)]
pub(super) struct BlobQuery {
    encoding: Option<String>,
    #[serde(default)]
    preview: bool,
}

#[derive(Template)]
#[template(path = "blob/editor.html")]
struct EditorPage {
    ctx: RequestContext,
    username: String,
    breadcrumbs: Vec<super::Breadcrumb>,
    file: crate::models::FileEntry,
    csrf: String,
    editable: bool,
    source: String,
    line_endings: text::LineEndings,
    encoding: text::TextEncoding,
    encoding_warning: Option<String>,
}

impl EditorPage {
    fn parent_directory(&self) -> &str {
        self.file
            .rel_path
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
    }
}

#[derive(Deserialize)]
pub(super) struct Save {
    csrf: String,
    source: String,
    encoding: String,
}

/// HTML fragment patched into the editor after a successful save.
#[derive(Template)]
#[template(path = "blob/save_notification.html")]
struct SaveNotification {
    line_endings: text::LineEndings,
}

#[derive(Debug, PartialEq, Eq)]
enum View {
    Directory,
    Download,
    Markdown,
    Media,
    Office,
    Text,
}

#[derive(Template)]
#[template(path = "blob/index.html")]
pub struct Page {
    ctx: RequestContext,
    username: String,
    breadcrumbs: Vec<super::Breadcrumb>,
    content: String,
    file: crate::models::FileEntry,
    download: bool,
}

impl Page {
    fn can_edit_text(&self) -> bool {
        self.file.is_markdown() && !self.download && self.file.size <= MAX_BYTES as u64
    }

    fn markdown_html(&self) -> String {
        let options = pulldown_cmark::Options::ENABLE_TABLES
            | pulldown_cmark::Options::ENABLE_STRIKETHROUGH
            | pulldown_cmark::Options::ENABLE_TASKLISTS;
        let parser = pulldown_cmark::Parser::new_ext(&self.content, options);
        let mut html = String::new();
        pulldown_cmark::html::push_html(&mut html, parser);
        ammonia::Builder::default()
            .add_tags(&["input"])
            .add_tag_attributes("input", &["type", "checked", "disabled"])
            .clean(&html)
            .to_string()
    }

    fn parent_directory(&self) -> &str {
        self.file
            .rel_path
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
    }

    fn uses_office_preview(&self) -> bool {
        super::office::handles_preview(&self.file)
    }
}

pub async fn get(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    Query(query): Query<BlobQuery>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let path = FilePath::new(&rel_path);
    valid_path(path)?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let file = ssh.stat_entry(path).await?;
    let view = view_for(&file, query.preview);
    match view {
        View::Directory => {
            let destination = format!(
                "/{}/browse/{}",
                urlencoding::encode(&username),
                urlencoding::encode(&rel_path)
            );
            return Ok(Redirect::to(&destination).into_response());
        }
        View::Download => return blob_page(ctx, username, file, String::new(), true),
        View::Media | View::Office => return blob_page(ctx, username, file, String::new(), false),
        View::Markdown | View::Text => {}
    }

    let encoding = query.encoding.as_deref().and_then(TextEncoding::from_label);
    let (file, document, encoding_warning) = read_text(&ssh, path, encoding).await?;
    let Some(document) = document else {
        return blob_page(ctx, username, file, String::new(), true);
    };
    if view == View::Markdown {
        return blob_page(ctx, username, file, document.source, false);
    }

    let csrf =
        get_or_create_csrf_token(&session, "text_csrf", "Cannot create editor session").await?;
    render_page(EditorPage {
        ctx,
        username,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_path),
        file,
        csrf,
        editable: ssh.read_acl().check(path, Access::WriteFile),
        source: document.source,
        line_endings: document.line_endings,
        encoding: document.encoding,
        encoding_warning,
    })
}

pub async fn save(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    url: OriginalUri,
    session: Session,
    form: Result<Form<Save>, FormRejection>,
) -> HttpResult {
    let Ok(Form(form)) = form else {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid text save request"));
    };
    let line_endings = save_document(&app, &session, &username, &rel_path, &url, form).await?;
    render_page(SaveNotification { line_endings })
}

fn blob_page(
    ctx: RequestContext,
    username: String,
    file: crate::models::FileEntry,
    content: String,
    download: bool,
) -> HttpResult {
    render_page(Page {
        ctx,
        username,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&file.rel_path),
        content,
        file,
        download,
    })
}

/// Reads a whole text file, or returns no document if it is too large or cannot be decoded.
/// A requested encoding that does not fit falls back to detection, with a warning.
async fn read_text(
    ssh: &SshCommander,
    path: &FilePath,
    encoding: Option<TextEncoding>,
) -> Result<
    (
        crate::models::FileEntry,
        Option<text::Document>,
        Option<String>,
    ),
    ErrorTemplate,
> {
    let (file, bytes) = ssh.read_chunk(path, 0, Some(MAX_BYTES as u64 + 1)).await?;
    let complete = !file.is_dir && file.size <= MAX_BYTES as u64 && bytes.len() as u64 == file.size;
    if !complete {
        return Ok((file, None, None));
    }
    let (document, warning) = text::decode_or_detect(&bytes, encoding);
    Ok((file, document, warning))
}

fn render_page(page: impl Template) -> HttpResult {
    Ok(([(header::CACHE_CONTROL, "no-store")], Html(page.render()?)).into_response())
}

async fn save_document(
    app: &AppState,
    session: &Session,
    username: &str,
    rel_path: &str,
    url: &OriginalUri,
    form: Save,
) -> Result<text::LineEndings, ErrorTemplate> {
    // An expired session must not redirect: the fetch would follow it and the edits would be lost.
    let username = get_username_from_session(session, username, url)
        .await
        .map_err(|error| match error.status_code() {
            StatusCode::UNAUTHORIZED => err(
                StatusCode::UNAUTHORIZED,
                "Session expired; sign in in another tab before retrying",
            ),
            status => err(status, "Invalid text save request"),
        })?;
    verify_csrf(session, "text_csrf", &form.csrf, "Invalid editor session").await?;
    let path = FilePath::new(rel_path);
    valid_path(path)?;
    let unprocessable = |message: String| err(StatusCode::UNPROCESSABLE_ENTITY, &message);
    let encoding = TextEncoding::from_label(&form.encoding)
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "Invalid text encoding"))?;
    text::decode(form.source.as_bytes(), Some(TextEncoding::Utf8)).map_err(unprocessable)?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    if !ssh.read_acl().check(path, Access::WriteFile) {
        return Err(err(StatusCode::FORBIDDEN, "Text write access denied"));
    }
    let (file, current) = ssh.read_chunk(path, 0, Some(MAX_BYTES as u64 + 1)).await?;
    if file.is_dir || file.size > MAX_BYTES as u64 || current.len() > MAX_BYTES {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Text editing is limited to files up to 2 MiB",
        ));
    }
    let bytes = text::encode(&form.source, &current, encoding).map_err(unprocessable)?;
    let line_endings = text::decode(&bytes, Some(encoding))
        .map_err(unprocessable)?
        .line_endings;
    ssh.write_file(path, bytes).await?;
    Ok(line_endings)
}

fn view_for(file: &crate::models::FileEntry, preview: bool) -> View {
    if file.is_dir {
        return View::Directory;
    }
    let mime = file.guess_mime();
    if file.is_text() {
        return if file.size > MAX_BYTES as u64 {
            View::Download
        } else if file.is_markdown() && preview {
            View::Markdown
        } else {
            View::Text
        };
    }
    if mime.subtype() == "pdf" || matches!(mime.type_().as_str(), "image" | "audio" | "video") {
        return View::Media;
    }
    if super::office::handles_preview(file) {
        return View::Office;
    }
    View::Download
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppState {
        AppState {
            credentials: crate::models::credentials::CredentialStore::new("unused-test-data"),
            ssh_connection_lifecycle: Default::default(),
            oauth_client: oauth2::basic::BasicClient::new(oauth2::ClientId::new("test".into()))
                .set_auth_uri(
                    oauth2::AuthUrl::new("https://auth.example.com/authorize".into()).unwrap(),
                )
                .set_token_uri(
                    oauth2::TokenUrl::new("https://auth.example.com/token".into()).unwrap(),
                ),
            ssh_connection_pool: crate::models::ssh::SshConnectionPool::new("unused-test-users"),
            userinfo_url: "https://auth.example.com/userinfo".into(),
            office: crate::app_state::Office {
                client: reqwest::Client::new(),
                document_server_secret: None,
                document_server_url: "https://office.example.com/".parse().unwrap(),
                internal_url: "https://files.example.com/".parse().unwrap(),
            },
        }
    }

    #[tokio::test]
    async fn download_page_escapes_metadata_and_offers_the_original_file() {
        for csr in [false, true] {
            let mut file = file("<img onerror=unsafe()>.unknown", 3 * MAX_BYTES as u64);
            file.rel_path = format!("Documents/my files/{}", file.name);
            let ctx = RequestContext {
                csr,
                nonce: "test".into(),
            };
            let response = blob_page(ctx, "alice".into(), file.clone(), String::new(), true)
                .unwrap_or_else(|_| panic!("Download page should render"));
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[axum::http::header::CACHE_CONTROL],
                "no-store"
            );
            let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
                .await
                .unwrap();
            let html = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(!html.contains("<img onerror=unsafe()>"));
            assert!(html.contains(&file.size_human()));
            let href = html
                .split("href=\"")
                .skip(1)
                .filter_map(|attribute| attribute.split('"').next())
                .find(|href| href.starts_with("/alice/raw/"))
                .expect("download link");
            let url = reqwest::Url::parse(&format!("https://files.example.com{href}")).unwrap();
            assert_eq!(
                urlencoding::decode(url.path()).unwrap(),
                format!("/alice/raw/{}", file.rel_path)
            );
            assert!(
                url.query_pairs()
                    .any(|(name, value)| name == "dl" && value == "true")
            );
        }
    }

    #[test]
    fn editor_escapes_untrusted_source_and_filenames() {
        let rendered = EditorPage {
            ctx: RequestContext {
                csr: false,
                nonce: "test".into(),
            },
            username: "alice".into(),
            breadcrumbs: Vec::new(),
            file: crate::models::FileEntry {
                name: "<img onerror=unsafe()>.html".into(),
                ..Default::default()
            },
            csrf: "token".into(),
            editable: true,
            source: "</pre><script>unsafe()</script>".into(),
            line_endings: text::LineEndings::Lf,
            encoding: text::TextEncoding::Utf8,
            encoding_warning: Some("<b onclick=unsafe()>".into()),
        }
        .render()
        .unwrap();
        assert!(!rendered.contains("</pre><script>unsafe()"));
        assert!(!rendered.contains("<img onerror=unsafe()>"));
        assert!(!rendered.contains("<b onclick=unsafe()>"));
    }

    fn file(name: &str, size: u64) -> crate::models::FileEntry {
        crate::models::FileEntry {
            name: name.into(),
            rel_path: name.into(),
            size,
            ..Default::default()
        }
    }

    #[test]
    fn markdown_preview_renders_formatted_content() {
        for csr in [false, true] {
            let html = preview(
                "README.MD",
                "# Hello\n\n**bold** and ~~gone~~\n\n- [x] Done\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```rust\nfn main() {}\n```",
                csr,
            );
            assert!(html.contains("class=\"markdown-preview\""));
            assert!(html.contains("<h1>Hello</h1>"));
            assert!(html.contains("<strong>bold</strong>"));
            assert!(html.contains("<del>gone</del>"));
            assert!(html.contains("<table>"));
            assert!(html.contains("type=\"checkbox\""));
            assert!(html.contains("disabled"));
            assert!(html.contains("<pre><code>fn main() {}"));
        }
    }

    #[test]
    fn markdown_preview_sanitizes_untrusted_html_and_links() {
        let html = preview(
            "notes.markdown",
            "<script>alert('unsafe-script')</script>\n\n<img src=\"x\" onerror=\"unsafe-handler()\" on:load=\"unsafe-batsignal()\">\n\n[bad](javascript:unsafe-link)\n\n<div style=\"color:red\">Safe text</div>",
            false,
        );
        assert!(!html.contains("unsafe-script"));
        assert!(!html.contains("unsafe-handler"));
        assert!(!html.contains("unsafe-batsignal"));
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("style=\"color:red\""));
        assert!(html.contains("Safe text"));
    }

    #[test]
    fn office_preview_escapes_document_names_and_does_not_render_binary_source() {
        let name = "</script><script>alert('bad')</script>.odt";
        for csr in [false, true] {
            let html = preview(name, "untrusted-source-marker", csr);
            assert!(!html.contains(name));
            assert!(!html.contains("<script>alert('bad')</script>"));
            assert!(!html.contains("untrusted-source-marker"));
        }
    }

    fn preview(name: &str, content: &str, csr: bool) -> String {
        Page {
            ctx: RequestContext {
                csr,
                nonce: "test".into(),
            },
            username: "alice".into(),
            breadcrumbs: Vec::new(),
            content: content.into(),
            download: false,
            file: file(name, content.len() as u64),
        }
        .render()
        .unwrap()
    }

    #[test]
    fn preview_links_to_nested_parent_directory() {
        let page = Page {
            ctx: RequestContext {
                csr: false,
                nonce: "test".into(),
            },
            username: "alice".into(),
            breadcrumbs: Vec::new(),
            content: String::new(),
            download: false,
            file: crate::models::FileEntry {
                name: "notes.txt".into(),
                rel_path: "Documents/my notes/notes.txt".into(),
                ..Default::default()
            },
        };

        assert_eq!(page.parent_directory(), "Documents/my notes");
        let html = page.render().unwrap();
        assert!(html.contains("href=\"/alice/browse/Documents/my%20notes\""));
    }

    #[test]
    fn preview_uses_browser_sidebar_without_top_brand_link() {
        for csr in [false, true] {
            let html = Page {
                ctx: RequestContext {
                    csr,
                    nonce: "test".into(),
                },
                username: "alice".into(),
                breadcrumbs: super::super::Breadcrumb::make_breadcrumbs("notes.md"),
                content: "Preview text".into(),
                download: false,
                file: file("notes.md", 12),
            }
            .render()
            .unwrap();

            assert!(html.contains("Preview text"));
            let navigation = html
                .split("<nav class=\"container-fluid\">")
                .nth(1)
                .unwrap();
            let navigation = navigation.split("</nav>").next().unwrap();
            assert!(navigation.contains("id=\"breadcrumbs\""));
            assert!(!navigation.contains("Giraffepath"));
            assert!(navigation.contains("href=\"/alice/browse/\""));
            assert!(navigation.contains("aria-label=\"Go to parent directory\""));
            assert!(navigation.contains("&#xf062;"));
        }
    }

    #[test]
    fn save_notification_reports_line_endings() {
        let html = SaveNotification {
            line_endings: text::LineEndings::CrLf,
        }
        .render()
        .unwrap();
        assert!(html.contains("CRLF"));
        assert!(html.contains("notification:show"));
    }

    #[tokio::test]
    async fn save_rejects_invalid_requests_before_accessing_sftp() {
        let session = Session::new(
            None,
            std::sync::Arc::new(tower_sessions::MemoryStore::default()),
            None,
        );
        assert_eq!(save_status(&session, "alice", "file.txt", "x").await, 401);
        session.insert("username", "alice").await.unwrap();
        assert_eq!(save_status(&session, "alice", "file.txt", "x").await, 403);
        session.insert("text_csrf", "token").await.unwrap();
        for (user, path) in [
            ("bob", "file.txt"),
            ("alice", "../secret"),
            ("alice", "/etc/passwd"),
        ] {
            assert_eq!(save_status(&session, user, path, "x").await, 400);
        }
        for source in ["\0".into(), "a".repeat(MAX_BYTES + 1)] {
            assert_eq!(
                save_status(&session, "alice", "file.txt", &source).await,
                422
            );
        }
    }

    #[tokio::test]
    async fn save_returns_errors_without_redirecting_away_from_edits() {
        let session = Session::new(
            None,
            std::sync::Arc::new(tower_sessions::MemoryStore::default()),
            None,
        );
        let error = save(
            State(app()),
            Path(("alice".into(), "file.txt".into())),
            OriginalUri(axum::http::Uri::from_static("/alice/blob/file.txt")),
            session,
            Ok(Form(Save {
                csrf: "token".into(),
                source: "text".into(),
                encoding: "utf-8".into(),
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(error.into_response().status(), StatusCode::UNAUTHORIZED);
    }

    async fn save_status(session: &Session, username: &str, path: &str, source: &str) -> u16 {
        let url = OriginalUri(axum::http::Uri::from_static("/alice/blob/file.txt"));
        let form = Save {
            csrf: "token".into(),
            source: source.into(),
            encoding: "utf-8".into(),
        };
        save_document(&app(), session, username, path, &url, form)
            .await
            .unwrap_err()
            .status_code()
            .as_u16()
    }

    #[test]
    fn view_for_routes_files_by_type_and_size() {
        let mut directory = file("Documents", 0);
        directory.is_dir = true;
        assert_eq!(view_for(&directory, false), View::Directory);
        let big = 10 * MAX_BYTES as u64;
        for (name, size, preview, view) in [
            ("README.md", 1024, false, View::Text),
            ("notes.mkdn", 1024, true, View::Markdown),
            ("notes.txt", 1024, true, View::Text),
            ("empty.txt", 0, false, View::Text),
            ("README", 1024, false, View::Text),
            (".env", 1024, false, View::Text),
            ("data.csv", 1024, false, View::Text),
            ("module.pm", 1024, false, View::Text),
            ("notes.md", MAX_BYTES as u64, false, View::Text),
            ("notes.md", MAX_BYTES as u64 + 1, true, View::Download),
            ("data.json", MAX_BYTES as u64 + 1, false, View::Download),
            ("photo.jpg", big, false, View::Media),
            ("report.pdf", big, false, View::Media),
            ("report.docx", big, false, View::Office),
            ("data.unknown", 1024, true, View::Download),
            ("archive.zip", 1024, false, View::Download),
        ] {
            assert_eq!(view_for(&file(name, size), preview), view, "{name}");
        }
    }
}
