//! Which files have their contents indexed, and not only their names.

use super::extract::SUPPORTED_MIME_TYPES;
use crate::models::FileEntry;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Extensions of text files that are documents, in addition to Markdown.
const TEXT_DOCUMENTS: [&str; 5] = ["csv", "org", "rst", "tsv", "txt"];

/// Finds out which directories are inside git repositories, remembering the answers.
pub(super) struct Repositories {
    home: PathBuf,
    known: HashMap<PathBuf, bool>,
}

impl Repositories {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            known: HashMap::new(),
        }
    }

    /// Whether `dir` is inside a repository below the home directory. A repository in the
    /// home directory itself does not count, since it often only holds configuration files.
    pub fn contains(&mut self, dir: &Path) -> bool {
        if dir == self.home || !dir.starts_with(&self.home) {
            return false;
        }
        if let Some(known) = self.known.get(dir) {
            return *known;
        }
        // Worktrees and submodules have a file instead of a directory.
        let is_inside = dir.join(".git").symlink_metadata().is_ok()
            || dir.parent().is_some_and(|parent| self.contains(parent));
        self.known.insert(dir.to_path_buf(), is_inside);
        is_inside
    }
}

/// Whether the file is made for reading, unlike source code and data.
pub(super) fn is_document(entry: &FileEntry) -> bool {
    if entry.is_text() {
        let is_known = |extension: &str| {
            TEXT_DOCUMENTS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        };
        entry.is_markdown() || entry.extension().is_some_and(is_known)
    } else {
        SUPPORTED_MIME_TYPES.contains(entry.guess_mime().essence_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_told_from_code_and_data() {
        for (name, expected) in [
            ("report.pdf", true),
            ("letter.docx", true),
            ("notes.TXT", true),
            ("README.md", true),
            ("table.csv", true),
            ("main.rs", false),
            ("bundle.js", false),
            ("data.json", false),
            ("LICENSE", false),
            ("movie.mkv", false),
        ] {
            let entry = FileEntry {
                name: name.into(),
                ..FileEntry::default()
            };
            assert_eq!(is_document(&entry), expected, "{name}");
        }
    }
}
