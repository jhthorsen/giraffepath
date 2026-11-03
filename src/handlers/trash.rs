use crate::helpers::*;
use crate::models::TrashInfo;
use std::path::Path as FsPath;

#[derive(Template)]
#[template(path = "trash/index.html")]
pub struct Page {
    pub ctx: RequestContext,
    pub username: String,
    pub items: Vec<TrashInfo>,
    pub breadcrumbs: Vec<super::Breadcrumb>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum TrashOperation {
    Delete,
    Restore,
}

#[derive(Deserialize)]
pub(super) struct TrashForm {
    operation: TrashOperation,
    #[serde(default)]
    id: Vec<String>,
}

pub async fn action(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<TrashForm>,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    for id in &form.id {
        valid_trash_id(id)?;
    }
    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    match form.operation {
        TrashOperation::Delete => {
            for id in &form.id {
                ssh.delete_from_trash(id).await?;
            }
        }
        TrashOperation::Restore => {
            for id in &form.id {
                ssh.restore_from_trash(id).await?;
            }
        }
    }
    Ok(Redirect::to(&format!("/{}/trash", urlencoding::encode(&username))).into_response())
}

pub async fn index(
    State(app): State<AppState>,
    Path(username): Path<String>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let mut items = ssh.read_trash().await?;
    items.sort_by(|a, b| {
        b.deletion_date
            .cmp(&a.deletion_date)
            .then_with(|| a.file.name.cmp(&b.file.name))
    });
    Ok(Html(
        Page {
            ctx,
            username,
            items,
            breadcrumbs: Vec::new(),
        }
        .render()?,
    )
    .into_response())
}

fn valid_trash_id(id: &str) -> Result<(), ErrorTemplate> {
    let mut components = FsPath::new(id).components();
    if id.is_empty()
        || !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        Err(err(StatusCode::BAD_REQUEST, "Invalid trash item"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_ids_must_be_single_path_components() {
        for id in ["", ".", "..", "../secret", "folder/item", "/etc/passwd"] {
            assert!(valid_trash_id(id).is_err(), "{id}");
        }
        assert!(valid_trash_id("report.txt").is_ok());
    }
}
