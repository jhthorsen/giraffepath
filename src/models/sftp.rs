use super::{Error, FileEntry};
use ssh2::Sftp;
use std::io::{Read, Seek};
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Error>;

fn safe_path(home: &PathBuf, rel_path: &str) -> Result<PathBuf> {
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
        Err(Error::Io(format!("{rel_path} is outside of $HOME")))
    }
}

pub(crate) fn readchunk(
    sftp: &Sftp,
    home: &PathBuf,
    rel_path: &str,
    start: u64,
    end: Option<u64>,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = safe_path(home, rel_path)?;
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
        sftp.open(&safe_path(home, rel_path)?)?
            .read_to_end(&mut content)?;
        content
    };

    Ok((file, content))
}

pub(crate) fn readdir(sftp: &Sftp, home: &PathBuf, rel_path: &str) -> Result<Vec<FileEntry>> {
    let dh = sftp.readdir(&safe_path(home, rel_path)?)?;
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

pub(crate) fn readplain(
    sftp: &Sftp,
    home: &PathBuf,
    rel_path: &str,
    max_size: u64,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = safe_path(home, rel_path)?;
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
    sftp.open(&safe_path(home, rel_path)?)?
        .read_to_end(&mut content)?;

    Ok((file, content))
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
        assert_eq!(safe_path(&home, "documents/").unwrap(), home.join("documents/"));
        assert_eq!(safe_path(&home, "documents/file.txt").unwrap(), expected);
        assert_eq!(safe_path(&home, "documents////file.txt").unwrap(), expected);
        assert_eq!(safe_path(&home, "/documents/file.txt").unwrap(), expected);
        assert_eq!(safe_path(&home, "///etc/passwd").unwrap(), home.join("etc/passwd"));

        assert_eq!(safe_path(&home, "").unwrap(), home);
        assert_eq!(safe_path(&home, ".").unwrap(), home);
        assert_eq!(safe_path(&home, "/").unwrap(), home);
        assert_eq!(safe_path(&home, "/.").unwrap(), home);
        assert_eq!(safe_path(&home, "/chi/ld/../..").unwrap(), home);

        assert_err!(safe_path(&home, ".."), ".. is outside of $HOME");
        assert_err!(safe_path(&home, "../../etc/passwd"), "../../etc/passwd is outside of $HOME");
        assert_err!(safe_path(&home, "/chi/ld/../../.."), "/chi/ld/../../.. is outside of $HOME");
        assert_err!(safe_path(&home, "../etc"), "../etc is outside of $HOME");
        assert_err!(safe_path(&home, "/../../"), "/../../ is outside of $HOME");
    }
}
