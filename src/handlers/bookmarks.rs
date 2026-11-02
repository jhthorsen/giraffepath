use crate::helpers::*;
use std::path::Path as FsPath;

#[derive(Deserialize)]
pub struct BookmarkQuery {
    return_to: Option<String>,
}

#[derive(Template)]
#[template(path = "bookmarks/sidebar.html")]
pub struct Sidebar {
    username: String,
    common_locations: Vec<SidebarLocation>,
    bookmarked_directories: Vec<SidebarLocation>,
}

pub struct SidebarLocation {
    name: String,
    rel_path: String,
}

pub async fn sidebar(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let mut common_locations = Vec::new();
    for name in [
        "Desktop",
        "Documents",
        "Downloads",
        "Music",
        "Pictures",
        "Videos",
    ] {
        if ssh
            .stat(FsPath::new(name))
            .await
            .is_ok_and(|entry| entry.is_dir)
        {
            common_locations.push(SidebarLocation {
                name: name.to_string(),
                rel_path: name.to_string(),
            });
        }
    }

    let mut bookmarked_directories = Vec::new();
    for rel_path in ssh.read_bookmarks().await.unwrap_or_default() {
        if valid_path(FsPath::new(&rel_path)).is_err() {
            continue;
        }
        if let Ok(entry) = ssh.stat(FsPath::new(&rel_path)).await
            && entry.is_dir
        {
            bookmarked_directories.push(SidebarLocation {
                name: entry.name,
                rel_path,
            });
        }
    }

    let sidebar = Sidebar {
        username,
        common_locations,
        bookmarked_directories,
    };
    Ok(Html(sidebar.render()?).into_response())
}

pub async fn add(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    Query(params): Query<BookmarkQuery>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    valid_path(FsPath::new(&rel_path))?;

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
    Path((username, rel_path)): Path<(String, String)>,
    Query(params): Query<BookmarkQuery>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    valid_path(FsPath::new(&rel_path))?;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_can_refresh_even_when_no_bookmarks_remain() {
        for paths in [vec!["Documents/projects"], vec![]] {
            let html = Sidebar {
                username: "alice".into(),
                common_locations: Vec::new(),
                bookmarked_directories: paths
                    .iter()
                    .map(|path| SidebarLocation {
                        name: "projects".into(),
                        rel_path: (*path).into(),
                    })
                    .collect(),
            }
            .render()
            .unwrap();

            assert!(html.contains("on:load"));
            assert!(
                html.contains(
                    "on:refresh-bookmarks=\"ctx.fetch('/alice/bookmarks?sidebar=true')\""
                )
            );
            assert_eq!(html.contains(">projects</a>"), !paths.is_empty());
        }
    }
}
