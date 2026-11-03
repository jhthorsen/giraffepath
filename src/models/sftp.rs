use super::ssh::{UploadChunk, UploadOutcome, UploadPolicy};
use super::{Error, FileEntry, TrashInfo};
use crate::ioerr;
use askama::Template;
use ssh2::{RenameFlags, Session, Sftp};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

mod bookmarks;
pub(super) use bookmarks::*;

type Result<T> = std::result::Result<T, Error>;

pub(super) fn check_upload_conflict(sftp: &Sftp, home: &Path, rel_path: &Path) -> Result<bool> {
    let path = home.join(rel_path);
    let parent = path
        .parent()
        .ok_or_else(|| ioerr!(path, "Unable to get parent directory"))?;
    let parent_stat = sftp.stat(parent).map_err(|err| ioerr!(parent, err))?;
    if !parent_stat.is_dir() {
        return Err(ioerr!(parent, "Upload destination is not a directory"));
    }
    Ok(sftp.stat(&path).is_ok())
}

pub(super) fn copy_to(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    from: &Path,
    to: &Path,
) -> Result<FileEntry> {
    let from_path = home.join(from);
    let to_path = home.join(to);
    let (parent, name) = match sftp.stat(&to_path).map(|s| s.is_dir()) {
        Ok(true) => (
            to_path.as_path(),
            from_path
                .file_name()
                .ok_or_else(|| ioerr!(to_path, "Unable to get file name"))?,
        ),
        Ok(false) | Err(_) => (
            to_path
                .parent()
                .ok_or_else(|| ioerr!(to_path, "Unable to get parent directory"))?,
            to_path
                .file_name()
                .ok_or_else(|| ioerr!(to_path, "Unable to get file name"))?,
        ),
    };

    let mut candidate = parent.join(name);
    for copy_number in 1.. {
        if candidate != from_path && sftp.stat(&candidate).is_err() {
            break;
        }
        candidate = parent.join(copy_name(name, copy_number));
    }

    copy_file(ssh, &from_path, &candidate)?;

    FileEntry::from_path_and_stat(
        home,
        &candidate,
        &sftp
            .stat(&candidate)
            .map_err(|err| ioerr!(candidate, err))?,
    )
}

pub(super) fn create_directory_zip(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    rel_path: &Path,
) -> Result<(FileEntry, Vec<u8>)> {
    const MAX_ARCHIVE_SIZE: usize = 256 * 1024 * 1024;
    let path = home.join(rel_path);
    let stat = sftp.stat(&path).map_err(|err| ioerr!(path, err))?;
    if !stat.is_dir() {
        return Err(ioerr!(path, "Not a directory"));
    }
    let entry = FileEntry::from_path_and_stat(home, &path, &stat)?;

    let mut channel = ssh.channel_session()?;
    // Run zip from the selected directory so names with spaces are never
    // interpreted as input patterns by Info-ZIP.
    let command = format!("cd -- {} && zip -r -q -1 -y - .", shell_escape(&path));
    channel.exec(&command)?;

    let mut archive = Vec::new();
    std::io::Read::take(&mut channel, (MAX_ARCHIVE_SIZE + 1) as u64).read_to_end(&mut archive)?;
    if archive.len() > MAX_ARCHIVE_SIZE {
        channel.close()?;
        channel.wait_close()?;
        return Err(ioerr!(path, "Directory archive exceeds 256 MiB compressed"));
    }
    let mut stderr = Vec::new();
    channel.stderr().take(4096).read_to_end(&mut stderr)?;
    channel.wait_close()?;
    let exit_status = channel.exit_status()?;
    if exit_status != 0 {
        let details = String::from_utf8_lossy(&stderr);
        let details = details.trim();
        return Err(ioerr!(
            path,
            format!(
                "Unable to create directory archive (remote zip exited {exit_status}): {}",
                if details.is_empty() {
                    "no error details from remote command"
                } else {
                    details
                }
            )
        ));
    }

    Ok((entry, archive))
}

pub(super) fn make_dir(sftp: &Sftp, home: &Path, rel_path: &Path, mode: i32) -> Result<()> {
    let path = home.join(rel_path);
    match sftp.stat(&path) {
        Ok(stat) if stat.is_dir() => return Ok(()),
        Ok(_) => return Err(ioerr!(path, "Not a directory")),
        Err(_) => {}
    }

    for p in path.ancestors().skip(1).collect::<Vec<_>>().iter().rev() {
        let _ = sftp.mkdir(p, mode);
    }

    sftp.mkdir(&path, mode).map_err(|err| ioerr!(path, err))?;
    Ok(())
}

pub(super) fn move_to(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    from: &Path,
    to: &Path,
) -> Result<FileEntry> {
    let from_path = home.join(from);
    let to_path = home.join(to);

    let to_path = match sftp.stat(&to_path).map(|s| s.is_dir()) {
        Ok(false) | Err(_) => to_path,
        Ok(true) => to_path.join(
            from_path
                .file_name()
                .ok_or_else(|| ioerr!(to_path, "Unable to get file name"))?,
        ),
    };

    if from_path != to_path {
        move_file(sftp, ssh, &from_path, &to_path)?;
        let moved_to = to_path.strip_prefix(home).unwrap_or(to);
        if let Err(error) = rewrite_bookmarks_for_move(sftp, home, from, moved_to) {
            tracing::warn!(%error, from = %from.display(), to = %moved_to.display(), "Could not update bookmarks after move");
        }
    }

    FileEntry::from_path_and_stat(
        home,
        &to_path,
        &sftp.stat(&to_path).map_err(|err| ioerr!(to_path, err))?,
    )
}

pub(super) fn read_chunk(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    start: u64,
    end: Option<u64>,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = home.join(rel_path);
    let stat = sftp.stat(&path).map_err(|err| ioerr!(path, err))?;
    let file = FileEntry::from_path_and_stat(home, &path, &stat)?;
    let mut fh = sftp.open(&path).map_err(|err| ioerr!(path, err))?;
    fh.seek(std::io::SeekFrom::Start(start))?;

    let content = if let Some(end) = end {
        if end <= start {
            vec![]
        } else {
            let mut content = vec![0; (end - start) as usize];
            let mut read = 0;
            while read < content.len() {
                let n = fh.read(&mut content[read..])?;
                if n == 0 {
                    break;
                }
                read += n;
            }
            content.truncate(read);
            content
        }
    } else {
        let mut content = vec![];
        fh.read_to_end(&mut content)?;
        content
    };

    Ok((file, content))
}

pub(super) fn read_dir(sftp: &Sftp, home: &Path, rel_path: &Path) -> Result<Vec<FileEntry>> {
    let dh = sftp
        .readdir(home.join(rel_path))
        .map_err(|err| ioerr!(rel_path, err))?;
    let files = dh
        .iter()
        .filter_map(|(path, stat)| FileEntry::from_path_and_stat(home, path, stat).ok())
        .collect();

    Ok(files)
}

pub(super) fn read_small_file(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    max_size: u64,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = home.join(rel_path);
    let stat = sftp.stat(&path).map_err(|err| ioerr!(path, err))?;

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| ioerr!(path, "Unable to get file name"))?;

    let is_media = mime_guess::from_path(&name)
        .first()
        .map(|m| matches!(m.type_().as_str(), "image" | "video" | "audio"))
        .unwrap_or(false);

    let file = FileEntry::from_path_and_stat(home, &path, &stat)?;
    if file.size == 0 || is_media || file.size > max_size {
        return Ok((file, vec![]));
    }

    let mut content = vec![];
    sftp.open(&path)
        .map_err(|err| ioerr!(path, err))?
        .read_to_end(&mut content)?;

    // Treat files containing NUL bytes as binary (same heuristic as git).
    if content.contains(&0u8) {
        return Ok((file, vec![]));
    }

    Ok((file, content))
}

pub(super) fn restore_from_trash(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    id: &str,
) -> std::result::Result<FileEntry, Error> {
    validate_trash_id(id)?;
    let (files_dir, info_dir) = trash_directories(sftp, home)?;

    let mut info_content = String::new();
    let info_file = info_path(&info_dir, id);
    sftp.open(&info_file)
        .map_err(|err| ioerr!(info_file, err))?
        .read_to_string(&mut info_content)?;
    let info = TrashInfo::from_file(id, &info_content)?;

    let Ok(relative_path) = info.orig_path.strip_prefix(home) else {
        return Err(ioerr!(info.orig_path, "Restore path is outside of home"));
    };
    if !safe_relative_path(relative_path) {
        return Err(ioerr!(info.orig_path, "Invalid restore path"));
    }
    if sftp.lstat(&info.orig_path).is_ok() {
        return Err(ioerr!(info.orig_path, "Restore destination already exists"));
    }
    let parent = info
        .orig_path
        .parent()
        .ok_or_else(|| ioerr!(info.orig_path, "Restore destination has no parent"))?;
    let resolved_parent = sftp.realpath(parent).map_err(|err| ioerr!(parent, err))?;
    if !resolved_parent.starts_with(home) {
        return Err(ioerr!(
            resolved_parent,
            "Restore destination is outside of home"
        ));
    }

    move_file(sftp, ssh, &files_dir.join(id), &info.orig_path)?;
    sftp.unlink(&info_file)
        .map_err(|err| ioerr!(info_file, err))?;
    FileEntry::from_path_and_stat(
        home,
        &info.orig_path,
        &sftp
            .stat(&info.orig_path)
            .map_err(|err| ioerr!(info.orig_path, err))?,
    )
}

pub(super) fn read_trash(sftp: &Sftp, home: &Path) -> Result<Vec<TrashInfo>> {
    let (files_dir, info_dir) = trash_paths(home);
    if sftp.stat(&info_dir).is_err() || sftp.stat(&files_dir).is_err() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for (info_path, _) in sftp
        .readdir(&info_dir)
        .map_err(|err| ioerr!(info_dir, err))?
    {
        if info_path.parent() != Some(info_dir.as_path()) {
            continue;
        }
        let Some(id) = info_path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(TRASH_INFO_SUFFIX))
        else {
            continue;
        };
        if validate_trash_id(id).is_err() {
            continue;
        }
        let mut content = String::new();
        let Ok(mut info_file) = sftp.open(&info_path) else {
            continue;
        };
        if info_file.read_to_string(&mut content).is_err() {
            continue;
        }
        let Ok(mut info) = TrashInfo::from_file(id, &content) else {
            continue;
        };
        let Ok(relative_path) = info.orig_path.strip_prefix(home) else {
            continue;
        };
        if !safe_relative_path(relative_path) {
            continue;
        }
        info.orig_path = relative_path.to_path_buf();
        let file_path = files_dir.join(id);
        let Ok(stat) = sftp.lstat(&file_path) else {
            continue;
        };
        let Ok(file) = FileEntry::from_path_and_stat(home, &file_path, &stat) else {
            continue;
        };
        info.file = file;
        entries.push(info);
    }
    Ok(entries)
}

pub(super) fn delete_from_trash(sftp: &Sftp, ssh: &Session, home: &Path, id: &str) -> Result<()> {
    validate_trash_id(id)?;
    let (files_dir, info_dir) = trash_paths(home);
    let file_path = files_dir.join(id);
    let info_path = info_path(&info_dir, id);
    remove_tree(ssh, &file_path)?;
    if sftp.stat(&info_path).is_ok() {
        sftp.unlink(&info_path)
            .map_err(|err| ioerr!(info_path, err))?;
    }
    Ok(())
}

fn validate_trash_id(id: &str) -> Result<()> {
    let mut components = Path::new(id).components();
    if id.is_empty()
        || !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(ioerr!(Path::new(id), "Invalid trash ID"));
    }
    Ok(())
}

fn safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

const TRASH_INFO_SUFFIX: &str = ".trashinfo";

fn info_path(info_dir: &Path, id: &str) -> PathBuf {
    info_dir.join(format!("{id}{TRASH_INFO_SUFFIX}"))
}

fn trash_paths(home: &Path) -> (PathBuf, PathBuf) {
    (
        home.join(".local/share/Trash/files"),
        home.join(".local/share/Trash/info"),
    )
}

fn remove_tree(ssh: &Session, path: &Path) -> Result<()> {
    let mut channel = ssh.channel_session()?;
    channel.exec(&format!("rm -rf -- {}", shell_escape(path)))?;
    let mut stderr = Vec::new();
    channel.stderr().take(4096).read_to_end(&mut stderr)?;
    channel.read_to_end(&mut Vec::new())?;
    channel.wait_close()?;
    if channel.exit_status()? == 0 {
        Ok(())
    } else {
        let details = String::from_utf8_lossy(&stderr);
        Err(ioerr!(
            path,
            format!(
                "Unable to permanently delete trash item: {}",
                details.trim()
            )
        ))
    }
}

pub(super) fn send_to_trash(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    rel_path: &Path,
) -> std::result::Result<TrashInfo, Error> {
    let from = home.join(rel_path);
    let mut info = TrashInfo::from_orig_path(&from)?;

    let (files_dir, info_dir) = trash_directories(sftp, home)?;
    let (name, ext) = match info.id.rsplit_once('.') {
        Some((a, b)) => (a.to_string(), format!(".{b}")),
        None => (info.id.to_string(), String::new()),
    };

    const MAX_DEDUP_ATTEMPTS: u32 = 100;
    let mut n = 0u32;
    let mut info_fh = loop {
        match sftp.open_mode(
            info_path(&info_dir, &info.id),
            ssh2::OpenFlags::EXCLUSIVE | ssh2::OpenFlags::WRITE,
            0o600,
            ssh2::OpenType::File,
        ) {
            Ok(fh) => break fh,
            Err(_) if n < MAX_DEDUP_ATTEMPTS => {
                n += 1;
                info.id = format!("{name}_{n}{ext}");
            }
            Err(err) => return Err(err.into()),
        }
    };

    // Write trashinfo before moving the file so a write failure leaves the
    // original file untouched. Clean up the trashinfo on any error.
    if let Err(err) = info_fh.write_all(info.render().unwrap().as_bytes()) {
        sftp.unlink(&info_path(&info_dir, &info.id)).ok();
        return Err(err.into());
    }

    if let Err(err) = move_file(sftp, ssh, &from, &files_dir.join(&info.id)) {
        sftp.unlink(&info_path(&info_dir, &info.id)).ok();
        return Err(err);
    }

    Ok(info)
}

pub(super) fn stat(sftp: &Sftp, home: &Path, rel_path: &Path) -> Result<FileEntry> {
    let path = home.join(rel_path);
    FileEntry::from_path_and_stat(home, &path, &sftp.stat(&path)?)
}

pub(super) fn write_file(sftp: &Sftp, home: &Path, rel_path: &Path, content: &[u8]) -> Result<()> {
    let path = home.join(rel_path);
    create_parent_dirs(sftp, &path)?;
    let (tmp, mut fh) = open_temp_file(sftp, &path)?;
    if let Err(error) = fh.write_all(content) {
        drop(fh);
        let _ = sftp.unlink(&tmp);
        return Err(error.into());
    }
    drop(fh);
    install_temp_file(sftp, &tmp, &path)
}

pub(super) async fn write_file_stream(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    mut chunks: tokio::sync::mpsc::Receiver<UploadChunk>,
    policy: UploadPolicy,
) -> Result<UploadOutcome> {
    let path = home.join(rel_path);
    create_parent_dirs(sftp, &path)?;

    let exists = sftp.stat(&path).is_ok();
    let destination = match (exists, policy) {
        (true, UploadPolicy::Ask) => return Ok(UploadOutcome::Conflict),
        (true, UploadPolicy::Skip) => return Ok(UploadOutcome::Skipped),
        (true, UploadPolicy::Replace) | (false, _) => path,
    };

    write_chunks_to_file(sftp, &destination, &mut chunks).await?;
    Ok(UploadOutcome::Uploaded(
        destination
            .strip_prefix(home)
            .unwrap_or(rel_path)
            .to_path_buf(),
    ))
}

pub(super) async fn read_file_stream(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    start: u64,
    end: Option<u64>,
    chunks: tokio::sync::mpsc::Sender<std::result::Result<Vec<u8>, Error>>,
    respond_to: tokio::sync::oneshot::Sender<Result<FileEntry>>,
) {
    let path = home.join(rel_path);
    let result = (|| {
        let stat = sftp.stat(&path).map_err(|err| ioerr!(path, err))?;
        if stat.is_dir() {
            return Err(ioerr!(path, "Not a file"));
        }
        let entry = FileEntry::from_path_and_stat(home, &path, &stat)?;
        let mut fh = sftp.open(&path).map_err(|err| ioerr!(path, err))?;
        fh.seek(std::io::SeekFrom::Start(start))?;
        Ok((entry, fh))
    })();
    let (entry, mut fh) = match result {
        Ok(result) => result,
        Err(error) => {
            let _ = respond_to.send(Err(error));
            return;
        }
    };
    let _ = respond_to.send(Ok(entry.clone()));

    let limit = end
        .unwrap_or(entry.size)
        .min(entry.size)
        .saturating_sub(start);
    let mut remaining = limit;
    while remaining > 0 {
        let mut buffer = vec![0; remaining.min(64 * 1024) as usize];
        match fh.read(&mut buffer) {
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
                let _ = chunks.send(Err(error.into())).await;
                return;
            }
        }
    }
}

pub(super) async fn create_directory_zip_stream(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    rel_path: &Path,
    chunks: tokio::sync::mpsc::Sender<std::result::Result<Vec<u8>, Error>>,
    respond_to: tokio::sync::oneshot::Sender<Result<FileEntry>>,
) {
    const MAX_ARCHIVE_SIZE: u64 = 256 * 1024 * 1024;
    let path = home.join(rel_path);
    let result = (|| {
        let stat = sftp.stat(&path).map_err(|err| ioerr!(path, err))?;
        if !stat.is_dir() {
            return Err(ioerr!(path, "Not a directory"));
        }
        let entry = FileEntry::from_path_and_stat(home, &path, &stat)?;
        let mut channel = ssh.channel_session()?;
        let command = format!("cd -- {} && zip -r -q -1 -y - .", shell_escape(&path));
        channel.exec(&command)?;
        Ok((entry, channel))
    })();
    let (entry, mut channel) = match result {
        Ok(result) => result,
        Err(error) => {
            let _ = respond_to.send(Err(error));
            return;
        }
    };
    let _ = respond_to.send(Ok(entry));

    let mut total = 0u64;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match channel.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total = total.saturating_add(read as u64);
                if total > MAX_ARCHIVE_SIZE {
                    let _ = chunks
                        .send(Err(ioerr!(
                            path,
                            "Directory archive exceeds 256 MiB compressed"
                        )))
                        .await;
                    let _ = channel.close();
                    return;
                }
                if chunks.send(Ok(buffer[..read].to_vec())).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = chunks.send(Err(error.into())).await;
                return;
            }
        }
    }
    let mut stderr = Vec::new();
    let _ = channel.stderr().take(4096).read_to_end(&mut stderr);
    let exit_status = match channel.wait_close().and_then(|()| channel.exit_status()) {
        Ok(status) => status,
        Err(error) => {
            let _ = chunks.send(Err(error.into())).await;
            return;
        }
    };
    if exit_status != 0 {
        let details = String::from_utf8_lossy(&stderr);
        let details = details.trim();
        let message = if details.is_empty() {
            format!("Remote zip exited with status {exit_status}")
        } else {
            format!("Remote zip exited with status {exit_status}: {details}")
        };
        let _ = chunks.send(Err(ioerr!(path, message))).await;
    }
}

fn copy_file(ssh: &Session, from: &Path, to: &Path) -> Result<()> {
    let mut chan = ssh.channel_session()?;

    // --update=none-fail might not be available on all systems,
    // but it prevents clobbering an existing file if the move fails,
    // so keeping it for now.
    #[rustfmt::skip]
    chan.exec(&format!("cp --update=none-fail -R -P -- '{}' '{}'", shell_escape(from), shell_escape(to)))?;
    chan.read_to_end(&mut Vec::new())?; // Wait for command to finish
    chan.wait_close()?;

    if chan.exit_status()? == 0 {
        Ok(())
    } else {
        Err(ioerr!(from, "Unable to copy file"))
    }
}

fn copy_name(name: &std::ffi::OsStr, copy_number: usize) -> String {
    let name = name.to_string_lossy();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name.as_ref(), String::new()),
    };
    let suffix = match copy_number {
        1 => " copy".to_string(),
        n => format!(" copy {n}"),
    };
    format!("{stem}{suffix}{extension}")
}

fn create_parent_dirs(sftp: &Sftp, path: &Path) -> Result<()> {
    for parent in path.ancestors().skip(1).collect::<Vec<_>>().iter().rev() {
        if sftp.stat(parent).is_err() {
            match sftp.mkdir(parent, 0o700) {
                Ok(()) => {}
                Err(_) if sftp.stat(parent).is_ok_and(|stat| stat.is_dir()) => {}
                Err(err) => return Err(ioerr!(parent, err)),
            }
        }
    }
    Ok(())
}

fn install_temp_file(sftp: &Sftp, tmp: &Path, path: &Path) -> Result<()> {
    let result = replace_file(sftp, tmp, path);
    if result.is_err() {
        let _ = sftp.unlink(tmp);
    }
    result
}

fn move_file(sftp: &Sftp, ssh: &Session, from: &Path, to: &Path) -> Result<()> {
    if sftp.rename(from, to, Some(RenameFlags::ATOMIC)).is_ok() {
        return Ok(());
    }

    let tmp = to.with_file_name(format!(
        ".{}.giraffepath",
        to.file_name()
            .unwrap_or(std::ffi::OsStr::new("noname"))
            .to_string_lossy()
    ));

    let res = match copy_file(ssh, from, &tmp) {
        Err(_) => Err(ioerr!(from, "Unable to move file")),
        Ok(()) => sftp
            .rename(&tmp, to, Some(RenameFlags::ATOMIC))
            .map_err(|err| ioerr!(tmp, err)),
    };

    if res.is_err() {
        let _ = sftp.unlink(&tmp);
    } else {
        sftp.unlink(from).map_err(|err| ioerr!(from, err))?;
    }

    res
}

fn open_temp_file(sftp: &Sftp, path: &Path) -> Result<(PathBuf, ssh2::File)> {
    let tmp = path.with_file_name(format!(
        ".{}.giraffepath",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let file = sftp
        .open_mode(
            &tmp,
            ssh2::OpenFlags::EXCLUSIVE | ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE,
            0o600,
            ssh2::OpenType::File,
        )
        .map_err(|err| ioerr!(tmp, err))?;
    Ok((tmp, file))
}

fn replace_file(sftp: &Sftp, tmp: &Path, path: &Path) -> Result<()> {
    if let Err(native_err) = sftp.rename(
        tmp,
        path,
        Some(RenameFlags::NATIVE | RenameFlags::OVERWRITE),
    ) {
        tracing::debug!(%native_err, path = %path.display(), "Native SFTP rename failed; retrying standard rename");
        if let Err(standard_err) = sftp.rename(tmp, path, Some(RenameFlags::OVERWRITE)) {
            tracing::debug!(%standard_err, path = %path.display(), "Standard SFTP rename failed; retrying with backup and rollback");
            if sftp.stat(tmp).is_err() && sftp.stat(path).is_ok() {
                return Ok(());
            }
            replace_file_via_backup(sftp, tmp, path)?;
        }
    }
    Ok(())
}

fn replace_file_via_backup(sftp: &Sftp, tmp: &Path, path: &Path) -> Result<()> {
    let Some(filename) = path.file_name() else {
        return Err(ioerr!(path, "Unable to get file name for backup"));
    };
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut suffix = 0u32;
    let backup = loop {
        let backup = path.with_file_name(format!(
            ".{}.giraffepath-backup-{timestamp}-{suffix}",
            filename.to_string_lossy()
        ));
        if sftp.stat(&backup).is_err() {
            break backup;
        }
        suffix = suffix.saturating_add(1);
    };

    // If the destination is absent, a plain SFTP rename may work even when overwrite is unsupported.
    match sftp.rename(tmp, path, Some(RenameFlags::empty())) {
        Ok(()) => return Ok(()),
        Err(install_error) if sftp.stat(path).is_err() => {
            return Err(ioerr!(path, install_error));
        }
        Err(_) => {}
    }

    sftp.rename(path, &backup, Some(RenameFlags::empty()))
        .map_err(|err| {
            ioerr!(
                path,
                format!("unable to preserve original before replacement: {err}")
            )
        })?;

    match sftp.rename(tmp, path, Some(RenameFlags::empty())) {
        Ok(()) => {
            if let Err(error) = sftp.unlink(&backup) {
                tracing::warn!(%error, backup = %backup.display(), "Unable to remove bookmark backup after replacement");
            }
            Ok(())
        }
        Err(install_error) => match sftp.rename(&backup, path, Some(RenameFlags::empty())) {
            Ok(()) => Err(ioerr!(
                path,
                format!("unable to install new file; original restored: {install_error}")
            )),
            Err(restore_error) => Err(ioerr!(
                backup,
                format!(
                    "unable to install new file ({install_error}) or restore original ({restore_error})"
                )
            )),
        },
    }
}

fn shell_escape(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn trash_directories(sftp: &Sftp, home: &Path) -> Result<(PathBuf, PathBuf)> {
    let (files_dir, info_dir) = trash_paths(home);
    make_dir(sftp, home, Path::new(".local/share/Trash/files"), 0o700)?;
    make_dir(sftp, home, Path::new(".local/share/Trash/info"), 0o700)?;
    Ok((files_dir, info_dir))
}

async fn write_chunks_to_file(
    sftp: &Sftp,
    path: &Path,
    chunks: &mut tokio::sync::mpsc::Receiver<UploadChunk>,
) -> Result<()> {
    let (tmp, mut fh) = open_temp_file(sftp, path)?;
    loop {
        match chunks.recv().await {
            Some(UploadChunk::Data(content)) => {
                if let Err(error) = fh.write_all(&content) {
                    drop(fh);
                    let _ = sftp.unlink(&tmp);
                    return Err(error.into());
                }
            }
            Some(UploadChunk::Complete) => break,
            Some(UploadChunk::Abort) | None => {
                drop(fh);
                let _ = sftp.unlink(&tmp);
                return Err(ioerr!(tmp, "Upload was interrupted"));
            }
        }
    }
    drop(fh);
    install_temp_file(sftp, &tmp, path)
}

#[cfg(test)]
mod tests {
    use super::{copy_name, safe_relative_path, shell_escape, validate_trash_id};
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn copy_names_match_finder_style() {
        assert_eq!(copy_name(OsStr::new("report.pdf"), 1), "report copy.pdf");
        assert_eq!(copy_name(OsStr::new("report.pdf"), 2), "report copy 2.pdf");
        assert_eq!(copy_name(OsStr::new(".env"), 1), ".env copy");
    }

    #[test]
    fn shell_escape_quotes_paths_with_spaces_once() {
        let path = Path::new("/home/user/superwoman/some directory");
        let command = format!("cd -- {}", shell_escape(path));
        assert_eq!(command, "cd -- '/home/user/superwoman/some directory'");
    }

    #[test]
    fn trash_info_encoded_traversal_is_rejected() {
        let info = crate::models::TrashInfo::from_file(
            "a",
            "[Trash Info]\nPath=/home/u/%2e%2e/etc/passwd\n",
        )
        .unwrap();
        let relative = info.orig_path.strip_prefix("/home/u").unwrap();
        assert!(!safe_relative_path(relative));
    }

    #[test]
    fn trash_paths_and_ids_reject_traversal() {
        for path in [Path::new(""), Path::new("../outside"), Path::new("a/../b")] {
            assert!(!safe_relative_path(path));
        }
        assert!(safe_relative_path(Path::new("documents/report.txt")));

        for id in ["", ".", "..", "../outside", "folder/item"] {
            assert!(validate_trash_id(id).is_err(), "{id}");
        }
        assert!(validate_trash_id("report.txt").is_ok());
    }
}
