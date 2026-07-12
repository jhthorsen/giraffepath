use crate::helpers::*;
use oauth2::{AuthorizationCode, Scope};
use oauth2::{CsrfToken, PkceCodeChallenge, PkceCodeVerifier, TokenResponse};
use serde::Deserialize;

const CSRF_STATE: &str = "csrf_state";
const PKCE_SECRET: &str = "pkce_secret";
const REDIRECT_TO: &str = "redirect_to";

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    code: String,
    state: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginQuery {
    redirect_to: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserInfo {
    pub email: String,
    pub preferred_username: String,
}

/// Only allow redirecting to same-origin relative paths.
fn is_safe_redirect(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && !path.contains('\n')
        && !path.contains('\r')
}

/// Validate that the username coming from the IdP is safe to use as a local
/// account name and filesystem path component.
fn is_valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= 64
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

pub async fn callback(
    Query(query): Query<CallbackQuery>,
    State(state): State<AppState>,
    session: Session,
) -> HttpResult {
    // Read and immediately consume all pending auth state to prevent replay.
    let stored_state = session.get::<String>(CSRF_STATE).await.ok().flatten();
    let pkce_secret = session.get::<String>(PKCE_SECRET).await.ok().flatten();
    let redirect_to = session.get::<String>(REDIRECT_TO).await.ok().flatten();
    let _ = session.remove::<String>(CSRF_STATE).await;
    let _ = session.remove::<String>(PKCE_SECRET).await;
    let _ = session.remove::<String>(REDIRECT_TO).await;

    // Verify CSRF state before doing anything with the code.
    let stored_state = stored_state.ok_or(unauthorized("Missing CSRF state in session"))?;
    if stored_state != query.state {
        return Err(err(StatusCode::BAD_REQUEST, "CSRF state mismatch"));
    }

    let pkce_verifier =
        PkceCodeVerifier::new(pkce_secret.ok_or(unauthorized("Missing PKCE verifier in session"))?);

    let client = reqwest::Client::new();
    let token = state
        .oauth_client
        .exchange_code(AuthorizationCode::new(query.code))
        .set_pkce_verifier(pkce_verifier)
        .request_async(&client)
        .await
        .map_err(|r| unauthorized(&format!("Unable to exchange code: {r}")))?;

    let client = reqwest::Client::new();
    let user: UserInfo = client
        .get(&state.userinfo_url)
        .bearer_auth(token.access_token().secret())
        .send()
        .await
        .map_err(|err| unauthorized(&format!("Unable get userinfo: {err}")))?
        .json()
        .await
        .map_err(|err| unauthorized(&format!("Unable to parse userinfo: {err}")))?;

    if !is_valid_username(&user.preferred_username) {
        return Err(unauthorized(&format!(
            "Invalid username from IdP: {:?}",
            user.preferred_username,
        )));
    }

    let _ = session.insert("email", &user.email).await;
    let _ = session.insert("username", &user.preferred_username).await;

    session
        .save()
        .await
        .map_err(|err| unauthorized(&format!("Unable to save session: {err}")))?;

    let destination = redirect_to
        .filter(|p| is_safe_redirect(p))
        .unwrap_or_else(|| format!("/{}/browse", user.preferred_username));

    Ok(axum::response::Redirect::to(&destination).into_response())
}

pub async fn index(session: Session) -> HttpResult {
    let path = match session.get::<String>("username").await {
        Ok(Some(username)) => format!("/{username}/browse"),
        _ => "/auth/login".to_string(),
    };
    Ok(Redirect::to(&path).into_response())
}

pub async fn login(
    State(state): State<AppState>,
    Query(query): Query<LoginQuery>,
    session: Session,
) -> HttpResult {
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let (auth_url, csrf_token) = state
        .oauth_client
        .authorize_url(CsrfToken::new_random)
        .add_scope(Scope::new("openid".to_string()))
        .add_scope(Scope::new("email".to_string()))
        .add_scope(Scope::new("profile".to_string()))
        .set_pkce_challenge(pkce_challenge)
        .url();

    // Cycle the session ID to prevent session fixation attacks.
    session
        .cycle_id()
        .await
        .map_err(|err| unauthorized(&format!("Unable to cycle session: {err}")))?;

    let _ = session.insert(CSRF_STATE, csrf_token.secret()).await;
    let _ = session.insert(PKCE_SECRET, pkce_verifier.secret()).await;
    if let Some(redirect_to) = query.redirect_to.filter(|p| is_safe_redirect(p)) {
        let _ = session.insert(REDIRECT_TO, redirect_to).await;
    }

    Ok(axum::response::Redirect::to(auth_url.as_str()).into_response())
}

pub async fn logout(session: Session) -> impl IntoResponse {
    session.delete().await.ok();
    axum::response::Redirect::to("/")
}

fn unauthorized(reason: &str) -> ErrorTemplate {
    err(StatusCode::UNAUTHORIZED, reason)
}
