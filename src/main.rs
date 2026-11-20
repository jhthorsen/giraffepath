mod app_state;
mod handlers;
mod helpers;
mod models;
mod oidc;
mod request_context;

pub use app_state::AppState;
use helpers::env_or;
use std::path::PathBuf;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

async fn listen(app: axum::Router) -> Result<(), std::io::Error> {
    let host = env_or("HOST", "127.0.0.1");
    let port = env_or("PORT", "3000")
        .parse::<u16>()
        .expect("PORT= must be an integer");

    let listener = tokio::net::TcpListener::bind(&format!("{host}:{port}"))
        .await
        .expect("To listen to port");

    tracing::info!("Availablle at http://{}", listener.local_addr().unwrap());
    axum::serve(listener, app).await
}

fn setup_tracing() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "giraffepath=debug,tower_http=debug,warn".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();
}

#[tokio::main]
async fn main() {
    dotenv::dotenv().ok();
    setup_tracing();

    let data_dir = PathBuf::from(env_or("GIRAFFEPATH_DATA_DIR", "local/giraffepath"));
    let session_store =
        models::tower_sessions_file_store::FileSessionStorage::new(data_dir.join("sessions"));

    session_store.make_directory().await;
    session_store.continuously_cleanup(tokio::time::Duration::from_secs(60));

    #[rustfmt::skip]
    let session_layer = tower_sessions::SessionManagerLayer::new(session_store)
        .with_name("giraffepath")
        .with_same_site(tower_sessions::cookie::SameSite::Lax)
        .with_secure(matches!(env_or("SECURE_SESSION", "true").as_str(), "1" | "true"))
        .with_expiry(tower_sessions::Expiry::OnInactivity(time::Duration::days(7)));

    let (oauth_client, userinfo_url) = oidc::build_client()
        .await
        .unwrap_or_else(|err| panic!("Failed to create OAuth client: {err}"));

    let state = AppState {
        ssh_connection_pool: models::ssh::SshConnectionPool::new(data_dir.join("users")),
        credentials: models::credentials::CredentialStore::new(data_dir),
        oauth_client,
        userinfo_url,
        office: app_state::Office::from_env(),
        ssh_connection_lifecycle: Default::default(),
    };

    let routes = handlers::routes(state)
        .layer(session_layer)
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .layer(axum::middleware::from_fn(
            helpers::error_response_middleware,
        ));

    listen(routes)
        .await
        .expect("Should be able to start the server");
}
