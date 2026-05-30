use crate::helpers::*;
use oauth2::{AuthorizationCode, CsrfToken, Scope, TokenResponse};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct AuthRequest {
    code: String,
    // TODO Need to verify state=xyz
    #[allow(dead_code)]
    state: String,
}

#[derive(Debug, Deserialize)]
struct UserInfo {
    pub email: String,
    pub preferred_username: String,
}

pub async fn callback(
    Query(query): Query<AuthRequest>,
    State(state): State<AppState>,
    session: Session,
) -> HttpResult {
    let client = reqwest::Client::new();
    let token = state
        .oauth_client
        .exchange_code(AuthorizationCode::new(query.code.clone()))
        .request_async(&client)
        .await
        .map_err(|err| format!("Unable to exchange code: {err}"))?;

    let client = reqwest::Client::new();
    let user: UserInfo = client
        .get(&state.userinfo_url)
        .bearer_auth(token.access_token().secret())
        .send()
        .await
        .map_err(|err| format!("Unable get userinfo: {err}"))?
        .json()
        .await
        .map_err(|err| format!("Unable to parse userinfo: {err}"))?;

    let _ = session.insert("email", &user.email).await;
    let _ = session.insert("username", &user.preferred_username).await;

    session
        .save()
        .await
        .map_err(|err| format!("Unable to save session: {err}"))?;

    Ok(
        axum::response::Redirect::to(&format!("/{}/browse", user.preferred_username))
            .into_response(),
    )
}

pub async fn index(session: Session) -> HttpResult {
    let path = match session.get::<String>("username").await {
        Ok(Some(username)) => format!("/{username}/browse"),
        _ => "/auth/login".to_string(),
    };
    Ok(Redirect::to(&path).into_response())
}

pub async fn login(State(state): State<AppState>) -> impl IntoResponse {
    let (auth_url, _csrf_token) = state
        .oauth_client
        .authorize_url(CsrfToken::new_random)
        .add_scope(Scope::new("openid".to_string()))
        .add_scope(Scope::new("email".to_string()))
        .add_scope(Scope::new("profile".to_string()))
        .url();

    axum::response::Redirect::to(auth_url.as_str())
}

pub async fn logout(session: Session) -> impl IntoResponse {
    session.delete().await.ok();
    axum::response::Redirect::to("/")
}
