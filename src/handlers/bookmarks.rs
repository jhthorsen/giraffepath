use crate::helpers::*;
use std::path::Path as FsPath;

#[derive(Deserialize)]
pub struct BookmarkQuery {
    return_to: Option<String>,
}

pub async fn add(
    State(app): State<AppState>,
    Path((_, rel_path)): Path<(String, String)>,
    Query(params): Query<BookmarkQuery>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    ssh.modify_bookmarks(FsPath::new(&rel_path), true).await?;
    Ok(Redirect::to(&bookmark_return_url(
        &username,
        &rel_path,
        params.return_to.as_deref(),
    ))
    .into_response())
}

pub async fn remove(
    State(app): State<AppState>,
    Path((_, rel_path)): Path<(String, String)>,
    Query(params): Query<BookmarkQuery>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    ssh.modify_bookmarks(FsPath::new(&rel_path), false).await?;
    Ok(Redirect::to(&bookmark_return_url(
        &username,
        &rel_path,
        params.return_to.as_deref(),
    ))
    .into_response())
}

fn bookmark_return_url(username: &str, rel_path: &str, return_to: Option<&str>) -> String {
    if let Some(return_to) = return_to {
        let search_prefix = format!("/{}/search", urlencoding::encode(username));
        if return_to == search_prefix || return_to.starts_with(&format!("{search_prefix}?")) {
            return return_to.to_string();
        }
    }

    let parent = FsPath::new(rel_path)
        .parent()
        .filter(|path| !path.as_os_str().is_empty());
    match parent {
        Some(path) => format!(
            "/{}/browse/{}",
            urlencoding::encode(username),
            urlencoding::encode(&path.to_string_lossy())
        ),
        None => format!("/{}/browse", urlencoding::encode(username)),
    }
}
