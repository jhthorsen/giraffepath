use axum::routing::{any, get, head, post};
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};

mod account;
mod acl;
mod action;
mod app_credentials;
#[cfg(not(feature = "offline"))]
mod auth;
#[cfg(feature = "offline")]
mod auth_offline;
mod blob;
mod bookmarks;
mod browse;
mod conditional;
mod create;
mod office;
mod preview;
mod raw;
mod search;
pub mod static_files;
mod trash;
mod upload;
mod webdav;

#[cfg(feature = "offline")]
use auth_offline as auth;

#[rustfmt::skip]
pub fn routes(state: super::AppState) -> axum::Router {
    let router = axum::Router::new();
    #[cfg(not(feature = "offline"))]
    let router = router
    .route("/auth/callback", get(auth::callback))
    .route("/{username}/auth/callback", get(auth::callback_for_user));

    router
    .route("/", get(auth::index))
    .route("/static/{file}", get(static_files::get))
    .route("/office/callback", post(office::callback))
    .route("/{username}", get(browse::browse_from_root))
    .route("/{username}/", get(browse::browse_from_root))
    .route("/{username}/account", get(account::index))
    .route("/{username}/account/acl/base", get(acl::base))
    .route("/{username}/account/acl/{connection_id}", get(acl::edit).post(acl::save))
    .route("/{username}/account/credentials", get(app_credentials::index).post(app_credentials::create))
    .route("/{username}/account/credentials/{connection_id}/delete", post(app_credentials::delete))
    .route("/{username}/account/credentials/{connection_id}/regenerate", post(app_credentials::regenerate))
    .route("/{username}/actions/{action}", post(action::action_from_root))
    .route("/{username}/actions/{action}/", post(action::action_from_root))
    .route("/{username}/actions/{action}/{*file}", post(action::action))
    .route("/{username}/auth/login", get(auth::login))
    .route("/{username}/auth/logout", get(auth::logout))
    .route("/{username}/create", get(create::form_from_root).post(create::create_from_root))
    .route("/{username}/create/", get(create::form_from_root).post(create::create_from_root))
    .route("/{username}/create/{*directory}", get(create::form).post(create::create))
    .route("/{username}/upload", head(upload::check_from_root).post(upload::upload_from_root))
    .route("/{username}/upload/{*directory}", head(upload::check).post(upload::upload))
    .route("/{username}/search", get(search::search))
    .route("/{username}/bookmarks", get(bookmarks::sidebar))
    .route(
        "/{username}/bookmarks/{*file}",
        post(bookmarks::add).delete(bookmarks::remove),
    )
    .route("/{username}/trash", get(trash::index).post(trash::action))
    .route("/{username}/browse", get(browse::browse_from_root))
    .route("/{username}/browse/", get(browse::browse_from_root))
    .route("/{username}/browse/{*file}", get(browse::browse))
    .route("/{username}/blob/{*file}", get(blob::get).post(blob::save).layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024)))
    .route("/{username}/office/{*file}", get(office::editor))
    // Only the routes above are compressed. The ones below serve files, which can be large and
    // support ranges.
    .layer(CompressionLayer::new().compress_when(
        DefaultPredicate::new().and(NotForContentType::const_new("font/")),
    ))
    .route("/office/file", get(office::file))
    .route("/{username}/preview/{*file}", get(preview::get))
    .route("/{username}/raw/{*file}", get(raw::get))
    .route("/{username}/webdav", any(webdav::serve_from_root))
    .route("/{username}/webdav/", any(webdav::serve_from_root))
    .route("/{username}/webdav/{*file}", any(webdav::serve))
    .with_state(state)
}

struct Breadcrumb {
    /// Explicit link target; when `None` the link is derived from `rel_path`.
    pub href: Option<String>,
    pub name: String,
    pub rel_path: String,
}

impl Breadcrumb {
    /// A breadcrumb pointing at an explicit URL outside the file browser.
    fn link(name: impl Into<String>, href: impl Into<String>) -> Breadcrumb {
        Breadcrumb {
            href: Some(href.into()),
            name: name.into(),
            rel_path: String::new(),
        }
    }

    fn make_breadcrumbs(rel_dir: &str) -> Vec<Breadcrumb> {
        rel_dir
            .split('/')
            .scan(String::new(), |rel_path, part| {
                if part.is_empty() {
                    return None;
                }
                if !rel_path.is_empty() {
                    rel_path.push('/');
                }
                rel_path.push_str(part);
                Some(Breadcrumb {
                    href: None,
                    name: part.to_string(),
                    rel_path: rel_path.clone(),
                })
            })
            .collect()
    }
}
