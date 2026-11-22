use crate::helpers::env_or;
use crate::models::credentials::CredentialStore;
use std::{io, sync::Arc};
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct AppState {
    pub credentials: CredentialStore,
    pub oauth_client: crate::oidc::BasicClient,
    pub ssh_connection_pool: crate::models::ssh::SshConnectionPool,
    pub userinfo_url: String,
    pub office: Office,
    // Keep credential revocation and eviction exclusive with app authentication and SSH pool open.
    pub ssh_connection_lifecycle: Arc<RwLock<()>>,
}

impl AppState {
    /// Saves a WebDAV credential's ACL and drops its cached connection so the change applies.
    pub async fn save_app_acl(
        &self,
        username: String,
        connection_id: String,
        text: String,
    ) -> io::Result<()> {
        let app = self.clone();
        tokio::spawn(async move {
            let _lifecycle = app.ssh_connection_lifecycle.write().await;
            app.credentials
                .write_acl(&username, &connection_id, &text)
                .await?;
            app.ssh_connection_pool
                .close(&username, &format!("app_{connection_id}"))
                .await;
            Ok(())
        })
        .await
        .map_err(io::Error::other)?
    }

    /// Saves a WebDAV credential's ACL and drops its cached connection so the change applies.
    pub async fn save_app_acl(
        &self,
        username: String,
        connection_id: String,
        text: String,
    ) -> io::Result<()> {
        let app = self.clone();
        tokio::spawn(async move {
            let _lifecycle = app.webdav_connection_lifecycle.write().await;
            app.credentials
                .write_acl(&username, &connection_id, &text)
                .await?;
            app.ssh_connection_pool
                .close(&username, &ssh_connection_id(&connection_id))
                .await;
            Ok(())
        })
        .await
        .map_err(io::Error::other)?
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
