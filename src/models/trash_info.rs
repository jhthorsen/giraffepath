use crate::ioerr;
use crate::models::{FileEntry, error::Error};
use askama::Template;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Template)]
#[template(path = "trash/trash_info.ini.j2")]
pub struct TrashInfo {
    pub id: String,
    pub orig_path: PathBuf,
    pub deletion_date: time::OffsetDateTime,
    /// The trashed file. Only populated when read from the trash; empty otherwise.
    pub file: FileEntry,
}

impl TrashInfo {
    /// Deletion time in UTC. The browser rewrites it to local time.
    pub fn deleted_at_human(&self) -> String {
        let format = time::format_description::parse("[year]-[month]-[day] [hour]:[minute]")
            .expect("static timestamp format is valid");
        self.deletion_date
            .to_offset(time::UtcOffset::UTC)
            .format(&format)
            .unwrap_or_else(|_| "Unknown".to_string())
    }

    /// Deletion time in the freedesktop.org Trash format (`YYYY-MM-DDThh:mm:ss`).
    pub fn deletion_date_iso(&self) -> String {
        self.deletion_date
            .to_offset(time::UtcOffset::UTC)
            .format(&trash_date_format())
            .unwrap_or_default()
    }

    /// The original path with every component percent-encoded, as required by the spec.
    pub fn encoded_orig_path(&self) -> String {
        self.orig_path
            .to_string_lossy()
            .split('/')
            .map(|part| urlencoding::encode(part).into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    pub fn from_file(id: &str, content: &str) -> Result<Self> {
        let mut info = Self {
            id: id.to_string(),
            orig_path: PathBuf::new(),
            deletion_date: time::OffsetDateTime::from_unix_timestamp(0).unwrap(),
            file: FileEntry::default(),
        };

        for line in content.lines() {
            let line = line.trim();
            if let Some(found) = line.strip_prefix("Path=") {
                let found = found.trim();
                info.orig_path = match urlencoding::decode(found) {
                    Ok(decoded) => PathBuf::from(decoded.into_owned()),
                    Err(_) => PathBuf::from(found),
                };
            } else if let Some(found) = line.strip_prefix("DeletionDate=")
                && let Some(found) = parse_deletion_date(found.trim())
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
            file: FileEntry::default(),
        })
    }

    pub fn original_path_display(&self) -> String {
        self.orig_path.to_string_lossy().into_owned()
    }
}

/// Parse either an RFC 3339 timestamp or the offset-less spec format (assumed UTC).
fn parse_deletion_date(value: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .or_else(|_| {
            time::PrimitiveDateTime::parse(value, &trash_date_format()).map(|dt| dt.assume_utc())
        })
        .ok()
}

fn trash_date_format() -> Vec<time::format_description::FormatItem<'static>> {
    time::format_description::parse("[year]-[month]-[day]T[hour]:[minute]:[second]")
        .expect("static timestamp format is valid")
}

#[cfg(test)]
mod tests {
    use super::TrashInfo;
    use std::path::{Path, PathBuf};

    #[test]
    fn from_file_accepts_offsetless_deletion_date() {
        let info = TrashInfo::from_file(
            "a",
            "[Trash Info]\nPath=/home/u/a\nDeletionDate=2024-03-05T10:20:30\n",
        )
        .unwrap();
        assert_eq!(info.deletion_date.unix_timestamp(), 1_709_634_030);
    }

    #[test]
    fn from_file_decodes_percent_encoded_path() {
        let info = TrashInfo::from_file("a", "[Trash Info]\nPath=/home/u/My%20file%20%C3%A5.txt\n")
            .unwrap();
        assert_eq!(info.orig_path, Path::new("/home/u/My file å.txt"));
    }

    #[test]
    fn from_file_requires_path() {
        assert!(
            TrashInfo::from_file("a", "[Trash Info]\nDeletionDate=2024-03-05T10:20:30\n").is_err()
        );
    }

    #[test]
    fn rendered_info_round_trips() {
        use askama::Template;
        let mut info = TrashInfo::from_orig_path(Path::new("/home/u/dir/100% a b å.txt")).unwrap();
        info.deletion_date = time::OffsetDateTime::from_unix_timestamp(1_709_634_030).unwrap();
        let parsed = TrashInfo::from_file("x", &info.render().unwrap()).unwrap();
        assert_eq!(
            parsed.orig_path,
            PathBuf::from("/home/u/dir/100% a b å.txt")
        );
        assert_eq!(parsed.deletion_date, info.deletion_date);
    }
}
