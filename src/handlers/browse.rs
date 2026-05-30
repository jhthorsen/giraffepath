use crate::helpers::*;

#[derive(Template)]
#[template(path = "browse/index.html")]
pub struct Page {
    ctx: RequestContext,
    rel_dir: String,
    username: String,
    files: Vec<crate::models::FileEntry>,
}

pub async fn directory(
    State(app): State<AppState>,
    Path((_, rel_dir)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let ssh = app.ssh_connection_pool.open(&username).await?;
    let page = Page {
        username,
        ctx,
        files: ssh.readdir(&rel_dir).await?,
        rel_dir,
    };

    Ok(Html(page.render()?).into_response())
}

pub async fn root(
    state: State<AppState>,
    Path(username): Path<String>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    directory(state, Path((username, String::new())), ctx, session, url).await
}
