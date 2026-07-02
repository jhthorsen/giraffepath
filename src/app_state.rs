use argon2::{Argon2, Params, PasswordHash, PasswordVerifier};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

#[derive(Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub oauth_client: crate::oidc::BasicClient,
    pub ssh_connection_pool: crate::models::ssh::SshConnectionPool,
    pub userinfo_url: String,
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
