//! The background thread that keeps the search databases up to date.

use super::extract::{Extracted, Extractor};
use super::index::{self, Fingerprint, FoundFile, Index, IndexError};
use super::index_rules::{Repositories, is_document};
use super::{Homes, UserHome, resolve_existing};
use crate::models::FileEntry;
use crate::models::acl::Access;
use ignore::{Walk, WalkBuilder};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{Receiver, Sender, channel};

const BATCH_FILES: usize = 100;
const BATCH_TIME: Duration = Duration::from_secs(1);
const MAX_QUEUED_UPDATES: usize = 1024;

#[derive(Debug)]
pub(super) enum Change {
    /// A path was created, replaced or removed.
    Changed(PathBuf),
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
}

/// A change and the home directory it was made in.
type HomeChange = (PathBuf, Change);

/// Tells the indexer about changes made through GiraffePath. Does nothing by default.
#[derive(Clone, Default)]
pub(super) struct ChangeSender(Option<(Sender<HomeChange>, Arc<AtomicBool>)>);

impl ChangeSender {
    pub fn send(&self, home: &Path, change: Change) {
        if let Some((sender, overflowed)) = &self.0
            && sender.try_send((home.to_path_buf(), change)).is_err()
        {
            overflowed.store(true, Ordering::Relaxed);
        }
    }
}

/// Changes waiting for the indexer, and whether some did not fit in the queue.
pub(super) struct ChangeReceiver {
    changes: Receiver<HomeChange>,
    overflowed: Arc<AtomicBool>,
}

#[cfg(test)]
impl ChangeReceiver {
    pub fn take(&mut self) -> Vec<HomeChange> {
        std::iter::from_fn(|| self.changes.try_recv().ok()).collect()
    }
}

pub(super) struct Indexer {
    extractor: Extractor,
    homes: Homes,
    /// Open databases by home directory.
    indexes: HashMap<PathBuf, Index>,
}

impl Indexer {
    pub fn new(homes: Homes, extractor: Extractor) -> Self {
        Self {
            extractor,
            homes,
            indexes: HashMap::new(),
        }
    }

    /// Applies one change made through GiraffePath.
    pub async fn apply(&mut self, home: &UserHome, change: &Change) -> Result<(), IndexError> {
        match change {
            Change::Changed(path) => {
                let path = blocking({
                    let (home, path) = (home.clone(), path.clone());
                    move || indexed_path(&home, &path)
                })
                .await?;
                match path {
                    Some(path) => self.scan(home, &path).await,
                    None => Ok(()),
                }
            }
            Change::Moved { from, to } => {
                let (from, to, moved_file) = blocking({
                    let (home, from, to) = (home.clone(), from.clone(), to.clone());
                    move || {
                        let (from, to) = (indexed_path(&home, &from), indexed_path(&home, &to));
                        let moved_file = to.as_ref().and_then(|to| {
                            let metadata = std::fs::symlink_metadata(home.home().join(to)).ok()?;
                            metadata.is_file().then(|| Fingerprint::from(&metadata))
                        });
                        (from, to, moved_file)
                    }
                })
                .await?;
                if let (Some(from), Some(to)) = (&from, &to)
                    && from != to
                {
                    self.index(home).await?.rename(from, to, moved_file).await?;
                }
                for path in [from, to].into_iter().flatten() {
                    self.scan(home, &path).await?;
                }
                Ok(())
            }
        }
    }

    /// Extracts some of the pending files. Returns `false` when there were none.
    pub async fn extract_batch(&mut self, home: &UserHome) -> Result<bool, IndexError> {
        let started = Instant::now();
        let extractor = self.extractor.clone();
        let index = self.index(home).await?;
        let mut transaction = sqlx::Connection::begin(&mut index.connection).await?;
        let mut extracted = 0;
        while extracted < BATCH_FILES && started.elapsed() < BATCH_TIME {
            let Some((id, rel_path)) = index::next_pending(&mut transaction).await? else {
                break;
            };
            let path = home.home().join(&rel_path);
            let entry = named_entry(&rel_path);
            // A directory replaced by a symlink since the scan could lead anywhere.
            let result = match tokio::fs::canonicalize(&path).await {
                Ok(resolved) if resolved == path => extractor.extract(&path, &entry).await,
                Ok(_) => Extracted::Failed("Path contains a symlink".into()),
                Err(error) => Extracted::Failed(error.to_string()),
            };
            if let Extracted::Failed(error) = &result {
                tracing::debug!(path = %path.display(), %error, "Could not extract text");
            }
            let mime = entry.guess_mime();
            index::store(&mut transaction, id, mime.essence_str(), &result).await?;
            extracted += 1;
        }
        transaction.commit().await?;
        Ok(extracted > 0)
    }

    /// Updates the list of files at and below `scope`, which is empty for the whole home.
    pub async fn scan(&mut self, home: &UserHome, scope: &str) -> Result<(), IndexError> {
        let (files, unreadable) = blocking({
            let (home, scope) = (home.clone(), scope.to_string());
            move || find_files(&home, &scope)
        })
        .await?;
        self.index(home)
            .await?
            .sync(scope, files, &unreadable)
            .await
            .map_err(IndexError::from)
    }

    async fn apply_queued(&mut self, home_path: &Path, change: &Change) {
        let home = self
            .served()
            .await
            .into_iter()
            .find(|home| home.home() == home_path);
        if let Some(home) = home {
            let result = self.apply(&home, change).await;
            self.check(&home, result);
        }
    }

    /// Logs a failure, and closes a failing database so it is reopened or rebuilt.
    fn check<T>(&mut self, home: &UserHome, result: Result<T, IndexError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, home = %home.home().display(), "Could not update search index");
                self.indexes.remove(home.home());
                if error.is_damaged()
                    && let Err(error) = index::remove(home.home())
                {
                    tracing::warn!(%error, "Could not remove damaged search index");
                }
                None
            }
        }
    }

    async fn index(&mut self, home: &UserHome) -> Result<&mut Index, IndexError> {
        use std::collections::hash_map::Entry;
        Ok(match self.indexes.entry(home.home().to_path_buf()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(Index::open(home.home()).await?),
        })
    }

    async fn run(mut self, mut receiver: ChangeReceiver, interval: Duration) {
        let mut next_scan = Instant::now();
        loop {
            while let Ok((home, change)) = receiver.changes.try_recv() {
                self.apply_queued(&home, &change).await;
            }

            let overflowed = receiver.overflowed.swap(false, Ordering::Relaxed);
            if overflowed || Instant::now() >= next_scan {
                self.scan_all().await;
                next_scan = Instant::now() + interval;
            }

            let mut busy = false;
            for home in self.served().await {
                let result = self.extract_batch(&home).await;
                busy |= self.check(&home, result).unwrap_or(false);
            }
            if !busy {
                let wait = next_scan.saturating_duration_since(Instant::now());
                match tokio::time::timeout(wait, receiver.changes.recv()).await {
                    Ok(Some((home, change))) => self.apply_queued(&home, &change).await,
                    // Nothing can send changes any more.
                    Ok(None) => tokio::time::sleep(wait).await,
                    Err(_) => {}
                }
            }
        }
    }

    async fn scan_all(&mut self) {
        let homes = self.served().await;
        self.indexes
            .retain(|path, _| homes.iter().any(|home| home.home() == path));
        for home in homes {
            let started = Instant::now();
            let result = self.scan(&home, "").await;
            if self.check(&home, result).is_some() {
                tracing::debug!(home = %home.home().display(), elapsed = ?started.elapsed(), "Scanned files for search");
            }
        }
    }

    async fn served(&self) -> Vec<UserHome> {
        let homes = self.homes.clone();
        blocking(move || homes.served()).await.unwrap_or_default()
    }
}

pub(super) fn change_channel() -> (ChangeSender, ChangeReceiver) {
    let (sender, changes) = channel(MAX_QUEUED_UPDATES);
    let overflowed = Arc::new(AtomicBool::new(false));
    (
        ChangeSender(Some((sender, overflowed.clone()))),
        ChangeReceiver {
            changes,
            overflowed,
        },
    )
}

/// Runs the indexer as a task for the rest of the process. Must be called from a Tokio
/// runtime.
pub(super) fn start(indexer: Indexer, receiver: ChangeReceiver, interval: Duration) {
    tokio::spawn(indexer.run(receiver, interval));
}

/// Runs a filesystem job on a blocking thread.
async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(std::io::Error::other)
}

/// The files to index at and below `scope`, and the directories whose known files must
/// be kept, because they could not be read.
fn find_files(home: &UserHome, scope: &str) -> (Vec<(String, FoundFile)>, Vec<String>) {
    let root = home.home();
    let mut unreadable = Vec::new();
    let mut repositories = Repositories::new(root);
    let mut files = Vec::new();
    for by_rule in [false, true] {
        for entry in walk(home, scope, by_rule) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    unreadable.extend(unreadable_path(&error, root));
                    continue;
                }
            };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Ok(rel_path) = entry.path().strip_prefix(root) else {
                continue;
            };
            // Each walk has its own files, so none are found twice.
            let expected = by_rule.then_some(true);
            if home.acl().can_index(rel_path) != expected
                || !home.acl().check(rel_path, Access::ReadFile)
            {
                continue;
            }
            let (Some(path), Ok(metadata), Some(parent)) =
                (rel_path.to_str(), entry.metadata(), entry.path().parent())
            else {
                continue;
            };
            let file = FoundFile {
                fingerprint: Fingerprint::from(&metadata),
                names_only: !is_document(&named_entry(path)) && !repositories.contains(parent),
            };
            files.push((path.to_string(), file));
        }
    }
    (files, unreadable)
}

/// The path as found by a scan, which does not follow symlinks. `None` when it is outside
/// of the home directory.
fn indexed_path(home: &UserHome, rel_path: &Path) -> Option<String> {
    let name = rel_path.file_name()?;
    let parent = resolve_existing(&home.home().join(rel_path.parent()?));
    let path = parent.join(name);
    Some(path.strip_prefix(home.home()).ok()?.to_str()?.to_string())
}

/// An entry with only a name, which is enough to tell the type of a file.
fn named_entry(rel_path: &str) -> FileEntry {
    FileEntry {
        name: rel_path.rsplit('/').next().unwrap_or_default().to_string(),
        ..FileEntry::default()
    }
}

/// The path relative to `root` whose known files must be kept after `error`. Without a
/// path in the error, everything is kept.
fn unreadable_path(error: &ignore::Error, root: &Path) -> Option<String> {
    fn error_path(error: &ignore::Error) -> Option<&Path> {
        match error {
            ignore::Error::WithPath { path, .. } => Some(path),
            ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
                error_path(err)
            }
            _ => None,
        }
    }
    let path = error_path(error).and_then(|path| path.strip_prefix(root).ok());
    let is_missing = error
        .io_error()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    match path {
        // Removed during the scan.
        Some(path) if is_missing && !path.as_os_str().is_empty() => None,
        Some(path) => Some(path.to_string_lossy().into_owned()),
        None => Some(String::new()),
    }
}

/// Walks the directories that may have files to index at or below `scope`. Hidden and
/// ignored files are left out, except when `by_rule` asks for the files that an ACL rule
/// says must be indexed.
fn walk(home: &UserHome, scope: &str, by_rule: bool) -> Walk {
    let acl = home.acl().clone();
    let protected = home.protected_paths();
    let root = home.home().to_path_buf();
    let target = root.join(scope);
    // Always start from the home directory, so ignore rules above the scope apply.
    WalkBuilder::new(&root)
        .standard_filters(!by_rule)
        .parents(false)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            let path = entry.path();
            let rel_path = path.strip_prefix(&root).unwrap_or(path);
            let may_index = match by_rule {
                true => acl.may_contain_indexed(rel_path),
                // A rule for a directory covers everything in it.
                false => acl.can_index(rel_path).is_none(),
            };
            may_index
                && (path.starts_with(&target) || target.starts_with(path))
                && acl.check(rel_path, Access::ReadDir)
                && !protected
                    .iter()
                    .any(|protected| path.starts_with(protected))
        })
        .build()
}
