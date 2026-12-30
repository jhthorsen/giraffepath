use crate::helpers::env_or;
use crate::models::credentials::CredentialStore;
use crate::models::home::Homes;
use std::num::NonZeroU16;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub struct AppState {
    pub credentials: CredentialStore,
    /// The home directories served by this instance.
    pub homes: Homes,
    /// Converts images that browsers cannot show, if configured.
    pub imagor: Option<Imagor>,
    #[cfg(not(feature = "offline"))]
    pub oauth_client: crate::oidc::BasicClient,
    pub office: Office,
    /// The user everyone is signed in as.
    #[cfg(feature = "offline")]
    pub offline_username: String,
    #[cfg(not(feature = "offline"))]
    pub userinfo_url: String,
}

#[cfg(test)]
impl AppState {
    /// An instance for `alice` serving a directory that does not exist.
    pub fn for_tests() -> Self {
        Self::for_tests_in("unused-test-root".into())
    }

    /// An instance serving the home directories in `root`.
    pub fn for_tests_in(root: std::path::PathBuf) -> Self {
        let homes = Homes::new(&root, std::path::Path::new("unused-test-data"), false);
        Self {
            credentials: CredentialStore::new(root),
            homes,
            imagor: None,
            #[cfg(not(feature = "offline"))]
            oauth_client: oauth2::basic::BasicClient::new(oauth2::ClientId::new("test".into()))
                .set_auth_uri(
                    oauth2::AuthUrl::new("https://auth.example.com/authorize".into()).unwrap(),
                )
                .set_token_uri(
                    oauth2::TokenUrl::new("https://auth.example.com/token".into()).unwrap(),
                ),
            office: Office {
                client: reqwest::Client::new(),
                document_server_secret: None,
                document_server_url: "https://office.example.com/".parse().unwrap(),
                internal_url: "https://files.example.com/".parse().unwrap(),
            },
            #[cfg(feature = "offline")]
            offline_username: "alice".into(),
            #[cfg(not(feature = "offline"))]
            userinfo_url: "https://auth.example.com/userinfo".into(),
        }
    }
}

/// An imagor server that accepts uploads.
#[derive(Clone)]
pub struct Imagor {
    pub client: reqwest::Client,
    base_url: reqwest::Url,
    /// Keeps a few large photos from using all the memory of the imagor server.
    pub limiter: Arc<Semaphore>,
}

impl Imagor {
    /// Uses the server at `GIRAFFEPATH_IMAGOR_URL`, if it is set, for at most
    /// `GIRAFFEPATH_IMAGOR_CONCURRENCY` images at the same time.
    pub fn from_env() -> Option<Self> {
        let url = env_or("GIRAFFEPATH_IMAGOR_URL", "");
        let url = url.trim();
        let concurrency = env_or("GIRAFFEPATH_IMAGOR_CONCURRENCY", "2")
            .trim()
            .parse::<NonZeroU16>()
            .expect("GIRAFFEPATH_IMAGOR_CONCURRENCY= must be a number from 1 to 65535");
        (!url.is_empty())
            .then(|| Self::new(url, concurrency).expect("A valid GIRAFFEPATH_IMAGOR_URL"))
    }

    pub fn new(url: &str, concurrency: NonZeroU16) -> Result<Self, String> {
        let base_url = format!("{}/", url.trim_end_matches('/'));
        let base_url = reqwest::Url::parse(&base_url).map_err(|err| err.to_string())?;
        if !matches!(base_url.scheme(), "http" | "https") {
            return Err("Not an HTTP URL".into());
        }
        Ok(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .map_err(|err| err.to_string())?,
            base_url,
            limiter: Arc::new(Semaphore::new(concurrency.get().into())),
        })
    }

    /// Converts an uploaded image to WebP, which can be transparent, and scales it down if it is
    /// wider or higher than `size` pixels.
    pub fn convert_url(&self, size: u32) -> reqwest::Url {
        // Uploads only work with "unsafe" URLs, which are not signed.
        self.base_url
            .join(&format!(
                "unsafe/fit-in/{size}x{size}/filters:format(webp):quality(80)/"
            ))
            .expect("A path that can be added to any HTTP URL")
    }
}

#[derive(Clone)]
pub struct Office {
    pub client: reqwest::Client,
    pub document_server_secret: Option<String>,
    pub document_server_url: reqwest::Url,
    pub internal_url: reqwest::Url,
}

impl Office {
    pub fn from_env() -> Self {
        let document_server_url = env_or(
            "GIRAFFEPATH_DOCUMENT_SERVER_URL",
            "https://office.local:443/",
        );
        let internal_url = env_or(
            "GIRAFFEPATH_INTERNAL_URL",
            &format!(
                "http://host.containers.internal:{}/",
                env_or("PORT", "3000")
            ),
        );

        Self {
            document_server_secret: Some(env_or("GIRAFFEPATH_DOCUMENT_SERVER_JWT", ""))
                .filter(|secret| !secret.trim().is_empty()),
            document_server_url: reqwest::Url::parse(&document_server_url)
                .expect("A valid GIRAFFEPATH_DOCUMENT_SERVER_URL"),
            internal_url: reqwest::Url::parse(&internal_url)
                .expect("A valid GIRAFFEPATH_INTERNAL_URL"),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .expect("A valid http client from defaults"),
        }
    }
}

/// An instance with a temporary home directory for `alice`, where the browser and the
/// WebDAV credential `finder` can read and write everything.
#[cfg(test)]
pub struct TestApp {
    pub app: AppState,
    root: std::path::PathBuf,
}

#[cfg(test)]
impl Drop for TestApp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(test)]
impl TestApp {
    pub fn new() -> Self {
        let name = format!("giraffepath-app-{:016x}", rand::random::<u64>());
        let root = std::env::temp_dir().join(name);
        let acl = root
            .join("alice")
            .join(crate::models::home::USER_DATA_DIR)
            .join("acl");
        std::fs::create_dir_all(&acl).unwrap();
        for name in ["base.acl", "app_finder.acl"] {
            std::fs::write(acl.join(name), "rw /**\n").unwrap();
        }
        let app = AppState::for_tests_in(root.clone());
        Self { app, root }
    }

    /// The path of a file in the home directory of `alice`.
    pub fn path(&self, rel_path: &str) -> std::path::PathBuf {
        self.root.join("alice").join(rel_path)
    }

    /// A browser session where `alice` has signed in.
    pub async fn session(&self) -> tower_sessions::Session {
        let store = std::sync::Arc::new(tower_sessions::MemoryStore::default());
        let session = tower_sessions::Session::new(None, store, None);
        session.insert("username", "alice").await.unwrap();
        session
    }
}
