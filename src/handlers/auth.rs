use crate::helpers::*;
use oauth2::{AuthorizationCode, Scope};
use oauth2::{CsrfToken, PkceCodeChallenge, PkceCodeVerifier, TokenResponse};
use serde::Deserialize;

const CSRF_STATE: &str = "csrf_state";
const PKCE_SECRET: &str = "pkce_secret";
const REDIRECT_TO: &str = "redirect_to";
/// Separates the username from the token in the OAuth state. Not allowed in usernames.
const STATE_SEPARATOR: char = ':';
/// How long a sign-in can take. Anyone can start one, so its session must not be kept for long.
const SIGN_IN_LIFETIME: time::Duration = time::Duration::minutes(10);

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

/// The callback URL registered with the identity provider, shared by all instances behind
/// the same hostname. The session is held by the instance where the sign-in started, so a
/// sign-in for a user is passed on to that user's path.
pub async fn callback(
    Query(query): Query<CallbackQuery>,
    State(state): State<AppState>,
    session: Session,
) -> HttpResult {
    let Some((username, _)) = query.state.split_once(STATE_SEPARATOR) else {
        return complete_sign_in(state, query, session).await;
    };
    if !is_valid_username(username) {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid username in state"));
    }
    Ok(Redirect::to(&format!(
        "/{}/auth/callback?code={}&state={}",
        urlencoding::encode(username),
        urlencoding::encode(&query.code),
        urlencoding::encode(&query.state),
    ))
    .into_response())
}

pub async fn callback_for_user(
    Query(query): Query<CallbackQuery>,
    State(state): State<AppState>,
    session: Session,
) -> HttpResult {
    complete_sign_in(state, query, session).await
}

pub async fn index(State(state): State<AppState>, session: Session) -> HttpResult {
    match session.get::<String>("username").await {
        Ok(Some(username)) => Ok(Redirect::to(&format!("/{username}/browse")).into_response()),
        _ => start_sign_in(state, session, None, None).await,
    }
}

pub async fn login(
    Path(username): Path<String>,
    State(state): State<AppState>,
    Query(query): Query<LoginQuery>,
    session: Session,
) -> HttpResult {
    if !is_valid_username(&username) {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid user path"));
    }
    start_sign_in(state, session, Some(&username), query.redirect_to).await
}

pub async fn logout(session: Session) -> impl IntoResponse {
    session.delete().await.ok();
    Redirect::to("/")
}

/// Exchanges the authorization code and signs the user in to this session.
async fn complete_sign_in(state: AppState, query: CallbackQuery, session: Session) -> HttpResult {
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
    let served = state.homes.serves(&user.preferred_username);
    let destination = destination(&user.preferred_username, served, redirect_to)?;
    if !served {
        return Ok(Redirect::to(&destination).into_response());
    }

    let _ = session.insert("email", &user.email).await;
    let _ = session.insert("username", &user.preferred_username).await;

    session
        .save()
        .await
        .map_err(|err| unauthorized(&format!("Unable to save session: {err}")))?;

    Ok(Redirect::to(&destination).into_response())
}

/// Where to go after signing in as `username`.
///
/// Another instance behind the same hostname may serve the user when this one does not. The
/// reverse proxy then passes the user's path on to it. A sign-in with a `redirect_to` already
/// started at the path of a user, so redirecting again could loop.
fn destination(
    username: &str,
    served: bool,
    redirect_to: Option<String>,
) -> Result<String, ErrorTemplate> {
    if !served && redirect_to.is_some() {
        tracing::warn!(
            username,
            "Rejected sign-in for a user without a served home directory"
        );
        return Err(err(
            StatusCode::FORBIDDEN,
            "This GiraffePath instance does not serve your home directory",
        ));
    }
    Ok(redirect_to
        .filter(|path| is_safe_redirect(path))
        .unwrap_or_else(|| format!("/{username}/browse")))
}

/// Only allow redirecting to same-origin relative paths.
fn is_safe_redirect(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && !path.contains('\n')
        && !path.contains('\r')
}

/// Redirects to the identity provider. The OAuth state starts with `username`, if known, so
/// `callback` can find the instance holding this session.
async fn start_sign_in(
    state: AppState,
    session: Session,
    username: Option<&str>,
    redirect_to: Option<String>,
) -> HttpResult {
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let csrf_state = move || {
        let token = CsrfToken::new_random();
        match username {
            Some(username) => {
                CsrfToken::new(format!("{username}{STATE_SEPARATOR}{}", token.secret()))
            }
            None => token,
        }
    };
    let (auth_url, csrf_token) = state
        .oauth_client
        .authorize_url(csrf_state)
        .add_scope(Scope::new("openid".to_string()))
        .add_scope(Scope::new("email".to_string()))
        .add_scope(Scope::new("profile".to_string()))
        .set_pkce_challenge(pkce_challenge)
        .url();

    // Applies to this request only: completing the sign-in saves the session with the
    // expiry of the session layer.
    session.set_expiry(Some(tower_sessions::Expiry::OnInactivity(SIGN_IN_LIFETIME)));

    // Cycle the session ID to prevent session fixation attacks.
    session
        .cycle_id()
        .await
        .map_err(|err| unauthorized(&format!("Unable to cycle session: {err}")))?;

    let _ = session.insert(CSRF_STATE, csrf_token.secret()).await;
    let _ = session.insert(PKCE_SECRET, pkce_verifier.secret()).await;
    // An abandoned sign-in may have left its own destination in the session.
    let _ = session.remove::<String>(REDIRECT_TO).await;
    if let Some(redirect_to) = redirect_to.filter(|p| is_safe_redirect(p)) {
        let _ = session.insert(REDIRECT_TO, redirect_to).await;
    }

    Ok(Redirect::to(auth_url.as_str()).into_response())
}

fn unauthorized(reason: &str) -> ErrorTemplate {
    err(StatusCode::UNAUTHORIZED, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, http::header};
    use tower::ServiceExt;

    #[test]
    fn destination_depends_on_whether_the_home_is_served_here() {
        let to = |path: &str| Some(path.to_string());
        let ok = |served, redirect_to| destination("alice", served, redirect_to).ok().unwrap();
        assert_eq!(ok(true, None), "/alice/browse");
        assert_eq!(ok(true, to("/alice/trash")), "/alice/trash");
        assert_eq!(ok(true, to("//evil.example.com")), "/alice/browse");
        // The reverse proxy passes this on to the instance serving alice.
        assert_eq!(ok(false, None), "/alice/browse");
        // Redirecting again would loop when no instance serves alice.
        let error = destination("alice", false, to("/alice/browse")).unwrap_err();
        assert_eq!(error.status_code(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn pages_redirect_to_the_sign_in_of_the_user_in_the_path() {
        let response = get(&router(), "/alice/browse/Documents", None).await;
        assert_eq!(
            location(&response),
            "/alice/auth/login?redirect_to=%2Falice%2Fbrowse%2FDocuments"
        );
    }

    #[tokio::test]
    async fn root_starts_a_sign_in_without_a_username() {
        let response = get(&router(), "/", None).await;
        let state = authorize_state(&response);
        assert!(!state.is_empty() && !state.contains(':'));
    }

    #[tokio::test]
    async fn shared_callback_forwards_to_the_user_in_the_state() {
        let router = router();
        let response = get(&router, "/auth/callback?code=a%26b&state=alice:token", None).await;
        assert_eq!(
            location(&response),
            "/alice/auth/callback?code=a%26b&state=alice%3Atoken"
        );
        for state in [":token", "..:token", "%2Fevil.example.com:token"] {
            let uri = format!("/auth/callback?code=code&state={state}");
            let response = get(&router, &uri, None).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{state}");
        }
    }

    #[tokio::test]
    async fn unfinished_sign_ins_expire_soon() {
        for uri in ["/", "/alice/auth/login"] {
            let response = get(&router(), uri, None).await;
            let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
            let max_age = cookie.split("Max-Age=").nth(1).unwrap();
            let max_age: i64 = max_age.split(';').next().unwrap().parse().unwrap();
            assert!((1..=600).contains(&max_age), "{max_age}");
        }
    }

    #[tokio::test]
    async fn user_callback_requires_the_state_of_the_session() {
        let router = router();
        let login = get(&router, "/alice/auth/login", None).await;
        assert!(authorize_state(&login).starts_with("alice:"));
        let cookie = login.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap();

        let uri = "/alice/auth/callback?code=code&state=alice:forged";
        let response = get(&router, uri, Some(cookie)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = get(&router, uri, None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// The OAuth state in a redirect to the identity provider.
    fn authorize_state(response: &Response) -> String {
        let url = reqwest::Url::parse(location(response)).unwrap();
        assert_eq!(url.host_str(), Some("auth.example.com"));
        let state = url.query_pairs().find(|(name, _)| name == "state");
        state.unwrap().1.into_owned()
    }

    async fn get(router: &axum::Router, uri: &str, cookie: Option<&str>) -> Response {
        let mut request = Request::builder().uri(uri);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let request = request.body(Body::empty()).unwrap();
        router.clone().oneshot(request).await.unwrap()
    }

    fn location(response: &Response) -> &str {
        assert!(response.status().is_redirection(), "{}", response.status());
        response.headers()[header::LOCATION].to_str().unwrap()
    }

    fn router() -> axum::Router {
        super::super::routes(AppState::for_tests()).layer(tower_sessions::SessionManagerLayer::new(
            tower_sessions::MemoryStore::default(),
        ))
    }
}
