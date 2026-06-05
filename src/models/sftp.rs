use super::{Error, FileEntry, TrashInfo};
use askama::Template;
use ssh2::{RenameFlags, Sftp};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Error>;

fn move_file(sftp: &Sftp, from: &Path, to: &Path) -> Result<()> {
    let flags = RenameFlags::ATOMIC | RenameFlags::NATIVE;
    if sftp.rename(from, to, Some(flags)).is_ok() {
        return Ok(());
    }

    let tmp = to.with_file_name(format!(
        ".{}.giraffepath",
        to.file_name().unwrap_or_default().to_string_lossy()
    ));

    let res = (|| {
        let mut src = sftp.open(from)?;
        let mut dst = sftp.open_mode(
            &tmp,
            ssh2::OpenFlags::EXCLUSIVE,
            0o600,
            ssh2::OpenType::File,
        )?;
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])?;
        }
        sftp.rename(&tmp, to, Some(RenameFlags::ATOMIC | RenameFlags::NATIVE))?;
        Ok(())
    })();

    if res.is_err() {
        let _ = sftp.unlink(&tmp);
    } else {
        sftp.unlink(from)?;
    }

    res
}

pub(super) fn make_path(sftp: &Sftp, home: &Path, rel_path: &Path, mode: i32) -> Result<()> {
    let path = safe_path(home, rel_path)?;
    match sftp.stat(&path) {
        Ok(stat) if stat.is_dir() => return Ok(()),
        Ok(_) => return Err(Error::Io(format!("Not a directory | {path:?}"))),
        Err(_) => {}
    }

    for p in path.ancestors().skip(1).collect::<Vec<_>>().iter().rev() {
        let _ = sftp.mkdir(p, mode);
    }

    sftp.mkdir(&path, mode)?;
    Ok(())
}

pub(super) fn move_to(sftp: &Sftp, home: &Path, from: &Path, to: &Path) -> Result<FileEntry> {
    let from_path = safe_path(home, from)?;
    let to_path = safe_path(home, &from.join(to))?;

    let to_path = match sftp.stat(&to_path).map(|s| s.is_dir()) {
        Ok(false) | Err(_) => to_path,
        Ok(true) => to_path.join(
            from_path
                .file_name()
                .ok_or_else(|| Error::Io(format!("Unable to get file name | {from:?}")))?,
        ),
    };

    if from_path != to_path {
        move_file(sftp, &from_path, &to_path)?;
    }

    FileEntry::from_path_and_stat(home, &to_path, &sftp.stat(&to_path)?)
}

pub(super) fn read_chunk(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    start: u64,
    end: Option<u64>,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = safe_path(home, rel_path)?;
    let stat = sftp.stat(&path)?;
    let file = FileEntry::from_path_and_stat(home, &path, &stat)?;
    let mut fh = sftp.open(&path)?;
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
    let dh = sftp.readdir(&safe_path(home, rel_path)?)?;
    let files = dh
        .iter()
        .filter_map(|(path, stat)| FileEntry::from_path_and_stat(home, path, stat).ok())
        .collect();

    Ok(files)
}

pub(super) fn read_plain(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    max_size: u64,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = safe_path(home, rel_path)?;
    let stat = sftp.stat(&path)?;

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| Error::Io(format!("Unable to get file name | {path:?}")))?;

    let is_plain = mime_guess::from_path(&name)
        .first()
        .map(|m| m.type_() == mime_guess::mime::TEXT)
        .unwrap_or_default();

    let file = FileEntry::from_path_and_stat(home, &path, &stat)?;
    if file.size == 0 || !is_plain || file.size > max_size {
        return Ok((file, vec![]));
    }

    let mut content = vec![];
    sftp.open(&path)?.read_to_end(&mut content)?;

    Ok((file, content))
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
        Err(Error::Io(format!("Path must be in $HOME | {rel_path:?}")))
    }
}

pub(super) fn restore_from_trash(
    sftp: &Sftp,
    home: &Path,
    id: &str,
) -> std::result::Result<FileEntry, Error> {
    let (files_dir, info_dir) = trash_directories(sftp, home)?;

    let mut info_content = String::new();
    let info_file = info_dir.join(id);
    sftp.open(&info_file)?.read_to_string(&mut info_content)?;
    let info = TrashInfo::from_file(id, &info_content)?;

    if !info.orig_path.starts_with(home) {
        return Err(Error::Io(format!(
            "Restore path is outside of home | {:?}",
            info.orig_path
        )));
    }

    move_file(sftp, &files_dir.join(id), &info.orig_path)?;
    sftp.unlink(&info_file)?;
    FileEntry::from_path_and_stat(home, &info.orig_path, &sftp.stat(&info.orig_path)?)
}

pub(super) fn send_to_trash(
    sftp: &Sftp,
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
            ssh2::OpenFlags::EXCLUSIVE,
            0o600,
            ssh2::OpenType::File,
        ) {
            Ok(fh) => break fh,
            Err(_) if n < MAX_DEDUP_ATTEMPTS => {
                n += 1;
                info.id = format!("{name}_{n}{ext}");
            }
            Err(e) => return Err(e.into()),
        }
    };

    // Write trashinfo before moving the file so a write failure leaves the
    // original file untouched. Clean up the trashinfo on any error.
    if let Err(e) = info_fh.write_all(info.render().unwrap().as_bytes()) {
        sftp.unlink(&info_dir.join(&info.id)).ok();
        return Err(e.into());
    }

    if let Err(e) = move_file(sftp, &from, &files_dir.join(&info.id)) {
        sftp.unlink(&info_dir.join(&info.id)).ok();
        return Err(e);
    }

    Ok(info)
}

fn trash_directories(sftp: &Sftp, home: &Path) -> Result<(PathBuf, PathBuf)> {
    let files_dir = home.join(".local/share/Trash/files");
    let info_dir = home.join(".local/share/Trash/info");
    make_path(sftp, home, Path::new(".local/share/Trash/files"), 0o700)?;
    make_path(sftp, home, Path::new(".local/share/Trash/info"), 0o700)?;
    Ok((files_dir, info_dir))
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

        assert_err!(safe_path(&home, &Path::new("..")), "Path must be in $HOME | \"..\"");
        assert_err!(safe_path(&home, &Path::new("../../etc/passwd")), "Path must be in $HOME | \"../../etc/passwd\"");
        assert_err!(safe_path(&home, &Path::new("/chi/ld/../../..")), "Path must be in $HOME | \"/chi/ld/../../..\"");
        assert_err!(safe_path(&home, &Path::new("../etc")), "Path must be in $HOME | \"../etc\"");
        assert_err!(safe_path(&home, &Path::new("/../../")), "Path must be in $HOME | \"/../../\"");
    }
}
