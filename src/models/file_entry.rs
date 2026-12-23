use crate::ioerr;
use crate::models::{SpecialFile, error::Error};
use std::path::Path;

const MAX_PLAIN_TEXT_SIZE: u64 = 2 * 1024 * 1024;

/// The kind of image that an imagor server makes previews of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageConversion {
    /// Safari can show these.
    Heic,
    /// Camera raw files, which no browser can show.
    Raw,
    /// Every browser can show these, but they may be much larger than the screen.
    Scale,
    /// Safari can show these.
    Tiff,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub mtime: Option<i64>,
    pub size: u64,
    /// Strong ETag with quotes, which changes whenever the file does. Directories have none.
    pub etag: Option<String>,
}

impl FileEntry {
    pub fn is_markdown(&self) -> bool {
        !self.is_dir
            && self.extension().is_some_and(|extension| {
                ["md", "markdown", "mdown", "mkd", "mkdn", "mkdown"]
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
    }

    pub fn extension(&self) -> Option<&str> {
        let ext = self.name.rsplit('.').next()?;
        if self.name.is_empty() || ext.len() >= self.name.len() - 1 {
            None
        } else {
            Some(ext)
        }
    }

    pub fn guess_mime(&self) -> mime_guess::Mime {
        if self.is_dir {
            // This is a hack, since there's no standard MIME type for directories
            mime_guess::mime::STAR_STAR
        } else if let Some(mime) = mime_guess::from_path(&self.name).first() {
            mime
        } else if !self.name.is_empty()
            && self.size < MAX_PLAIN_TEXT_SIZE
            && self.extension().is_none()
        {
            mime_guess::mime::TEXT_STAR
        } else {
            mime_guess::mime::APPLICATION_OCTET_STREAM
        }
    }

    /// Goes by the extension, since many of these have no known MIME type.
    pub fn image_conversion(&self) -> Option<ImageConversion> {
        if self.is_dir {
            return None;
        }
        match self.extension()?.to_ascii_lowercase().as_str() {
            "heic" | "heif" | "hif" => Some(ImageConversion::Heic),
            "3fr" | "arw" | "cr2" | "cr3" | "crw" | "dcr" | "dng" | "erf" | "iiq" | "kdc"
            | "mrw" | "nef" | "nrw" | "orf" | "pef" | "raf" | "raw" | "rw2" | "rwl" | "sr2"
            | "srf" | "srw" | "x3f" => Some(ImageConversion::Raw),
            "jpeg" | "jpg" | "png" | "webp" => Some(ImageConversion::Scale),
            "tif" | "tiff" => Some(ImageConversion::Tiff),
            _ => None,
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('.')
    }

    /// Whether the file should open in the text editor, regardless of size or encoding.
    /// Detection does not depend on which syntax-highlighting grammars are installed.
    pub fn is_text(&self) -> bool {
        if self.is_dir {
            return false;
        }
        if self.is_markdown() || (!self.name.is_empty() && self.extension().is_none()) {
            return true;
        }
        let mime = self.guess_mime();
        mime.type_() == "text"
            || (mime.type_() == "application"
                && (mime
                    .suffix()
                    .is_some_and(|suffix| matches!(suffix.as_str(), "json" | "xml"))
                    || matches!(
                        mime.subtype().as_str(),
                        "json"
                            | "json5"
                            | "xml"
                            | "javascript"
                            | "ecmascript"
                            | "x-javascript"
                            | "x-perl"
                            | "x-sql"
                            | "sql"
                            | "x-sh"
                            | "x-shellscript"
                            | "x-httpd-php"
                            | "x-troff"
                            | "x-tcl"
                            | "x-csh"
                            | "x-python"
                            | "x-ruby"
                            | "toml"
                            | "yaml"
                    )))
    }

    pub fn mtime_http(&self) -> String {
        let dt = self
            .mtime
            .and_then(|ts| time::OffsetDateTime::from_unix_timestamp(ts).ok())
            .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);

        let weekday = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
            [dt.weekday().number_days_from_monday() as usize];
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ][dt.month() as usize - 1];

        format!(
            "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
            weekday,
            dt.day(),
            month,
            dt.year(),
            dt.hour(),
            dt.minute(),
            dt.second()
        )
    }

    /// Modification time in UTC. The browser rewrites it to local time.
    pub fn mtime_human(&self) -> String {
        match self.mtime {
            #[rustfmt::skip]
            Some(ts) => {
                let dt = time::OffsetDateTime::from_unix_timestamp(ts)
                    .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
                format!("{:04}-{:02}-{:02} {:02}:{:02}", dt.year(), dt.month() as u8, dt.day(), dt.hour(), dt.minute())
            }
            None => String::new(),
        }
    }

    /// Modification time for the `datetime` attribute of `<time>`.
    pub fn mtime_iso(&self) -> String {
        self.mtime
            .and_then(|ts| time::OffsetDateTime::from_unix_timestamp(ts).ok())
            .and_then(|dt| {
                dt.format(&time::format_description::well_known::Rfc3339)
                    .ok()
            })
            .unwrap_or_default()
    }

    pub fn size_human(&self) -> String {
        Self::human_size(self.size)
    }

    /// The type of the file, if it opens in a page of its own.
    pub fn special(&self) -> Option<SpecialFile> {
        (!self.is_dir)
            .then(|| SpecialFile::from_name(&self.name))
            .flatten()
    }

    pub(crate) fn from_path_and_metadata(
        home: &Path,
        path: &Path,
        metadata: &std::fs::Metadata,
    ) -> Result<Self, Error> {
        Ok(Self {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .ok_or_else(|| ioerr!(path, "Unable to get basename"))?,
            rel_path: calculate_rel_path(home, path)
                .ok_or(ioerr!(path, "Unable to get relative path"))?,
            is_dir: metadata.is_dir(),
            mtime: Some(std::os::unix::fs::MetadataExt::mtime(metadata)),
            size: metadata.len(),
            etag: (!metadata.is_dir()).then(|| etag(metadata)),
        })
    }

    pub(crate) fn human_size(size: u64) -> String {
        const UNITS: &[&str] = &["", "kB", "MB", "GB", "TB"];
        let mut v = size as f64;
        let mut i = 0;
        while v >= 1024.0 && i < UNITS.len() - 1 {
            v /= 1024.0;
            i += 1;
        }

        if i == 0 {
            format!("{:.1} kB", size as f32 / 1024.0)
        } else {
            format!("{v:.1} {}", UNITS[i])
        }
    }
}

#[derive(Default)]
pub struct FileSummary {
    pub files: usize,
    pub directories: usize,
    pub total_file_size: u64,
}

impl FileSummary {
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = &'a FileEntry>) -> Self {
        entries
            .into_iter()
            .fold(Self::default(), |mut summary, entry| {
                if entry.is_dir {
                    summary.directories += 1;
                } else {
                    summary.files += 1;
                    summary.total_file_size += entry.size;
                }
                summary
            })
    }

    pub fn total_file_size_human(&self) -> String {
        FileEntry::human_size(self.total_file_size)
    }
}

/// Puts the entries of a directory in the order they are shown, without the hidden ones.
pub fn sort_for_listing(mut files: Vec<FileEntry>) -> Vec<FileEntry> {
    files.retain(|file| !file.is_hidden());
    files.sort_by(|a, b| (b.is_dir, a.name.to_lowercase()).cmp(&(a.is_dir, b.name.to_lowercase())));
    files
}

fn calculate_rel_path(home: &Path, path: &Path) -> Option<String> {
    let home = home.to_str()?.trim_end_matches('/');
    let rel_path = path.to_str()?;
    rel_path
        .strip_prefix(home)
        .map(|s| s.trim_start_matches('/').to_string())
}

/// Identifies this version of a file. The inode changes when a file is replaced by renaming
/// another over it, and the change time when anything else about it does.
fn etag(metadata: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "\"{:x}-{:x}-{:x}.{:x}-{:x}.{:x}\"",
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn etags_change_with_every_revision() {
        let dir =
            std::env::temp_dir().join(format!("giraffepath-etag-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("a.txt");
        let entry = |path: &Path| {
            let metadata = std::fs::metadata(path).unwrap();
            FileEntry::from_path_and_metadata(dir.parent().unwrap(), path, &metadata).unwrap()
        };

        std::fs::write(&path, "one").unwrap();
        let first = entry(&path);
        assert_eq!(first, entry(&path));

        // Another file with the same size and modification time.
        let other = dir.join("b.txt");
        std::fs::write(&other, "two").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::File::options()
            .write(true)
            .open(&other)
            .and_then(|file| file.set_modified(modified))
            .unwrap();
        std::fs::rename(&other, &path).unwrap();
        let second = entry(&path);
        let directory = entry(&dir);
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!((first.size, first.mtime), (second.size, second.mtime));
        assert_ne!(first.etag, second.etag);
        let etag = first.etag.unwrap();
        assert!(etag.len() > 2 && etag.starts_with('"') && etag.ends_with('"'));
        assert_eq!(directory.etag, None);
    }

    #[test]
    fn iso_modification_time_is_utc_and_empty_when_unknown() {
        let mut file = FileEntry {
            mtime: Some(1_709_634_030),
            ..Default::default()
        };
        assert_eq!(file.mtime_iso(), "2024-03-05T10:20:30Z");
        file.mtime = None;
        assert_eq!(file.mtime_iso(), "");
    }

    #[test]
    fn markdown_extensions_are_case_insensitive_and_exclude_directories() {
        for name in [
            "README.md",
            "notes.markdown",
            "a.mdown",
            "a.mkd",
            "a.mkdn",
            "a.mkdown",
            "README.MD",
            "notes.Markdown",
        ] {
            let mut file = FileEntry {
                name: name.into(),
                ..Default::default()
            };
            assert!(file.is_markdown(), "{name}");
            file.is_dir = true;
            assert!(!file.is_markdown(), "{name}");
        }
        for name in ["notes.txt", "README", "notes.mdx", "notes.md.txt", ""] {
            assert!(
                !FileEntry {
                    name: name.into(),
                    ..Default::default()
                }
                .is_markdown(),
                "{name}"
            );
        }
    }

    #[test]
    fn sorts_directories_first_and_leaves_out_hidden_entries() {
        let entry = |name: &str, is_dir| FileEntry {
            name: name.into(),
            is_dir,
            ..Default::default()
        };
        let files = vec![
            entry("b", false),
            entry(".hidden", false),
            entry("C", false),
            entry("a", false),
            entry("z", true),
        ];
        let names = sort_for_listing(files).into_iter().map(|file| file.name);
        assert_eq!(names.collect::<Vec<_>>(), ["z", "a", "b", "C"]);
    }

    #[test]
    fn special_files_are_text_and_never_directories() {
        let mut file = FileEntry {
            name: "household.budget.ini".into(),
            ..Default::default()
        };
        assert_eq!(file.special(), Some(SpecialFile::Budget));
        assert!(file.is_text());
        file.is_dir = true;
        assert_eq!(file.special(), None);
    }

    #[test]
    fn test_file_entry_extension() {
        let mut file = FileEntry {
            is_dir: true,
            name: "foo.bar.baz".to_string(),
            ..FileEntry::default()
        };

        assert_eq!(file.extension(), Some("baz"));

        file.name = "foo".to_string();
        assert_eq!(file.extension(), None);

        file.name = ".foo".to_string();
        assert_eq!(file.extension(), None);

        file.name = "".to_string();
        assert_eq!(file.extension(), None);
    }

    #[test]
    fn test_file_entry_guess_mime() {
        let mut file = FileEntry {
            is_dir: true,
            ..FileEntry::default()
        };
        assert_eq!(file.guess_mime().to_string(), "*/*");

        file.is_dir = false;
        file.name = "foo.pdf".to_string();
        assert_eq!(file.guess_mime().to_string(), "application/pdf");

        for n in [".foo", "foo"] {
            file.name = n.to_string();
            assert_eq!(file.guess_mime().to_string(), "text/*", "name={n}");
        }

        for n in ["", "foo.unknown"] {
            file.name = n.to_string();
            assert_eq!(
                file.guess_mime().to_string(),
                "application/octet-stream",
                "name={n}"
            );
        }
    }

    #[test]
    fn test_file_entry_rel_path() {
        let home = PathBuf::from("/home/superwoman/");
        let path = PathBuf::from("/home/superwoman/docs/file.txt");
        assert_eq!(
            calculate_rel_path(&home, &path),
            Some("docs/file.txt".to_string())
        );

        let path2 = PathBuf::from("/home/superwoman/file.txt");
        assert_eq!(
            calculate_rel_path(&home, &path2),
            Some("file.txt".to_string())
        );

        let path3 = PathBuf::from("/home/other/file.txt");
        assert_eq!(calculate_rel_path(&home, &path3), None);
    }

    #[test]
    fn test_file_summary_excludes_directory_sizes() {
        let entries = [
            FileEntry {
                is_dir: false,
                size: 1024,
                ..FileEntry::default()
            },
            FileEntry {
                is_dir: true,
                size: 4096,
                ..FileEntry::default()
            },
        ];

        let summary = FileSummary::from_entries(entries.iter());
        assert_eq!(summary.files, 1);
        assert_eq!(summary.directories, 1);
        assert_eq!(summary.total_file_size, 1024);
    }
}
