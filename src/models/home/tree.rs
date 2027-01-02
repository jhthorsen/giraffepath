//! Reads all files of one type in a directory and below.

use super::{Error, Result, UserHome, ops};
use crate::ioerr;
use crate::models::acl::Access;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const MAX_ENTRIES: usize = 20_000;
const MAX_FILES: usize = 1_000;
const MAX_TOTAL_SIZE: usize = 64 * 1024 * 1024;

/// The files found by `UserHome::read_tree`, with paths relative to the searched directory.
#[derive(Debug, Default)]
pub struct Tree {
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// What may be missing from `files`, and why.
    pub skipped: Vec<(PathBuf, String)>,
}

impl Tree {
    fn skip(&mut self, path: &Path, reason: &str) {
        self.skipped.push((path.to_owned(), reason.to_owned()));
    }
}

/// See `UserHome::read_tree`, which checks access to the directory itself.
pub(super) fn read_tree(
    home: &UserHome,
    rel_path: &Path,
    extension: &str,
    max_size: u64,
) -> Result<Tree> {
    let root = home.home().join(rel_path);
    let relative = |path: &Path| path.strip_prefix(&root).unwrap_or(path).to_owned();
    let mut tree = Tree::default();
    let (mut entries_seen, mut total_size) = (0, 0);
    let mut entries = WalkDir::new(&root)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."));
    while let Some(entry) = entries.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.depth() == 0 => return Err(ioerr!(rel_path, error)),
            Err(error) => {
                let path = error.path().map(relative).unwrap_or_default();
                tree.skip(&path, "the directory cannot be read");
                continue;
            }
        };
        let found = relative(entry.path());
        let path = rel_path.join(&found);
        entries_seen += 1;
        if entries_seen > MAX_ENTRIES {
            tree.skip(
                &found,
                "stopped here, since there are too many files to search",
            );
            break;
        }
        let kind = entry.file_type();
        if kind.is_dir() {
            if !home.can_access(&path, Access::ReadDir) {
                tree.skip(&found, "access denied");
                entries.skip_current_dir();
            }
            continue;
        }
        let has_extension = found
            .extension()
            .is_some_and(|found| found.eq_ignore_ascii_case(extension));
        if kind.is_symlink() {
            let is_dir = home.can_access(&path, Access::ReadDir)
                && ops::stat(home.home(), &path).is_ok_and(|target| target.is_dir);
            if has_extension || is_dir {
                tree.skip(&found, "symlinks are not followed");
            }
            continue;
        }
        if !has_extension || !kind.is_file() {
            continue;
        }
        if !home.can_access(&path, Access::ReadFile) {
            tree.skip(&found, "access denied");
            continue;
        }
        if entry
            .metadata()
            .is_ok_and(|metadata| metadata.len() > max_size)
        {
            tree.skip(&found, "the file is too large");
            continue;
        }
        let Ok((_, content)) = ops::read_chunk(home.home(), &path, 0, Some(max_size)) else {
            tree.skip(&found, "the file cannot be read");
            continue;
        };
        total_size += content.len();
        if tree.files.len() >= MAX_FILES || total_size > MAX_TOTAL_SIZE {
            tree.skip(&found, "stopped here, since there is too much to read");
            break;
        }
        tree.files.push((found, content));
    }
    Ok(tree)
}
