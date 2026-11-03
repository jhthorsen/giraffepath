use crate::helpers::*;
use crate::models::acl::Access;
use std::{collections::HashSet, path::PathBuf};

#[derive(Template)]
#[template(path = "browse/index.html")]
pub struct Page {
    ctx: RequestContext,
    username: String,
    breadcrumbs: Vec<super::Breadcrumb>,
    files: Vec<crate::models::FileEntry>,
    summary: crate::models::file_entry::FileSummary,
    rel_dir: String,
    bookmarked_paths: Vec<String>,
    denied_directories: HashSet<String>,
}

pub async fn browse(
    State(app): State<AppState>,
    Path((username, rel_dir)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    if !rel_dir.is_empty() {
        valid_path(PathBuf::from(&rel_dir).as_path())?;
    }

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let bookmarks = ssh.read_bookmarks().await.unwrap_or_default();
    let bookmarked_paths = bookmarks;
    let mut files = ssh.read_dir(&PathBuf::from(&rel_dir)).await?;
    files.sort_by(|a, b| (b.is_dir, a.name.to_lowercase()).cmp(&(a.is_dir, b.name.to_lowercase())));

    let files: Vec<_> = files
        .into_iter()
        .filter(|f| !f.name.starts_with('.'))
        .collect();
    let denied_directories = files
        .iter()
        .filter(|file| {
            file.is_dir && !ssh.can_access(PathBuf::from(&file.rel_path).as_path(), Access::ReadDir)
        })
        .map(|file| file.rel_path.clone())
        .collect();
    let summary = crate::models::file_entry::FileSummary::from_entries(files.iter());

    let page = Page {
        username,
        ctx,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_dir),
        rel_dir,
        bookmarked_paths,
        denied_directories,
        files,
        summary,
    };

    Ok(Html(page.render()?).into_response())
}

pub async fn browse_from_root(
    state: State<AppState>,
    Path(username): Path<String>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    browse(state, Path((username, String::new())), ctx, session, url).await
}

#[cfg(test)]
mod template_tests {
    use super::*;

    #[test]
    fn browser_shell_renders_navigation_actions_and_summary() {
        for csr in [false, true] {
            let html = Page {
                ctx: RequestContext {
                    csr,
                    nonce: "test".into(),
                },
                username: "alice".into(),
                breadcrumbs: Vec::new(),
                files: Vec::new(),
                summary: Default::default(),
                rel_dir: String::new(),
                bookmarked_paths: Vec::new(),
            }
            .render()
            .unwrap();

            assert!(html.contains("class=\"browser-shell\""));
            assert!(html.contains("id=\"browser_paste_form\""));
            assert!(html.contains("id=\"browse-sidebar\""));
            assert!(html.contains("data-src=\"/alice/bookmarks?sidebar=true\""));
            assert!(html.contains("class=\"browser-summary\""));
            assert!(html.contains("This directory is empty."));
            assert_eq!(html.matches("id=\"breadcrumbs\"").count(), 1);
        }
    }
}
