use crate::helpers::*;
use crate::models::credentials::AppCredential;

const CSRF_KEY: &str = "account_csrf";

#[derive(Template)]
#[template(path = "app_credentials/index.html")]
struct CredentialsSection {
    username: String,
    csrf_token: String,
    credentials: Vec<AppCredential>,
    password: String,
    connection_id: String,
    message: String,
}

impl CredentialsSection {
    async fn load(
        app: &AppState,
        session: &Session,
        username: String,
    ) -> Result<Self, ErrorTemplate> {
        let credentials = app.credentials.list(&username).await.map_err(|_| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load credentials",
            )
        })?;
        let csrf_token =
            get_or_create_csrf_token(session, CSRF_KEY, "Could not initialize account form")
                .await?;
        Ok(Self {
            username,
            csrf_token,
            credentials,
            password: String::new(),
            connection_id: String::new(),
            message: String::new(),
        })
    }
}

#[derive(Deserialize)]
pub struct CredentialForm {
    connection_id: String,
    csrf_token: String,
}

pub async fn create(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<CredentialForm>,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    verify_csrf(
        &session,
        CSRF_KEY,
        &form.csrf_token,
        "Invalid account form token. Reload the account page.",
    )
    .await?;
    let result = app.credentials.create(&username, &form.connection_id).await;
    let (password, message) = match result {
        Ok(password) => (password, String::new()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists =>
            (String::new(), "That connection ID already exists. Choose another ID.".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidInput =>
            (String::new(), "Use 1–64 lowercase letters, digits, underscores or hyphens, starting with a letter or digit.".to_owned()),
        Err(_) => return Err(err(StatusCode::INTERNAL_SERVER_ERROR, "Could not save credential")),
    };
    let mut section = CredentialsSection::load(&app, &session, username).await?;
    section.connection_id = form.connection_id;
    section.password = password;
    section.message = message;
    Ok(Html(section.render()?).into_response())
}

pub async fn delete(
    State(app): State<AppState>,
    Path((username, connection_id)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<CredentialForm>,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    verify_csrf(
        &session,
        CSRF_KEY,
        &form.csrf_token,
        "Invalid account form token. Reload the account page.",
    )
    .await?;
    let task_app = app.clone();
    let task_username = username.clone();
    // Do not leave the connection cached if the request is cancelled during revocation.
    tokio::spawn(async move {
        let _lifecycle = task_app.ssh_connection_lifecycle.write().await;
        task_app
            .credentials
            .delete(&task_username, &connection_id)
            .await?;
        task_app
            .ssh_connection_pool
            .close(&task_username, &format!("app_{connection_id}"))
            .await;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(std::io::Error::other)
    .and_then(|result| result)
    .map_err(|error| credential_error(&error, "Could not delete credential"))?;
    let mut section = CredentialsSection::load(&app, &session, username).await?;
    section.message = "Credential deleted.".to_owned();
    Ok(Html(section.render()?).into_response())
}

pub async fn index(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let section = CredentialsSection::load(&app, &session, username).await?;
    Ok(Html(section.render()?).into_response())
}

pub async fn regenerate(
    State(app): State<AppState>,
    Path((username, connection_id)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<CredentialForm>,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    verify_csrf(
        &session,
        CSRF_KEY,
        &form.csrf_token,
        "Invalid account form token. Reload the account page.",
    )
    .await?;
    let password = app
        .credentials
        .regenerate(&username, &connection_id)
        .await
        .map_err(|error| credential_error(&error, "Could not regenerate credential"))?;
    let mut section = CredentialsSection::load(&app, &session, username).await?;
    section.connection_id = connection_id;
    section.password = password;
    section.message = "New app password generated.".to_owned();
    Ok(Html(section.render()?).into_response())
}

fn credential_error(error: &std::io::Error, message: &str) -> ErrorTemplate {
    match error.kind() {
        std::io::ErrorKind::InvalidInput => err(StatusCode::BAD_REQUEST, "Invalid connection ID"),
        _ => err(StatusCode::INTERNAL_SERVER_ERROR, message),
    }
}
