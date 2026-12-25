use crate::helpers::*;
use crate::models::acl::Access;
use std::collections::HashSet;
use std::path::{Path as FsPath, PathBuf};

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
    upload_csrf: String,
    /// Whether files and folders can be added to the directory.
    can_create: bool,
    /// Listed entries that cannot be changed, shown with a padlock.
    read_only_paths: HashSet<String>,
}

pub async fn browse(
    State(app): State<AppState>,
    Path((username, rel_dir)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let upload_csrf = get_or_create_csrf_token(
        &session,
        "upload_csrf",
        "Unable to initialize upload session",
    )
    .await?;
    if !rel_dir.is_empty() {
        valid_path(PathBuf::from(&rel_dir).as_path())?;
    }

    let home = app.homes.open(&username, "web")?;
    let bookmarks = home.read_bookmarks().await.unwrap_or_default();
    let bookmarked_paths = bookmarks;
    let mut files = home.read_dir(&PathBuf::from(&rel_dir)).await?;
    files.sort_by(|a, b| (b.is_dir, a.name.to_lowercase()).cmp(&(a.is_dir, b.name.to_lowercase())));

    let files: Vec<_> = files
        .into_iter()
        .filter(|f| !f.name.starts_with('.'))
        .collect();
    let read_only_paths = files
        .iter()
        .filter(|file| !home.can_access(FsPath::new(&file.rel_path), Access::Write))
        .map(|file| file.rel_path.clone())
        .collect();
    // Creating checks the new path, and a rule may cover the contents but not the directory.
    let can_create = home.can_access(&FsPath::new(&rel_dir).join("New folder"), Access::Write);
    let summary = crate::models::file_entry::FileSummary::from_entries(files.iter());

    let page = Page {
        username,
        ctx,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_dir),
        rel_dir,
        bookmarked_paths,
        upload_csrf,
        can_create,
        read_only_paths,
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
