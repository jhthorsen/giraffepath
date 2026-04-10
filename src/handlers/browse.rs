use crate::helpers::*;

#[derive(Template)]
#[template(path = "browse/index.html")]
pub struct Page {
    ctx: RequestContext,
    rel_dir: String,
    username: String,
}

pub async fn directory(
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
    Path((_, rel_dir)): Path<(String, String)>,
) -> HttpResult {
    let Ok(Some(username)) = session.get("username").await else {
        return login(&url);
    };

    let page = Page {
        username,
        ctx,
        rel_dir,
    };

    Ok(Html(page.render()?).into_response())
}

pub async fn root(
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
    Path(username): Path<String>,
) -> HttpResult {
    directory(ctx, session, url, Path((username, String::new()))).await
}
