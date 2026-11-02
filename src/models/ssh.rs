use super::acl::{Access, Acl};
use super::{Error, FileEntry, TrashInfo, sftp};
use crate::helpers::env_or;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::{collections::HashMap, path::Path};
use tokio::sync::{Mutex, mpsc, oneshot};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub(super) enum SshCommand {
    CopyTo {
        rel_path: PathBuf,
        to: PathBuf,
        respond_to: oneshot::Sender<Result<FileEntry>>,
    },
    MakeDir {
        rel_path: PathBuf,
        mode: i32,
        respond_to: oneshot::Sender<Result<()>>,
    },
    MoveTo {
        rel_path: PathBuf,
        to: PathBuf,
        respond_to: oneshot::Sender<Result<FileEntry>>,
    },
    ReadChunk {
        rel_path: PathBuf,
        start: u64,
        end: Option<u64>,
        respond_to: oneshot::Sender<Result<(FileEntry, Vec<u8>)>>,
    },
    ReadFileStream {
        rel_path: PathBuf,
        start: u64,
        end: Option<u64>,
        chunks: mpsc::Sender<std::result::Result<Vec<u8>, Error>>,
        respond_to: oneshot::Sender<Result<FileEntry>>,
    },
    CreateDirectoryZip {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<(FileEntry, Vec<u8>)>>,
    },
    CreateDirectoryZipStream {
        rel_path: PathBuf,
        chunks: mpsc::Sender<std::result::Result<Vec<u8>, Error>>,
        respond_to: oneshot::Sender<Result<FileEntry>>,
        permit: tokio::sync::SemaphorePermit<'static>,
    },
    ReadDir {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<Vec<FileEntry>>>,
    },
    ReadSmallFile {
        rel_path: PathBuf,
        max_size: u64,
        respond_to: oneshot::Sender<Result<(FileEntry, Vec<u8>)>>,
    },
    ReadBookmarks {
        respond_to: oneshot::Sender<Result<Vec<String>>>,
    },
    ReadTrash {
        respond_to: oneshot::Sender<Result<Vec<TrashInfo>>>,
    },
    ModifyBookmarks {
        rel_path: PathBuf,
        add: bool,
        respond_to: oneshot::Sender<Result<()>>,
    },
    RestoreFromTrash {
        id: String,
        respond_to: oneshot::Sender<Result<FileEntry>>,
    },
    SendToTrash {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<TrashInfo>>,
    },
    DeleteFromTrash {
        id: String,
        respond_to: oneshot::Sender<Result<()>>,
    },
    Stat {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<FileEntry>>,
    },
    WriteFile {
        rel_path: PathBuf,
        chunks: mpsc::Receiver<UploadChunk>,
        policy: UploadPolicy,
        respond_to: oneshot::Sender<Result<UploadOutcome>>,
    },
    CheckUploadConflict {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<bool>>,
    },
}

#[derive(Debug)]
pub enum UploadChunk {
    Data(Vec<u8>),
    Complete,
    Abort,
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadPolicy {
    #[default]
    Ask,
    Replace,
    Skip,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UploadOutcome {
    Uploaded(PathBuf),
    Conflict,
    Skipped,
}

#[derive(Clone)]
pub struct SshConnectionPool {
    connections: Arc<Mutex<HashMap<(String, String), PooledConnection>>>,
    users_dir: std::path::PathBuf,
}

struct PooledConnection {
    commander: SshCommander,
    close: oneshot::Sender<()>,
}

impl SshConnectionPool {
    pub async fn close(&self, username: &str, connection_id: &str) {
        let mut pool = self.connections.lock().await;
        if let Some(ssh) = pool.remove(&(username.to_owned(), connection_id.to_owned())) {
            let _ = ssh.close.send(());
        }
    }

    pub fn new<P: AsRef<std::path::Path>>(users_dir: P) -> Self {
        Self {
            users_dir: users_dir.as_ref().to_owned(),
            connections: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn open(&self, username: &str, connection_id: &str) -> Result<SshCommander> {
        self.open_with(username, connection_id, self.connect(username))
            .await
    }

    async fn connect(&self, username: &str) -> Result<ssh2::Session> {
        let addr = env_or("GIRAFFEPATH_DEFAULT_SSH_HOST", "localhost:22");

        // TODO Would be nice if password protected keys could be supported
        let private_key = self.users_dir.join(format!("{username}/{addr}.pem"));

        tracing::info!(
            connection_id = username.to_string(),
            private_key = private_key.to_str(),
            "Connecting to SSH"
        );
        let tcp = TcpStream::connect(addr)?;
        let mut session = ssh2::Session::new()?;
        session.set_tcp_stream(tcp);
        session.set_timeout(15_000);
        session.set_compress(true);
        session.handshake()?;
        session.userauth_pubkey_file(username, None, &private_key, None)?;

        if session.authenticated() {
            Ok(session)
        } else {
            Err(Error::Auth("Authentication failed".into()))
        }
    }

    async fn open_with(
        &self,
        username: &str,
        connection_id: &str,
        connect: impl Future<Output = Result<ssh2::Session>>,
    ) -> Result<SshCommander> {
        let mut pool = self.connections.lock().await;
        let key = (username.to_string(), connection_id.to_string());
        if let Some(ssh) = pool.get(&key)
            && !ssh.commander.tx.is_closed()
        {
            return Ok(ssh.commander.clone());
        }

        let acl_dir = self.users_dir.join(username).join("acl");
        let acl = Acl::read_for_connection(&acl_dir, connection_id)?;

        let (tx, rx) = mpsc::channel(16); // TODO Is 16 enough for the channel buffer?
        let (close, closed) = oneshot::channel();
        let ssh = connect.await?;
        tokio::spawn(spawn(rx, closed, ssh));

        let commander = SshCommander {
            acl: Arc::new(RwLock::new(acl)),
            tx,
        };

        pool.insert(
            key,
            PooledConnection {
                commander: commander.clone(),
                close,
            },
        );
        Ok(commander)
    }
}

#[derive(Clone)]
pub struct SshCommander {
    acl: Arc<RwLock<Acl>>,
    tx: mpsc::Sender<SshCommand>,
}

impl SshCommander {
    pub async fn create_file(&self, rel_path: &Path, content: Vec<u8>) -> Result<()> {
        let (sender, receiver) = mpsc::channel(2);
        sender
            .send(UploadChunk::Data(content))
            .await
            .map_err(|_| Error::Ssh("Failed to queue file content".into()))?;
        sender
            .send(UploadChunk::Complete)
            .await
            .map_err(|_| Error::Ssh("Failed to complete file content".into()))?;
        match self
            .write_file_stream(rel_path, receiver, UploadPolicy::Skip)
            .await?
        {
            UploadOutcome::Uploaded(_) | UploadOutcome::Skipped => Ok(()),
            UploadOutcome::Conflict => unreachable!("Skip policy cannot conflict"),
        }
    }

    pub fn can_access(&self, rel_path: &Path, level: Access) -> bool {
        let acl = self.acl.read().unwrap();
        acl.check(rel_path, level)
    }

    pub fn can_read_file(&self, rel_path: &Path) -> bool {
        !rel_path.is_absolute()
            && rel_path
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
            && self.check_access(rel_path, Access::ReadFile).is_ok()
    }

    pub async fn check_upload_conflict(&self, rel_path: &Path) -> Result<bool> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::WriteFile)?;

        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::CheckUploadConflict {
                rel_path,
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive upload conflict check".into()))?
    }

    #[rustfmt::skip]
    pub async fn copy_to(&self, rel_path: &Path, to: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        let to = clean_path(to);
        self.check_access(&rel_path, Access::Write)?;
        self.check_access(&to, Access::Write)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::CopyTo { rel_path: rel_path.to_path_buf(), to: to.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive MoveTo response".into()))?
    }

    pub async fn create_directory_zip(&self, rel_path: &Path) -> Result<(FileEntry, Vec<u8>)> {
        static ARCHIVE_LIMITER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let _permit = ARCHIVE_LIMITER
            .acquire()
            .await
            .map_err(|_| Error::Ssh("Directory archive service is unavailable".into()))?;

        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;

        const MAX_ARCHIVE_ENTRIES: usize = 10_000;
        const MAX_ARCHIVE_INPUT_SIZE: u64 = 1024 * 1024 * 1024;
        let mut pending = vec![rel_path.clone()];
        let mut entries = 0usize;
        let mut input_size = 0u64;
        while let Some(dir) = pending.pop() {
            for file in self.read_dir(&dir).await? {
                entries += 1;
                if entries > MAX_ARCHIVE_ENTRIES {
                    return Err(Error::Ssh(
                        "Directory archive exceeds 10,000 entries".into(),
                    ));
                }
                if file.is_dir {
                    pending.push(PathBuf::from(&file.rel_path));
                } else {
                    self.check_access(Path::new(&file.rel_path), Access::ReadFile)?;
                    input_size = input_size.saturating_add(file.size);
                    if input_size > MAX_ARCHIVE_INPUT_SIZE {
                        return Err(Error::Ssh(
                            "Directory archive exceeds 1 GiB uncompressed".into(),
                        ));
                    }
                }
            }
        }

        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::CreateDirectoryZip {
                rel_path,
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive directory archive".into()))?
    }

    pub async fn delete_from_trash(&self, id: &str) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::DeleteFromTrash {
                id: id.to_string(),
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive DeleteFromTrash".into()))?
    }

    pub async fn create_directory_zip_stream(
        &self,
        rel_path: &Path,
    ) -> Result<(
        FileEntry,
        mpsc::Receiver<std::result::Result<Vec<u8>, Error>>,
    )> {
        static ARCHIVE_LIMITER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let permit = ARCHIVE_LIMITER
            .acquire()
            .await
            .map_err(|_| Error::Ssh("Directory archive service is unavailable".into()))?;
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;
        const MAX_ARCHIVE_ENTRIES: usize = 10_000;
        const MAX_ARCHIVE_INPUT_SIZE: u64 = 1024 * 1024 * 1024;
        let mut pending = vec![rel_path.clone()];
        let mut entries = 0usize;
        let mut input_size = 0u64;
        while let Some(dir) = pending.pop() {
            for file in self.read_dir(&dir).await? {
                entries += 1;
                if entries > MAX_ARCHIVE_ENTRIES {
                    return Err(Error::Ssh(
                        "Directory archive exceeds 10,000 entries".into(),
                    ));
                }
                if file.is_dir {
                    pending.push(PathBuf::from(&file.rel_path));
                } else {
                    self.check_access(Path::new(&file.rel_path), Access::ReadFile)?;
                    input_size = input_size.saturating_add(file.size);
                    if input_size > MAX_ARCHIVE_INPUT_SIZE {
                        return Err(Error::Ssh(
                            "Directory archive exceeds 1 GiB uncompressed".into(),
                        ));
                    }
                }
            }
        }
        let (chunks_tx, chunks_rx) = mpsc::channel(4);
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::CreateDirectoryZipStream {
                rel_path,
                chunks: chunks_tx,
                respond_to: tx,
                permit,
            })
            .await?;
        let file = rx
            .await
            .map_err(|_| Error::Ssh("Failed to receive directory archive metadata".into()))??;
        Ok((file, chunks_rx))
    }

    pub async fn read_file_stream(
        &self,
        rel_path: &Path,
        start: u64,
        end: Option<u64>,
    ) -> Result<(
        FileEntry,
        mpsc::Receiver<std::result::Result<Vec<u8>, Error>>,
    )> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;
        let (chunks_tx, chunks_rx) = mpsc::channel(4);
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::ReadFileStream {
                rel_path,
                start,
                end,
                chunks: chunks_tx,
                respond_to: tx,
            })
            .await?;
        let file = rx
            .await
            .map_err(|_| Error::Ssh("Failed to receive download metadata".into()))??;
        Ok((file, chunks_rx))
    }

    pub async fn download_target(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        if self.check_access(&rel_path, Access::ReadDir).is_err() {
            self.check_access(&rel_path, Access::ReadFile)?;
        }
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::Stat {
                rel_path: rel_path.clone(),
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive Stat".into()))?
    }

    #[rustfmt::skip]
    pub async fn make_dir(&self, rel_path: &Path, mode: i32) -> Result<()> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::MakeDir)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::MakeDir { rel_path: rel_path.to_path_buf(), mode, respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive MakeDir response".into()))?
    }

    pub async fn modify_bookmarks(&self, rel_path: &Path, add: bool) -> Result<()> {
        if rel_path.is_absolute()
            || rel_path.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err(Error::Ssh("Invalid bookmark path".into()));
        }
        let rel_path = clean_path(rel_path);
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::ModifyBookmarks {
                rel_path,
                add,
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive ModifyBookmarks".into()))?
    }

    #[rustfmt::skip]
    pub async fn move_to(&self, rel_path: &Path, to: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        let to = clean_path(to);
        self.check_access(&rel_path, Access::Write)?;
        self.check_access(&to, Access::Write)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::MoveTo { rel_path: rel_path.to_path_buf(), to: to.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive MoveTo response".into()))?
    }

    /// Returns the ACL loaded when the connection was opened, as used by `can_access`.
    pub fn read_acl(&self) -> Acl {
        self.acl.read().unwrap().clone()
    }

    pub async fn read_bookmarks(&self) -> Result<Vec<String>> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::ReadBookmarks { respond_to: tx })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive Bookmarks".into()))?
    }

    #[rustfmt::skip]
    pub async fn read_chunk(&self, rel_path: &Path, start: u64, end: Option<u64>) -> Result<(FileEntry, Vec<u8>)> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::ReadChunk { rel_path, start, end, respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive ReadChunk".into()))?

    }

    #[rustfmt::skip]
    pub async fn read_dir(&self, rel_path: &Path) -> Result<Vec<FileEntry>> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::ReadDir { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive ReadDir".into()))?
    }

    pub async fn read_file_index(&self) -> Result<Vec<u8>> {
        const MAX_INDEX_SIZE: u64 = 64 * 1024 * 1024;
        let path = Path::new(".cache/giraffepath/files.v1");
        // The index is search metadata, not a browsable file, so its own ACL rule
        // must not be required. Individual indexed paths are still ACL-checked.
        let (file, content) = self.read_small_file_unchecked(path, MAX_INDEX_SIZE).await?;
        if file.size > MAX_INDEX_SIZE {
            return Err(Error::Ssh("File search index exceeds 64 MiB".into()));
        }
        Ok(content)
    }

    #[rustfmt::skip]
    pub async fn read_small_file(&self, rel_path: &Path, max_size: u64) -> Result<(FileEntry, Vec<u8>)> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;

        self.read_small_file_unchecked(&rel_path, max_size).await
    }

    pub async fn read_trash(&self) -> Result<Vec<TrashInfo>> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::ReadTrash { respond_to: tx })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive ReadTrash".into()))?
    }

    #[rustfmt::skip]
    pub async fn restore_from_trash(&self, id: &str) -> Result<FileEntry> {
        let info = self
            .read_trash()
            .await?
            .into_iter()
            .find(|info| info.id == id)
            .ok_or_else(|| Error::Ssh("Trash item does not exist".into()))?;
        self.check_access(&info.orig_path, Access::Write)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::RestoreFromTrash { id: id.to_string(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive RestoreFromTrash".into()))?
    }

    #[rustfmt::skip]
    pub async fn send_to_trash(&self, rel_path: &Path) -> Result<TrashInfo> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::Write)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::SendToTrash { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive SendToTrash".into()))?
    }

    #[rustfmt::skip]
    pub async fn stat(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::Stat { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive Stat".into()))?
    }

    #[rustfmt::skip]
    pub async fn stat_entry(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        if self.check_access(&rel_path, Access::ReadDir).is_err() {
            self.check_access(&rel_path, Access::ReadFile)?;
        }

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::Stat { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive Stat".into()))?
    }

    #[rustfmt::skip]
    pub async fn stat_file(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;

        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::Stat { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| Error::Ssh("Failed to receive Stat".into()))?
    }

    #[rustfmt::skip]
    pub async fn write_file(&self, rel_path: &Path, content: Vec<u8>) -> Result<()> {
        let (sender, receiver) = mpsc::channel(2);
        sender.send(UploadChunk::Data(content)).await.map_err(|_| Error::Ssh("Failed to queue file content".into()))?;
        sender.send(UploadChunk::Complete).await.map_err(|_| Error::Ssh("Failed to complete file content".into()))?;
        match self.write_file_stream(rel_path, receiver, UploadPolicy::Replace).await? {
            UploadOutcome::Uploaded(_) => Ok(()),
            UploadOutcome::Conflict | UploadOutcome::Skipped => unreachable!("Replace policy cannot conflict or skip"),
        }
    }

    pub async fn write_file_stream(
        &self,
        rel_path: &Path,
        chunks: mpsc::Receiver<UploadChunk>,
        policy: UploadPolicy,
    ) -> Result<UploadOutcome> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::WriteFile)?;

        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::WriteFile {
                rel_path,
                chunks,
                policy,
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive WriteFile stream".into()))?
    }

    fn check_access(&self, rel_path: &Path, level: Access) -> Result<()> {
        match self.can_access(rel_path, level) {
            true => Ok(()),
            false => Err(Error::Acl((
                rel_path.to_string_lossy().to_string(),
                level.to_string(),
            ))),
        }
    }

    async fn read_small_file_unchecked(
        &self,
        rel_path: &Path,
        max_size: u64,
    ) -> Result<(FileEntry, Vec<u8>)> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SshCommand::ReadSmallFile {
                rel_path: rel_path.to_path_buf(),
                max_size,
                respond_to: tx,
            })
            .await?;
        rx.await
            .map_err(|_| Error::Ssh("Failed to receive ReadPlain".into()))?
    }
}

fn clean_path(rel_path: &Path) -> PathBuf {
    rel_path.iter().fold(PathBuf::default(), |acc, part| {
        if part == "/" {
            acc
        } else if part == ".." {
            acc.parent().unwrap_or(&acc).to_path_buf()
        } else {
            acc.join(part)
        }
    })
}

async fn next_command(
    rx: &mut mpsc::Receiver<SshCommand>,
    closed: &mut oneshot::Receiver<()>,
) -> Option<SshCommand> {
    tokio::select! {
        biased;
        _ = closed => None,
        command = rx.recv() => command,
    }
}

async fn spawn(
    mut rx: mpsc::Receiver<SshCommand>,
    mut closed: oneshot::Receiver<()>,
    ssh: ssh2::Session,
) -> Result<()> {
    let sftp = ssh.sftp()?;
    let home = sftp.realpath(std::path::Path::new("."))?;

    while let Some(command) = next_command(&mut rx, &mut closed).await {
        #[rustfmt::skip]
        match command {
            SshCommand::CopyTo { rel_path, to, respond_to } => respond_to.send(sftp::copy_to(&sftp, &ssh, &home, &rel_path, &to)).ok(),
            SshCommand::MakeDir { rel_path, mode, respond_to } => respond_to.send(sftp::make_dir(&sftp, &home, &rel_path, mode)).ok(),
            SshCommand::MoveTo { rel_path, to, respond_to } => respond_to.send(sftp::move_to(&sftp, &ssh, &home, &rel_path, &to)).ok(),
            SshCommand::ReadChunk { rel_path, start, end, respond_to } => respond_to.send(sftp::read_chunk(&sftp, &home, &rel_path, start, end)).ok(),
            SshCommand::ReadFileStream { rel_path, start, end, chunks, respond_to } => { sftp::read_file_stream(&sftp, &home, &rel_path, start, end, chunks, respond_to).await; None },
            SshCommand::CreateDirectoryZipStream { rel_path, chunks, respond_to, permit: _permit } => { sftp::create_directory_zip_stream(&sftp, &ssh, &home, &rel_path, chunks, respond_to).await; None },
            SshCommand::CreateDirectoryZip { rel_path, respond_to } => respond_to.send(sftp::create_directory_zip(&sftp, &ssh, &home, &rel_path)).ok(),
            SshCommand::ReadDir { rel_path, respond_to } => respond_to.send(sftp::read_dir(&sftp, &home, &rel_path)).ok(),
            SshCommand::ReadSmallFile { rel_path, max_size, respond_to } => respond_to.send(sftp::read_small_file(&sftp, &home, &rel_path, max_size)).ok(),
            SshCommand::ModifyBookmarks { rel_path, add, respond_to } => respond_to.send(sftp::modify_bookmarks(&sftp, &home, &rel_path, add)).ok(),
            SshCommand::ReadBookmarks { respond_to } => respond_to.send(sftp::read_bookmarks(&sftp, &home)).ok(),
            SshCommand::ReadTrash { respond_to } => respond_to.send(sftp::read_trash(&sftp, &home)).ok(),
            SshCommand::DeleteFromTrash { id, respond_to } => respond_to.send(sftp::delete_from_trash(&sftp, &ssh, &home, &id)).ok(),
            SshCommand::RestoreFromTrash { id, respond_to } => respond_to.send(sftp::restore_from_trash(&sftp, &ssh, &home, &id)).ok(),
            SshCommand::SendToTrash { rel_path, respond_to } => respond_to.send(sftp::send_to_trash(&sftp, &ssh, &home, &rel_path)).ok(),
            SshCommand::Stat { rel_path, respond_to } => respond_to.send(sftp::stat(&sftp, &home, &rel_path)).ok(),
            SshCommand::WriteFile { rel_path, chunks, policy, respond_to } => respond_to.send(sftp::write_file_stream(&sftp, &home, &rel_path, chunks, policy).await).ok(),
            SshCommand::CheckUploadConflict { rel_path, respond_to } => respond_to.send(sftp::check_upload_conflict(&sftp, &home, &rel_path)).ok(),
        };

        // libssh2 socket send, timeout, disconnect, socket timeout, receive, and bad socket.
        if ssh2::Error::last_session_error(&ssh).is_some_and(|error| {
            matches!(
                error.code(),
                ssh2::ErrorCode::Session(-7 | -9 | -13 | -30 | -43 | -45)
            )
        }) {
            // Closing the queue lets the pool reconnect without replaying commands.
            drop(rx);
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_a_connection_leaves_other_pool_entries_usable() {
        let pool = SshConnectionPool::new("unused-test-users");
        let (target, mut target_rx, mut target_closed) =
            insert_connection(&pool, "alice", "app_finder").await;
        let others = [
            ("alice", "web"),
            ("alice", "app_phone"),
            ("bob", "app_finder"),
        ];
        let mut workers = Vec::new();
        for (username, connection_id) in others {
            workers.push(insert_connection(&pool, username, connection_id).await);
        }

        let (respond_to, response) = oneshot::channel();
        target
            .tx
            .send(SshCommand::ReadBookmarks { respond_to })
            .await
            .unwrap();
        pool.close("alice", "app_finder").await;
        pool.close("alice", "app_finder").await;

        // Existing commander clones do not keep a closed worker running or drain queued work.
        assert!(
            next_command(&mut target_rx, &mut target_closed)
                .await
                .is_none()
        );
        drop(target_rx);
        assert!(response.await.is_err());
        assert!(target.tx.is_closed());
        assert!(
            !pool
                .connections
                .lock()
                .await
                .contains_key(&("alice".into(), "app_finder".into()))
        );

        for ((username, connection_id), (commander, _rx, mut closed)) in
            others.into_iter().zip(workers)
        {
            let pooled = pool.open(username, connection_id).await.unwrap();
            assert!(pooled.tx.same_channel(&commander.tx));
            assert_eq!(closed.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        }
    }

    // Use an SSH fixture whose SFTP starting directory is a disposable directory.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires SSH_TEST_ADDR, SSH_TEST_USER and SSH_TEST_KEY"]
    async fn dropped_ssh_connection_is_replaced_without_replaying_upload() {
        use std::net::Shutdown;
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let addr = std::env::var("SSH_TEST_ADDR").unwrap();
        let user = std::env::var("SSH_TEST_USER").unwrap();
        let key = PathBuf::from(std::env::var_os("SSH_TEST_KEY").unwrap());
        let id = format!(
            "reconnect-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let source = TcpStream::connect(&addr).unwrap();
        let socket = source.try_clone().unwrap();
        let users_dir = std::env::temp_dir().join(format!("giraffepath-{id}"));
        let pool = SshConnectionPool::new(&users_dir);
        let old = pool
            .open_with(&user, &id, async { test_session(source, &user, &key) })
            .await
            .unwrap();

        assert!(old.stat(Path::new("Public/missing")).await.is_err());
        let reused = pool
            .open_with(&user, &id, async {
                panic!("ordinary file errors must not reconnect")
            })
            .await
            .unwrap();
        assert!(reused.tx.same_channel(&old.tx));

        let verifier = test_session(TcpStream::connect(&addr).unwrap(), &user, &key)
            .unwrap()
            .sftp()
            .unwrap();
        let destination = PathBuf::from(&id);
        let temporary = PathBuf::from(format!(".{id}.giraffepath"));
        assert!(!old.can_access(&destination, Access::WriteFile));
        for name in ["base", id.as_str()] {
            std::fs::write(
                users_dir
                    .join(&user)
                    .join("acl")
                    .join(format!("{name}.acl")),
                format!("rw /{id}\n"),
            )
            .unwrap();
        }

        let (upload, chunks) = mpsc::channel(2);
        let (respond_to, outcome) = oneshot::channel();
        old.tx
            .send(SshCommand::WriteFile {
                rel_path: destination.clone(),
                chunks,
                policy: UploadPolicy::Replace,
                respond_to,
            })
            .await
            .unwrap();
        upload.send(UploadChunk::Data(vec![1])).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !verifier
            .stat(&temporary)
            .is_ok_and(|stat| stat.size == Some(1))
        {
            assert!(Instant::now() < deadline, "upload did not start");
            std::thread::sleep(Duration::from_millis(10));
        }

        let (respond_to, queued) = oneshot::channel();
        old.tx
            .send(SshCommand::MakeDir {
                rel_path: destination.with_extension("queued"),
                mode: 0o700,
                respond_to,
            })
            .await
            .unwrap();
        socket.shutdown(Shutdown::Both).unwrap();
        upload.send(UploadChunk::Complete).await.unwrap();
        assert!(outcome.await.unwrap().is_err());
        assert!(
            queued.await.is_err(),
            "failed worker must not drain queued commands"
        );
        assert!(old.tx.is_closed());

        let fresh = pool
            .open_with(&user, &id, async {
                test_session(TcpStream::connect(&addr)?, &user, &key)
            })
            .await
            .unwrap();
        assert!(!fresh.tx.same_channel(&old.tx));
        assert!(fresh.can_access(&destination, Access::WriteFile));
        assert!(fresh.stat(Path::new("")).await.is_ok());
        assert!(verifier.stat(&destination).is_err(), "upload was replayed");
        assert!(
            verifier
                .stat(&destination.with_extension("queued"))
                .is_err()
        );
    }

    async fn insert_connection(
        pool: &SshConnectionPool,
        username: &str,
        connection_id: &str,
    ) -> (
        SshCommander,
        mpsc::Receiver<SshCommand>,
        oneshot::Receiver<()>,
    ) {
        let (tx, rx) = mpsc::channel(1);
        let (close, closed) = oneshot::channel();
        let commander = SshCommander {
            acl: Arc::new(RwLock::new(Acl::default())),
            tx,
        };
        pool.connections.lock().await.insert(
            (username.to_owned(), connection_id.to_owned()),
            PooledConnection {
                commander: commander.clone(),
                close,
            },
        );
        (commander, rx, closed)
    }

    fn test_session(tcp: TcpStream, username: &str, private_key: &Path) -> Result<ssh2::Session> {
        let mut session = ssh2::Session::new()?;
        session.set_tcp_stream(tcp);
        session.set_timeout(15_000);
        session.handshake()?;
        session.userauth_pubkey_file(username, None, private_key, None)?;
        Ok(session)
    }
}
