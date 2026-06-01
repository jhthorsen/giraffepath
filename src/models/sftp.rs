use super::{Error, FileEntry};
use ssh2::{RenameFlags, Sftp};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Error>;

fn copy_file(sftp: &Sftp, from: &Path, to: &Path) -> Result<()> {
    let tmp = to.with_file_name(format!(
        ".{}.giraffepath",
        to.file_name().unwrap_or_default().to_string_lossy()
    ));

    let res = (|| {
        let mut src = sftp.open(from)?;
        let mut dst = sftp.create(&tmp)?;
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
        sftp.unlink(&tmp).ok();
    }

    res
}

pub(crate) fn move_to(
    sftp: &Sftp,
    home: &PathBuf,
    cwd: &str,
    from: &str,
    to: &str,
) -> Result<FileEntry> {
    let from_path = safe_path(home, &[cwd, from])?;
    let to_path = safe_path(home, &[cwd, to])?;

    let mut file = FileEntry {
        name: FileEntry::calculate_name(&from_path),
        rel_path: String::new(),
        is_dir: to.ends_with('/') || sftp.stat(&to_path).map(|s| s.is_dir()).unwrap_or(false),
        mtime: None,
        size: 0,
    };

    let to_path = match file.is_dir {
        false => to_path,
        true => to_path.join(
            from_path
                .file_name()
                .ok_or_else(|| Error::Io(format!("Unable to get filename from {from}")))?,
        ),
    };

    file.rel_path = FileEntry::calculate_rel_path(home, &to_path)
        .ok_or_else(|| Error::Io(format!("Unable to get relative path from {to}")))?;

    if from_path != to_path
        && sftp
            .rename(
                &from_path,
                &to_path,
                Some(RenameFlags::ATOMIC | RenameFlags::NATIVE),
            )
            .is_err()
    {
        copy_file(sftp, &from_path, &to_path)?;
        sftp.unlink(&from_path)?;
    }

    let stat = sftp.stat(&to_path)?;
    file.is_dir = stat.is_dir();
    file.mtime = stat.mtime;
    file.size = stat.size.unwrap_or(0);

    Ok(file)
}

pub(crate) fn read_chunk(
    sftp: &Sftp,
    home: &PathBuf,
    rel_path: &str,
    start: u64,
    end: Option<u64>,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = safe_path(home, &[rel_path])?;
    let stat = sftp.stat(&path)?;
    let file = FileEntry {
        name: FileEntry::calculate_name(&path),
        rel_path: FileEntry::calculate_rel_path(home, &path).ok_or(Error::Io(format!(
            "Unable to get relative path from {rel_path}"
        )))?,
        is_dir: stat.is_dir(),
        mtime: stat.mtime,
        size: stat.size.unwrap_or(0),
    };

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

pub(crate) fn read_dir(sftp: &Sftp, home: &PathBuf, rel_path: &str) -> Result<Vec<FileEntry>> {
    let dh = sftp.readdir(&safe_path(home, &[rel_path])?)?;
    let files = dh
        .iter()
        .filter_map(|(path, stat)| {
            Some(FileEntry {
                name: FileEntry::calculate_name(path),
                rel_path: FileEntry::calculate_rel_path(home, path)?,
                mtime: stat.mtime,
                is_dir: stat.is_dir(),
                size: stat.size.unwrap_or(0),
            })
        })
        .collect();

    Ok(files)
}

pub(crate) fn read_plain(
    sftp: &Sftp,
    home: &PathBuf,
    rel_path: &str,
    max_size: u64,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = safe_path(home, &[rel_path])?;
    let stat = sftp.stat(&path)?;

    let name = FileEntry::calculate_name(&path);
    let is_plain = mime_guess::from_path(&name)
        .first()
        .map(|m| m.type_() == mime_guess::mime::TEXT)
        .unwrap_or_default();

    let file = FileEntry {
        name,
        rel_path: FileEntry::calculate_rel_path(home, &path).ok_or(Error::Io(format!(
            "Unable to get relative path from {rel_path}"
        )))?,
        is_dir: stat.is_dir(),
        mtime: stat.mtime,
        size: stat.size.unwrap_or(0),
    };

    if file.size == 0 || !is_plain || file.size > max_size {
        return Ok((file, vec![]));
    }

    let mut content = vec![];
    sftp.open(&safe_path(home, &[rel_path])?)?
        .read_to_end(&mut content)?;

    Ok((file, content))
}

fn safe_path<T: AsRef<str>>(home: &PathBuf, parts: &[T]) -> Result<PathBuf> {
    let rel_path = parts
        .iter()
        .map(|p| p.as_ref().trim_matches('/'))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/");

    let abs_path = rel_path.split('/').fold(home.clone(), |acc, part| {
        if part == ".." {
            acc.parent().unwrap_or(&acc).to_path_buf()
        } else {
            acc.join(part)
        }
    });

    if abs_path.starts_with(home) {
        Ok(abs_path)
    } else {
        Err(Error::Io(format!("{rel_path} is outside of ")))
    }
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
        assert_eq!(safe_path(&home, &["documents/"]).unwrap(), home.join("documents/"));
        assert_eq!(safe_path(&home, &["documents/file.txt"]).unwrap(), expected);
        assert_eq!(safe_path(&home, &["documents////file.txt"]).unwrap(), expected);
        assert_eq!(safe_path(&home, &["/documents/file.txt"]).unwrap(), expected);
        assert_eq!(safe_path(&home, &["///etc/passwd"]).unwrap(), home.join("etc/passwd"));

        assert_eq!(safe_path(&home, &[""]).unwrap(), home);
        assert_eq!(safe_path(&home, &["."]).unwrap(), home);
        assert_eq!(safe_path(&home, &["/"]).unwrap(), home);
        assert_eq!(safe_path(&home, &["/."]).unwrap(), home);
        assert_eq!(safe_path(&home, &["/chi/ld/../.."]).unwrap(), home);

        assert_err!(safe_path(&home, &[".."]), ".. is outside of $HOME");
        assert_err!(safe_path(&home, &["../../etc/passwd"]), "../../etc/passwd is outside of $HOME");
        assert_err!(safe_path(&home, &["/chi/ld/../../.."]), "/chi/ld/../../.. is outside of $HOME");
        assert_err!(safe_path(&home, &["../etc"]), "../etc is outside of $HOME");
        assert_err!(safe_path(&home, &["/../../"]), "/../../ is outside of $HOME");
    }
}
