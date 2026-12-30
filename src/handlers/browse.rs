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
    /// Shows thumbnails in a grid instead of a list.
    grid: bool,
    converts_images: bool,
}

impl Page {
    fn thumbnail_route(&self, file: &crate::models::FileEntry) -> Option<&'static str> {
        super::blob::thumbnail_route(file, self.converts_images)
    }

    fn thumbnail_size(&self) -> u32 {
        super::preview::THUMBNAIL_SIZE
    }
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
    let files = home.read_dir(&PathBuf::from(&rel_dir)).await?;
    let files = crate::models::file_entry::sort_for_listing(files);
    let read_only_paths = files
        .iter()
        .filter(|file| !home.can_access(FsPath::new(&file.rel_path), Access::Write))
        .map(|file| file.rel_path.clone())
        .collect();
    // Creating checks the new path, and a rule may cover the contents but not the directory.
    let can_create = home.can_access(&FsPath::new(&rel_dir).join("New folder"), Access::Write);
    let summary = crate::models::file_entry::FileSummary::from_entries(files.iter());

    let grid = shows_grid(&session, url.query()).await?;

    let page = Page {
        grid,
        converts_images: app.imagor.is_some(),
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

/// Whether to show a grid. `?view=grid` and `?view=list` are remembered for the session.
async fn shows_grid(session: &Session, query: Option<&str>) -> Result<bool, ErrorTemplate> {
    let failed = |_| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to access the session",
        )
    };
    let grid = match query {
        Some("view=grid") => true,
        Some("view=list") => false,
        _ => {
            let saved = session.get("browse_grid").await.map_err(failed)?;
            return Ok(saved.unwrap_or(false));
        }
    };
    session.insert("browse_grid", grid).await.map_err(failed)?;
    Ok(grid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_view_is_remembered_in_the_session() {
        let server = crate::app_state::TestApp::new();
        std::fs::write(server.path("a #1.png"), "image").unwrap();
        let session = server.session().await;
        for (uri, thumbnail) in [
            ("/alice/browse", false),
            ("/alice/browse?view=grid", true),
            ("/alice/browse", true),
            ("/alice/browse?view=other", true),
            ("/alice/browse?view=list", false),
            ("/alice/browse", false),
        ] {
            let response = browse(
                State(server.app.clone()),
                Path(("alice".into(), String::new())),
                RequestContext {
                    csr: false,
                    nonce: "test".into(),
                },
                session.clone(),
                OriginalUri(axum::http::Uri::from_static(uri)),
            )
            .await
            .unwrap();
            let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
            let html = String::from_utf8(body.unwrap().to_vec()).unwrap();
            assert!(html.contains("/alice/blob/a%20%231.png"), "{uri}");
            let found = html.contains("src=\"/alice/raw/a%20%231.png\"");
            assert_eq!(found, thumbnail, "{uri}");
        }
    }
}
