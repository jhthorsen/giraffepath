use crate::models::home;
use rand::RngExt;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, hash_map::Entry};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

/// Credentials by the resolved path of their file, so symlinked homes share one entry.
type UserCredentials = HashMap<PathBuf, Vec<AppCredential>>;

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
            created_at: time::OffsetDateTime::now_utc().date().to_string(),
            password_hash,
        }
    }
}

#[derive(Clone)]
pub struct CredentialStore {
    root: PathBuf,
    users: Arc<RwLock<UserCredentials>>,
}

impl CredentialStore {
    pub async fn authenticate(
        &self,
        username: &str,
        connection_id: &str,
        password: String,
    ) -> io::Result<Option<String>> {
        if check_id(connection_id).is_err() {
            return Ok(None);
        }
        let path = self.ensure_user_loaded(username).await?;

        #[rustfmt::skip]
        let Some(hash) = self.users.read().await.get(&path).and_then(|records| {
            records
                .iter()
                .find(|entry| entry.connection_id == connection_id)
                .map(|entry| entry.password_hash.clone())
        }) else {
            return Ok(None);
        };

        Ok(verify_password(&password, &hash).then(|| format!("app_{connection_id}")))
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
            let path = store_path(&store.root, &username)?;
            let mut users = store.users.blocking_write();
            let mut records = match users.entry(path.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => match load(&path)? {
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
            records.push(AppCredential::new(connection_id, hash_password(&password)));

            save(&path, &serialize(&records))?;
            users.insert(path, records);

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
            let path = store_path(&store.root, &username)?;
            let mut users = store.users.blocking_write();
            let mut records = match users.entry(path.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => match load(&path)? {
                    Some(records) => entry.insert(records).clone(),
                    None => Vec::new(),
                },
            };

            records.retain(|entry| entry.connection_id != connection_id);
            save(&path, &serialize(&records))?;
            users.insert(path, records);

            // A new credential with the same name must not inherit the old ACL.
            match fs::remove_file(acl_path(&store.root, &username, &connection_id)?) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }

            Ok(())
        })
        .await
    }

    pub async fn list(&self, username: &str) -> io::Result<Vec<AppCredential>> {
        let path = self.ensure_user_loaded(username).await?;
        let users = self.users.read().await;
        Ok(users.get(&path).cloned().unwrap_or_default())
    }

    /// Stores credentials and ACLs in the data directory of each home directory in `root`.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            users: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Reads the raw ACL text of an existing credential, or `base.acl` for the reserved ID
    /// `base`. Only `read_acl` can see `base.acl`; `write_acl` requires a real credential.
    pub async fn read_acl(&self, username: &str, connection_id: &str) -> io::Result<String> {
        check_id(connection_id)?;
        if connection_id != "base" {
            let known = self
                .list(username)
                .await?
                .iter()
                .any(|entry| entry.connection_id == connection_id);
            if !known {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Unknown connection ID",
                ));
            }
        }
        let path = acl_path(&self.root, username, connection_id)?;
        run_blocking(move || crate::models::acl::Acl::read_text(&path)).await
    }

    pub async fn regenerate(&self, username: &str, connection_id: &str) -> io::Result<String> {
        check_id(connection_id)?;

        let store = self.clone();
        let username = username.to_owned();
        let connection_id = connection_id.to_owned();

        run_blocking(move || {
            let path = store_path(&store.root, &username)?;
            let mut users = store.users.blocking_write();
            let mut records = match users.entry(path.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => match load(&path)? {
                    Some(records) => entry.insert(records).clone(),
                    None => Vec::new(),
                },
            };

            let password = random_string(43);
            let password_hash = hash_password(&password);
            if let Some(record) = records
                .iter_mut()
                .find(|entry| entry.connection_id == connection_id)
            {
                record.password_hash = password_hash;
            } else {
                records.push(AppCredential::new(connection_id, password_hash));
            }

            save(&path, &serialize(&records))?;
            users.insert(path, records);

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
        check_id(connection_id)?;
        let known = self
            .list(username)
            .await?
            .iter()
            .any(|entry| entry.connection_id == connection_id);
        if !known {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Unknown connection ID",
            ));
        }
        let path = acl_path(&self.root, username, connection_id)?;
        let text = text.to_owned();
        run_blocking(move || save(&path, &text)).await
    }

    /// Loads the credentials of `username` into the cache and returns their file path.
    async fn ensure_user_loaded(&self, username: &str) -> io::Result<PathBuf> {
        let store = self.clone();
        let username = username.to_owned();
        let path = run_blocking(move || store_path(&store.root, &username)).await?;
        if self.users.read().await.contains_key(&path) {
            return Ok(path);
        }

        let store = self.clone();
        run_blocking(move || {
            let mut users = store.users.blocking_write();
            // Another request may have filled the cache while we waited.
            if let Entry::Vacant(entry) = users.entry(path.clone())
                && let Some(records) = load(&path)?
            {
                entry.insert(records);
            }
            Ok(path)
        })
        .await
    }
}

pub fn check_id(id: &str) -> io::Result<()> {
    let valid = (1..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        });
    if valid {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid connection ID",
        ))
    }
}

/// Path of a credential's ACL file; the reserved ID `base` maps to `base.acl`.
fn acl_path(root: &Path, username: &str, connection_id: &str) -> io::Result<PathBuf> {
    let name = if connection_id == "base" {
        "base.acl".to_owned()
    } else {
        format!("app_{connection_id}.acl")
    };
    Ok(user_data_dir(root, username)?.join("acl").join(name))
}

/// Returns the lowercase hex SHA-256 digest of a generated app password.
///
/// A fast unsalted hash is sufficient because app passwords are server-generated
/// random strings (about 256 bits of entropy), which cannot be brute-forced from a
/// leaked digest. If users are ever allowed to choose their own passwords, switch
/// back to a slow, salted password hash such as Argon2id.
fn hash_password(password: &str) -> String {
    format!("{:x}", Sha256::digest(password.as_bytes()))
}

fn is_password_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn load(path: &Path) -> io::Result<Option<Vec<AppCredential>>> {
    // A missing file is not cached, so arbitrary WebDAV usernames cannot grow the cache.
    match fs::read_to_string(path) {
        Ok(content) => content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut fields = line.splitn(3, ':');
                let created_at = fields.next().unwrap_or_default();
                let connection_id = fields.next().unwrap_or_default();
                let password_hash = fields.next().unwrap_or_default();
                if time::Date::parse(
                    created_at,
                    time::macros::format_description!("[year]-[month]-[day]"),
                )
                .is_err()
                    || check_id(connection_id).is_err()
                    || !is_password_hash(password_hash)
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
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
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

fn save(path: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("parent directory"))?;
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

fn serialize(credentials: &[AppCredential]) -> String {
    credentials
        .iter()
        .map(|credential| {
            format!(
                "{}:{}:{}\n",
                credential.created_at, credential.connection_id, credential.password_hash
            )
        })
        .collect()
}

fn store_path(root: &Path, username: &str) -> io::Result<PathBuf> {
    Ok(user_data_dir(root, username)?.join("app_credentials"))
}

/// The data directory of a served user; other users are invalid accounts.
fn user_data_dir(root: &Path, username: &str) -> io::Result<PathBuf> {
    home::user_data_dir(root, username)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid account"))
}

/// Compares the hash of `password` with `expected` without short-circuiting.
fn verify_password(password: &str, expected: &str) -> bool {
    let actual = hash_password(password);
    actual.len() == expected.len()
        && actual
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::home::USER_DATA_DIR;

    #[tokio::test]
    async fn aliases_share_credentials_and_revocation() {
        let dir = temp_dir();
        let store = new_store(&dir);
        let password = store.create("alice", "finder").await.unwrap();
        std::os::unix::fs::symlink("alice", dir.join("homes/alias")).unwrap();
        assert!(
            store
                .authenticate("alias", "finder", password.clone())
                .await
                .unwrap()
                .is_some()
        );
        store.delete("alice", "finder").await.unwrap();
        assert!(
            store
                .authenticate("alias", "finder", password)
                .await
                .unwrap()
                .is_none()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn concurrent_creates_are_both_persisted() {
        let dir = temp_dir();
        let store = new_store(&dir);
        let clone = store.clone();
        let (first, second) = tokio::join!(
            store.create("alice", "finder"),
            clone.create("alice", "phone")
        );
        first.unwrap();
        second.unwrap();
        let reopened = new_store(&dir);
        assert_eq!(reopened.list("alice").await.unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn credentials_are_independent_hashed_and_revocable() {
        let dir = temp_dir();
        let store = new_store(&dir);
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
        let stored =
            fs::read_to_string(store_path(&new_store(&dir).root, "alice").unwrap()).unwrap();
        assert!(!stored.contains(&first) && !stored.contains(&second));
        let reopened = new_store(&dir);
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
            new_store(&dir).list("alice").await.unwrap()[0].connection_id,
            "phone"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn acl_editing_only_touches_existing_app_acls() {
        let dir = temp_dir();
        let store = new_store(&dir);
        assert!(store.create("alice", "base").await.is_err());
        store.create("alice", "finder").await.unwrap();
        let base = store.read_acl("alice", "base").await.unwrap();
        let base_path = acl_path(&store.root, "alice", "base").unwrap();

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
            assert_eq!(
                store.read_acl("alice", id).await.is_err(),
                id != "base",
                "{id}"
            );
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
        assert!(!acl_path(&store.root, "alice", "web").unwrap().exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_credential_removes_its_acl() {
        let dir = temp_dir();
        let store = new_store(&dir);
        store.create("alice", "finder").await.unwrap();
        store.create("alice", "phone").await.unwrap();
        let finder = acl_path(&store.root, "alice", "finder").unwrap();
        let phone = acl_path(&store.root, "alice", "phone").unwrap();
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
        let store = new_store(&dir);
        store.delete("alice", "finder").await.unwrap();
        store.delete("alice", "finder").await.unwrap();
        assert_eq!(
            fs::read_to_string(store_path(&new_store(&dir).root, "alice").unwrap()).unwrap(),
            ""
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_write_does_not_publish_changes() {
        let dir = temp_dir();
        let store = new_store(&dir);
        let password = store.create("alice", "finder").await.unwrap();
        let path = store_path(&new_store(&dir).root, "alice").unwrap();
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
            assert!(check_id(id).is_ok());
        }
        for id in ["", "../web", "/web", "UPPER", "a.b", "_test", "a/b"] {
            assert!(check_id(id).is_err());
        }
        assert!(check_id(&"a".repeat(65)).is_err());
        assert!(store_path(Path::new("unused"), "../alice").is_err());
    }

    #[tokio::test]
    async fn loads_only_requested_users_and_does_not_cache_unknown_users() {
        let dir = temp_dir();
        let writer = new_store(&dir);
        writer.create("alice", "finder").await.unwrap();
        writer.create("bob", "phone").await.unwrap();
        fs::create_dir_all(dir.join("homes/carol").join(USER_DATA_DIR)).unwrap();
        let store = new_store(&dir);
        assert!(store.users.read().await.is_empty());
        assert_eq!(store.clone().list("alice").await.unwrap().len(), 1);
        assert!(store.list("carol").await.unwrap().is_empty());
        assert!(store.list("unknown").await.is_err());
        let users = store.users.read().await;
        assert_eq!(users.len(), 1);
        assert!(users.contains_key(&store_path(&store.root, "alice").unwrap()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn malformed_records_are_not_cached_or_silently_overwritten() {
        let dir = temp_dir();
        new_store(&dir).create("alice", "finder").await.unwrap();
        let path = store_path(&new_store(&dir).root, "alice").unwrap();
        let stored = fs::read_to_string(&path).unwrap();
        let store = new_store(&dir);
        for content in [
            "invalid",
            "2026-11-20:finder:invalid-hash",
            "2026-02-30:finder:0000000000000000000000000000000000000000000000000000000000000000",
            "20261120:finder:0000000000000000000000000000000000000000000000000000000000000000",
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
        let store = new_store(&dir);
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
        let store = new_store(&dir);
        let password = store.regenerate("alice", "finder").await.unwrap();
        assert_eq!(
            new_store(&dir)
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
        let store = new_store(&dir);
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
        let stored =
            fs::read_to_string(store_path(&new_store(&dir).root, "alice").unwrap()).unwrap();
        assert!(!stored.contains(&new));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A store serving the home directories `dir/homes/alice` and `dir/homes/bob`.
    fn new_store(dir: &Path) -> CredentialStore {
        for user in ["alice", "bob"] {
            fs::create_dir_all(dir.join("homes").join(user)).unwrap();
        }
        CredentialStore::new(dir.join("homes"))
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("giraffepath-credentials-{}", random_string(16)))
    }
}
