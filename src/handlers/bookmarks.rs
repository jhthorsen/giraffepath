use crate::helpers::*;
use crate::models::acl::Access;
use crate::models::home::UserHome;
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
    bookmarks: Vec<SidebarLocation>,
}

pub struct SidebarLocation {
    is_dir: bool,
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

    let home = app.homes.open(&username, "web")?;
    let mut common_locations = Vec::new();
    for name in [
        "Desktop",
        "Documents",
        "Downloads",
        "Music",
        "Pictures",
        "Videos",
    ] {
        if home
            .stat(FsPath::new(name))
            .await
            .is_ok_and(|entry| entry.is_dir)
        {
            common_locations.push(SidebarLocation {
                is_dir: true,
                name: name.to_string(),
                rel_path: name.to_string(),
            });
        }
    }

    let bookmarks = bookmarked_locations(&home).await;
    let sidebar = Sidebar {
        username,
        common_locations,
        bookmarks,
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

    let home = app.homes.open(&username, "web")?;
    home.modify_bookmarks(FsPath::new(&rel_path), true).await?;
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

    let home = app.homes.open(&username, "web")?;
    home.modify_bookmarks(FsPath::new(&rel_path), false).await?;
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

/// The bookmarked files and directories that exist and that the user may open.
async fn bookmarked_locations(home: &UserHome) -> Vec<SidebarLocation> {
    let mut locations = Vec::new();
    for rel_path in home.read_bookmarks().await.unwrap_or_default() {
        let path = FsPath::new(&rel_path);
        if valid_path(path).is_err() {
            continue;
        }
        if let Ok(entry) = home.stat_entry(path).await
            && home.can_access(
                path,
                if entry.is_dir {
                    Access::ReadDir
                } else {
                    Access::ReadFile
                },
            )
        {
            locations.push(SidebarLocation {
                is_dir: entry.is_dir,
                name: entry.name,
                rel_path,
            });
        }
    }
    locations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::home::Homes;
    use std::fs;

    #[tokio::test]
    async fn bookmarked_files_and_directories_are_listed_when_they_can_be_opened() {
        let root = std::env::temp_dir().join(format!(
            "giraffepath-bookmarks-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir_all(root.join("alice/.config/giraffepath/acl")).unwrap();
        let alice = root.join("alice").canonicalize().unwrap();
        fs::create_dir_all(alice.join("docs")).unwrap();
        fs::write(
            alice.join(".config/giraffepath/acl/base.acl"),
            "rw /docs\nrw /notes.md\nrw /gone.md\n",
        )
        .unwrap();
        fs::write(alice.join("notes.md"), "n").unwrap();
        fs::write(alice.join("private.md"), "p").unwrap();
        let uris: String = ["docs", "notes.md", "private.md", "gone.md"]
            .iter()
            .map(|name| format!("file://{}\n", alice.join(name).display()))
            .collect();
        fs::create_dir_all(alice.join(".config/gtk-3.0")).unwrap();
        fs::write(alice.join(".config/gtk-3.0/bookmarks"), uris).unwrap();

        let homes = Homes::new(&root, &root.join("data"), false);
        let locations = bookmarked_locations(&homes.open("alice", "web").unwrap()).await;
        let _ = fs::remove_dir_all(&root);

        let found: Vec<_> = locations
            .iter()
            .map(|location| (location.rel_path.as_str(), location.is_dir))
            .collect();
        assert_eq!(found, [("docs", true), ("notes.md", false)]);
    }

    #[test]
    fn sidebar_can_refresh_even_when_no_bookmarks_remain() {
        for paths in [vec!["Documents/projects"], vec![]] {
            let html = Sidebar {
                username: "alice".into(),
                common_locations: Vec::new(),
                bookmarks: paths
                    .iter()
                    .map(|path| SidebarLocation {
                        is_dir: true,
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
