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
    fn parent_directory(&self) -> &str {
        self.file
            .rel_path
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
    }
}

pub async fn get(
    State(app): State<AppState>,
    Path((_, rel_path)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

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

            assert!(html.contains("class=\"browser-shell\""));
            assert!(html.contains("id=\"browse-sidebar\""));
            assert!(html.contains("class=\"browser-main blob-page\""));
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
