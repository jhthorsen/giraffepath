use super::conditional::insert_etag;
use crate::helpers::*;
use crate::models::acl::Access;
use crate::models::home::UserHome;
use crate::models::text::{self, MAX_BYTES, TextEncoding};
use crate::models::{ImageConversion, Preconditions};
use axum::{Form, extract::rejection::FormRejection, http::header};
use serde::Deserialize;
use std::path::Path as FilePath;

/// Images up to this size are shown as they are, since scaling them saves little.
const MAX_UNSCALED_SIZE: u64 = 512 * 1024;
/// The same for thumbnails, since there can be many of them.
const MAX_UNSCALED_THUMBNAIL_SIZE: u64 = 64 * 1024;

#[derive(Deserialize)]
pub(super) struct BlobQuery {
    /// Opens a special file in the editor instead of its own page.
    #[serde(default)]
    edit: bool,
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
    /// Whether the file can be moved to the trash.
    can_trash: bool,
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
    /// The version of the file that was edited, or `*` to overwrite any version.
    etag: String,
}

/// HTML fragment asking what to do when the file is not the version that was edited.
#[derive(Template)]
#[template(path = "blob/conflict_notification.html")]
struct ConflictNotification;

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
    /// Whether the file can be moved to the trash.
    can_trash: bool,
    /// Whether images that browsers cannot show are converted.
    converts_images: bool,
    /// The images before and after this one in the file list.
    previous_image: Option<crate::models::FileEntry>,
    next_image: Option<crate::models::FileEntry>,
    /// Offers a choice of encodings, for a text file that could not be decoded.
    choose_encoding: bool,
    /// The requested encoding, if it did not fit the file.
    failed_encoding: Option<TextEncoding>,
}

impl Page {
    fn can_edit_text(&self) -> bool {
        self.file.is_markdown() && !self.download && self.file.size <= MAX_BYTES as u64
    }

    /// Whether every browser can show the file itself, when it cannot be scaled.
    fn has_original_fallback(&self) -> bool {
        self.file.image_conversion() == Some(ImageConversion::Scale)
    }

    /// The image to show when this one has been moved to the trash.
    fn image_after_trash(&self) -> Option<&crate::models::FileEntry> {
        self.next_image.as_ref().or(self.previous_image.as_ref())
    }

    /// The route that serves the file as an image, if it is one.
    fn image_route(&self) -> Option<&'static str> {
        image_route(&self.file, self.converts_images)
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

    fn new(ctx: RequestContext, username: String, file: crate::models::FileEntry) -> Self {
        Self {
            ctx,
            username,
            breadcrumbs: super::Breadcrumb::make_breadcrumbs(&file.rel_path),
            content: String::new(),
            file,
            download: false,
            can_trash: false,
            converts_images: false,
            previous_image: None,
            next_image: None,
            choose_encoding: false,
            failed_encoding: None,
        }
    }

    /// The route that serves the next image, so that it can be loaded in advance.
    fn next_image_route(&self) -> Option<&'static str> {
        image_route(self.next_image.as_ref()?, self.converts_images)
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

    let converts_images = app.imagor.is_some();
    let home = app.homes.open(&username, "web")?;
    let file = home.stat_entry(path).await?;
    if let Some(special) = file.special()
        && !query.edit
        && query.encoding.is_none()
    {
        let destination = format!(
            "/{}/{}/{}",
            urlencoding::encode(&username),
            special.route(),
            urlencoding::encode(&rel_path)
        );
        return Ok(Redirect::to(&destination).into_response());
    }
    let view = view_for(&file, query.preview, converts_images);
    let can_trash = home.can_access(path, Access::Write);
    match view {
        View::Directory => {
            let destination = format!(
                "/{}/browse/{}",
                urlencoding::encode(&username),
                urlencoding::encode(&rel_path)
            );
            return Ok(Redirect::to(&destination).into_response());
        }
        View::Download | View::Media | View::Office => {
            let (previous_image, next_image) = if image_route(&file, converts_images).is_some() {
                let directory = path.parent().unwrap_or(FilePath::new(""));
                // The image can still be shown when its directory cannot be listed.
                let files = home.read_dir(directory).await.unwrap_or_default();
                image_neighbors(files, &file.rel_path, converts_images)
            } else {
                (None, None)
            };
            return render_page(Page {
                can_trash,
                converts_images,
                previous_image,
                next_image,
                download: view == View::Download,
                ..Page::new(ctx, username, file)
            });
        }
        View::Markdown | View::Text => {}
    }

    let encoding = query.encoding.as_deref().and_then(TextEncoding::from_label);
    let (file, document, encoding_warning) = read_text(&home, path, encoding).await?;
    let Some(document) = document else {
        return render_page(Page {
            choose_encoding: file.size <= MAX_BYTES as u64,
            failed_encoding: encoding,
            download: true,
            can_trash,
            ..Page::new(ctx, username, file)
        });
    };
    if view == View::Markdown {
        return render_page(Page {
            content: document.source,
            can_trash,
            ..Page::new(ctx, username, file)
        });
    }

    let csrf =
        get_or_create_csrf_token(&session, "text_csrf", "Cannot create editor session").await?;
    render_page(EditorPage {
        ctx,
        username,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_path),
        file,
        csrf,
        editable: home.can_access(path, Access::WriteFile),
        can_trash,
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
    match save_document(&app, &session, &username, &rel_path, &url, form).await {
        Ok((line_endings, file)) => {
            let mut response = render_page(SaveNotification { line_endings })?;
            insert_etag(response.headers_mut(), &file);
            Ok(response)
        }
        Err(error) if error.status_code() == StatusCode::PRECONDITION_FAILED => {
            let mut response = render_page(ConflictNotification)?;
            *response.status_mut() = StatusCode::PRECONDITION_FAILED;
            Ok(response)
        }
        Err(error) => Err(error),
    }
}

/// The route that serves a small version of an image, or the file itself if it is not too large.
pub(super) fn thumbnail_route(
    file: &crate::models::FileEntry,
    converts_images: bool,
) -> Option<&'static str> {
    let conversion = file.image_conversion();
    match conversion {
        Some(ImageConversion::Scale) if file.size <= MAX_UNSCALED_THUMBNAIL_SIZE => Some("raw"),
        Some(_) if converts_images => Some("preview"),
        Some(ImageConversion::Scale) | None => (file.size <= MAX_UNSCALED_SIZE
            && file.guess_mime().type_() == "image")
            .then_some("raw"),
        Some(_) => None,
    }
}

/// Finds the images before and after `rel_path`, in the order of the file list.
fn image_neighbors(
    files: Vec<crate::models::FileEntry>,
    rel_path: &str,
    converts_images: bool,
) -> (
    Option<crate::models::FileEntry>,
    Option<crate::models::FileEntry>,
) {
    let mut images = crate::models::file_entry::sort_for_listing(files);
    images.retain(|file| !file.is_dir && image_route(file, converts_images).is_some());
    let Some(index) = images.iter().position(|file| file.rel_path == rel_path) else {
        return (None, None);
    };
    let image = |index: usize| images.get(index).cloned();
    (index.checked_sub(1).and_then(image), image(index + 1))
}

/// The route that serves a file as an image, if it is one that can be shown.
fn image_route(file: &crate::models::FileEntry, converts_images: bool) -> Option<&'static str> {
    match file.image_conversion() {
        Some(ImageConversion::Scale) if file.size <= MAX_UNSCALED_SIZE => Some("raw"),
        Some(_) if converts_images => Some("preview"),
        Some(ImageConversion::Raw) => None,
        Some(ImageConversion::Heic | ImageConversion::Scale | ImageConversion::Tiff) => Some("raw"),
        None => (file.guess_mime().type_() == "image").then_some("raw"),
    }
}

/// Reads a whole text file, or returns no document if it is too large or cannot be decoded.
/// A requested encoding that does not fit falls back to detection, with a warning.
async fn read_text(
    home: &UserHome,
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
    let (file, bytes) = home.read_chunk(path, 0, Some(MAX_BYTES as u64 + 1)).await?;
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
) -> Result<(text::LineEndings, crate::models::FileEntry), ErrorTemplate> {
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

    let home = app.homes.open(&username, "web")?;
    if !home.can_access(path, Access::WriteFile) {
        return Err(err(StatusCode::FORBIDDEN, "Text write access denied"));
    }
    let (file, current) = home.read_chunk(path, 0, Some(MAX_BYTES as u64 + 1)).await?;
    if file.is_dir || file.size > MAX_BYTES as u64 || current.len() > MAX_BYTES {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Text editing is limited to files up to 2 MiB",
        ));
    }
    let preconditions = Preconditions::new(Some(&form.etag), None);
    preconditions.check(Some(&file))?;
    let bytes = text::encode(&form.source, &current, encoding).map_err(unprocessable)?;
    let line_endings = text::decode(&bytes, Some(encoding))
        .map_err(unprocessable)?
        .line_endings;
    let file = home.write_file_if(path, bytes, preconditions).await?;
    Ok((line_endings, file))
}

fn view_for(file: &crate::models::FileEntry, preview: bool, converts_images: bool) -> View {
    if file.is_dir {
        return View::Directory;
    }
    match file.image_conversion() {
        Some(ImageConversion::Raw) if !converts_images => return View::Download,
        Some(_) => return View::Media,
        None => {}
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
    use crate::models::FileEntry;

    fn app() -> AppState {
        AppState::for_tests()
    }

    #[test]
    fn download_page_offers_encodings_only_for_undecodable_text() {
        let render = |choose_encoding, failed_encoding| {
            Page {
                ctx: RequestContext {
                    csr: false,
                    nonce: "test".into(),
                },
                username: "alice".into(),
                breadcrumbs: Vec::new(),
                content: String::new(),
                download: true,
                can_trash: true,
                converts_images: false,
                previous_image: None,
                next_image: None,
                choose_encoding,
                failed_encoding,
                file: file("data.csv", 10),
            }
            .render()
            .unwrap()
        };
        let html = render(true, Some(TextEncoding::EucJp));
        for encoding in TextEncoding::ALL {
            assert!(html.contains(&format!("value=\"{}\"", encoding.label())));
        }
        assert!(html.contains("could not be read as EUC-JP"));
        assert!(!render(true, None).contains("could not be read as"));
        assert!(!render(false, None).contains("name=\"encoding\""));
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
            can_trash: true,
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
    fn image_neighbors_follow_the_file_list() {
        let files = || {
            let mut files: Vec<_> = [
                "c.png", "B.jpg", "a.png", "b.mov", "b.dng", ".b.png", "b.txt",
            ]
            .map(|name| file(name, 10))
            .into();
            files.push(crate::models::FileEntry {
                is_dir: true,
                ..file("album.png", 0)
            });
            files
        };
        let neighbors = |rel_path, converts_images| {
            let (previous, next) = image_neighbors(files(), rel_path, converts_images);
            let path =
                |file: Option<_>| file.map_or(String::new(), |file: FileEntry| file.rel_path);
            (path(previous), path(next))
        };
        let expect = |previous: &str, next: &str| (previous.to_string(), next.to_string());
        assert_eq!(neighbors("a.png", false), expect("", "B.jpg"));
        assert_eq!(neighbors("B.jpg", false), expect("a.png", "c.png"));
        assert_eq!(neighbors("c.png", false), expect("B.jpg", ""));
        assert_eq!(neighbors("B.jpg", true), expect("b.dng", "c.png"));
        assert_eq!(neighbors("missing.png", false), expect("", ""));
        assert_eq!(
            image_neighbors(vec![file("a.png", 10)], "a.png", false),
            (None, None)
        );
    }

    #[tokio::test]
    async fn image_page_links_to_allowed_neighbors() {
        let server = crate::app_state::TestApp::new();
        std::fs::create_dir(server.path("my album")).unwrap();
        for name in ["a #1?.png", "b.png", "c.png", "d.png"] {
            std::fs::write(server.path("my album").join(name), "image").unwrap();
        }
        let acl = server.path(crate::models::home::USER_DATA_DIR);
        std::fs::write(acl.join("acl/base.acl"), "rw /**\n- /my album/c.png\n").unwrap();
        let response = get(
            State(server.app.clone()),
            Path(("alice".into(), "my album/b.png".into())),
            Query(BlobQuery {
                edit: false,
                encoding: None,
                preview: false,
            }),
            RequestContext {
                csr: false,
                nonce: "test".into(),
            },
            server.session().await,
            OriginalUri(axum::http::Uri::from_static("/alice/blob/b.png")),
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let html = String::from_utf8(body.unwrap().to_vec()).unwrap();
        assert!(html.contains("/alice/blob/my%20album/a%20%231%3F.png"));
        assert!(html.contains("/alice/blob/my%20album/d.png"));
        assert!(!html.contains("c.png"));
    }

    #[test]
    fn image_after_trash_is_the_next_or_else_the_previous() {
        let after = |previous: Option<&str>, next: Option<&str>| {
            let ctx = RequestContext {
                csr: false,
                nonce: "test".into(),
            };
            let page = Page {
                previous_image: previous.map(|name| file(name, 10)),
                next_image: next.map(|name| file(name, 10)),
                ..Page::new(ctx, "alice".into(), file("b.png", 10))
            };
            page.image_after_trash().map(|file| file.name.clone())
        };
        assert_eq!(after(Some("a.png"), Some("c.png")).unwrap(), "c.png");
        assert_eq!(after(Some("a.png"), None).unwrap(), "a.png");
        assert_eq!(after(None, None), None);
    }

    #[test]
    fn images_are_converted_only_when_possible() {
        let large = MAX_UNSCALED_SIZE + 1;
        for (name, size, converts_images, view, route) in [
            ("a.heic", 1024, true, View::Media, Some("preview")),
            ("a.heic", 1024, false, View::Media, Some("raw")),
            ("a.DNG", 1024, true, View::Media, Some("preview")),
            ("a.dng", 1024, false, View::Download, None),
            // This has no known MIME type.
            ("a.3fr", 1024, true, View::Media, Some("preview")),
            ("a.png", 1024, true, View::Media, Some("raw")),
            ("a.png", large, true, View::Media, Some("preview")),
            ("a.JPG", large, false, View::Media, Some("raw")),
            ("a.tif", 1024, true, View::Media, Some("preview")),
            ("a.TIFF", 1024, false, View::Media, Some("raw")),
            ("a.gif", large, true, View::Media, Some("raw")),
            ("a.svg", large, true, View::Media, Some("raw")),
            ("a.mov", 1024, true, View::Media, None),
        ] {
            let ctx = RequestContext {
                csr: false,
                nonce: "test".into(),
            };
            assert_eq!(view_for(&file(name, size), false, converts_images), view);
            let page = Page {
                converts_images,
                ..Page::new(ctx, "alice".into(), file(name, size))
            };
            assert_eq!(page.image_route(), route, "{name}");
            let html = page.render().unwrap();
            assert_eq!(
                html.contains(&format!("/alice/preview/{name}")),
                route == Some("preview"),
                "{name}"
            );
        }
    }

    #[test]
    fn media_urls_escape_special_characters() {
        for name in ["a #1?.mov", "a #1?.mp3", "a #1?.png", "a #1?.pdf"] {
            let html = preview(name, "", false);
            let extension = name.rsplit_once('.').unwrap().1;
            assert!(
                html.contains(&format!("src=\"/alice/raw/a%20%231%3F.{extension}\"")),
                "{name}"
            );
        }
    }

    #[test]
    fn next_image_is_loaded_from_the_route_that_shows_it() {
        let large = MAX_UNSCALED_SIZE + 1;
        for (name, size, url) in [
            ("b #1.jpg", large, "/alice/preview/b%20%231.jpg?size=1600"),
            ("b.heic", 1024, "/alice/preview/b.heic?size=1600"),
            ("b.png", 1024, "/alice/raw/b.png"),
        ] {
            let ctx = RequestContext {
                csr: false,
                nonce: "test".into(),
            };
            let page = Page {
                converts_images: true,
                next_image: Some(file(name, size)),
                ..Page::new(ctx, "alice".into(), file("a.png", 1024))
            };
            assert!(page.render().unwrap().contains(url), "{name}");
        }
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

    #[test]
    fn thumbnails_are_never_large_files() {
        for (name, size, converts_images, route) in [
            ("a.jpg", MAX_UNSCALED_THUMBNAIL_SIZE, true, Some("raw")),
            (
                "a.jpg",
                MAX_UNSCALED_THUMBNAIL_SIZE + 1,
                true,
                Some("preview"),
            ),
            ("a.jpg", MAX_UNSCALED_SIZE, false, Some("raw")),
            ("a.jpg", MAX_UNSCALED_SIZE + 1, false, None),
            ("a.svg", 1024, true, Some("raw")),
            ("a.gif", MAX_UNSCALED_SIZE + 1, true, None),
            ("a.heic", 1024, true, Some("preview")),
            ("a.heic", 1024, false, None),
            ("a.txt", 1024, true, None),
        ] {
            let route_found = thumbnail_route(&file(name, size), converts_images);
            assert_eq!(route_found, route, "{name} {size} {converts_images}");
        }
        let directory = crate::models::FileEntry {
            is_dir: true,
            ..file("album.png", 0)
        };
        assert_eq!(thumbnail_route(&directory, true), None);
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
            can_trash: false,
            converts_images: false,
            previous_image: None,
            next_image: None,
            choose_encoding: false,
            failed_encoding: None,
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
            can_trash: false,
            converts_images: false,
            previous_image: None,
            next_image: None,
            choose_encoding: false,
            failed_encoding: None,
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

    #[tokio::test]
    async fn preview_pages_offer_trash_only_for_writable_files() {
        let server = crate::app_state::TestApp::new();
        let names = [
            "a.png", "b.pdf", "c.txt", "d.md", "e.zip", "f.mp3", "g.docx",
        ];
        for directory in ["my docs", "locked"] {
            std::fs::create_dir(server.path(directory)).unwrap();
            for name in names {
                std::fs::write(server.path(directory).join(name), "content").unwrap();
            }
        }
        let acl = server.path(crate::models::home::USER_DATA_DIR);
        std::fs::write(acl.join("acl/base.acl"), "rw /**\nr /locked/**\n").unwrap();
        for (directory, writable) in [("my docs", true), ("locked", false)] {
            for name in names {
                let response = get(
                    State(server.app.clone()),
                    Path(("alice".into(), format!("{directory}/{name}"))),
                    Query(BlobQuery {
                        edit: false,
                        encoding: None,
                        preview: true,
                    }),
                    RequestContext {
                        csr: false,
                        nonce: "test".into(),
                    },
                    server.session().await,
                    OriginalUri(axum::http::Uri::from_static("/alice/blob/file")),
                )
                .await
                .unwrap();
                let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
                let html = String::from_utf8(body.unwrap().to_vec()).unwrap();
                let action = format!("/alice/actions/trash/{}", urlencoding::encode(directory));
                assert!(html.contains(&action), "{directory}/{name}");
                let label = format!("\"Move {name} to the trash\"");
                assert_eq!(html.contains(&label), writable, "{directory}/{name}");
            }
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
    async fn save_rejects_invalid_requests_before_accessing_files() {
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
    async fn save_rejects_changes_made_since_the_editor_opened() {
        let server = crate::app_state::TestApp::new();
        let session = server.session().await;
        session.insert("text_csrf", "token").await.unwrap();
        let disk = server.path("a.txt");
        let send = async |source: &str, etag: &str| {
            let form = Save {
                csrf: "token".into(),
                source: source.into(),
                encoding: "utf-8".into(),
                etag: etag.into(),
            };
            let response = save(
                State(server.app.clone()),
                Path(("alice".into(), "a.txt".into())),
                OriginalUri(axum::http::Uri::from_static("/alice/blob/a.txt")),
                session.clone(),
                Ok(Form(form)),
            )
            .await
            .into_response();
            let etag = response.headers().get(header::ETAG);
            let etag = etag.map(|etag| etag.to_str().unwrap().to_owned());
            (response.status().as_u16(), etag.unwrap_or_default())
        };

        std::fs::write(&disk, "opened").unwrap();
        let home = server.app.homes.open("alice", "web").unwrap();
        let opened = home.stat_file(FilePath::new("a.txt")).await.unwrap();
        std::fs::write(&disk, "changed on disk").unwrap();
        for etag in [opened.etag.as_deref().unwrap(), ""] {
            assert_eq!(send("edited", etag).await.0, 412);
            assert_eq!(std::fs::read_to_string(&disk).unwrap(), "changed on disk");
        }

        let (status, etag) = send("edited", "*").await;
        assert_eq!(status, 200);
        assert_eq!(std::fs::read_to_string(&disk).unwrap(), "edited");
        assert_eq!(send("edited again", &etag).await.0, 200);
        assert_eq!(std::fs::read_to_string(&disk).unwrap(), "edited again");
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
                etag: "*".into(),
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
            etag: "*".into(),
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
        assert_eq!(view_for(&directory, false, true), View::Directory);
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
            ("photo.HEIC", big, false, View::Media),
            ("photo.nef", big, false, View::Download),
        ] {
            assert_eq!(view_for(&file(name, size), preview, false), view, "{name}");
        }
    }
}
