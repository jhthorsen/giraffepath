use crate::helpers::env_or;
use argon2::{Argon2, Params, PasswordHash, PasswordVerifier};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

#[derive(Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub oauth_client: crate::oidc::BasicClient,
    pub ssh_connection_pool: crate::models::ssh::SshConnectionPool,
    pub userinfo_url: String,
    pub office: Office,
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

impl AppState {
    pub fn authenticate(&self, username: &str, password: &str) -> Option<String> {
        if username.is_empty() {
            return None;
        }

        let path = self.data_dir.join(format!("users/{username}/app_secrets"));
        let Ok(file) = std::fs::File::open(&path) else {
            return None;
        };

        for line in BufReader::new(file).lines() {
            let Ok(line) = line else { continue };
            let Some((id, hash)) = line.split_once(':') else {
                continue;
            };

            let hash = hash.trim().to_string();
            if hash.is_empty() || hash.starts_with('#') {
                continue;
            }

            if let Ok(parsed) = PasswordHash::new(&hash) {
                // Copilot says:
                // Low cost params are sufficient for high-entropy random tokens (256-bit).
                // t_cost=1, m_cost=4096 KiB keeps verification ~5ms vs ~100ms at defaults.
                let params = Params::new(4096, 1, 1, None).expect("valid argon2 params");
                let argon2 =
                    Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
                if argon2.verify_password(password.as_bytes(), &parsed).is_ok() {
                    return Some(id.to_string());
                }
            }
        }

        None
    }
}
