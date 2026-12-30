//! Thumbnails of the images in one home directory, kept so that they are only made once.
//!
//! Each is named after the version of the image it was made from, so a changed image gets a
//! new one. Those of changed and deleted images are removed when they have not been used for
//! a while.

use super::index::INDEX_DIR;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Subdirectory of `INDEX_DIR`.
const THUMBNAILS_DIR: &str = "thumbnails";

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// What to keep when cleaning up.
#[derive(Clone, Copy, Debug)]
pub struct ThumbnailLimits {
    /// The space the thumbnails of one home directory can use.
    pub max_bytes: u64,
    /// How many days to keep thumbnails that are not used.
    pub max_days: u32,
}

/// Removes thumbnails that have not been used for long, and then the least recently used ones
/// if the rest use too much space.
pub(super) fn clean(home: &Path, limits: ThumbnailLimits) -> io::Result<()> {
    let entries = match fs::read_dir(thumbnails_dir(home)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let max_unused = DAY * limits.max_days;
    let now = SystemTime::now();
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        // A temporary file may have got its final name in the meantime.
        if let Ok(metadata) = entry.metadata()
            && metadata.is_file()
        {
            let unused = unused_for(metadata.modified()?, now);
            files.push((unused, metadata.len(), entry.path()));
        }
    }
    files.sort();
    let mut total_size = 0;
    for (unused, size, path) in files {
        total_size += size;
        if unused > max_unused || total_size > limits.max_bytes {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Returns the thumbnail of the image version with this ETag, if there is one.
pub(super) fn read(home: &Path, etag: &str) -> io::Result<Option<Vec<u8>>> {
    let mut file = match File::open(thumbnail_path(home, etag)?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut content = Vec::new();
    file.read_to_end(&mut content)?;
    // Not on every read, to save writes to the disk.
    let now = SystemTime::now();
    if unused_for(file.metadata()?.modified()?, now) > DAY {
        file.set_modified(now)?;
    }
    // A crash can leave an empty file.
    Ok((!content.is_empty()).then_some(content))
}

pub(super) fn store(home: &Path, etag: &str, content: &[u8]) -> io::Result<()> {
    let path = thumbnail_path(home, etag)?;
    let dir = thumbnails_dir(home);
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    for dir in [home.join(INDEX_DIR), dir] {
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    }
    // Never shows a half written file to another request.
    let tmp = path.with_extension(format!("{:08x}.tmp", rand::random::<u32>()));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| file.write_all(content))
        .and_then(|()| fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn thumbnail_path(home: &Path, etag: &str) -> io::Result<PathBuf> {
    let name = etag.trim_matches('"');
    let is_safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.');
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(is_safe) {
        return Err(io::Error::other("Not usable as a file name"));
    }
    Ok(thumbnails_dir(home).join(format!("{name}.webp")))
}

fn thumbnails_dir(home: &Path) -> PathBuf {
    home.join(INDEX_DIR).join(THUMBNAILS_DIR)
}

/// The time since a thumbnail was last used, which is when it was last modified.
fn unused_for(modified: SystemTime, now: SystemTime) -> Duration {
    now.duration_since(modified).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: ThumbnailLimits = ThumbnailLimits {
        max_bytes: 1000,
        max_days: 30,
    };

    struct Home(PathBuf);

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Home {
        fn new() -> Self {
            let name = format!("giraffepath-thumbnails-{:016x}", rand::random::<u64>());
            let dir = std::env::temp_dir().join(name);
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        /// Stores a thumbnail of 10 bytes that was last used some days ago.
        fn store(&self, etag: &str, days: u32) {
            store(&self.0, etag, b"0123456789").unwrap();
            self.file(etag)
                .set_modified(SystemTime::now() - DAY * days)
                .unwrap();
        }

        fn file(&self, etag: &str) -> File {
            File::open(thumbnail_path(&self.0, etag).unwrap()).unwrap()
        }

        fn has(&self, etag: &str) -> bool {
            read(&self.0, etag).unwrap().is_some()
        }
    }

    #[test]
    fn is_private_and_leaves_no_temporary_files() {
        let home = Home::new();
        store(&home.0, "\"a-1\"", b"one").unwrap();
        store(&home.0, "\"a-1\"", b"two").unwrap();
        assert_eq!(read(&home.0, "\"a-1\"").unwrap().unwrap(), b"two");
        assert_eq!(fs::read_dir(thumbnails_dir(&home.0)).unwrap().count(), 1);
        let mode = |metadata: fs::Metadata| metadata.permissions().mode() & 0o777;
        let dir = fs::metadata(thumbnails_dir(&home.0)).unwrap();
        assert_eq!(mode(dir), 0o700);
        assert_eq!(mode(home.file("\"a-1\"").metadata().unwrap()), 0o600);
    }

    #[test]
    fn names_stay_in_the_directory() {
        let home = Home::new();
        for etag in ["", "\"\"", "\"../a\"", "\"/a\"", "\"a/b\"", "\"..\""] {
            assert!(store(&home.0, etag, b"content").is_err(), "{etag}");
            assert!(read(&home.0, etag).is_err(), "{etag}");
        }
        assert_eq!(fs::read_dir(&home.0).unwrap().count(), 0);
    }

    #[test]
    fn removes_what_has_not_been_used() {
        let home = Home::new();
        clean(&home.0, LIMITS).unwrap();
        home.store("old", 31);
        home.store("recent", 29);
        home.store("used", 31);
        assert!(home.has("used"));
        clean(&home.0, LIMITS).unwrap();
        assert!(!home.has("old") && home.has("recent") && home.has("used"));
    }

    #[test]
    fn removes_the_least_recently_used_to_save_space() {
        let home = Home::new();
        home.store("older", 3);
        home.store("newest", 1);
        home.store("oldest", 4);
        home.store("newer", 2);
        let limits = ThumbnailLimits {
            max_bytes: 25,
            ..LIMITS
        };
        clean(&home.0, limits).unwrap();
        assert!(home.has("newest") && home.has("newer"));
        assert!(!home.has("older") && !home.has("oldest"));
    }
}
