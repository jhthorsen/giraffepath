mod app_state;
mod handlers;
mod helpers;
mod models;
#[cfg(feature = "offline")]
mod offline;
#[cfg(not(feature = "offline"))]
mod oidc;
mod request_context;

pub use app_state::AppState;
use helpers::env_or;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

/// Resolves and creates the private data directory, which holds sessions:
/// `GIRAFFEPATH_DATA_DIR`, or `~/.local/share/giraffepath`.
fn ensure_data_dir() -> PathBuf {
    let data_dir = std::env::var_os("GIRAFFEPATH_DATA_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::home_dir()
                .filter(|home| !home.as_os_str().is_empty())
                .expect("HOME= must be set")
                .join(".local/share/giraffepath")
        });

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&data_dir)
        .unwrap_or_else(|err| panic!("Unable to create {}: {err}", data_dir.display()));
    if std::fs::metadata(&data_dir).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0) {
        tracing::warn!(data_dir = %data_dir.display(), "Data directory is accessible by other users; run chmod 700 on it");
    }

    data_dir
}

async fn listen(app: axum::Router) -> Result<(), std::io::Error> {
    let host = env_or("HOST", "127.0.0.1");
    let port = env_or("PORT", "3000")
        .parse::<u16>()
        .expect("PORT= must be an integer");

    let listener = tokio::net::TcpListener::bind(&format!("{host}:{port}"))
        .await
        .expect("To listen to port");

    let address = listener.local_addr().unwrap();
    assert!(
        !cfg!(feature = "offline") || address.ip().is_loopback(),
        "HOST= must be a loopback address, such as 127.0.0.1, in offline builds"
    );

    tracing::info!("Available at http://{address}");
    axum::serve(listener, app).await
}

/// Describes a request in the log. The query is left out, since it can hold office tokens,
/// sign-in codes and search terms.
fn request_span<B>(request: &axum::http::Request<B>) -> tracing::Span {
    tracing::info_span!("request", method = %request.method(), path = request.uri().path())
}

fn setup_tracing() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "giraffepath=info,tower_http=info,warn".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();
}

/// Indexes files for searching, looking for changes made by other programs every
/// `GIRAFFEPATH_INDEX_INTERVAL` seconds. 0 disables indexing.
fn start_indexer(homes: &mut models::home::Homes) {
    let interval = env_or("GIRAFFEPATH_INDEX_INTERVAL", "900")
        .parse::<u32>()
        .expect("GIRAFFEPATH_INDEX_INTERVAL= must be a number of seconds");
    if interval == 0 {
        tracing::info!("File indexing is disabled");
        return;
    }
    let interval = std::time::Duration::from_secs(interval.into());
    match models::home::Extractor::this_program() {
        Ok(extractor) => homes.start_indexer(extractor, interval),
        Err(err) => tracing::error!(%err, "Unable to index files for searching"),
    }
}

/// Reads which thumbnails to keep from `GIRAFFEPATH_THUMBNAIL_MAX_BYTES`, for each home
/// directory, and `GIRAFFEPATH_THUMBNAIL_MAX_DAYS`.
fn thumbnail_limits() -> models::home::ThumbnailLimits {
    models::home::ThumbnailLimits {
        max_bytes: env_or("GIRAFFEPATH_THUMBNAIL_MAX_BYTES", "1000000000")
            .parse()
            .expect("GIRAFFEPATH_THUMBNAIL_MAX_BYTES= must be a number of bytes"),
        max_days: env_or("GIRAFFEPATH_THUMBNAIL_MAX_DAYS", "30")
            .parse()
            .expect("GIRAFFEPATH_THUMBNAIL_MAX_DAYS= must be a number of days"),
    }
}

fn main() {
    // The indexer runs this program again for each file it extracts text from.
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(models::home::EXTRACT_COMMAND) {
        let mime = args.next().unwrap_or_default();
        if let Err(err) = models::home::run_extract_command(&mime) {
            eprintln!("Unable to extract: {err}");
            std::process::exit(1);
        }
        return;
    }
    serve();
}

#[tokio::main]
async fn serve() {
    dotenvy::dotenv().ok();
    setup_tracing();

    let root_dir = PathBuf::from(env_or("GIRAFFEPATH_ROOT", "/home"));
    let data_dir = ensure_data_dir();
    tracing::info!(root = %root_dir.display(), data_dir = %data_dir.display(), "Serving home directories");

    let session_store =
        models::tower_sessions_file_store::FileSessionStorage::new(data_dir.join("sessions"));

    session_store.make_directory().await;
    session_store.continuously_cleanup(tokio::time::Duration::from_secs(60));

    // Offline builds are used over plain HTTP, where Safari drops secure cookies.
    let secure_session = env_or(
        "SECURE_SESSION",
        if cfg!(feature = "offline") {
            "false"
        } else {
            "true"
        },
    );

    #[rustfmt::skip]
    let session_layer = tower_sessions::SessionManagerLayer::new(session_store)
        .with_name("giraffepath")
        .with_same_site(tower_sessions::cookie::SameSite::Lax)
        .with_secure(matches!(secure_session.as_str(), "1" | "true"))
        .with_expiry(tower_sessions::Expiry::OnInactivity(models::tower_sessions_file_store::SESSION_LIFETIME));

    #[cfg(not(feature = "offline"))]
    let (oauth_client, userinfo_url) = oidc::build_client()
        .await
        .unwrap_or_else(|err| panic!("Failed to create OAuth client: {err}"));

    let allow_hidden = matches!(
        env_or("GIRAFFEPATH_ALLOW_HIDDEN", "false").as_str(),
        "1" | "true"
    );
    let mut homes = models::home::Homes::new(&root_dir, &data_dir, allow_hidden);
    #[cfg(feature = "offline")]
    let offline_username = offline::username(std::env::var("USER").ok(), &homes)
        .unwrap_or_else(|err| panic!("Failed to start offline: {err}"));
    #[cfg(feature = "offline")]
    tracing::warn!(
        username = offline_username,
        "Offline build: anyone who can connect from this machine is signed in without a password"
    );
    start_indexer(&mut homes);
    homes.start_thumbnail_cleanup(thumbnail_limits());
    let state = AppState {
        credentials: models::credentials::CredentialStore::new(root_dir),
        homes,
        imagor: app_state::Imagor::from_env(),
        #[cfg(not(feature = "offline"))]
        oauth_client,
        office: app_state::Office::from_env(),
        #[cfg(feature = "offline")]
        offline_username,
        #[cfg(not(feature = "offline"))]
        userinfo_url,
    };

    let routes = handlers::routes(state);
    #[cfg(feature = "offline")]
    let routes = routes.layer(axum::middleware::from_fn(offline::local_host_middleware));
    let routes = routes
        .layer(session_layer)
        .layer(
            tower_http::trace::TraceLayer::new_for_http()
                .make_span_with(request_span)
                .on_response(
                    tower_http::trace::DefaultOnResponse::new().level(tracing::Level::INFO),
                ),
        )
        .layer(axum::middleware::from_fn(
            helpers::error_response_middleware,
        ))
        .layer(axum::middleware::from_fn(
            helpers::security_headers_middleware,
        ));

    listen(routes)
        .await
        .expect("Should be able to start the server");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logged_requests_do_not_contain_the_query() {
        #[derive(Clone, Default)]
        struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let request = axum::http::Request::builder()
                .uri("/office/file?token=secret")
                .body(())
                .unwrap();
            request_span(&request).in_scope(|| tracing::info!("finished"));
        });

        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("/office/file"), "{log}");
        assert!(!log.contains("secret"), "{log}");
    }
}
