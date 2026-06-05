use crate::ioerr;
use crate::models::error::Error;
use askama::Template;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Template)]
#[template(path = "trash/trash_info.ini.j2")]
pub struct TrashInfo {
    pub id: String,
    pub orig_path: PathBuf,
    pub deletion_date: time::OffsetDateTime,
}

impl TrashInfo {
    pub fn from_file(id: &str, content: &str) -> Result<Self> {
        let mut info = Self {
            id: id.to_string(),
            orig_path: PathBuf::new(),
            deletion_date: time::OffsetDateTime::from_unix_timestamp(0).unwrap(),
        };

        for line in content.lines() {
            let line = line.trim();
            if let Some(found) = line.strip_prefix("Path=") {
                info.orig_path = Path::new(found.trim()).to_path_buf();
            } else if let Some(found) = line.strip_prefix("DeletionDate=")
                && let Ok(found) = time::OffsetDateTime::parse(
                    found.trim(),
                    &time::format_description::well_known::Rfc3339,
                )
            {
                info.deletion_date = found;
            }
        }

        if info.orig_path == PathBuf::new() {
            return Err(ioerr!(info.orig_path, "Trash info is missing Path="));
        }

        Ok(info)
    }

    pub fn from_orig_path(path: &Path) -> Result<Self> {
        Ok(Self {
            id: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .ok_or_else(|| ioerr!(path, "Unable to get trash basename"))?,
            orig_path: path.to_path_buf(),
            deletion_date: time::OffsetDateTime::now_utc(),
        })
    }
}
