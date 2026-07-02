use crate::helpers::*;
use std::path::PathBuf;

#[derive(Template)]
#[template(path = "blob/index.html")]
pub struct Page {
    ctx: RequestContext,
    username: String,
    breadcrumbs: Vec<super::Breadcrumb>,
    content: String,
    file: crate::models::FileEntry,
}

pub async fn get(
    State(app): State<AppState>,
    Path((_, rel_path)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    let (file, content) = ssh
        .read_small_file(&PathBuf::from(&rel_path), 1024 * 1024)
        .await?;

    let page = Page {
        username,
        ctx,
        breadcrumbs: super::Breadcrumb::make_breadcrumbs(&rel_path),
        content: String::from_utf8_lossy(&content).to_string(),
        file,
    };

    Ok(Html(page.render()?).into_response())
}
