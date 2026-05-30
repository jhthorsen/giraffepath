use crate::helpers::*;

#[derive(Template)]
#[template(path = "blob/index.html")]
pub struct Page {
    ctx: RequestContext,
    username: String,
    file: crate::models::FileEntry,
    content: String,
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

    let ssh = app.ssh_connection_pool.open(&username).await?;
    let (file, content) = ssh.readplain(&rel_path, 1024 * 1024).await?;

    let page = Page {
        username,
        ctx,
        file,
        content: String::from_utf8_lossy(&content).to_string(),
    };

    Ok(Html(page.render()?).into_response())
}
