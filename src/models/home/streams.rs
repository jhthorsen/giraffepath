//! Streaming reads, uploads and directory archives for the served home directory.

use super::{ChunkReceiver, UploadChunk, UploadOutcome, UploadPolicy, blocking, ops};
use crate::ioerr;
use crate::models::{Error, FileEntry, Preconditions};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{SemaphorePermit, mpsc};

type Result<T> = std::result::Result<T, Error>;
type ChunkSender = mpsc::Sender<Result<Vec<u8>>>;

const CHUNK_SIZE: usize = 64 * 1024;
const MAX_ARCHIVE_SIZE: u64 = 256 * 1024 * 1024;

/// Streams a zip archive of `contents`, which are paths relative to the directory `rel_path`
/// without line breaks. Created by Info-ZIP's `zip` command.
pub(super) async fn create_directory_zip_stream(
    home: &Path,
    rel_path: &Path,
    contents: &[PathBuf],
    permit: SemaphorePermit<'static>,
) -> Result<(FileEntry, ChunkReceiver)> {
    let path = home.join(rel_path);
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|err| ioerr!(path, err))?;
    if !metadata.is_dir() {
        return Err(ioerr!(path, "Not a directory"));
    }
    let entry = FileEntry::from_path_and_metadata(home, &path, &metadata)?;

    // The prefix keeps zip from reading "-" as standard input, or skipping leading spaces.
    let mut names = Vec::new();
    for name in contents {
        names.extend_from_slice(b"./");
        names.extend_from_slice(name.as_os_str().as_encoded_bytes());
        names.push(b'\n');
    }

    // Without -r, only the listed names are added, and not everything in a directory. With
    // -y, a file replaced by a symlink in the meantime is not followed.
    let mut child = Command::new("zip")
        .args(["-q", "-1", "-y", "-", "-@"])
        // The environment holds secrets that zip has no use for.
        .env_clear()
        .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        .current_dir(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| ioerr!(path, format!("Unable to run zip: {err}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ioerr!(path, "zip has no input"))?;
    // Written in the background, since zip may fill its output before reading everything. If
    // zip exits early, its status tells why.
    tokio::spawn(async move { stdin.write_all(&names).await });

    let (chunks, receiver) = mpsc::channel(4);
    tokio::spawn(async move {
        let _permit = permit;
        send_zip_chunks(child, path, chunks).await;
    });
    Ok((entry, receiver))
}

/// Streams the byte range `start..end` of a file, clamped to the file size.
pub(super) async fn read_file_stream(
    home: &Path,
    rel_path: &Path,
    start: u64,
    end: Option<u64>,
) -> Result<(FileEntry, ChunkReceiver)> {
    let path = home.join(rel_path);
    let mut file = tokio::fs::File::open(&path)
        .await
        .map_err(|err| ioerr!(path, err))?;
    // Describes the open file, since the path may already hold another version.
    let metadata = file.metadata().await.map_err(|err| ioerr!(path, err))?;
    if metadata.is_dir() {
        return Err(ioerr!(path, "Not a file"));
    }
    let entry = FileEntry::from_path_and_metadata(home, &path, &metadata)?;
    file.seek(SeekFrom::Start(start))
        .await
        .map_err(|err| ioerr!(path, err))?;

    let limit = end
        .unwrap_or(entry.size)
        .min(entry.size)
        .saturating_sub(start);
    let (chunks, receiver) = mpsc::channel(4);
    tokio::spawn(send_file_chunks(file, path, limit, chunks));
    Ok((entry, receiver))
}

/// Writes uploaded chunks to a temporary file and installs it once the upload completes. The
/// preconditions are checked before receiving anything, and again when installing the file.
pub(super) async fn write_file_stream(
    home: &Path,
    rel_path: &Path,
    mut chunks: mpsc::Receiver<UploadChunk>,
    policy: UploadPolicy,
    preconditions: Preconditions,
) -> Result<UploadOutcome> {
    let path = home.join(rel_path);
    let replace = matches!(policy, UploadPolicy::Replace);
    let (home, target, conditions) = (home.to_path_buf(), path.clone(), preconditions.clone());
    let prepare = move || {
        let upload = ops::prepare_upload(&home, &target, replace, &conditions)?;
        Ok((home, upload))
    };
    let exists = match policy {
        UploadPolicy::Skip => UploadOutcome::Skipped,
        UploadPolicy::Ask | UploadPolicy::Replace => UploadOutcome::Conflict,
    };
    let (home, Some((tmp, file))) = blocking(prepare).await? else {
        return Ok(exists);
    };

    let mut file = tokio::fs::File::from_std(file);
    let written = write_chunks(&mut file, &mut chunks, &path).await;
    drop(file);
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(error);
    }
    let conditions = if replace {
        preconditions
    } else {
        Preconditions::must_not_exist()
    };
    let install = move || ops::install_temp_file(&home, &tmp, &path, &conditions);
    match blocking(install).await {
        // Created by someone else during the upload.
        Err(Error::Precondition(_)) if !replace => Ok(exists),
        result => result.map(UploadOutcome::Uploaded),
    }
}

/// Reads at most `limit` bytes for error details, then drains the rest so the writer never blocks.
async fn read_limited(mut reader: impl AsyncRead + Unpin, limit: u64) -> String {
    let mut content = Vec::new();
    let _ = (&mut reader).take(limit).read_to_end(&mut content).await;
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    String::from_utf8_lossy(&content).trim().to_string()
}

async fn send_file_chunks(
    mut file: tokio::fs::File,
    path: PathBuf,
    mut remaining: u64,
    chunks: ChunkSender,
) {
    while remaining > 0 {
        let mut buffer = vec![0; remaining.min(CHUNK_SIZE as u64) as usize];
        match file.read(&mut buffer).await {
            Ok(0) => {
                let _ = chunks
                    .send(Err(ioerr!(path, "File changed during download")))
                    .await;
                return;
            }
            Ok(read) => {
                buffer.truncate(read);
                remaining -= read as u64;
                if chunks.send(Ok(buffer)).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = chunks.send(Err(ioerr!(path, error))).await;
                return;
            }
        }
    }
}

async fn send_zip_chunks(mut child: Child, path: PathBuf, chunks: ChunkSender) {
    let (Some(mut stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = chunks.send(Err(ioerr!(path, "zip has no output"))).await;
        return;
    };
    let stderr = tokio::spawn(read_limited(stderr, 4096));

    let mut total = 0u64;
    let mut buffer = vec![0; CHUNK_SIZE];
    loop {
        let error = match stdout.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => {
                total = total.saturating_add(read as u64);
                if total <= MAX_ARCHIVE_SIZE {
                    if chunks.send(Ok(buffer[..read].to_vec())).await.is_ok() {
                        continue;
                    }
                    // The client went away; stop zip without reporting anything.
                    let _ = child.kill().await;
                    return;
                }
                ioerr!(path, "Directory archive exceeds 256 MiB compressed")
            }
            Err(error) => ioerr!(path, error),
        };
        let _ = child.kill().await;
        let _ = chunks.send(Err(error)).await;
        return;
    }

    let status = match child.wait().await {
        Ok(status) => status,
        Err(error) => {
            let _ = chunks.send(Err(ioerr!(path, error))).await;
            return;
        }
    };
    if !status.success() {
        let details = stderr.await.unwrap_or_default();
        let message = if details.is_empty() {
            format!("zip failed: {status}")
        } else {
            format!("zip failed: {status}: {details}")
        };
        let _ = chunks.send(Err(ioerr!(path, message))).await;
    }
}

async fn write_chunks(
    file: &mut tokio::fs::File,
    chunks: &mut mpsc::Receiver<UploadChunk>,
    path: &Path,
) -> Result<()> {
    loop {
        match chunks.recv().await {
            Some(UploadChunk::Data(content)) => file
                .write_all(&content)
                .await
                .map_err(|err| ioerr!(path, err))?,
            Some(UploadChunk::Complete) => break,
            Some(UploadChunk::Abort) | None => {
                return Err(ioerr!(path, "Upload was interrupted"));
            }
        }
    }
    file.flush().await.map_err(|err| ioerr!(path, err))?;
    file.sync_all().await.map_err(|err| ioerr!(path, err))
}
