use crate::helpers::*;
use std::path::PathBuf;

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
}

pub async fn browse(
    State(app): State<AppState>,
    Path((_, rel_dir)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let bookmarks = ssh.read_bookmarks().await.unwrap_or_default();
    let bookmarked_paths = bookmarks;
    let mut files = ssh.read_dir(&PathBuf::from(&rel_dir)).await?;
    files.sort_by(|a, b| (b.is_dir, a.name.to_lowercase()).cmp(&(a.is_dir, b.name.to_lowercase())));

    let files: Vec<_> = files
        .into_iter()
        .filter(|f| !f.name.starts_with('.'))
        .collect();
    let summary = crate::models::file_entry::FileSummary::from_entries(files.iter());

    let page = Page {
        username,
        ctx,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_dir),
        rel_dir,
        bookmarked_paths,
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
