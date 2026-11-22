use crate::helpers::*;

#[derive(Template)]
#[template(path = "account/index.html")]
struct Account {
    breadcrumbs: Vec<super::Breadcrumb>,
    ctx: RequestContext,
    username: String,
}

pub async fn index(
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    ctx: RequestContext,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let page = Account {
        breadcrumbs: vec![super::Breadcrumb::link(
            "account",
            format!("/{}/account", urlencoding::encode(&username)),
        )],
        ctx,
        username,
    };
    Ok(Html(page.render()?).into_response())
}
