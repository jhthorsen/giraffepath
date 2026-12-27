//! Replaces `auth` in builds with the Cargo feature `offline`: signing in needs no identity
//! provider and always gives a session for `$USER`.

use crate::helpers::*;

#[derive(Debug, Deserialize)]
pub struct LoginQuery {
    redirect_to: Option<String>,
}

pub async fn index(State(state): State<AppState>, session: Session) -> HttpResult {
    sign_in(state, session, None).await
}

pub async fn login(
    State(state): State<AppState>,
    Query(query): Query<LoginQuery>,
    session: Session,
) -> HttpResult {
    sign_in(state, session, query.redirect_to).await
}

pub async fn logout(session: Session) -> impl IntoResponse {
    session.delete().await.ok();
    Redirect::to("/")
}

async fn sign_in(state: AppState, session: Session, redirect_to: Option<String>) -> HttpResult {
    let failed = |error: tower_sessions::session::Error| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Unable to save session: {error}"),
        )
    };
    let username = state.offline_username;
    session.cycle_id().await.map_err(failed)?;
    session
        .insert("username", &username)
        .await
        .map_err(failed)?;
    session.save().await.map_err(failed)?;

    let destination = redirect_to
        .filter(|path| is_safe_redirect(path))
        .unwrap_or_else(|| format!("/{}/browse", urlencoding::encode(&username)));
    Ok(Redirect::to(&destination).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, http::header};
    use tower::ServiceExt;

    #[tokio::test]
    async fn callbacks_do_not_exist() {
        for uri in ["/auth/callback", "/alice/auth/callback"] {
            let response = get(&router(), &format!("{uri}?code=a&state=b"), None).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        }
    }

    #[tokio::test]
    async fn login_only_redirects_to_local_paths() {
        for (redirect_to, expected) in [
            ("/alice/trash", "/alice/trash"),
            ("//evil.example.com", "/alice/browse"),
        ] {
            let uri = format!("/alice/auth/login?redirect_to={redirect_to}");
            let response = get(&router(), &uri, None).await;
            assert_eq!(response.headers()[header::LOCATION], expected);
        }
    }

    #[tokio::test]
    async fn root_signs_in_as_the_offline_user() {
        let router = router();
        let response = get(&router, "/", None).await;
        assert_eq!(response.headers()[header::LOCATION], "/alice/browse");
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap();

        let response = get(&router, "/alice/account", Some(cookie)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = get(&router, "/bob/account", Some(cookie)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    async fn get(router: &axum::Router, uri: &str, cookie: Option<&str>) -> Response {
        let mut request = Request::builder().uri(uri);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let request = request.body(Body::empty()).unwrap();
        router.clone().oneshot(request).await.unwrap()
    }

    fn router() -> axum::Router {
        super::super::routes(AppState::for_tests()).layer(tower_sessions::SessionManagerLayer::new(
            tower_sessions::MemoryStore::default(),
        ))
    }
}
