use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use time::OffsetDateTime;
use tokio::fs::remove_file;
use tower_sessions::session::{Id, Record};
use tower_sessions::{ExpiredDeletion, SessionStore, session_store};

/// How long a signed-in session lasts without being saved again.
pub const SESSION_LIFETIME: time::Duration = time::Duration::days(7);

/// Suffix of session files being written. These are renamed when complete.
const TEMPORARY_SUFFIX: &str = ".tmp";

#[derive(Debug, Clone)]
pub struct FileSessionStorage {
    path: PathBuf,
    minimum_expiry_date: Duration,
}

impl FileSessionStorage {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        FileSessionStorage {
            path: path.into(),
            minimum_expiry_date: Duration::from_secs(600),
        }
    }

    pub fn continuously_cleanup(&self, period: Duration) {
        let clone = self.clone();
        tokio::task::spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.reset();
            loop {
                interval.tick().await;
                if let Err(error) = clone.delete_expired().await {
                    tracing::error!(%error, "Could not delete expired sessions");
                }
            }
        });
    }

    pub async fn make_directory(&self) {
        tokio::fs::create_dir_all(&self.path)
            .await
            .expect("{path} must exists");
    }

    fn session_path(&self, session_id: &Id) -> PathBuf {
        self.path.join(session_id.to_string())
    }

    /// Whether cleanup should delete a file last modified `age` ago. Files that cannot be
    /// read are kept as long as a session could last.
    fn should_delete(&self, path: &Path, age: Duration) -> bool {
        let outlived = age > SESSION_LIFETIME.unsigned_abs();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        if name.ends_with(TEMPORARY_SUFFIX) {
            return outlived;
        }
        if name.parse::<Id>().is_err() {
            return false;
        }
        match read_record(path) {
            Ok(record) => record.is_some_and(|record| !is_active(&record)),
            Err(error) => {
                tracing::warn!(%error, "Could not read a session during cleanup");
                outlived
            }
        }
    }

    /// Writes a complete session to a temporary file, and passes its path to `publish`,
    /// which makes it available as the path of the session.
    fn write_record(
        &self,
        record: &Record,
        publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> session_store::Result<()> {
        let path = self.session_path(&record.id);
        let suffix = rand::random::<u64>();
        let temporary = self
            .path
            .join(format!("{}.{suffix:x}{TEMPORARY_SUFFIX}", record.id));
        let content = serde_json::to_vec(record)
            .map_err(|error| session_store::Error::Encode(error.to_string()))?;

        let result = std::fs::OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(&temporary)
            .and_then(|mut file| file.write_all(&content))
            .and_then(|()| publish(&temporary, &path));
        // Already gone if it was renamed.
        let _ = std::fs::remove_file(&temporary);
        result.map_err(|error| {
            session_store::Error::Backend(format!("Failed to write session: {error}"))
        })
    }
}

#[async_trait::async_trait]
impl SessionStore for FileSessionStorage {
    async fn create(&self, record: &mut Record) -> session_store::Result<()> {
        // Unlike a rename, a hard link fails if the session already exists.
        self.write_record(record, |temporary, path| {
            std::fs::hard_link(temporary, path)
        })
    }

    async fn save(&self, record: &Record) -> session_store::Result<()> {
        self.write_record(record, |temporary, path| {
            // Do not bring back a session deleted by signing out.
            std::fs::metadata(path)?;
            std::fs::rename(temporary, path)
        })
    }

    async fn load(&self, session_id: &Id) -> session_store::Result<Option<Record>> {
        match read_record(&self.session_path(session_id)) {
            Ok(record) => Ok(record.filter(is_active)),
            // A damaged session is treated as signed out, so the user can sign in again.
            Err(error @ session_store::Error::Decode(_)) => {
                tracing::warn!(%error, "Ignoring a damaged session");
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn delete(&self, session_id: &Id) -> session_store::Result<()> {
        match remove_file(self.session_path(session_id)).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(
                session_store::Error::Backend(format!("Failed to delete session: {error}")),
            ),
            _ => Ok(()),
        }
    }
}

#[async_trait::async_trait]
impl ExpiredDeletion for FileSessionStorage {
    async fn delete_expired(&self) -> session_store::Result<()> {
        let Ok(mut dir_entries) = tokio::fs::read_dir(&self.path).await else {
            return Ok(());
        };

        while let Ok(Some(dir_entry)) = dir_entries.next_entry().await {
            #[rustfmt::skip]
            let Ok(mtime) = dir_entry.metadata().await.and_then(|m| m.modified()) else { continue; };

            #[rustfmt::skip]
            let Ok(age) = SystemTime::now().duration_since(mtime) else { continue; };
            if age < self.minimum_expiry_date || !self.should_delete(&dir_entry.path(), age) {
                continue;
            }
            if let Err(error) = remove_file(dir_entry.path()).await {
                tracing::warn!(%error, "Could not delete an expired session");
            }
        }

        Ok(())
    }
}

fn is_active(record: &Record) -> bool {
    record.expiry_date > OffsetDateTime::now_utc()
}

/// Reads a session, whether or not it has expired. `None` if it does not exist.
fn read_record(path: &Path) -> session_store::Result<Option<Record>> {
    match std::fs::read(path) {
        Ok(content) => serde_json::from_slice(&content)
            .map(Some)
            .map_err(|error| session_store::Error::Decode(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(session_store::Error::Backend(format!(
            "Failed to read session: {error}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(FileSessionStorage);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.path);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let name = format!("giraffepath-sessions-{:032x}", rand::random::<u128>());
            let path = std::env::temp_dir().join(name);
            std::fs::create_dir(&path).unwrap();
            Self(FileSessionStorage::new(path))
        }

        fn age(&self, name: &str, age: Duration) {
            let file = std::fs::File::options()
                .write(true)
                .open(self.0.path.join(name))
                .unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
        }

        fn names(&self) -> Vec<String> {
            let entries = std::fs::read_dir(&self.0.path).unwrap();
            entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        }
    }

    #[tokio::test]
    async fn cleanup_continues_past_unreadable_files() {
        let fixture = Fixture::new();
        let hour = Duration::from_secs(3600);
        let mut expired = record(-time::Duration::minutes(1));
        let mut active = record(time::Duration::days(1));
        fixture.0.create(&mut expired).await.unwrap();
        fixture.0.create(&mut active).await.unwrap();
        let (recent, old) = (Id::default().to_string(), Id::default().to_string());
        let leftover = format!("{}.0.tmp", Id::default());
        for name in [&recent, &old, &leftover] {
            std::fs::write(fixture.0.path.join(name), "{").unwrap();
        }
        for name in [&expired.id.to_string(), &active.id.to_string(), &recent] {
            fixture.age(name, hour);
        }
        for name in [&old, &leftover] {
            fixture.age(name, hour * 24 * 8);
        }

        fixture.0.delete_expired().await.unwrap();

        let mut expected = vec![active.id.to_string(), recent];
        let mut names = fixture.names();
        expected.sort();
        names.sort();
        assert_eq!(names, expected);
    }

    #[tokio::test]
    async fn only_active_and_readable_sessions_are_loaded() {
        let fixture = Fixture::new();
        let mut active = record(time::Duration::days(1));
        let mut expired = record(-time::Duration::minutes(1));
        fixture.0.create(&mut active).await.unwrap();
        fixture.0.create(&mut expired).await.unwrap();
        assert!(fixture.0.load(&active.id).await.unwrap().is_some());
        assert!(fixture.0.load(&expired.id).await.unwrap().is_none());

        std::fs::write(fixture.0.path.join(active.id.to_string()), "{").unwrap();
        assert!(fixture.0.load(&active.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn saving_replaces_the_session_but_never_restores_a_deleted_one() {
        let fixture = Fixture::new();
        let mut session = record(time::Duration::days(1));
        fixture.0.create(&mut session).await.unwrap();
        session.data.insert("username".into(), "alice".into());
        fixture.0.save(&session).await.unwrap();
        let loaded = fixture.0.load(&session.id).await.unwrap().unwrap();
        assert_eq!(loaded.data["username"], "alice");
        assert_eq!(fixture.names(), [session.id.to_string()]);

        fixture.0.delete(&session.id).await.unwrap();
        assert!(fixture.0.save(&session).await.is_err());
        assert!(fixture.names().is_empty());
    }

    fn record(expires_in: time::Duration) -> Record {
        Record {
            id: Id::default(),
            data: Default::default(),
            expiry_date: OffsetDateTime::now_utc() + expires_in,
        }
    }
}
