use crate::helpers::env_or;
use crate::models::credentials::CredentialStore;
use crate::models::home::Homes;

#[derive(Clone)]
pub struct AppState {
    pub credentials: CredentialStore,
    /// The home directories served by this instance.
    pub homes: Homes,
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
