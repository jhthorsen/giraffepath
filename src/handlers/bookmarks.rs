use crate::helpers::*;
use std::path::Path as FsPath;

pub async fn add(
    State(app): State<AppState>,
    Path((_, rel_path)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    ssh.modify_bookmarks(FsPath::new(&rel_path), true).await?;
    let parent = FsPath::new(&rel_path)
        .parent()
        .filter(|path| !path.as_os_str().is_empty());
    let browse_url = match parent {
        Some(path) => format!(
            "/{}/browse/{}",
            urlencoding::encode(&username),
            urlencoding::encode(&path.to_string_lossy())
        ),
        None => format!("/{}/browse", urlencoding::encode(&username)),
    };
    Ok(Redirect::to(&browse_url).into_response())
}

pub async fn remove(
    State(app): State<AppState>,
    Path((_, rel_path)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    ssh.modify_bookmarks(FsPath::new(&rel_path), false).await?;
    let parent = FsPath::new(&rel_path)
        .parent()
        .filter(|path| !path.as_os_str().is_empty());
    let browse_url = match parent {
        Some(path) => format!(
            "/{}/browse/{}",
            urlencoding::encode(&username),
            urlencoding::encode(&path.to_string_lossy())
        ),
        None => format!("/{}/browse", urlencoding::encode(&username)),
    };
    Ok(Redirect::to(&browse_url).into_response())
}
