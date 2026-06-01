use std::time::{Duration, SystemTime};
use std::{fs::OpenOptions, path::PathBuf};
use time::OffsetDateTime;
use tokio::fs::remove_file;
use tower_sessions::session::{Id, Record};
use tower_sessions::{ExpiredDeletion, SessionStore, session_store};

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
                clone.delete_expired().await.unwrap();
            }
        });
    }

    pub async fn make_directory(&self) {
        tokio::fs::create_dir_all(&self.path)
            .await
            .expect("{path} must exists");
    }
}

#[async_trait::async_trait]
impl SessionStore for FileSessionStorage {
    async fn create(&self, record: &mut Record) -> session_store::Result<()> {
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.path.join(record.id.to_string()))
            .map_err(|_| session_store::Error::Backend("Failed to open file".to_string()))?;
        serde_json::to_writer(file, &record)
            .map_err(|_| session_store::Error::Backend("Failed to serialize/decode".to_string()))?;

        Ok(())
    }

    async fn save(&self, record: &Record) -> session_store::Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(self.path.join(record.id.to_string()))
            .map_err(|_| session_store::Error::Backend("Failed to open file".to_string()))?;
        serde_json::to_writer(file, &record)
            .map_err(|_| session_store::Error::Backend("Failed to serialize/decode".to_string()))?;

        Ok(())
    }

    async fn load(&self, session_id: &Id) -> session_store::Result<Option<Record>> {
        let path = self.path.join(session_id.to_string());
        if !path.is_file() {
            return Ok(None);
        }
        let file = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|_| session_store::Error::Backend("Failed to open file".to_string()))?;
        Ok(serde_json::from_reader(file)
            .map_err(|_| session_store::Error::Backend("Failed to serialize/decode".to_string()))?)
    }

    async fn delete(&self, session_id: &Id) -> session_store::Result<()> {
        let res = remove_file(self.path.join(session_id.to_string())).await;
        match res {
            Ok(_) => {}
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(session_store::Error::Backend(
                        "Failed to Delete".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl ExpiredDeletion for FileSessionStorage {
    async fn delete_expired(&self) -> session_store::Result<()> {
        let Ok(mut dir_entries) = tokio::fs::read_dir(&self.path).await else {
            return Ok(());
        };

        while let Ok(dir_entry) = dir_entries.next_entry().await {
            #[rustfmt::skip]
            let Some(dir_entry) = dir_entry else { continue; };

            #[rustfmt::skip]
            let Ok(mtime) = dir_entry.metadata().await.and_then(|m| m.modified()) else { continue; };

            #[rustfmt::skip]
            let Ok(age) = SystemTime::now().duration_since(mtime) else { continue; };
            if age < self.minimum_expiry_date {
                continue;
            }

            #[rustfmt::skip]
            let Some(session_id) = dir_entry.file_name().to_str().and_then(|e| e.parse::<Id>().ok()) else {
                continue;
            };

            let Some(session) = self.load(&session_id).await? else {
                continue;
            };

            if OffsetDateTime::now_utc() > session.expiry_date {
                self.delete(&session_id).await?;
            }
        }

        Ok(())
    }
}
