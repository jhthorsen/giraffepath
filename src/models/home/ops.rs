//! Blocking filesystem operations on paths relative to the served home directory.
//!
//! Callers in `super` check ACLs and protected paths before calling these functions,
//! and run them with `spawn_blocking`.

use super::bookmarks::rewrite_bookmarks_for_move;
use crate::ioerr;
use crate::models::{Error, FileEntry, Preconditions, TrashInfo};
use askama::Template;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

type Result<T> = std::result::Result<T, Error>;

const TRASH_FILES_DIR: &str = ".local/share/Trash/files";
const TRASH_INFO_DIR: &str = ".local/share/Trash/info";
const TRASH_INFO_SUFFIX: &str = ".trashinfo";

/// Held from checking a path until something is renamed to it, so that nothing else can be put
/// there in between.
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

/// Checks the file at `path`, which is below `home`, as it is now.
pub(super) fn check_preconditions(
    home: &Path,
    path: &Path,
    preconditions: &Preconditions,
) -> Result<()> {
    let current = match stat_path(home, path) {
        Ok(file) => Some(file),
        // Something without an ETag, such as a broken symlink.
        Err(_) if exists(path) => Some(FileEntry::default()),
        Err(_) => None,
    };
    preconditions.check(current.as_ref())
}

pub(super) fn check_upload_conflict(home: &Path, rel_path: &Path) -> Result<bool> {
    let path = home.join(rel_path);
    let parent = parent_of(&path)?;
    if !fs::metadata(parent)
        .map_err(|err| ioerr!(parent, err))?
        .is_dir()
    {
        return Err(ioerr!(parent, "Upload destination is not a directory"));
    }
    Ok(exists(&path))
}

/// Copies `from` to `to`, or into it if it is a directory. `check` is called with the source
/// and the final path, relative to `home`, before anything is written.
pub(super) fn copy_to(
    home: &Path,
    from: &Path,
    to: &Path,
    check: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<FileEntry> {
    let from_path = home.join(from);
    let to_path = home.join(to);
    let (parent, name) = if is_dir(&to_path) {
        (to_path.as_path(), file_name(&from_path)?)
    } else {
        (parent_of(&to_path)?, file_name(&to_path)?)
    };

    let mut candidate = parent.join(name);
    for copy_number in 1.. {
        if candidate != from_path && !exists(&candidate) {
            break;
        }
        candidate = parent.join(copy_name(name, copy_number));
    }
    if is_dir(&from_path) && candidate.starts_with(&from_path) {
        return Err(ioerr!(from_path, "Cannot copy a directory into itself"));
    }

    check(from, relative_to(home, &candidate)?)?;
    copy_tree(&from_path, &candidate)?;
    stat_path(home, &candidate)
}

pub(super) fn delete_from_trash(home: &Path, id: &str) -> Result<()> {
    validate_trash_id(id)?;
    remove_tree(&home.join(TRASH_FILES_DIR).join(id))?;
    let info_path = info_path(&home.join(TRASH_INFO_DIR), id);
    match fs::remove_file(&info_path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(ioerr!(info_path, err)),
        _ => Ok(()),
    }
}

/// Moves a finished temporary file over `path`, keeping the permissions of a replaced file.
/// Removes the temporary file if `path` no longer meets the preconditions.
pub(super) fn install_temp_file(
    home: &Path,
    tmp: &Path,
    path: &Path,
    preconditions: &Preconditions,
) -> Result<FileEntry> {
    let _lock = INSTALL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if let Err(error) = check_preconditions(home, path, preconditions) {
        let _ = fs::remove_file(tmp);
        return Err(error);
    }
    if let Ok(metadata) = fs::metadata(path) {
        let _ = fs::set_permissions(tmp, metadata.permissions());
    }
    fs::rename(tmp, path).map_err(|err| {
        let _ = fs::remove_file(tmp);
        ioerr!(path, err)
    })?;
    // Renaming changes the ETag, so it cannot be read any earlier.
    stat_path(home, path)
}

pub(super) fn make_dir(home: &Path, rel_path: &Path, mode: u32) -> Result<()> {
    let path = home.join(rel_path);
    match fs::metadata(&path) {
        Ok(metadata) if metadata.is_dir() => return Ok(()),
        Ok(_) => return Err(ioerr!(path, "Not a directory")),
        Err(_) => {}
    }
    DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(&path)
        .map_err(|err| ioerr!(path, err))
}

/// Moves `from` to `to`, or into it if it is a directory. `check` is called with the source
/// and the final path, relative to `home`, before anything is moved.
pub(super) fn move_to(
    home: &Path,
    from: &Path,
    to: &Path,
    check: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<FileEntry> {
    let from_path = home.join(from);
    let mut to_path = home.join(to);
    if is_dir(&to_path) {
        to_path.push(file_name(&from_path)?);
    }

    if from_path != to_path {
        let moved_to = relative_to(home, &to_path)?;
        check(from, moved_to)?;
        move_path(&from_path, &to_path)?;
        if let Err(error) = rewrite_bookmarks_for_move(home, from, moved_to) {
            tracing::warn!(%error, from = %from.display(), to = %moved_to.display(), "Could not update bookmarks after move");
        }
    }

    stat_path(home, &to_path)
}

/// Opens a temporary file for an upload to `path`, or returns `None` when `path` exists
/// and `replace` is false.
pub(super) fn prepare_upload(
    home: &Path,
    path: &Path,
    replace: bool,
    preconditions: &Preconditions,
) -> Result<Option<(PathBuf, File)>> {
    check_preconditions(home, path, preconditions)?;
    create_parent_dirs(path)?;
    if !replace && exists(path) {
        return Ok(None);
    }
    open_temp_file(path).map(Some)
}

pub(super) fn read_chunk(
    home: &Path,
    rel_path: &Path,
    start: u64,
    end: Option<u64>,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = home.join(rel_path);
    let file = stat_path(home, &path)?;
    let mut fh = File::open(&path).map_err(|err| ioerr!(path, err))?;
    fh.seek(SeekFrom::Start(start))?;

    let mut content = Vec::new();
    match end {
        Some(end) => fh.take(end.saturating_sub(start)).read_to_end(&mut content),
        None => fh.read_to_end(&mut content),
    }
    .map_err(|err| ioerr!(path, err))?;
    Ok((file, content))
}

pub(super) fn read_dir(home: &Path, rel_path: &Path) -> Result<Vec<FileEntry>> {
    let entries = fs::read_dir(home.join(rel_path)).map_err(|err| ioerr!(rel_path, err))?;
    Ok(entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            // Follow symlinks so linked directories are browsable, but still list broken links.
            let metadata = fs::metadata(&path).or_else(|_| entry.metadata()).ok()?;
            FileEntry::from_path_and_metadata(home, &path, &metadata).ok()
        })
        .collect())
}

/// Lists the names in a directory with their metadata, without following symlinks.
pub(super) fn read_dir_metadata(
    home: &Path,
    rel_path: &Path,
) -> Result<Vec<(OsString, fs::Metadata)>> {
    let entries = fs::read_dir(home.join(rel_path)).map_err(|err| ioerr!(rel_path, err))?;
    Ok(entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            // Unlike `fs::metadata`, this does not follow symlinks.
            Some((entry.file_name(), entry.metadata().ok()?))
        })
        .collect())
}

pub(super) fn read_small_file(
    home: &Path,
    rel_path: &Path,
    max_size: u64,
) -> Result<(FileEntry, Vec<u8>)> {
    let path = home.join(rel_path);
    let file = stat_path(home, &path)?;
    let is_media = mime_guess::from_path(&file.name)
        .first()
        .is_some_and(|mime| matches!(mime.type_().as_str(), "image" | "video" | "audio"));
    if file.is_dir || file.size == 0 || is_media || file.size > max_size {
        return Ok((file, vec![]));
    }

    let mut content = vec![];
    File::open(&path)
        .and_then(|fh| fh.take(max_size).read_to_end(&mut content))
        .map_err(|err| ioerr!(path, err))?;

    // Treat files containing NUL bytes as binary (same heuristic as git).
    if content.contains(&0u8) {
        return Ok((file, vec![]));
    }
    Ok((file, content))
}

pub(super) fn read_trash(home: &Path) -> Result<Vec<TrashInfo>> {
    let info_dir = home.join(TRASH_INFO_DIR);
    let Ok(entries) = fs::read_dir(&info_dir) else {
        return Ok(Vec::new());
    };
    Ok(entries
        .filter_map(|entry| read_trash_entry(home, &entry.ok()?.path()))
        .collect())
}

pub(super) fn restore_from_trash(home: &Path, id: &str) -> Result<FileEntry> {
    validate_trash_id(id)?;
    let (files_dir, info_dir) = trash_directories(home)?;
    let info_file = info_path(&info_dir, id);
    let content = fs::read_to_string(&info_file).map_err(|err| ioerr!(info_file, err))?;
    let info = TrashInfo::from_file(id, &content)?;

    let Ok(relative_path) = info.orig_path.strip_prefix(home) else {
        return Err(ioerr!(info.orig_path, "Restore path is outside of home"));
    };
    if !safe_relative_path(relative_path) {
        return Err(ioerr!(info.orig_path, "Invalid restore path"));
    }
    if exists(&info.orig_path) {
        return Err(ioerr!(info.orig_path, "Restore destination already exists"));
    }
    let parent = parent_of(&info.orig_path)?;
    let resolved_parent = fs::canonicalize(parent).map_err(|err| ioerr!(parent, err))?;
    if !resolved_parent.starts_with(home) {
        return Err(ioerr!(
            resolved_parent,
            "Restore destination is outside of home"
        ));
    }

    move_path(&files_dir.join(id), &info.orig_path)?;
    fs::remove_file(&info_file).map_err(|err| ioerr!(info_file, err))?;
    stat_path(home, &info.orig_path)
}

pub(super) fn send_to_trash(home: &Path, rel_path: &Path) -> Result<TrashInfo> {
    let from = home.join(rel_path);
    let mut info = TrashInfo::from_orig_path(&from)?;
    let (files_dir, info_dir) = trash_directories(home)?;
    let (name, ext) = match info.id.rsplit_once('.') {
        Some((name, ext)) => (name.to_string(), format!(".{ext}")),
        None => (info.id.clone(), String::new()),
    };

    const MAX_DEDUP_ATTEMPTS: u32 = 100;
    let mut attempt = 0u32;
    let mut info_file = loop {
        let path = info_path(&info_dir, &info.id);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => break file,
            Err(_) if attempt < MAX_DEDUP_ATTEMPTS => {
                attempt += 1;
                info.id = format!("{name}_{attempt}{ext}");
            }
            Err(err) => return Err(ioerr!(path, err)),
        }
    };

    // Write trashinfo before moving the file so a write failure leaves the
    // original file untouched. Clean up the trashinfo on any error.
    let info_file_path = info_path(&info_dir, &info.id);
    let rendered = info.render().map_err(|err| ioerr!(info_file_path, err))?;
    if let Err(err) = info_file.write_all(rendered.as_bytes()) {
        let _ = fs::remove_file(&info_file_path);
        return Err(ioerr!(info_file_path, err));
    }
    if let Err(err) = move_path(&from, &files_dir.join(&info.id)) {
        let _ = fs::remove_file(&info_file_path);
        return Err(err);
    }
    Ok(info)
}

pub(super) fn stat(home: &Path, rel_path: &Path) -> Result<FileEntry> {
    stat_path(home, &home.join(rel_path))
}

/// Calls `visit` with the path, relative to `home`, of everything below `rel_path`, without
/// following symlinks. Stops at the first error, also when a directory cannot be read.
pub(super) fn visit_tree(
    home: &Path,
    rel_path: &Path,
    visit: &mut impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let path = home.join(rel_path);
    let metadata = fs::symlink_metadata(&path).map_err(|err| ioerr!(path, err))?;
    if !metadata.is_dir() {
        return Ok(());
    }
    let mut pending = vec![rel_path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(home.join(&dir)).map_err(|err| ioerr!(dir, err))? {
            let entry = entry.map_err(|err| ioerr!(dir, err))?;
            let path = dir.join(entry.file_name());
            visit(&path)?;
            if entry.file_type().map_err(|err| ioerr!(path, err))?.is_dir() {
                pending.push(path);
            }
        }
    }
    Ok(())
}

/// Atomically replaces `rel_path` with `content`, creating parent directories as needed.
pub(super) fn write_file(home: &Path, rel_path: &Path, content: &[u8]) -> Result<()> {
    let path = home.join(rel_path);
    create_parent_dirs(&path)?;
    let (tmp, mut file) = open_temp_file(&path)?;
    if let Err(err) = file.write_all(content).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(ioerr!(path, err));
    }
    drop(file);
    install_temp_file(home, &tmp, &path, &Preconditions::default())?;
    Ok(())
}

fn copy_name(name: &OsStr, copy_number: usize) -> String {
    let name = name.to_string_lossy();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name.as_ref(), String::new()),
    };
    let suffix = match copy_number {
        1 => " copy".to_string(),
        n => format!(" copy {n}"),
    };
    format!("{stem}{suffix}{extension}")
}

/// Recursively copies `from` to the new path `to`, recreating symlinks instead of following them.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(from).map_err(|err| ioerr!(from, err))?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        let target = fs::read_link(from).map_err(|err| ioerr!(from, err))?;
        std::os::unix::fs::symlink(target, to).map_err(|err| ioerr!(to, err))
    } else if file_type.is_dir() {
        // Start writable so read-only directories can be filled, then copy the real mode.
        DirBuilder::new()
            .mode(0o700)
            .create(to)
            .map_err(|err| ioerr!(to, err))?;
        for entry in fs::read_dir(from).map_err(|err| ioerr!(from, err))? {
            let entry = entry.map_err(|err| ioerr!(from, err))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, metadata.permissions()).map_err(|err| ioerr!(to, err))
    } else if file_type.is_file() {
        let mut source = File::open(from).map_err(|err| ioerr!(from, err))?;
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(metadata.permissions().mode())
            .open(to)
            .map_err(|err| ioerr!(to, err))?;
        io::copy(&mut source, &mut target).map_err(|err| ioerr!(to, err))?;
        Ok(())
    } else {
        Err(ioerr!(from, "Unsupported file type"))
    }
}

fn create_parent_dirs(path: &Path) -> Result<()> {
    let parent = parent_of(path)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(|err| ioerr!(parent, err))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn file_name(path: &Path) -> Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| ioerr!(path, "Unable to get file name"))
}

fn info_path(info_dir: &Path, id: &str) -> PathBuf {
    info_dir.join(format!("{id}{TRASH_INFO_SUFFIX}"))
}

fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// Renames `from` to `to` without replacing an existing `to`, copying across filesystems.
fn move_path(from: &Path, to: &Path) -> Result<()> {
    match rename_to_new(from, to) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(ioerr!(to, err)),
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
            let tmp = temp_path(to);
            if let Err(error) = copy_tree(from, &tmp) {
                let _ = remove_tree(&tmp);
                return Err(error);
            }
            if let Err(error) = rename_to_new(&tmp, to) {
                let _ = remove_tree(&tmp);
                return Err(ioerr!(to, error));
            }
            remove_tree(from)
        }
        Err(err) => Err(ioerr!(from, err)),
    }
}

/// Creates a temporary sibling of `path` that is only readable by the owner.
fn open_temp_file(path: &Path) -> Result<(PathBuf, File)> {
    let tmp = temp_path(path);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|err| ioerr!(tmp, err))?;
    Ok((tmp, file))
}

fn parent_of(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| ioerr!(path, "Unable to get parent directory"))
}

fn read_trash_entry(home: &Path, info_path: &Path) -> Option<TrashInfo> {
    let id = info_path
        .file_name()?
        .to_str()?
        .strip_suffix(TRASH_INFO_SUFFIX)?;
    validate_trash_id(id).ok()?;
    let content = fs::read_to_string(info_path).ok()?;
    let mut info = TrashInfo::from_file(id, &content).ok()?;
    let relative_path = info.orig_path.strip_prefix(home).ok()?;
    if !safe_relative_path(relative_path) {
        return None;
    }
    info.orig_path = relative_path.to_path_buf();
    let file_path = home.join(TRASH_FILES_DIR).join(id);
    let metadata = fs::symlink_metadata(&file_path).ok()?;
    info.file = FileEntry::from_path_and_metadata(home, &file_path, &metadata).ok()?;
    Some(info)
}

fn relative_to<'a>(home: &Path, path: &'a Path) -> Result<&'a Path> {
    path.strip_prefix(home)
        .map_err(|_| ioerr!(path, "Path is outside of home"))
}

/// Removes a file, symlink or directory tree without following symlinks. Missing paths are fine.
fn remove_tree(path: &Path) -> Result<()> {
    let result = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    };
    result.map_err(|err| ioerr!(path, err))
}

fn rename_to_new(from: &Path, to: &Path) -> io::Result<()> {
    let _lock = INSTALL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if exists(to) {
        let message = "Destination already exists";
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, message));
    }
    fs::rename(from, to)
}

fn safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn stat_path(home: &Path, path: &Path) -> Result<FileEntry> {
    let metadata = fs::metadata(path).map_err(|err| ioerr!(path, err))?;
    FileEntry::from_path_and_metadata(home, path, &metadata)
}

/// A unique hidden sibling of `path`, so stale files from interrupted writes never block new ones.
fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or(OsStr::new("noname"));
    path.with_file_name(format!(
        ".{}.{:08x}.giraffepath",
        name.to_string_lossy(),
        rand::random::<u32>()
    ))
}

fn trash_directories(home: &Path) -> Result<(PathBuf, PathBuf)> {
    make_dir(home, Path::new(TRASH_FILES_DIR), 0o700)?;
    make_dir(home, Path::new(TRASH_INFO_DIR), 0o700)?;
    Ok((home.join(TRASH_FILES_DIR), home.join(TRASH_INFO_DIR)))
}

fn validate_trash_id(id: &str) -> Result<()> {
    let mut components = Path::new(id).components();
    if id.is_empty()
        || !matches!(components.next(), Some(Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(ioerr!(Path::new(id), "Invalid trash ID"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{copy_name, safe_relative_path, validate_trash_id};
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn copy_names_match_finder_style() {
        assert_eq!(copy_name(OsStr::new("report.pdf"), 1), "report copy.pdf");
        assert_eq!(copy_name(OsStr::new("report.pdf"), 2), "report copy 2.pdf");
        assert_eq!(copy_name(OsStr::new(".env"), 1), ".env copy");
    }

    #[test]
    fn trash_info_encoded_traversal_is_rejected() {
        let info = crate::models::TrashInfo::from_file(
            "a",
            "[Trash Info]\nPath=/home/u/%2e%2e/etc/passwd\n",
        )
        .unwrap();
        let relative = info.orig_path.strip_prefix("/home/u").unwrap();
        assert!(!safe_relative_path(relative));
    }

    #[test]
    fn trash_paths_and_ids_reject_traversal() {
        for path in [Path::new(""), Path::new("../outside"), Path::new("a/../b")] {
            assert!(!safe_relative_path(path));
        }
        assert!(safe_relative_path(Path::new("documents/report.txt")));

        for id in ["", ".", "..", "../outside", "folder/item"] {
            assert!(validate_trash_id(id).is_err(), "{id}");
        }
        assert!(validate_trash_id("report.txt").is_ok());
    }
}
