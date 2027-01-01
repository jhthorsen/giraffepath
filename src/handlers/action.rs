use crate::helpers::*;
use std::path::{Path as FsPath, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionFormAction {
    Copy,
    MakeDir,
    MoveTo,
    Restore,
    Trash,
}

#[derive(Deserialize)]
pub struct ActionForm {
    id: Vec<String>,
    #[serde(default)]
    name: Vec<String>,
    #[serde(default)]
    return_to: Option<String>,
}

pub async fn action(
    State(app): State<AppState>,
    Path((username, action, rel_dir)): Path<(String, ActionFormAction, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<ActionForm>,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    if !rel_dir.is_empty() {
        valid_path(PathBuf::from(&rel_dir).as_path())?;
    }

    if !matches!(&action, ActionFormAction::Trash) && form.id.len() != form.name.len() {
        return Err(err(StatusCode::BAD_REQUEST, "Mismatch between id and name"));
    }

    let rel_path = PathBuf::from(&rel_dir);
    match &action {
        ActionFormAction::Copy | ActionFormAction::MoveTo => {
            for (id, name) in form.id.iter().zip(&form.name) {
                valid_path(PathBuf::from(id).as_path())?;
                valid_path(PathBuf::from(name).as_path())?;
            }
        }
        ActionFormAction::MakeDir => {
            for name in &form.name {
                valid_path(&rel_path.join(name))?;
            }
        }
        ActionFormAction::Restore => {
            for id in &form.id {
                valid_path(PathBuf::from(id).as_path())?;
            }
        }
        ActionFormAction::Trash => {
            for id in &form.id {
                let path = PathBuf::from(id);
                valid_path(&path)?;
                if path.parent() != Some(rel_path.as_path()) {
                    return Err(err(
                        StatusCode::BAD_REQUEST,
                        "Trash path is outside the current directory",
                    ));
                }
            }
        }
    }

    // Checked before anything is changed.
    if let Some(return_to) = &form.return_to
        && !is_valid_return_url(&username, return_to)
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid return URL"));
    }

    let home = app.homes.open(&username, "web")?;
    match action {
        ActionFormAction::Copy => {
            for (id, name) in form.id.iter().zip(&form.name) {
                home.copy_to(&PathBuf::from(id), &PathBuf::from(name))
                    .await?;
            }
        }
        ActionFormAction::MakeDir => {
            for (_, name) in form.id.iter().zip(&form.name) {
                home.make_dir(&rel_path.join(name), 0o700).await?;
            }
        }
        ActionFormAction::MoveTo => {
            for (id, name) in form.id.iter().zip(&form.name) {
                home.move_to(&PathBuf::from(id), &PathBuf::from(name))
                    .await?;
            }
        }
        ActionFormAction::Restore => {
            for (id, _) in form.id.iter().zip(&form.name) {
                home.restore_from_trash(id).await?;
            }
        }
        ActionFormAction::Trash => {
            for id in &form.id {
                let path = PathBuf::from(id);
                home.send_to_trash(&path).await?;
            }
        }
    };

    if let Some(return_to) = form.return_to {
        return Ok(Redirect::to(&return_to).into_response());
    }

    super::browse::browse(State(app), Path((username, rel_dir)), ctx, session, url).await
}

pub async fn action_from_root(
    state: State<AppState>,
    Path((username, action_type)): Path<(String, ActionFormAction)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
    form: QsForm<ActionForm>,
) -> HttpResult {
    self::action(
        state,
        Path((username, action_type, String::new())),
        ctx,
        session,
        url,
        form,
    )
    .await
}

/// Whether this is the search page, or the page of a file, of this user.
fn is_valid_return_url(username: &str, url: &str) -> bool {
    let home = format!("/{}/", urlencoding::encode(username));
    let Some(page) = url.strip_prefix(&home) else {
        return false;
    };
    if let Some(rel_path) = page.strip_prefix("blob/") {
        return urlencoding::decode(rel_path)
            .is_ok_and(|rel_path| valid_path(FsPath::new(&*rel_path)).is_ok());
    }
    page == "search" || page.starts_with("search?")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_urls_stay_in_the_pages_of_the_user() {
        for url in [
            "/alice/search",
            "/alice/search?q=a",
            "/alice/blob/my%20album/b%20%231.png",
        ] {
            assert!(is_valid_return_url("alice", url), "{url}");
        }
        for url in [
            "",
            "https://example.com/alice/blob/a.png",
            "//example.com/alice/blob/a.png",
            "/bob/blob/a.png",
            "/alice/blob/",
            "/alice/blob/../../bob/blob/a.png",
            "/alice/blob/%2E%2E/a.png",
            "/alice/searching",
            "/alice/trash",
        ] {
            assert!(!is_valid_return_url("alice", url), "{url}");
        }
    }

    #[tokio::test]
    async fn trash_returns_to_the_given_page() {
        let server = crate::app_state::TestApp::new();
        let trash = async |name: &str, return_to: &str| {
            std::fs::write(server.path(name), "image").unwrap();
            action_from_root(
                State(server.app.clone()),
                Path(("alice".into(), ActionFormAction::Trash)),
                RequestContext {
                    csr: true,
                    nonce: "test".into(),
                },
                server.session().await,
                OriginalUri(axum::http::Uri::from_static("/alice/actions/trash/")),
                QsForm(ActionForm {
                    id: vec![name.into()],
                    name: Vec::new(),
                    return_to: Some(return_to.into()),
                }),
            )
            .await
        };
        let response = trash("a.png", "/alice/blob/b.png").await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()["location"], "/alice/blob/b.png");
        assert!(!server.path("a.png").exists());

        let error = trash("c.png", "https://example.com/").await.unwrap_err();
        assert_eq!(error.status_code(), StatusCode::BAD_REQUEST);
        assert!(server.path("c.png").exists());
    }
}
