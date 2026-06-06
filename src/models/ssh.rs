use super::{FileEntry, TrashInfo};
use crate::helpers::env_or;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::{collections::HashMap, path::Path};
use tokio::sync::{Mutex, mpsc, oneshot};

type Result<T> = std::result::Result<T, super::Error>;

#[derive(Debug)]
pub(super) enum SshCommand {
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
    ReadDir {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<Vec<FileEntry>>>,
    },
    ReadPlain {
        rel_path: PathBuf,
        max_size: u64,
        respond_to: oneshot::Sender<Result<(FileEntry, Vec<u8>)>>,
    },
    RestoreFromTrash {
        id: String,
        respond_to: oneshot::Sender<std::result::Result<FileEntry, super::error::Error>>,
    },
    SendToTrash {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<TrashInfo>>,
    },
    Stat {
        rel_path: PathBuf,
        respond_to: oneshot::Sender<Result<FileEntry>>,
    },
    WriteFile {
        rel_path: PathBuf,
        content: Vec<u8>,
        respond_to: oneshot::Sender<Result<()>>,
    },
}

#[derive(Clone)]
pub struct SshConnectionPool {
    keys_dir: std::path::PathBuf,
    connections: Arc<Mutex<HashMap<String, SshCommander>>>,
}

impl SshConnectionPool {
    pub async fn open(&self, connection_id: &str) -> Result<SshCommander> {
        // TODO Right now the connection_id is just the username, but the ID could be used
        // to locate a config or a connection_id.pub file with the username@hostname inside.
        let mut pool = self.connections.lock().await;
        if let Some(ssh) = pool.get(connection_id)
            && !ssh.tx.is_closed()
        {
            return Ok(ssh.clone());
        }

        let (tx, rx) = mpsc::channel(16); // TODO Is 16 enough for the channel buffer?
        let commander = SshCommander {
            connection_id: connection_id.to_string(),
            keys_dir: self.keys_dir.clone(),
            tx,
        };

        let ssh = commander.connect().await?;
        tokio::spawn(spawn(rx, ssh));
        pool.insert(connection_id.to_string(), commander.clone());
        Ok(commander)
    }

    pub fn new<P: AsRef<std::path::Path>>(keys_dir: P) -> Self {
        Self {
            keys_dir: keys_dir.as_ref().to_owned(),
            connections: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

async fn spawn(mut rx: mpsc::Receiver<SshCommand>, ssh: ssh2::Session) -> Result<()> {
    let sftp = ssh.sftp()?;
    let home = sftp.realpath(std::path::Path::new("."))?;

    loop {
        while let Some(command) = rx.recv().await {
            #[rustfmt::skip]
            match command {
                SshCommand::MakeDir { rel_path, mode, respond_to } => respond_to.send(super::sftp::make_dir(&sftp, &home, &rel_path, mode)).ok(),
                SshCommand::MoveTo { rel_path, to, respond_to } => respond_to.send(super::sftp::move_to(&sftp, &home, &rel_path, &to)).ok(),
                SshCommand::ReadChunk { rel_path, start, end, respond_to } => respond_to.send(super::sftp::read_chunk(&sftp, &home, &rel_path, start, end)).ok(),
                SshCommand::ReadDir { rel_path, respond_to } => respond_to.send(super::sftp::read_dir(&sftp, &home, &rel_path)).ok(),
                SshCommand::ReadPlain { rel_path, max_size, respond_to } => respond_to.send(super::sftp::read_plain(&sftp, &home, &rel_path, max_size)).ok(),
                SshCommand::RestoreFromTrash { id, respond_to } => respond_to.send(super::sftp::restore_from_trash(&sftp, &home, &id)).ok(),
                SshCommand::SendToTrash { rel_path, respond_to } => respond_to.send(super::sftp::send_to_trash(&sftp, &home, &rel_path)).ok(),
                SshCommand::Stat { rel_path, respond_to } => respond_to.send(super::sftp::stat(&sftp, &home, &rel_path)).ok(),
                SshCommand::WriteFile { rel_path, content, respond_to } => respond_to.send(super::sftp::write_file(&sftp, &home, &rel_path, &content)).ok(),
            };
        }
    }
}

#[derive(Clone)]
pub struct SshCommander {
    connection_id: String,
    keys_dir: std::path::PathBuf,
    tx: mpsc::Sender<SshCommand>,
}

impl SshCommander {
    async fn connect(&self) -> Result<ssh2::Session> {
        let addr = env_or("GIRAFFEPATH_DEFAULT_SSH_HOST", "localhost:22");
        let tcp = TcpStream::connect(addr)?;
        let mut session = ssh2::Session::new()?;
        session.set_tcp_stream(tcp);
        session.set_compress(true);

        // TODO Would be nice if password protected keys could be supported
        let private_key = self.keys_dir.join(format!("{}.pem", self.connection_id));
        tracing::info!(
            connection_id = self.connection_id,
            private_key = private_key.to_str(),
            "Connecting to SSH"
        );

        session.handshake()?;
        session.userauth_pubkey_file(&self.connection_id, None, &private_key, None)?;
        if session.authenticated() {
            Ok(session)
        } else {
            Err(super::Error::Ssh("Authentication failed".into()))
        }
    }

    #[rustfmt::skip]
    pub async fn make_dir(&self, rel_path: &Path, mode: i32) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::MakeDir { rel_path: rel_path.to_path_buf(), mode, respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive MakeDir response".into()))?
    }

    #[rustfmt::skip]
    pub async fn move_to(&self, rel_path: &Path, to: &Path) -> Result<FileEntry> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::MoveTo { rel_path: rel_path.to_path_buf(), to: to.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive MoveTo response".into()))?
    }

    #[rustfmt::skip]
    pub async fn read_chunk(&self, rel_path: &Path, start: u64, end: Option<u64>) -> Result<(FileEntry, Vec<u8>)> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::ReadChunk { rel_path: rel_path.into(), start, end, respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive ReadChunk".into()))?
    }

    #[rustfmt::skip]
    pub async fn read_dir(&self, rel_path: &Path) -> Result<Vec<FileEntry>> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::ReadDir { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive ReadDir".into()))?
    }

    #[rustfmt::skip]
    pub async fn read_plain(&self, rel_path: &Path, max_size: u64) -> Result<(FileEntry, Vec<u8>)> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::ReadPlain { rel_path: rel_path.to_path_buf(), max_size, respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive ReadPlain".into()))?
    }

    #[rustfmt::skip]
    pub async fn restore_from_trash(&self, id: &str) -> Result<FileEntry> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::RestoreFromTrash { id: id.to_string(), respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive RestoreFromTrash".into()))?
    }

    #[rustfmt::skip]
    pub async fn send_to_trash(&self, rel_path: &Path) -> Result<TrashInfo> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::SendToTrash { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive SendToTrash".into()))?
    }

    #[rustfmt::skip]
    pub async fn stat(&self, rel_path: &Path) -> Result<FileEntry> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::Stat { rel_path: rel_path.to_path_buf(), respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive Stat".into()))?
    }

    #[rustfmt::skip]
    pub async fn write_file(&self, rel_path: &Path, content: Vec<u8>) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(SshCommand::WriteFile { rel_path: rel_path.to_path_buf(), content, respond_to: tx }).await?;
        rx.await.map_err(|_| super::Error::Ssh("Failed to receive WriteFile".into()))?
    }
}
