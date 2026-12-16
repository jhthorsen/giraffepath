use crate::helpers::*;
use crate::models::acl::Acl;

const CSRF_KEY: &str = "account_csrf";

#[derive(Template)]
#[template(path = "acl/base.html")]
struct BaseAcl {
    breadcrumbs: Vec<super::Breadcrumb>,
    ctx: RequestContext,
    text: String,
    username: String,
}

#[derive(Template)]
#[template(path = "acl/edit.html")]
struct EditAcl {
    breadcrumbs: Vec<super::Breadcrumb>,
    connection_id: String,
    csrf_token: String,
    ctx: RequestContext,
    errors: Vec<String>,
    message: String,
    text: String,
    username: String,
}

#[derive(Deserialize)]
pub struct AclForm {
    csrf_token: String,
    text: String,
}

/// Read-only view of `base.acl`. Editing it from the web is intentionally unsupported,
/// because it is the ceiling for every other ACL.
pub async fn base(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    ctx: RequestContext,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let text = app
        .credentials
        .read_acl(&username, "base")
        .await
        .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "Could not read base ACL"))?;
    let page = BaseAcl {
        breadcrumbs: acl_breadcrumbs(&username, "base"),
        ctx,
        text,
        username,
    };
    Ok(Html(page.render()?).into_response())
}

pub async fn edit(
    State(app): State<AppState>,
    Path((username, connection_id)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    ctx: RequestContext,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let text = read_acl(&app, &username, &connection_id).await?;
    let page = edit_page(&session, ctx, username, connection_id, text).await?;
    Ok(Html(page.render()?).into_response())
}

pub async fn save(
    State(app): State<AppState>,
    Path((username, connection_id)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    ctx: RequestContext,
    QsForm(form): QsForm<AclForm>,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    verify_csrf(
        &session,
        CSRF_KEY,
        &form.csrf_token,
        "Invalid account form token. Reload the account page.",
    )
    .await?;
    // Unknown IDs get a 404 before anything is validated or written.
    read_acl(&app, &username, &connection_id).await?;

    let text = form.text.replace("\r\n", "\n");
    let mut page = edit_page(
        &session,
        ctx,
        username.clone(),
        connection_id.clone(),
        text.clone(),
    )
    .await?;
    match Acl::validate_text(&text) {
        Err(errors) => page.errors = errors,
        Ok(()) => {
            app.credentials
                .write_acl(&username, &connection_id, &text)
                .await
                .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "Could not save ACL"))?;
            page.message = "ACL saved. It applies to new requests immediately.".to_owned();
        }
    }
    Ok(Html(page.render()?).into_response())
}

async fn edit_page(
    session: &Session,
    ctx: RequestContext,
    username: String,
    connection_id: String,
    text: String,
) -> Result<EditAcl, ErrorTemplate> {
    let csrf_token =
        get_or_create_csrf_token(session, CSRF_KEY, "Could not initialize account form").await?;
    Ok(EditAcl {
        breadcrumbs: acl_breadcrumbs(&username, &connection_id),
        connection_id,
        csrf_token,
        ctx,
        errors: Vec::new(),
        message: String::new(),
        text,
        username,
    })
}

fn acl_breadcrumbs(username: &str, name: &str) -> Vec<super::Breadcrumb> {
    let account = format!("/{}/account", urlencoding::encode(username));
    let acl = format!("{account}/acl/{}", urlencoding::encode(name));
    vec![
        super::Breadcrumb::link("account", account),
        super::Breadcrumb::link(format!("{name}.acl"), acl),
    ]
}

async fn read_acl(
    app: &AppState,
    username: &str,
    connection_id: &str,
) -> Result<String, ErrorTemplate> {
    app.credentials
        .read_acl(username, connection_id)
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::InvalidInput => {
                err(StatusCode::BAD_REQUEST, "Invalid connection ID")
            }
            std::io::ErrorKind::NotFound => err(StatusCode::NOT_FOUND, "Unknown connection ID"),
            _ => err(StatusCode::INTERNAL_SERVER_ERROR, "Could not read ACL"),
        })
}
