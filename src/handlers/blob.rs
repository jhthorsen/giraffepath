use crate::helpers::*;
use std::path::PathBuf;

#[derive(Template)]
#[template(path = "blob/index.html")]
pub struct Page {
    ctx: RequestContext,
    username: String,
    breadcrumbs: Vec<super::Breadcrumb>,
    content: String,
    file: crate::models::FileEntry,
}

impl Page {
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
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    valid_path(PathBuf::from(&rel_path).as_path())?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let (file, content) = ssh
        .read_small_file(&PathBuf::from(&rel_path), 1024 * 1024)
        .await?;

    let page = Page {
        username,
        ctx,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_path),
        content: String::from_utf8_lossy(&content).to_string(),
        file,
    };

    Ok(Html(page.render()?).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(name: &str, content: &str, csr: bool) -> String {
        Page {
            ctx: RequestContext {
                csr,
                nonce: "test".into(),
            },
            username: "alice".into(),
            breadcrumbs: Vec::new(),
            content: content.into(),
            file: crate::models::FileEntry {
                name: name.into(),
                rel_path: name.into(),
                ..Default::default()
            },
        }
        .render()
        .unwrap()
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

    #[test]
    fn other_text_previews_remain_escaped_source() {
        let html = preview(
            "notes.txt",
            "# Heading\n<script>unsafe-source()</script>",
            false,
        );
        assert!(!html.contains("<h1>Heading</h1>"));
        assert!(html.contains("&#60;script&#62;unsafe-source()&#60;/script&#62;"));
        assert!(html.contains("data-ext=\"txt\""));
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
                breadcrumbs: super::super::Breadcrumb::make_breadcrumbs("notes.txt"),
                content: "Preview text".into(),
                file: crate::models::FileEntry {
                    name: "notes.txt".into(),
                    rel_path: "notes.txt".into(),
                    ..Default::default()
                },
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
    fn preview_links_to_nested_parent_directory() {
        let page = Page {
            ctx: RequestContext {
                csr: false,
                nonce: "test".into(),
            },
            username: "alice".into(),
            breadcrumbs: Vec::new(),
            content: String::new(),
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
}
