use super::{Error, FileEntry, TrashInfo};
use crate::ioerr;
use askama::Template;
use ssh2::{RenameFlags, Session, Sftp};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Error>;

pub(super) fn make_dir(sftp: &Sftp, home: &Path, rel_path: &Path, mode: i32) -> Result<()> {
    let path = safe_path(home, rel_path)?;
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

    let res = (|| {
        let mut chan = ssh.channel_session()?;

        // --update=none-fail might not be available on all systems,
        // but it prevents clobbering an existing file if the move fails,
        // so keeping it for now.
        #[rustfmt::skip]
        chan.exec(&format!("cp --update=none-fail -P -- '{}' '{}'", shell_escape(from), shell_escape(&tmp)))?;
        chan.read_to_end(&mut Vec::new())?; // Wait for command to finish
        chan.wait_close()?;

        if chan.exit_status()? == 0 {
            sftp.rename(&tmp, to, Some(RenameFlags::ATOMIC))
                .map_err(|err| ioerr!(tmp, err))
        } else {
            Err(ioerr!(from, "Unable to move file"))
        }
    })();

    if res.is_err() {
        let _ = sftp.unlink(&tmp);
    } else {
        sftp.unlink(from).map_err(|err| ioerr!(from, err))?;
    }

    res
}

pub(super) fn move_to(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    from: &Path,
    to: &Path,
) -> Result<FileEntry> {
    let from_path = safe_path(home, from)?;
    let to_path = safe_path(home, &from.join(to))?;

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
    let path = safe_path(home, rel_path)?;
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
        .readdir(&safe_path(home, rel_path)?)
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
    let path = safe_path(home, rel_path)?;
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
    let (files_dir, info_dir) = trash_directories(sftp, home)?;

    let mut info_content = String::new();
    let info_file = info_dir.join(id);
    sftp.open(&info_file)
        .map_err(|err| ioerr!(info_file, err))?
        .read_to_string(&mut info_content)?;
    let info = TrashInfo::from_file(id, &info_content)?;

    if !info.orig_path.starts_with(home) {
        return Err(ioerr!(info.orig_path, "Restore path is outside of home"));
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

fn safe_path(home: &Path, rel_path: &Path) -> Result<PathBuf> {
    let abs_path = rel_path.iter().fold(home.to_path_buf(), |acc, part| {
        if part == "/" {
            acc
        } else if part == ".." {
            acc.parent().unwrap_or(&acc).to_path_buf()
        } else {
            acc.join(part)
        }
    });

    if abs_path.starts_with(home) {
        Ok(abs_path)
    } else {
        Err(ioerr!(rel_path, "Path must be in $HOME"))
    }
}

pub(super) fn send_to_trash(
    sftp: &Sftp,
    ssh: &Session,
    home: &Path,
    rel_path: &Path,
) -> std::result::Result<TrashInfo, Error> {
    let from = safe_path(home, rel_path)?;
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
            info_dir.join(&info.id),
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
        sftp.unlink(&info_dir.join(&info.id)).ok();
        return Err(err.into());
    }

    if let Err(err) = move_file(sftp, ssh, &from, &files_dir.join(&info.id)) {
        sftp.unlink(&info_dir.join(&info.id)).ok();
        return Err(err);
    }

    Ok(info)
}

fn shell_escape(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

pub(super) fn stat(sftp: &Sftp, home: &Path, rel_path: &Path) -> Result<FileEntry> {
    let path = safe_path(home, rel_path)?;
    FileEntry::from_path_and_stat(home, &path, &sftp.stat(&path)?)
}

fn trash_directories(sftp: &Sftp, home: &Path) -> Result<(PathBuf, PathBuf)> {
    let files_dir = home.join(".local/share/Trash/files");
    let info_dir = home.join(".local/share/Trash/info");
    make_dir(sftp, home, Path::new(".local/share/Trash/files"), 0o700)?;
    make_dir(sftp, home, Path::new(".local/share/Trash/info"), 0o700)?;
    Ok((files_dir, info_dir))
}

pub(super) fn write_file(sftp: &Sftp, home: &Path, rel_path: &Path, content: &[u8]) -> Result<()> {
    let path = safe_path(home, rel_path)?;
    let tmp = path.with_file_name(format!(
        ".{}.giraffepath",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));

    let res = (|| {
        let mut fh = sftp
            .open_mode(
                &tmp,
                ssh2::OpenFlags::EXCLUSIVE | ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE,
                0o600,
                ssh2::OpenType::File,
            )
            .map_err(|err| ioerr!(tmp, err))?;
        fh.write_all(content)?;
        sftp.rename(
            &tmp,
            &path,
            Some(RenameFlags::NATIVE | RenameFlags::OVERWRITE),
        )
        .map_err(|err| ioerr!(path, err))?;
        Ok(())
    })();

    if res.is_err() {
        let _ = sftp.unlink(&tmp);
    }

    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assert_err;

    #[test]
    #[rustfmt::skip]
    fn test_sftp_safe_path() {
        let home = PathBuf::from("/home/superwoman");
        let expected = home.join("documents/file.txt");
        assert_eq!(safe_path(&home, &Path::new("documents/")).unwrap(), home.join("documents/"));
        assert_eq!(safe_path(&home, &Path::new("documents/file.txt")).unwrap(), expected);
        assert_eq!(safe_path(&home, &Path::new("documents////file.txt")).unwrap(), expected);
        assert_eq!(safe_path(&home, &Path::new("/documents/file.txt")).unwrap(), expected);
        assert_eq!(safe_path(&home, &Path::new("///etc/passwd")).unwrap(), home.join("etc/passwd"));

        assert_eq!(safe_path(&home, &Path::new("")).unwrap(), home);
        assert_eq!(safe_path(&home, &Path::new(".")).unwrap(), home);
        assert_eq!(safe_path(&home, &Path::new("/")).unwrap(), home);
        assert_eq!(safe_path(&home, &Path::new("/.")).unwrap(), home);
        assert_eq!(safe_path(&home, &Path::new("/chi/ld/../..")).unwrap(), home);

        assert_err!(safe_path(&home, &Path::new("..")), "Path must be in $HOME | ..");
        assert_err!(safe_path(&home, &Path::new("../../etc/passwd")), "Path must be in $HOME | ../../etc/passwd");
        assert_err!(safe_path(&home, &Path::new("/chi/ld/../../..")), "Path must be in $HOME | /chi/ld/../../..");
        assert_err!(safe_path(&home, &Path::new("../etc")), "Path must be in $HOME | ../etc");
        assert_err!(safe_path(&home, &Path::new("/../../")), "Path must be in $HOME | /../../");
    }
}
