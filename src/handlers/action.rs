use crate::helpers::*;
use std::path::PathBuf;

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

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    match action {
        ActionFormAction::Copy => {
            for (id, name) in form.id.iter().zip(&form.name) {
                ssh.copy_to(&PathBuf::from(id), &PathBuf::from(name))
                    .await?;
            }
        }
        ActionFormAction::MakeDir => {
            for (_, name) in form.id.iter().zip(&form.name) {
                ssh.make_dir(&rel_path.join(name), 0o700).await?;
            }
        }
        ActionFormAction::MoveTo => {
            for (id, name) in form.id.iter().zip(&form.name) {
                ssh.move_to(&PathBuf::from(id), &PathBuf::from(name))
                    .await?;
            }
        }
        ActionFormAction::Restore => {
            for (id, _) in form.id.iter().zip(&form.name) {
                ssh.restore_from_trash(id).await?;
            }
        }
        ActionFormAction::Trash => {
            for id in &form.id {
                let path = PathBuf::from(id);
                ssh.send_to_trash(&path).await?;
            }
        }
    };

    if let Some(return_to) = form.return_to {
        let search_prefix = format!("/{}/search", urlencoding::encode(&username));
        if return_to == search_prefix || return_to.starts_with(&format!("{search_prefix}?")) {
            return Ok(Redirect::to(&return_to).into_response());
        }
        return Err(err(StatusCode::BAD_REQUEST, "Invalid return URL"));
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
