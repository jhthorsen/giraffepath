use crate::helpers::*;

#[derive(Template)]
#[template(path = "blob/index.html")]
pub struct Page {
    ctx: RequestContext,
    username: String,
}

pub async fn get(ctx: RequestContext, session: Session, uri: OriginalUri) -> HttpResult {
    let Ok(Some(username)) = session.get("username").await else {
        return login(&uri);
    };

    let page = Page { ctx, username };
    Ok(Html(page.render()?).into_response())
}
