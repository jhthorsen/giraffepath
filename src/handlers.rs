use axum::routing::get;

mod auth;
mod blob;
mod browse;
mod raw;
mod static_files;

#[rustfmt::skip]
pub fn routes(state: super::AppState) -> axum::Router {
    axum::Router::new()
    .route("/", get(auth::index))
    .route("/static/{file}", get(static_files::get))
    .route("/auth/callback", get(auth::callback))
    .route("/auth/login", get(auth::login))
    .route("/auth/logout", get(auth::logout))
    .route("/{username}/browse", get(browse::root))
    .route("/{username}/browse/", get(browse::root))
    .route("/{username}/browse/{*file}", get(browse::directory))
    .route("/{username}/blob/{*file}", get(blob::get))
    .route("/{username}/raw/{*file}", get(raw::get))
    .with_state(state)
}
