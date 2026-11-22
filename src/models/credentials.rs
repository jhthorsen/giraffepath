use argon2::{
    Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString,
};
use rand::RngExt;
use std::collections::{HashMap, hash_map::Entry};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

type UserCredentials = HashMap<String, Vec<AppCredential>>;

#[derive(Clone)]
pub struct AppCredential {
    pub connection_id: String,
    pub created_at: String,
    password_hash: String,
}

impl AppCredential {
    fn new(connection_id: String, password_hash: String) -> Self {
        Self {
            connection_id,
            created_at: chrono::Utc::now().format("%Y-%m-%d").to_string(),
            password_hash,
        }
    }
}

#[derive(Clone)]
pub struct CredentialStore {
    data_dir: PathBuf,
    users: Arc<RwLock<UserCredentials>>,
}

impl CredentialStore {
    pub async fn authenticate(
        &self,
        username: &str,
        connection_id: &str,
        password: String,
    ) -> io::Result<Option<String>> {
        if !valid_id(connection_id) {
            return Ok(None);
        }
        self.ensure_user_loaded(username).await?;

        #[rustfmt::skip]
        let Some(hash) = self.users.read().await.get(username).and_then(|records| {
            records
                .iter()
                .find(|entry| entry.connection_id == connection_id)
                .map(|entry| entry.password_hash.clone())
        }) else {
            return Ok(None);
        };

        let verified = run_blocking(move || {
            Ok(PasswordHash::new(&hash)
                .is_ok_and(|hash| argon2().verify_password(password.as_bytes(), &hash).is_ok()))
        })
        .await?;

        Ok(verified.then(|| ssh_connection_id(connection_id)))
    }

    pub async fn create(&self, username: &str, connection_id: &str) -> io::Result<String> {
        check_id(connection_id)?;
        // "base" is the read-only base ACL page at /account/acl/base.
        if connection_id == "base" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Reserved connection ID",
            ));
        }

        let store = self.clone();
        let username = username.to_owned();
        let connection_id = connection_id.to_owned();

        // Keep the disk write and cache update together even if the request is cancelled.
        run_blocking(move || {
            let mut users = store.users.blocking_write();
            let mut records = match users.entry(username.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => match load(&store.data_dir, &username)? {
                    Some(records) => entry.insert(records).clone(),
                    None => Vec::new(),
                },
            };

            if records
                .iter()
                .any(|entry| entry.connection_id == connection_id)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Connection ID already exists",
                ));
            }

            let password = random_string(43);
            records.push(AppCredential::new(connection_id, hash_password(&password)?));

            save(&store.data_dir, &username, &records)?;
            users.insert(username, records);

            Ok(password)
        })
        .await
    }

    pub async fn delete(&self, username: &str, connection_id: &str) -> io::Result<()> {
        check_id(connection_id)?;

        let store = self.clone();
        let username = username.to_owned();
        let connection_id = connection_id.to_owned();

        run_blocking(move || {
            let mut users = store.users.blocking_write();
            let mut records = match users.entry(username.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => match load(&store.data_dir, &username)? {
                    Some(records) => entry.insert(records).clone(),
                    None => Vec::new(),
                },
            };

            records.retain(|entry| entry.connection_id != connection_id);
            save(&store.data_dir, &username, &records)?;
            users.insert(username.clone(), records);

            // A new credential with the same name must not inherit the old ACL.
            match fs::remove_file(acl_path(&store.data_dir, &username, &connection_id)?) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }

            Ok(())
        })
        .await
    }

    pub async fn list(&self, username: &str) -> io::Result<Vec<AppCredential>> {
        self.ensure_user_loaded(username).await?;
        let users = self.users.read().await;
        Ok(users.get(username).cloned().unwrap_or_default())
    }

    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            users: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Reads the raw ACL text of an existing credential.
    pub async fn read_acl(&self, username: &str, connection_id: &str) -> io::Result<String> {
        self.require_credential(username, connection_id).await?;
        let path = acl_path(&self.data_dir, username, connection_id)?;
        run_blocking(move || crate::models::acl::Acl::read_text(&path)).await
    }

    /// Reads `base.acl` for display. There is deliberately no way to write it.
    pub async fn read_base_acl(&self, username: &str) -> io::Result<String> {
        let path = acl_dir(&self.data_dir, username)?.join("base.acl");
        run_blocking(move || crate::models::acl::Acl::read_text(&path)).await
    }

    pub async fn regenerate(&self, username: &str, connection_id: &str) -> io::Result<String> {
        check_id(connection_id)?;

        let store = self.clone();
        let username = username.to_owned();
        let connection_id = connection_id.to_owned();

        run_blocking(move || {
            let mut users = store.users.blocking_write();
            let mut records = match users.entry(username.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => match load(&store.data_dir, &username)? {
                    Some(records) => entry.insert(records).clone(),
                    None => Vec::new(),
                },
            };

            let password = random_string(43);
            let password_hash = hash_password(&password)?;
            if let Some(record) = records
                .iter_mut()
                .find(|entry| entry.connection_id == connection_id)
            {
                record.password_hash = password_hash;
            } else {
                records.push(AppCredential::new(connection_id, password_hash));
            }

            save(&store.data_dir, &username, &records)?;
            users.insert(username, records);

            Ok(password)
        })
        .await
    }

    /// Replaces the ACL of an existing credential. `base.acl` can never be written here.
    pub async fn write_acl(
        &self,
        username: &str,
        connection_id: &str,
        text: &str,
    ) -> io::Result<()> {
        crate::models::acl::Acl::validate_text(text)
            .map_err(|errors| io::Error::new(io::ErrorKind::InvalidInput, errors.join("; ")))?;
        self.require_credential(username, connection_id).await?;
        let path = acl_path(&self.data_dir, username, connection_id)?;
        let text = text.to_owned();
        run_blocking(move || write_acl_file(&path, &text)).await
    }

    async fn ensure_user_loaded(&self, username: &str) -> io::Result<()> {
        if self.users.read().await.contains_key(username) {
            return Ok(());
        }

        let store = self.clone();
        let username = username.to_owned();
        run_blocking(move || {
            let mut users = store.users.blocking_write();
            // Another request may have filled the cache while we waited.
            if let Entry::Vacant(entry) = users.entry(username)
                && let Some(records) = load(&store.data_dir, entry.key())?
            {
                entry.insert(records);
            }
            Ok(())
        })
        .await
    }

    async fn require_credential(&self, username: &str, connection_id: &str) -> io::Result<()> {
        check_id(connection_id)?;
        if self
            .list(username)
            .await?
            .iter()
            .any(|entry| entry.connection_id == connection_id)
        {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Unknown connection ID",
            ))
        }
    }
}

pub fn ssh_connection_id(connection_id: &str) -> String {
    format!("app_{connection_id}")
}

pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn account_exists(directory: &Path, username: &str) -> io::Result<bool> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid account directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }

    // Don't give a differently cased alias an independent cache on case-insensitive filesystems.
    for entry in fs::read_dir(directory.parent().expect("users directory"))? {
        if entry?.file_name() == username {
            return Ok(true);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "Invalid account directory name",
    ))
}

fn acl_dir(data_dir: &Path, username: &str) -> io::Result<PathBuf> {
    let user_dir = store_path(data_dir, username)?;
    let user_dir = user_dir.parent().unwrap_or(data_dir);
    Ok(user_dir.join("acl"))
}

fn acl_path(data_dir: &Path, username: &str, connection_id: &str) -> io::Result<PathBuf> {
    Ok(acl_dir(data_dir, username)?.join(format!("{}.acl", ssh_connection_id(connection_id))))
}

fn argon2() -> Argon2<'static> {
    Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        Params::new(4096, 1, 1, None).expect("valid parameters"),
    )
}

fn check_id(connection_id: &str) -> io::Result<()> {
    if valid_id(connection_id) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid connection ID",
        ))
    }
}

fn hash_password(password: &str) -> io::Result<String> {
    let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>())
        .map_err(|_| io::Error::other("Salt generation failed"))?;
    argon2()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| io::Error::other("Password hashing failed"))
}

fn load(data_dir: &Path, username: &str) -> io::Result<Option<Vec<AppCredential>>> {
    let path = store_path(data_dir, username)?;
    // Don't cache empty entries for arbitrary WebDAV usernames.
    if !account_exists(path.parent().expect("user directory"), username)? {
        return Ok(None);
    }
    match fs::read_to_string(&path) {
        Ok(content) => content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut fields = line.splitn(3, ':');
                let created_at = fields.next().unwrap_or_default();
                let connection_id = fields.next().unwrap_or_default();
                let password_hash = fields.next().unwrap_or_default();
                if chrono::NaiveDate::parse_from_str(created_at, "%Y-%m-%d").is_err()
                    || !valid_id(connection_id)
                    || PasswordHash::new(password_hash).is_err()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid credential record",
                    ));
                }
                Ok(AppCredential {
                    created_at: created_at.to_owned(),
                    connection_id: connection_id.to_owned(),
                    password_hash: password_hash.to_owned(),
                })
            })
            .collect::<io::Result<_>>()
            .map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(Vec::new())),
        Err(error) => Err(error),
    }
}

fn random_string(length: usize) -> String {
    rand::rng()
        .sample_iter(rand::distr::Alphanumeric)
        .take(length)
        .map(char::from)
        .collect()
}

async fn run_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(io::Error::other)?
}

fn save(data_dir: &Path, username: &str, credentials: &[AppCredential]) -> io::Result<()> {
    let path = store_path(data_dir, username)?;
    fs::create_dir_all(path.parent().expect("user directory"))?;
    let temporary = path.with_extension(format!("{}.tmp", random_string(16)));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        for credential in credentials {
            writeln!(
                file,
                "{}:{}:{}",
                credential.created_at, credential.connection_id, credential.password_hash
            )?;
        }
        file.sync_all()?;
        fs::rename(&temporary, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn write_acl_file(path: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("ACL directory"))?;
    let temporary = path.with_extension(format!("{}.tmp", random_string(16)));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn store_path(data_dir: &Path, username: &str) -> io::Result<PathBuf> {
    if username.is_empty()
        || username == "."
        || username == ".."
        || username.contains(['/', '\\', '\0'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid account",
        ));
    }
    Ok(data_dir
        .join("users")
        .join(username)
        .join("app_credentials"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn aliases_cannot_load_another_accounts_credentials() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let password = store.create("alice", "finder").await.unwrap();
        std::os::unix::fs::symlink("alice", dir.join("users/alias")).unwrap();
        assert!(!matches!(
            store
                .authenticate("alias", "finder", password.clone())
                .await,
            Ok(Some(_))
        ));
        assert!(!matches!(
            store.authenticate("ALICE", "finder", password).await,
            Ok(Some(_))
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn concurrent_creates_are_both_persisted() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let clone = store.clone();
        let (first, second) = tokio::join!(
            store.create("alice", "finder"),
            clone.create("alice", "phone")
        );
        first.unwrap();
        second.unwrap();
        let reopened = CredentialStore::new(&dir);
        assert_eq!(reopened.list("alice").await.unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn credentials_are_independent_hashed_and_revocable() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let first = store.create("alice", "finder").await.unwrap();
        let second = store.create("alice", "phone").await.unwrap();
        assert_eq!(
            store
                .authenticate("alice", "finder", first.clone())
                .await
                .unwrap()
                .as_deref(),
            Some("app_finder")
        );
        assert!(
            store
                .authenticate("alice", "phone", first.clone())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .authenticate("bob", "finder", first.clone())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store.create("alice", "finder").await.unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let stored = fs::read_to_string(store_path(&dir, "alice").unwrap()).unwrap();
        assert!(!stored.contains(&first) && !stored.contains(&second));
        let reopened = CredentialStore::new(&dir);
        assert!(
            reopened
                .authenticate("alice", "finder", first.clone())
                .await
                .unwrap()
                .is_some()
        );
        store.delete("alice", "finder").await.unwrap();
        assert!(
            store
                .authenticate("alice", "finder", first)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .authenticate("alice", "phone", second)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            CredentialStore::new(&dir).list("alice").await.unwrap()[0].connection_id,
            "phone"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn acl_editing_only_touches_existing_app_acls() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        assert!(store.create("alice", "base").await.is_err());
        store.create("alice", "finder").await.unwrap();
        let base = store.read_base_acl("alice").await.unwrap();
        let base_path = acl_dir(&dir, "alice").unwrap().join("base.acl");

        store
            .write_acl("alice", "finder", "rw /Public\n")
            .await
            .unwrap();
        assert_eq!(
            store.read_acl("alice", "finder").await.unwrap(),
            "rw /Public\n"
        );

        for id in ["base", "web", "../base", "unknown"] {
            assert!(
                store.write_acl("alice", id, "rw /**").await.is_err(),
                "{id}"
            );
            assert!(store.read_acl("alice", id).await.is_err(), "{id}");
        }
        assert!(
            store
                .write_acl("alice", "finder", "rw Documents")
                .await
                .is_err()
        );
        assert_eq!(
            store.read_acl("alice", "finder").await.unwrap(),
            "rw /Public\n"
        );
        assert_eq!(fs::read_to_string(base_path).unwrap(), base);
        assert!(!acl_dir(&dir, "alice").unwrap().join("web.acl").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_credential_removes_its_acl() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        store.create("alice", "finder").await.unwrap();
        store.create("alice", "phone").await.unwrap();
        let finder = acl_path(&dir, "alice", "finder").unwrap();
        let phone = acl_path(&dir, "alice", "phone").unwrap();
        fs::create_dir_all(finder.parent().unwrap()).unwrap();
        fs::write(&finder, "rw /Public").unwrap();
        fs::write(&phone, "rw /Public").unwrap();

        store.delete("alice", "finder").await.unwrap();
        assert!(!finder.exists());
        assert!(phone.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_missing_credential_succeeds_repeatedly() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        store.delete("alice", "finder").await.unwrap();
        store.delete("alice", "finder").await.unwrap();
        assert_eq!(
            fs::read_to_string(store_path(&dir, "alice").unwrap()).unwrap(),
            ""
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_write_does_not_publish_changes() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let password = store.create("alice", "finder").await.unwrap();
        let path = store_path(&dir, "alice").unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(store.regenerate("alice", "finder").await.is_err());
        assert!(
            store
                .clone()
                .authenticate("alice", "finder", password)
                .await
                .unwrap()
                .is_some()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ids_cannot_escape_acl_namespace() {
        for id in ["finder", "web", "work_laptop", "phone-2", "2"] {
            assert!(valid_id(id));
        }
        for id in ["", "../web", "/web", "UPPER", "a.b", "_test", "a/b"] {
            assert!(!valid_id(id));
        }
        assert!(!valid_id(&"a".repeat(65)));
        assert!(store_path(Path::new("unused"), "../alice").is_err());
    }

    #[tokio::test]
    async fn loads_only_requested_users_and_does_not_cache_unknown_users() {
        let dir = temp_dir();
        let writer = CredentialStore::new(&dir);
        writer.create("alice", "finder").await.unwrap();
        writer.create("bob", "phone").await.unwrap();
        fs::create_dir(dir.join("users/carol")).unwrap();
        let store = CredentialStore::new(&dir);
        assert!(store.users.read().await.is_empty());
        assert_eq!(store.clone().list("alice").await.unwrap().len(), 1);
        assert!(store.list("carol").await.unwrap().is_empty());
        assert!(store.list("unknown").await.unwrap().is_empty());
        let users = store.users.read().await;
        assert_eq!(users.len(), 2);
        assert!(users.contains_key("alice"));
        assert!(users.contains_key("carol"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn malformed_records_are_not_cached_or_silently_overwritten() {
        let dir = temp_dir();
        CredentialStore::new(&dir)
            .create("alice", "finder")
            .await
            .unwrap();
        let path = store_path(&dir, "alice").unwrap();
        let stored = fs::read_to_string(&path).unwrap();
        let store = CredentialStore::new(&dir);
        for content in [
            "invalid",
            "2026-11-20:finder:invalid-hash",
            "not-a-date:finder:hash",
        ] {
            fs::write(&path, content).unwrap();
            assert_eq!(
                store.list("alice").await.err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
            assert!(store.create("alice", "phone").await.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
        }
        fs::write(&path, stored).unwrap();
        assert_eq!(store.list("alice").await.unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn recreating_a_deleted_credential_requires_the_new_password() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let old = store.create("alice", "finder").await.unwrap();
        store.delete("alice", "finder").await.unwrap();
        let new = store.create("alice", "finder").await.unwrap();
        assert!(
            store
                .authenticate("alice", "finder", old)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .authenticate("alice", "finder", new)
                .await
                .unwrap()
                .as_deref(),
            Some("app_finder")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn regeneration_creates_and_persists_a_missing_credential() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let password = store.regenerate("alice", "finder").await.unwrap();
        assert_eq!(
            CredentialStore::new(&dir)
                .authenticate("alice", "finder", password)
                .await
                .unwrap()
                .as_deref(),
            Some("app_finder")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn regeneration_replaces_only_the_selected_password() {
        let dir = temp_dir();
        let store = CredentialStore::new(&dir);
        let old = store.create("alice", "finder").await.unwrap();
        let other = store.create("alice", "phone").await.unwrap();
        let created_at = store.list("alice").await.unwrap()[0].created_at.clone();
        let new = store.regenerate("alice", "finder").await.unwrap();
        assert_ne!(old, new);
        assert!(
            store
                .authenticate("alice", "finder", old)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .authenticate("alice", "finder", new.clone())
                .await
                .unwrap()
                .as_deref(),
            Some("app_finder")
        );
        assert!(
            store
                .authenticate("alice", "phone", other)
                .await
                .unwrap()
                .is_some()
        );
        let entries = store.list("alice").await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].created_at, created_at);
        let stored = fs::read_to_string(store_path(&dir, "alice").unwrap()).unwrap();
        assert!(!stored.contains(&new));
        fs::remove_dir_all(dir).unwrap();
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("giraffepath-credentials-{}", random_string(16)))
    }
}
