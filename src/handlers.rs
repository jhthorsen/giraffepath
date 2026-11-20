use axum::routing::{any, get, head, post};

mod account;
mod action;
mod app_credentials;
mod auth;
mod blob;
mod bookmarks;
mod browse;
mod create;
mod office;
mod raw;
mod search;
mod static_files;
mod upload;
mod webdav;

#[rustfmt::skip]
pub fn routes(state: super::AppState) -> axum::Router {
    axum::Router::new()
    .route("/", get(auth::index))
    .route("/static/{file}", get(static_files::get))
    .route("/auth/callback", get(auth::callback))
    .route("/auth/login", get(auth::login))
    .route("/auth/logout", get(auth::logout))
    .route("/office/callback", post(office::callback))
    .route("/office/file", get(office::file))
    .route("/{username}", get(browse::browse_from_root))
    .route("/{username}/", get(browse::browse_from_root))
    .route("/{username}/account", get(account::index))
    .route("/{username}/account/credentials", get(app_credentials::index).post(app_credentials::create))
    .route("/{username}/account/credentials/{connection_id}/delete", post(app_credentials::delete))
    .route("/{username}/account/credentials/{connection_id}/regenerate", post(app_credentials::regenerate))
    .route("/{username}/actions/{action}", post(action::action_from_root))
    .route("/{username}/actions/{action}/", post(action::action_from_root))
    .route("/{username}/actions/{action}/{*file}", post(action::action))
    .route("/{username}/create", post(create::create_from_root))
    .route("/{username}/create/{*directory}", post(create::create))
    .route("/{username}/upload", head(upload::check_from_root).post(upload::upload_from_root))
    .route("/{username}/upload/{*directory}", head(upload::check).post(upload::upload))
    .route("/{username}/search", get(search::search))
    .route("/{username}/bookmarks", get(bookmarks::sidebar))
    .route(
        "/{username}/bookmarks/{*file}",
        post(bookmarks::add).delete(bookmarks::remove),
    )
    .route("/{username}/browse", get(browse::browse_from_root))
    .route("/{username}/browse/", get(browse::browse_from_root))
    .route("/{username}/browse/{*file}", get(browse::browse))
    .route("/{username}/blob/{*file}", get(blob::get))
    .route("/{username}/office/{*file}", get(office::editor))
    .route("/{username}/raw/{*file}", get(raw::get))
    .route("/{username}/webdav", any(webdav::serve_from_root))
    .route("/{username}/webdav/", any(webdav::serve_from_root))
    .route("/{username}/webdav/{*file}", any(webdav::serve))
    .with_state(state)
}

struct Breadcrumb {
    pub name: String,
    pub rel_path: String,
}

impl Breadcrumb {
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
                    name: part.to_string(),
                    rel_path: rel_path.clone(),
                })
            })
            .collect()
    }
}
