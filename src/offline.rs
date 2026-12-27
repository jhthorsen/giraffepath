//! Running without an identity provider, in builds with the Cargo feature `offline`. Anyone who
//! can reach the server is signed in as `$USER`, so it must only be reachable from this machine.

use crate::helpers::{Response, StatusCode, err, is_valid_username};
use crate::models::home::Homes;
use axum::http::{Request, header, uri::Authority};
use axum::response::IntoResponse;

/// Paths requested by the document server, which may know this machine by another name. They
/// need a signed token instead of a session.
const TOKEN_PATHS: [&str; 2] = ["/office/callback", "/office/file"];

/// Refuses requests for other hostnames than this machine's own. Otherwise a website could
/// point its hostname at 127.0.0.1 (DNS rebinding) and read the user's files.
pub async fn local_host_middleware(
    request: Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    if TOKEN_PATHS.contains(&request.uri().path()) || has_local_host(&request) {
        return next.run(request).await;
    }
    err(
        StatusCode::FORBIDDEN,
        "Offline mode is only available at localhost",
    )
    .into_response()
}

/// Checks that `user`, the value of `$USER`, can be signed in.
pub fn username(user: Option<String>, homes: &Homes) -> Result<String, String> {
    let user = user
        .filter(|user| !user.is_empty())
        .ok_or("USER= must be set")?;
    if !is_valid_username(&user) {
        return Err(format!("USER={user:?} is not a valid username"));
    }
    if !homes.serves(&user) {
        return Err(format!(
            "GIRAFFEPATH_ROOT= must hold a home directory named {user:?}, owned by the user running GiraffePath"
        ));
    }
    Ok(user)
}

fn has_local_host<B>(request: &Request<B>) -> bool {
    let authority = match request.headers().get(header::HOST) {
        Some(host) => host
            .to_str()
            .ok()
            .and_then(|host| host.parse::<Authority>().ok()),
        None => request.uri().authority().cloned(),
    };
    authority.is_some_and(|authority| {
        let host = authority.host();
        host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn only_local_hostnames_are_served() {
        let app = Router::new()
            .route("/", get(|| async {}))
            .route("/office/file", get(|| async {}))
            .layer(axum::middleware::from_fn(local_host_middleware));
        let status = |uri: &'static str, host: Option<&'static str>| {
            let mut request = Request::builder().uri(uri);
            if let Some(host) = host {
                request = request.header(header::HOST, host);
            }
            let request = request.body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request);
            async { response.await.unwrap().status() }
        };

        for host in ["localhost", "LOCALHOST:3000", "127.0.0.1:3000", "[::1]:80"] {
            assert_eq!(status("/", Some(host)).await, StatusCode::OK, "{host}");
        }
        for host in [
            "evil.example.com:3000",
            "localhost.evil.example.com",
            "localhost@evil.example.com",
            "127.0.0.1.evil.example.com",
            "",
        ] {
            let status = status("/", Some(host)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{host}");
        }
        assert_eq!(status("/", None).await, StatusCode::FORBIDDEN);

        let office = Some("host.containers.internal:3000");
        assert_eq!(status("/office/file", office).await, StatusCode::OK);
    }

    #[test]
    fn username_must_have_a_served_home() {
        let root = std::env::temp_dir().join(format!("giraffepath-{:x}", rand::random::<u128>()));
        std::fs::create_dir_all(root.join("alice")).unwrap();
        let homes = Homes::new(&root, &root.join("data"), false);
        let check = |user: &str| username(Some(user.to_string()), &homes);

        assert_eq!(check("alice").unwrap(), "alice");
        for user in ["", "bob", "..", "alice/.."] {
            assert!(check(user).is_err(), "{user}");
        }
        assert!(username(None, &homes).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
