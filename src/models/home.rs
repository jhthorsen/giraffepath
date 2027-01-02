//! Access to the home directories served by this GiraffePath instance.
//!
//! The process runs as the user who owns the files, so the operating system enforces
//! permissions. On top of that, every request is restricted by the connection's ACL, and
//! the GiraffePath data directories (sessions, credentials, ACLs, search databases and
//! thumbnails) are never reachable.

use super::acl::{Access, Acl};
use super::{Error, FileEntry, Preconditions, TrashInfo};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

mod bookmarks;
mod extract;
mod index;
mod index_rules;
mod indexer;
mod ops;
mod search;
mod streams;
mod thumbnails;
mod tree;

pub use extract::{EXTRACT_COMMAND, Extractor, run_extract_command};
pub use search::{ContentMatch, SearchResults, SnippetPart, highlight_name};
pub use thumbnails::ThumbnailLimits;
pub use tree::Tree;

use indexer::{Change, ChangeSender, Indexer};

type Result<T> = std::result::Result<T, Error>;

/// Receives a stream of file or archive chunks.
pub type ChunkReceiver = mpsc::Receiver<Result<Vec<u8>>>;

/// How often unused thumbnails are removed.
const THUMBNAIL_CLEANUP_INTERVAL: Duration = Duration::from_secs(60 * 60);

const MAX_ARCHIVE_ENTRIES: usize = 10_000;
const MAX_ARCHIVE_INPUT_SIZE: u64 = 1024 * 1024 * 1024;

/// Only one directory archive is created at a time.
static ARCHIVE_LIMITER: Semaphore = Semaphore::const_new(1);

#[derive(Debug)]
pub enum UploadChunk {
    Data(Vec<u8>),
    Complete,
    Abort,
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadPolicy {
    #[default]
    Ask,
    Replace,
    Skip,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UploadOutcome {
    /// The file as it was installed.
    Uploaded(FileEntry),
    Conflict,
    Skipped,
}

/// Directory inside each served home with that user's WebDAV credentials and ACLs.
pub const USER_DATA_DIR: &str = ".config/giraffepath";

/// The directory holding the served homes: `<root>/<username>` for every home directory
/// owned by the process user.
#[derive(Clone)]
pub struct Homes {
    /// Whether ACLs can give access to hidden files and directories directly in a home.
    allow_hidden: bool,
    changes: ChangeSender,
    /// The process data directory, which holds the sessions.
    data_dir: PathBuf,
    root: PathBuf,
}

impl Homes {
    /// Serves the home directories in `root`. Paths inside `data_dir` and each user's
    /// `USER_DATA_DIR` and `INDEX_DIR` are never accessible, even through symlinks, and their ancestors
    /// cannot be moved or copied. Without `allow_hidden`, neither is anything else hidden
    /// directly in a home directory, such as `.bashrc` or `.ssh`.
    pub fn new(root: &Path, data_dir: &Path, allow_hidden: bool) -> Self {
        Self {
            allow_hidden,
            changes: ChangeSender::default(),
            data_dir: resolve_existing(data_dir),
            root: resolve_existing(root),
        }
    }

    /// Opens the home directory of `username` with the ACL of `connection_id` ("web" or
    /// "app_<id>").
    pub fn open(&self, username: &str, connection_id: &str) -> Result<UserHome> {
        let home = user_home(self.root.as_path(), username)?;
        let mut acl =
            Acl::read_for_connection(&home.join(USER_DATA_DIR).join("acl"), connection_id)?;
        acl.set_allow_hidden(self.allow_hidden);
        Ok(UserHome {
            acl,
            app_data_dir: self.data_dir.clone(),
            changes: self.changes.clone(),
            home,
        })
    }

    /// Whether `<root>/<username>` is a home directory owned by the process user.
    pub fn serves(&self, username: &str) -> bool {
        user_home(self.root.as_path(), username).is_ok()
    }

    /// Keeps the search databases of all served homes up to date from a background task,
    /// which looks for changes made by other programs every `interval`. Must be called from
    /// a Tokio runtime.
    pub fn start_indexer(&mut self, extractor: Extractor, interval: Duration) {
        let (sender, receiver) = indexer::change_channel();
        let indexer = Indexer::new(self.clone(), extractor);
        indexer::start(indexer, receiver, interval);
        self.changes = sender;
    }

    /// Removes unused thumbnails from all served homes, now and then from a background task.
    /// Must be called from a Tokio runtime.
    pub fn start_thumbnail_cleanup(&self, limits: ThumbnailLimits) {
        let homes = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(THUMBNAIL_CLEANUP_INTERVAL);
            loop {
                interval.tick().await;
                let homes = homes.clone();
                let clean = move || {
                    for home in homes.served() {
                        if let Err(error) = thumbnails::clean(home.home(), limits) {
                            tracing::warn!(%error, home = %home.home().display(), "Could not remove unused thumbnails");
                        }
                    }
                };
                if let Err(error) = tokio::task::spawn_blocking(clean).await {
                    tracing::error!(%error, "Thumbnail cleanup failed");
                }
            }
        });
    }

    /// Opens every served home directory once, with the ACL that limits all connections.
    fn served(&self) -> Vec<UserHome> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut homes: Vec<UserHome> = Vec::new();
        for name in entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok()) {
            if !self.serves(&name) {
                continue;
            }
            match self.open(&name, "web") {
                Ok(home) if homes.iter().all(|other| other.home != home.home) => homes.push(home),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, name, "Could not open home for indexing"),
            }
        }
        homes
    }
}

/// One user's home directory as seen through one connection's ACL.
#[derive(Clone)]
pub struct UserHome {
    acl: Acl,
    app_data_dir: PathBuf,
    changes: ChangeSender,
    /// The resolved home directory of the user.
    home: PathBuf,
}

impl UserHome {
    /// The ACL loaded when the home directory was opened, as used by `can_access`.
    pub fn acl(&self) -> &Acl {
        &self.acl
    }

    /// Whether the ACL grants `level` for `rel_path`, and also for the path in the home
    /// directory that symlinks lead to, and the path is not protected.
    pub fn can_access(&self, rel_path: &Path, level: Access) -> bool {
        self.acl.check(rel_path, level)
            && self
                .resolve_in_home(rel_path)
                .is_none_or(|resolved| self.acl.check(&resolved, level))
            && !self.is_protected(rel_path, false)
    }

    /// Checks a file the connection may list or read against the conditions of a request.
    pub async fn check_preconditions(
        &self,
        rel_path: &Path,
        preconditions: &Preconditions,
    ) -> Result<()> {
        let rel_path = clean_path(rel_path);
        if !self.can_access(&rel_path, Access::ReadDir) {
            self.check_access(&rel_path, Access::ReadFile)?;
        }
        let preconditions = preconditions.clone();
        self.run(move |home| ops::check_preconditions(home, &home.join(&rel_path), &preconditions))
            .await
    }

    pub async fn check_upload_conflict(&self, rel_path: &Path) -> Result<bool> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::WriteFile)?;
        self.run(move |home| ops::check_upload_conflict(home, &rel_path))
            .await
    }

    pub async fn copy_to(&self, rel_path: &Path, to: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        let to = clean_path(to);
        self.check_movable(&rel_path)?;
        self.check_access(&to, Access::Write)?;
        let file = self
            .run_checked(move |user, home| {
                ops::copy_to(home, &rel_path, &to, |from, to| {
                    user.check_tree(from, Some(to))
                })
            })
            .await?;
        self.notify(Change::Changed(PathBuf::from(&file.rel_path)));
        Ok(file)
    }

    /// Streams a zip archive of what the connection may read in a directory.
    pub async fn create_directory_zip_stream(
        &self,
        rel_path: &Path,
    ) -> Result<(FileEntry, ChunkReceiver)> {
        let permit = ARCHIVE_LIMITER
            .acquire()
            .await
            .map_err(|_| Error::Fs("Directory archive service is unavailable".into()))?;
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;
        let contents = self.archive_contents(&rel_path).await?;
        streams::create_directory_zip_stream(self.home(), &rel_path, &contents, permit).await
    }

    pub async fn create_file(&self, rel_path: &Path, content: Vec<u8>) -> Result<()> {
        match self
            .write_file_stream(
                rel_path,
                single_chunk(content).await?,
                UploadPolicy::Skip,
                Preconditions::default(),
            )
            .await?
        {
            UploadOutcome::Uploaded(_) | UploadOutcome::Skipped => Ok(()),
            UploadOutcome::Conflict => unreachable!("Skip policy cannot conflict"),
        }
    }

    pub async fn delete_from_trash(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.run(move |home| ops::delete_from_trash(home, &id))
            .await
    }

    /// Stats a file or directory that may be downloaded.
    pub async fn download_target(&self, rel_path: &Path) -> Result<FileEntry> {
        self.stat_entry(rel_path).await
    }

    pub async fn make_dir(&self, rel_path: &Path, mode: u32) -> Result<()> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::MakeDir)?;
        self.run(move |home| ops::make_dir(home, &rel_path, mode))
            .await
    }

    pub async fn modify_bookmarks(&self, rel_path: &Path, add: bool) -> Result<()> {
        if rel_path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(Error::Fs("Invalid bookmark path".into()));
        }
        let rel_path = clean_path(rel_path);
        self.run(move |home| bookmarks::modify_bookmarks(home, &rel_path, add))
            .await
    }

    pub async fn move_to(&self, rel_path: &Path, to: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        let to = clean_path(to);
        self.check_movable(&rel_path)?;
        self.check_access(&to, Access::Write)?;
        let from = rel_path.clone();
        let file = self
            .run_checked(move |user, home| {
                ops::move_to(home, &rel_path, &to, |from, to| {
                    user.check_tree(from, Some(to))
                })
            })
            .await?;
        let to = PathBuf::from(&file.rel_path);
        self.notify(Change::Moved { from, to });
        Ok(file)
    }

    /// Counts the files that cannot be found by content yet, or returns `None` when nothing
    /// has been indexed.
    pub async fn pending_files(&self) -> Result<Option<u64>> {
        search::pending_files(self).await
    }

    pub async fn read_bookmarks(&self) -> Result<Vec<String>> {
        self.run(bookmarks::read_bookmarks).await
    }

    pub async fn read_chunk(
        &self,
        rel_path: &Path,
        start: u64,
        end: Option<u64>,
    ) -> Result<(FileEntry, Vec<u8>)> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;
        self.run(move |home| ops::read_chunk(home, &rel_path, start, end))
            .await
    }

    /// Lists a directory, leaving out what the connection may not open.
    pub async fn read_dir(&self, rel_path: &Path) -> Result<Vec<FileEntry>> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;
        self.run_checked(move |user, home| {
            let mut files = ops::read_dir(home, &rel_path)?;
            files.retain(|file| user.can_open(file));
            Ok(files)
        })
        .await
    }

    pub async fn read_file_stream(
        &self,
        rel_path: &Path,
        start: u64,
        end: Option<u64>,
    ) -> Result<(FileEntry, ChunkReceiver)> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;
        streams::read_file_stream(self.home(), &rel_path, start, end).await
    }

    pub async fn read_small_file(
        &self,
        rel_path: &Path,
        max_size: u64,
    ) -> Result<(FileEntry, Vec<u8>)> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;
        self.run(move |home| ops::read_small_file(home, &rel_path, max_size))
            .await
    }

    /// Returns the stored thumbnail of this version of an image, if there is one. Problems are
    /// only logged, since a new thumbnail can be made.
    pub async fn read_thumbnail(&self, file: &FileEntry) -> Option<Vec<u8>> {
        self.check_access(Path::new(&file.rel_path), Access::ReadFile)
            .ok()?;
        let etag = file.etag.clone()?;
        let read = move |home: &Path| Ok(thumbnails::read(home, &etag));
        self.run(read).await.ok()?.unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not read a thumbnail");
            None
        })
    }

    pub async fn read_trash(&self) -> Result<Vec<TrashInfo>> {
        self.run(ops::read_trash).await
    }

    /// Reads the files with the extension in a directory and below, ordered by path. Hidden
    /// entries are ignored, symlinks are not followed, and files over `max_size` are skipped.
    pub async fn read_tree(&self, rel_path: &Path, extension: &str, max_size: u64) -> Result<Tree> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;
        let extension = extension.to_owned();
        self.run_checked(move |user, _| tree::read_tree(user, &rel_path, &extension, max_size))
            .await
    }

    pub async fn restore_from_trash(&self, id: &str) -> Result<FileEntry> {
        let info = self
            .read_trash()
            .await?
            .into_iter()
            .find(|info| info.id == id)
            .ok_or_else(|| Error::Fs("Trash item does not exist".into()))?;
        self.check_access(&info.orig_path, Access::Write)?;
        let id = id.to_owned();
        let file = self
            .run(move |home| ops::restore_from_trash(home, &id))
            .await?;
        self.notify(Change::Changed(PathBuf::from(&file.rel_path)));
        Ok(file)
    }

    /// Searches the names, text and metadata of the indexed files below `directory`. Only
    /// files the connection may read are returned.
    pub async fn search(
        &self,
        query: &str,
        directory: &Path,
        limit: usize,
    ) -> Result<SearchResults> {
        let query = query.replace('\0', " ").trim().to_string();
        let directory = clean_path(directory).to_string_lossy().into_owned();
        search::search(self, &query, &directory, limit).await
    }

    pub async fn send_to_trash(&self, rel_path: &Path) -> Result<TrashInfo> {
        let rel_path = clean_path(rel_path);
        self.check_movable(&rel_path)?;
        let path = rel_path.clone();
        let info = self
            .run_checked(move |user, home| {
                user.check_tree(&rel_path, None)?;
                ops::send_to_trash(home, &rel_path)
            })
            .await?;
        self.notify(Change::Changed(path));
        Ok(info)
    }

    /// Stats a path the connection may list as a directory.
    pub async fn stat(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadDir)?;
        self.run(move |home| ops::stat(home, &rel_path)).await
    }

    /// Stats a path the connection may either list or read.
    pub async fn stat_entry(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        if !self.can_access(&rel_path, Access::ReadDir) {
            self.check_access(&rel_path, Access::ReadFile)?;
        }
        self.run(move |home| ops::stat(home, &rel_path)).await
    }

    /// Stats a path the connection may read as a file.
    pub async fn stat_file(&self, rel_path: &Path) -> Result<FileEntry> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::ReadFile)?;
        self.run(move |home| ops::stat(home, &rel_path)).await
    }

    /// Keeps the thumbnail of this version of an image for `read_thumbnail`. Problems are only
    /// logged, since it can be made again.
    pub async fn store_thumbnail(&self, file: &FileEntry, content: Vec<u8>) {
        let Some(etag) = file.etag.clone() else {
            return;
        };
        let store = move |home: &Path| Ok(thumbnails::store(home, &etag, &content));
        if let Ok(Err(error)) = self.run(store).await {
            tracing::warn!(%error, "Could not store a thumbnail");
        }
    }

    pub async fn write_file(&self, rel_path: &Path, content: Vec<u8>) -> Result<FileEntry> {
        self.write_file_if(rel_path, content, Preconditions::default())
            .await
    }

    /// Replaces a file, unless it no longer meets the preconditions.
    pub async fn write_file_if(
        &self,
        rel_path: &Path,
        content: Vec<u8>,
        preconditions: Preconditions,
    ) -> Result<FileEntry> {
        match self
            .write_file_stream(
                rel_path,
                single_chunk(content).await?,
                UploadPolicy::Replace,
                preconditions,
            )
            .await?
        {
            UploadOutcome::Uploaded(file) => Ok(file),
            UploadOutcome::Conflict | UploadOutcome::Skipped => {
                unreachable!("Replace policy cannot conflict or skip")
            }
        }
    }

    pub async fn write_file_stream(
        &self,
        rel_path: &Path,
        chunks: mpsc::Receiver<UploadChunk>,
        policy: UploadPolicy,
        preconditions: Preconditions,
    ) -> Result<UploadOutcome> {
        let rel_path = clean_path(rel_path);
        self.check_access(&rel_path, Access::WriteFile)?;
        let outcome =
            streams::write_file_stream(self.home(), &rel_path, chunks, policy, preconditions)
                .await?;
        if let UploadOutcome::Uploaded(_) = &outcome {
            self.notify(Change::Changed(rel_path));
        }
        Ok(outcome)
    }

    /// Finds what the connection may read below the directory to archive, as paths relative
    /// to it, enforcing the archive limits. Symlinks are left out, since zip cannot stream them.
    async fn archive_contents(&self, rel_path: &Path) -> Result<Vec<PathBuf>> {
        let mut contents = Vec::new();
        let mut pending = vec![PathBuf::new()];
        let mut input_size = 0u64;
        while let Some(dir) = pending.pop() {
            let path = rel_path.join(&dir);
            let entries = self
                .run(move |home| ops::read_dir_metadata(home, &path))
                .await?;
            for (name, metadata) in entries {
                let entry = dir.join(&name);
                let level = if metadata.is_dir() {
                    Access::ReadDir
                } else if metadata.is_file() {
                    Access::ReadFile
                } else {
                    // A symlink makes zip fail, and reading a FIFO could block forever.
                    continue;
                };
                if !self.can_access(&rel_path.join(&entry), level) {
                    continue;
                }
                // zip reads one name per line, so the rest could name a denied file.
                if name.as_encoded_bytes().iter().any(|c| b"\r\n".contains(c)) {
                    tracing::warn!(?entry, "Left a name with a line break out of an archive");
                    continue;
                }
                if contents.len() >= MAX_ARCHIVE_ENTRIES {
                    return Err(Error::Fs("Directory archive exceeds 10,000 entries".into()));
                }
                if metadata.is_dir() {
                    pending.push(entry.clone());
                } else {
                    input_size = input_size.saturating_add(metadata.len());
                    if input_size > MAX_ARCHIVE_INPUT_SIZE {
                        return Err(Error::Fs(
                            "Directory archive exceeds 1 GiB uncompressed".into(),
                        ));
                    }
                }
                contents.push(entry);
            }
        }
        if contents.is_empty() {
            return Err(Error::Fs("Directory has no files to download".into()));
        }
        Ok(contents)
    }

    /// Whether the listed entry can be opened: directories need `ReadDir`, files `ReadFile`.
    fn can_open(&self, file: &FileEntry) -> bool {
        let level = if file.is_dir {
            Access::ReadDir
        } else {
            Access::ReadFile
        };
        self.can_access(Path::new(&file.rel_path), level)
    }

    fn check_access(&self, rel_path: &Path, level: Access) -> Result<()> {
        if self.can_access(rel_path, level) {
            Ok(())
        } else {
            Err(acl_error(rel_path, level))
        }
    }

    /// Checks that `rel_path` itself may be moved, copied or trashed, which is not allowed
    /// when it contains a protected path. `check_tree` checks the rest of its contents.
    fn check_movable(&self, rel_path: &Path) -> Result<()> {
        self.check_access(rel_path, Access::Write)?;
        if self.is_protected(rel_path, true) {
            return Err(acl_error(rel_path, Access::Write));
        }
        Ok(())
    }

    /// Checks that everything below `from` may be written, and also at its new place when it
    /// ends up at the path `to`. ACL rules match paths, so a denied or read-only file could
    /// otherwise become accessible by moving a directory containing it. Blocks on the
    /// filesystem.
    fn check_tree(&self, from: &Path, to: Option<&Path>) -> Result<()> {
        if let Some(to) = to {
            self.check_movable(to)?;
        }
        // A parent directory may be a symlink, so the rules for its target apply as well.
        let mut roots = Vec::new();
        for root in std::iter::once(from).chain(to) {
            roots.push(root.to_path_buf());
            roots.extend(
                self.resolve_in_home(root)
                    .filter(|resolved| resolved != root),
            );
        }
        ops::visit_tree(&self.home, from, &mut |path| {
            let below = path.strip_prefix(from).unwrap_or(path);
            for path in roots.iter().map(|root| root.join(below)) {
                // Symlinks are not followed, so `check_movable` has found any protected path.
                if !self.acl.check(&path, Access::Write) {
                    return Err(acl_error(&path, Access::Write));
                }
            }
            Ok(())
        })
    }

    fn home(&self) -> &Path {
        &self.home
    }

    /// Whether `rel_path` resolves to a protected path or, with `include_ancestors`, contains one.
    fn is_protected(&self, rel_path: &Path, include_ancestors: bool) -> bool {
        let path = resolve_existing(&self.home.join(rel_path));
        self.protected_paths().iter().any(|protected| {
            path.starts_with(protected) || (include_ancestors && protected.starts_with(&path))
        })
    }

    /// Tells the indexer about a change that was made.
    fn notify(&self, change: Change) {
        self.changes.send(&self.home, change);
    }

    /// The resolved directories that must never be reachable.
    fn protected_paths(&self) -> [PathBuf; 3] {
        [
            self.app_data_dir.clone(),
            resolve_existing(&self.home.join(USER_DATA_DIR)),
            resolve_existing(&self.home.join(index::INDEX_DIR)),
        ]
    }

    /// Where `rel_path` leads after following symlinks, relative to the home directory, or
    /// `None` when that is outside it.
    fn resolve_in_home(&self, rel_path: &Path) -> Option<PathBuf> {
        let resolved = resolve_existing(&self.home.join(rel_path));
        Some(resolved.strip_prefix(&self.home).ok()?.to_path_buf())
    }

    /// Runs a blocking filesystem operation on the home directory.
    async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Path) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let home = self.home.clone();
        blocking(move || operation(&home)).await
    }

    /// Like `run`, for operations that check access to what they find on the way.
    async fn run_checked<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Self, &Path) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let user = self.clone();
        blocking(move || operation(&user, &user.home)).await
    }
}

/// The GiraffePath data directory of `username`, whose home directory is in `root`.
pub fn user_data_dir(root: &Path, username: &str) -> Result<PathBuf> {
    Ok(user_home(root, username)?.join(USER_DATA_DIR))
}

fn acl_error(rel_path: &Path, level: Access) -> Error {
    Error::Acl((rel_path.to_string_lossy().to_string(), level.to_string()))
}

/// Runs a whole filesystem job on one blocking thread. `tokio::fs` would hand over every
/// call separately, and dropping the request could leave the job half done.
async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|err| Error::Fs(format!("Filesystem task failed: {err}")))?
}

/// Makes a path relative to the home directory, resolving `..` without leaving it.
fn clean_path(rel_path: &Path) -> PathBuf {
    rel_path.components().fold(PathBuf::new(), |mut acc, part| {
        match part {
            Component::Normal(name) => acc.push(name),
            Component::ParentDir => {
                acc.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
        acc
    })
}

/// Resolves symlinks in the longest existing prefix of `path`, keeping the rest as written.
fn resolve_existing(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(resolved) = existing.canonicalize() {
            return rest.iter().rev().fold(resolved, |acc, name| acc.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

async fn single_chunk(content: Vec<u8>) -> Result<mpsc::Receiver<UploadChunk>> {
    let (sender, receiver) = mpsc::channel(2);
    for chunk in [UploadChunk::Data(content), UploadChunk::Complete] {
        sender
            .send(chunk)
            .await
            .map_err(|_| Error::Fs("Failed to queue file content".into()))?;
    }
    Ok(receiver)
}

/// Resolves `<root>/<username>`, which must be a directory owned by the process user.
fn user_home(root: &Path, username: &str) -> Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let not_found = || Error::NotFound(format!("No home directory for {username:?}"));
    if !crate::helpers::is_valid_username(username) {
        return Err(not_found());
    }
    let home = std::fs::canonicalize(root.join(username)).map_err(|_| not_found())?;
    let metadata = std::fs::metadata(&home).map_err(|_| not_found())?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let owned = metadata.uid() == unsafe { libc::geteuid() };
    match metadata.is_dir() && owned {
        true => Ok(home),
        false => Err(not_found()),
    }
}

#[cfg(test)]
mod tests;
