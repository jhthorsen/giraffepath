use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

mod indexing;

/// A temporary root with the home directory of `alice`.
struct Fixture {
    dir: PathBuf,
    homes: Homes,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new(base_acl: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("giraffepath-home-{:016x}", rand::random::<u64>()));
        let root_dir = dir.join("homes");
        let data_dir = root_dir.join("alice").join(USER_DATA_DIR);
        fs::create_dir_all(data_dir.join("acl")).unwrap();
        fs::write(data_dir.join("acl/base.acl"), base_acl).unwrap();
        fs::write(data_dir.join("secret"), "session").unwrap();
        let homes = Homes::new(
            &root_dir,
            &root_dir.join("alice/.local/share/giraffepath"),
            false,
        );
        Self { dir, homes }
    }

    fn path(&self, rel_path: &str) -> PathBuf {
        self.homes.root.join("alice").join(rel_path)
    }

    fn web(&self) -> UserHome {
        self.homes.open("alice", "web").unwrap()
    }

    /// Like `new`, but the ACL decides about hidden entries in the home directory.
    fn with_hidden(base_acl: &str) -> Self {
        let mut fixture = Self::new(base_acl);
        fixture.homes.allow_hidden = true;
        fixture
    }
}

#[tokio::test]
async fn conditional_writes_keep_changed_files() {
    let fixture = Fixture::new("rw /**\n");
    let home = fixture.web();
    let path = Path::new("a.txt");
    let first = home.write_file(path, b"one".to_vec()).await.unwrap();
    // The returned ETag is the one later requests see.
    assert_eq!(home.stat_file(path).await.unwrap().etag, first.etag);

    fs::write(fixture.path("a.txt"), "changed on disk").unwrap();
    let stale = Preconditions::new(first.etag.as_deref(), None);
    let result = home.write_file_if(path, b"two".to_vec(), stale).await;
    assert!(matches!(result, Err(Error::Precondition(_))));
    let content = fs::read_to_string(fixture.path("a.txt")).unwrap();
    assert_eq!(content, "changed on disk");
    // Only a.txt and .config: no temporary file is left behind.
    assert_eq!(fs::read_dir(fixture.path("")).unwrap().count(), 2);

    let current = home.stat_file(path).await.unwrap();
    let fresh = Preconditions::new(current.etag.as_deref(), None);
    home.write_file_if(path, b"two".to_vec(), fresh)
        .await
        .unwrap();
}

#[tokio::test]
async fn preconditions_count_broken_symlinks_as_existing() {
    let fixture = Fixture::new("rw /**\n");
    std::os::unix::fs::symlink("missing", fixture.path("link")).unwrap();
    let new = Preconditions::must_not_exist();
    let result = fixture
        .web()
        .write_file_if(Path::new("link"), b"x".to_vec(), new)
        .await;
    assert!(matches!(result, Err(Error::Precondition(_))));
}

#[tokio::test]
async fn preconditions_do_not_reveal_denied_files() {
    let fixture = Fixture::new("rw /**\n- /secret.txt\n");
    fs::write(fixture.path("secret.txt"), "x").unwrap();
    let home = fixture.web();
    let path = Path::new("secret.txt");
    let new = Preconditions::must_not_exist();
    for result in [
        home.check_preconditions(path, &new).await,
        home.write_file_if(path, vec![], new).await.map(drop),
    ] {
        assert!(matches!(result, Err(Error::Acl(_))));
    }
}

#[tokio::test]
async fn acl_limits_what_a_connection_can_do() {
    let fixture = Fixture::new("r /Public\n");
    fs::create_dir_all(fixture.path("Public")).unwrap();
    fs::write(fixture.path("Public/a.txt"), "a").unwrap();
    fs::write(fixture.path("private.txt"), "p").unwrap();
    let home = fixture.web();

    assert_eq!(home.read_dir(Path::new("Public")).await.unwrap().len(), 1);
    assert!(
        home.read_small_file(Path::new("private.txt"), 10)
            .await
            .is_err()
    );
    assert!(
        home.read_small_file(Path::new("Public/../private.txt"), 10)
            .await
            .is_err()
    );
    assert!(
        home.write_file(Path::new("Public/b.txt"), b"b".to_vec())
            .await
            .is_err()
    );
    assert!(home.send_to_trash(Path::new("Public/a.txt")).await.is_err());
    assert!(!fixture.path("Public/b.txt").exists());
}

/// The sorted names in the archive of `rel_path`, read from its central directory.
async fn archived_names(home: &UserHome, rel_path: &str) -> Vec<String> {
    let (_, chunks) = home
        .create_directory_zip_stream(Path::new(rel_path))
        .await
        .unwrap();
    let zip = collect(chunks).await;
    let number = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]) as usize;
    let end = zip.len() - 22;
    assert!(zip[end..].starts_with(b"PK\x05\x06"));
    let mut at = number(end + 16) | number(end + 18) << 16;
    let mut names = Vec::new();
    for _ in 0..number(end + 10) {
        assert!(zip[at..].starts_with(b"PK\x01\x02"));
        let name = &zip[at + 46..at + 46 + number(at + 28)];
        names.push(String::from_utf8(name.to_vec()).unwrap());
        at += 46 + number(at + 28) + number(at + 30) + number(at + 32);
    }
    names.sort();
    names
}

#[tokio::test]
async fn archives_leave_out_denied_files() {
    if !has_zip() {
        return;
    }
    let fixture = Fixture::new("r /dir\n- **/.env\n- **/secret\nr /dir/secret/allowed.txt\n");
    fs::create_dir_all(fixture.path("dir/secret")).unwrap();
    fs::create_dir_all(fixture.path("dir/sub")).unwrap();
    for file in ["a.txt", ".env", "secret/b.txt", "sub/.env", "sub/c.txt"] {
        fs::write(fixture.path("dir").join(file), "x").unwrap();
    }

    assert_eq!(
        archived_names(&fixture.web(), "dir").await,
        ["a.txt", "sub/", "sub/c.txt"]
    );
}

#[tokio::test]
async fn archives_leave_out_symlinks() {
    if !has_zip() {
        return;
    }
    let fixture = Fixture::new("rw /**\n");
    fs::create_dir_all(fixture.path("dir")).unwrap();
    fs::create_dir_all(fixture.path("other")).unwrap();
    fs::write(fixture.path("other/file.txt"), "x").unwrap();
    fs::write(fixture.path("dir/a.txt"), "x").unwrap();
    for (target, link) in [
        ("../other", "dir/directory"),
        ("../other/file.txt", "dir/file"),
        ("missing", "dir/broken"),
        ("../.config/giraffepath", "dir/protected"),
    ] {
        std::os::unix::fs::symlink(target, fixture.path(link)).unwrap();
    }

    assert_eq!(archived_names(&fixture.web(), "dir").await, ["a.txt"]);
}

#[tokio::test]
async fn archives_support_unusual_names() {
    if !has_zip() {
        return;
    }
    let fixture = Fixture::new("r /dir\n- **/.env\n");
    // Read line by line, the last name would add the denied file.
    fs::create_dir_all(fixture.path("dir/x\n.")).unwrap();
    let mut names = [" lead", "-", "-r", "@", "[a]*", "a\\b", "trail ", "日本語"];
    names.sort();
    for name in names.iter().chain(&[".env", "x\n./.env", "x\n./a"]) {
        fs::write(fixture.path("dir").join(name), "x").unwrap();
    }

    assert_eq!(archived_names(&fixture.web(), "dir").await, names);
}

#[tokio::test]
async fn archives_without_allowed_files_are_refused() {
    let fixture = Fixture::new("r /dir\n- **/.env\n");
    fs::create_dir_all(fixture.path("dir")).unwrap();
    fs::write(fixture.path("dir/.env"), "x").unwrap();
    let archive = fixture
        .web()
        .create_directory_zip_stream(Path::new("dir"))
        .await;
    assert!(archive.is_err());
}

async fn collect(mut chunks: ChunkReceiver) -> Vec<u8> {
    let mut content = Vec::new();
    while let Some(chunk) = chunks.recv().await {
        content.extend(chunk.unwrap());
    }
    content
}

#[tokio::test]
async fn copies_keep_symlinks_and_never_overwrite() {
    let fixture = Fixture::new("rw /**\n");
    fs::create_dir_all(fixture.path("dir/sub")).unwrap();
    fs::write(fixture.path("dir/sub/file.txt"), "file").unwrap();
    std::os::unix::fs::symlink("sub/file.txt", fixture.path("dir/link")).unwrap();
    let home = fixture.web();

    let copy = home.copy_to(Path::new("dir"), Path::new("")).await.unwrap();
    assert_eq!(copy.rel_path, "dir copy");
    assert_eq!(
        fs::read_to_string(fixture.path("dir copy/sub/file.txt")).unwrap(),
        "file"
    );
    assert_eq!(
        fs::read_link(fixture.path("dir copy/link")).unwrap(),
        Path::new("sub/file.txt")
    );

    let copy = home.copy_to(Path::new("dir"), Path::new("")).await.unwrap();
    assert_eq!(copy.rel_path, "dir copy 2");
    assert!(
        home.copy_to(Path::new("dir"), Path::new("dir"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn data_dir_is_unreachable_even_with_full_access() {
    let fixture = Fixture::with_hidden("rw /**\n");
    std::os::unix::fs::symlink(fixture.path(".config/giraffepath"), fixture.path("link")).unwrap();
    let home = fixture.web();

    for rel_path in [".config/giraffepath", "link", "link/users"] {
        assert!(
            home.read_dir(Path::new(rel_path)).await.is_err(),
            "{rel_path}"
        );
        assert!(
            !home.can_access(Path::new(rel_path), Access::ReadDir),
            "{rel_path}"
        );
    }
    for rel_path in [".config/giraffepath/secret", "link/secret"] {
        assert!(
            home.read_small_file(Path::new(rel_path), 100)
                .await
                .is_err(),
            "{rel_path}"
        );
        assert!(
            home.read_file_stream(Path::new(rel_path), 0, None)
                .await
                .is_err(),
            "{rel_path}"
        );
        assert!(
            home.write_file(Path::new(rel_path), b"x".to_vec())
                .await
                .is_err(),
            "{rel_path}"
        );
        assert!(
            home.send_to_trash(Path::new(rel_path)).await.is_err(),
            "{rel_path}"
        );
    }
    assert!(home.make_dir(Path::new("link/new"), 0o700).await.is_err());

    // Containing directories stay browsable but cannot be moved, copied or trashed.
    assert!(home.read_dir(Path::new(".config")).await.is_ok());
    assert!(
        home.move_to(Path::new(".config"), Path::new("moved"))
            .await
            .is_err()
    );
    assert!(
        home.copy_to(Path::new(".config"), Path::new(""))
            .await
            .is_err()
    );
    assert!(home.send_to_trash(Path::new(".config")).await.is_err());
    if has_zip() {
        // Archives leave out the protected directory.
        fs::write(fixture.path(".config/app.toml"), "x").unwrap();
        assert_eq!(archived_names(&home, ".config").await, ["app.toml"]);
    }

    assert_eq!(
        fs::read_to_string(fixture.path(".config/giraffepath/secret")).unwrap(),
        "session"
    );
    assert!(!fixture.path("moved").exists());
    assert!(!fixture.path(".config copy").exists());
}

#[tokio::test]
async fn directory_archives_are_zip_files() {
    if !has_zip() {
        return;
    }
    let fixture = Fixture::new("rw /**\n");
    fs::create_dir_all(fixture.path("My files")).unwrap();
    fs::write(fixture.path("My files/a b.txt"), "content").unwrap();
    let home = fixture.web();

    let (entry, chunks) = home
        .create_directory_zip_stream(Path::new("My files"))
        .await
        .unwrap();
    assert!(entry.is_dir);
    assert!(collect(chunks).await.starts_with(b"PK"));
}

#[tokio::test]
async fn downloads_stream_the_requested_range() {
    let fixture = Fixture::new("rw /**\n");
    fs::write(fixture.path("file.txt"), "0123456789").unwrap();
    let home = fixture.web();

    let (entry, chunks) = home
        .read_file_stream(Path::new("file.txt"), 2, Some(5))
        .await
        .unwrap();
    assert_eq!(entry.size, 10);
    assert_eq!(collect(chunks).await, b"234");
    let (_, chunks) = home
        .read_file_stream(Path::new("file.txt"), 8, None)
        .await
        .unwrap();
    assert_eq!(collect(chunks).await, b"89");
    assert!(home.read_file_stream(Path::new(""), 0, None).await.is_err());
}

fn has_zip() -> bool {
    let has_zip = std::process::Command::new("zip").arg("-v").output().is_ok();
    if !has_zip {
        eprintln!("Skipping test: zip is not installed");
    }
    has_zip
}

#[tokio::test]
async fn hidden_entries_in_home_are_unreachable() {
    let acl = "rw /**\nrw /.bashrc\nrw /.ssh\n";
    let fixture = Fixture::new(acl);
    fs::create_dir_all(fixture.path(".ssh")).unwrap();
    fs::create_dir_all(fixture.path("Public")).unwrap();
    for file in [".bashrc", ".ssh/x", "Public/.bashrc", "a.txt"] {
        fs::write(fixture.path(file), "old").unwrap();
    }
    let home = fixture.web();

    for path in [".bashrc", ".ssh/x"].map(Path::new) {
        assert!(home.read_small_file(path, 10).await.is_err(), "{path:?}");
        assert!(home.read_file_stream(path, 0, None).await.is_err());
        assert!(home.stat_entry(path).await.is_err(), "{path:?}");
        assert!(home.write_file(path, b"new".to_vec()).await.is_err());
        assert!(home.copy_to(path, Path::new("b")).await.is_err());
        assert!(home.move_to(path, Path::new("b")).await.is_err());
        assert!(home.send_to_trash(path).await.is_err(), "{path:?}");
        assert_eq!(
            fs::read_to_string(fixture.path("").join(path)).unwrap(),
            "old"
        );
    }
    let (file, profile) = (Path::new("a.txt"), Path::new(".profile"));
    assert!(home.read_dir(Path::new(".ssh")).await.is_err());
    assert!(home.create_file(profile, b"x".to_vec()).await.is_err());
    assert!(home.make_dir(Path::new(".new"), 0o700).await.is_err());
    assert!(home.move_to(file, profile).await.is_err());
    assert!(home.copy_to(file, Path::new(".ssh")).await.is_err());
    // Also when the final name comes from the source.
    assert!(
        home.move_to(Path::new("Public/.bashrc"), Path::new(""))
            .await
            .is_err()
    );
    assert!(!fixture.path(".profile").exists() && !fixture.path(".new").exists());

    let nested = Path::new("Public/.bashrc");
    home.write_file(nested, b"new".to_vec()).await.unwrap();
    assert_eq!(home.read_small_file(nested, 10).await.unwrap().1, b"new");

    let fixture = Fixture::with_hidden("rw /**\n- /.ssh\n");
    let home = fixture.web();
    home.write_file(Path::new(".bashrc"), b"x".to_vec())
        .await
        .unwrap();
    assert!(
        home.write_file(Path::new(".ssh/x"), b"x".to_vec())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn listings_leave_out_denied_entries() {
    let fixture = Fixture::new("r /**\n- /Public/secret\n- /Public/secret.txt\n");
    for dir in ["Public/open", "Public/secret", ".ssh"] {
        fs::create_dir_all(fixture.path(dir)).unwrap();
    }
    for file in ["Public/open.txt", "Public/secret.txt", ".bashrc"] {
        fs::write(fixture.path(file), "x").unwrap();
    }
    for (target, link) in [("open", "open-link"), ("secret", "secret-link")] {
        std::os::unix::fs::symlink(target, fixture.path("Public").join(link)).unwrap();
    }
    let home = fixture.web();

    for (dir, expected) in [
        ("", vec!["Public"]),
        ("Public", vec!["open", "open-link", "open.txt"]),
    ] {
        let files = home.read_dir(Path::new(dir)).await.unwrap();
        let mut names: Vec<_> = files.into_iter().map(|file| file.name).collect();
        names.sort();
        assert_eq!(names, expected, "{dir:?}");
    }
}

#[tokio::test]
async fn moves_check_the_final_path() {
    let fixture = Fixture::with_hidden("rw /**\n- /dir/secret\nr /new/sub\n");
    for dir in ["dir", "secret", "other/sub", "caches/giraffepath"] {
        fs::create_dir_all(fixture.path(dir)).unwrap();
    }
    let home = fixture.web();

    // Lands in dir/secret, new/sub and the directory of the search database.
    for (from, to) in [("secret", "dir"), ("other", "new"), ("caches", ".cache")] {
        let (from, to) = (Path::new(from), Path::new(to));
        assert!(home.move_to(from, to).await.is_err(), "{from:?}");
        assert!(home.copy_to(from, to).await.is_err(), "{from:?}");
        assert!(home.home().join(from).exists(), "{from:?}");
    }
    assert!(!fixture.path("dir/secret").exists());
    assert!(!fixture.path("new").exists());
    assert!(!fixture.path(".cache").exists());
}

#[tokio::test]
async fn moves_refuse_to_replace_and_update_bookmarks() {
    let fixture = Fixture::new("rw /**\n");
    fs::create_dir_all(fixture.path("docs")).unwrap();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fs::write(fixture.path("b.txt"), "b").unwrap();
    let home = fixture.web();
    home.modify_bookmarks(Path::new("docs"), true)
        .await
        .unwrap();

    assert!(
        home.move_to(Path::new("a.txt"), Path::new("b.txt"))
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(fixture.path("b.txt")).unwrap(), "b");

    let moved = home
        .move_to(Path::new("a.txt"), Path::new("docs"))
        .await
        .unwrap();
    assert_eq!(moved.rel_path, "docs/a.txt");
    home.move_to(Path::new("docs"), Path::new("archive"))
        .await
        .unwrap();
    assert_eq!(
        home.read_bookmarks().await.unwrap(),
        vec!["archive".to_string()]
    );
}

#[tokio::test]
async fn serves_owned_directories_under_root() {
    let fixture = Fixture::new("rw /**\n");
    fs::write(fixture.path("../not-a-dir"), "").unwrap();
    std::os::unix::fs::symlink(fixture.path(""), fixture.path("../jan")).unwrap();

    assert!(fixture.homes.serves("alice") && fixture.homes.serves("jan"));
    for username in ["bob", "not-a-dir", "..", "."] {
        assert!(!fixture.homes.serves(username), "{username}");
    }
    let bob = fixture.homes.open("bob", "web");
    assert!(matches!(bob, Err(Error::NotFound(_))));
    assert!(
        user_data_dir(&fixture.homes.root, "jan")
            .unwrap()
            .starts_with(fixture.path(""))
    );
}

#[tokio::test]
async fn read_tree_finds_allowed_files_and_reports_the_rest() {
    let fixture = Fixture::new("r **\n- /bank/private\n- /bank/secret.csv\n");
    for dir in ["bank/2025/deep", "bank/private", "bank/.hidden", "other"] {
        fs::create_dir_all(fixture.path(dir)).unwrap();
    }
    for path in [
        "bank/a.csv",
        "bank/2025/deep/B.CSV",
        "bank/notes.txt",
        "bank/private/c.csv",
        "bank/secret.csv",
        "bank/.hidden/d.csv",
        "bank/.e.csv",
        "other/f.csv",
    ] {
        fs::write(fixture.path(path), "x").unwrap();
    }
    fs::write(fixture.path("bank/large.csv"), "too large").unwrap();
    std::os::unix::fs::symlink(fixture.path("other/f.csv"), fixture.path("bank/link.csv")).unwrap();
    std::os::unix::fs::symlink(fixture.path("other"), fixture.path("bank/linked")).unwrap();

    let home = fixture.web();
    let tree = home.read_tree(Path::new("bank"), "csv", 4).await.unwrap();
    let files: Vec<_> = tree.files.iter().map(|(path, _)| path.as_path()).collect();
    assert_eq!(files, [Path::new("2025/deep/B.CSV"), Path::new("a.csv")]);
    let skipped: Vec<_> = tree
        .skipped
        .iter()
        .map(|(path, reason)| (path.to_str().unwrap(), reason.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [
            ("large.csv", "the file is too large"),
            ("link.csv", "symlinks are not followed"),
            ("linked", "symlinks are not followed"),
            ("private", "access denied"),
            ("secret.csv", "access denied"),
        ]
    );
    for path in ["bank/private", "missing", USER_DATA_DIR] {
        assert!(home.read_tree(Path::new(path), "csv", 4).await.is_err());
    }
}

#[tokio::test]
async fn read_tree_never_reaches_protected_paths() {
    let fixture = Fixture::with_hidden("rw **\n");
    fs::write(fixture.path(USER_DATA_DIR).join("a.csv"), "x").unwrap();
    std::os::unix::fs::symlink(fixture.path(USER_DATA_DIR), fixture.path("link")).unwrap();
    let home = fixture.web();
    for path in ["", ".config"] {
        let tree = home.read_tree(Path::new(path), "csv", 4).await.unwrap();
        assert_eq!(tree.files.len(), 0, "{path}");
    }
    assert!(home.read_tree(Path::new("link"), "csv", 4).await.is_err());
}

#[tokio::test]
async fn restricted_contents_keep_their_directory_in_place() {
    for rule in ["- /Public/a/b/private", "r /Public/a/b/private"] {
        let fixture = Fixture::new("rw /Public\n");
        fs::write(
            fixture.path(".config/giraffepath/acl/app_phone.acl"),
            format!("rw /Public\n{rule}\n"),
        )
        .unwrap();
        fs::create_dir_all(fixture.path("Public/a/b/private")).unwrap();
        fs::write(fixture.path("Public/a/b/private/x"), "x").unwrap();
        fs::create_dir_all(fixture.path("Public/a/open")).unwrap();
        // Only the link itself is moved, not what it leads to.
        std::os::unix::fs::symlink("../b", fixture.path("Public/a/open/link")).unwrap();
        let home = fixture.homes.open("alice", "app_phone").unwrap();

        for dir in ["Public/a", "Public/a/b"] {
            let (dir, to) = (Path::new(dir), Path::new("Public/moved"));
            assert!(home.move_to(dir, to).await.is_err(), "{rule}");
            assert!(home.copy_to(dir, to).await.is_err(), "{rule}");
            assert!(home.send_to_trash(dir).await.is_err(), "{rule}");
        }
        assert!(fixture.path("Public/a/b/private/x").exists());
        assert!(!fixture.path("Public/moved").exists());

        home.move_to(Path::new("Public/a/open"), Path::new("Public/moved"))
            .await
            .unwrap();
        // Without the rule, the whole directory can be moved.
        let web = fixture.web();
        web.move_to(Path::new("Public/a"), Path::new("Public/c"))
            .await
            .unwrap();
        web.send_to_trash(Path::new("Public/c")).await.unwrap();
    }
}

#[tokio::test]
async fn sessions_are_unreachable_even_with_full_access() {
    let fixture = Fixture::with_hidden("rw /**\n");
    let data_dir = fixture.path(".local/share/giraffepath");
    fs::create_dir_all(&data_dir).unwrap();
    fs::write(data_dir.join("session"), "secret").unwrap();
    std::os::unix::fs::symlink(&data_dir, fixture.path("link")).unwrap();
    let home = fixture.web();

    for dir in [".local/share/giraffepath", "link"] {
        let file = Path::new(dir).join("session");
        assert!(home.read_dir(Path::new(dir)).await.is_err(), "{dir}");
        assert!(home.read_small_file(&file, 100).await.is_err(), "{dir}");
        assert!(home.write_file(&file, b"x".to_vec()).await.is_err());
        assert!(home.send_to_trash(&file).await.is_err(), "{dir}");
    }
    let moved = home.move_to(Path::new(".local"), Path::new("moved")).await;
    assert!(moved.is_err());
}

#[tokio::test]
async fn symlinks_do_not_bypass_the_acl() {
    let fixture = Fixture::new("rw /**\n- /private\n- /tree/a/denied\nr /readonly\n");
    for dir in [
        "Public",
        "open",
        "private",
        "readonly",
        "tree/a",
        "../outside",
    ] {
        fs::create_dir_all(fixture.path(dir)).unwrap();
        fs::write(fixture.path(dir).join("x"), "old").unwrap();
    }
    fs::write(fixture.path(".bashrc"), "old").unwrap();
    fs::write(fixture.path("tree/a/denied"), "old").unwrap();
    for (target, link) in [
        ("..", "home"),
        ("../.bashrc", "bashrc"),
        ("../open", "open"),
        ("../private", "private"),
        ("../readonly", "readonly"),
        ("../tree", "tree"),
        ("../../outside", "outside"),
    ] {
        std::os::unix::fs::symlink(target, fixture.path("Public").join(link)).unwrap();
    }
    let home = fixture.web();

    for path in ["home/.bashrc", "bashrc", "home/private/x", "private/x"] {
        let path = &Path::new("Public").join(path);
        assert!(home.read_small_file(path, 10).await.is_err(), "{path:?}");
        assert!(home.write_file(path, b"new".to_vec()).await.is_err());
        assert!(home.send_to_trash(path).await.is_err(), "{path:?}");
    }
    assert!(home.read_dir(Path::new("Public/private")).await.is_err());
    let new = Path::new("Public/home/.profile");
    assert!(home.write_file(new, b"new".to_vec()).await.is_err());
    assert!(home.move_to(Path::new("open/x"), new).await.is_err());

    let readonly = Path::new("Public/readonly/x");
    assert_eq!(home.read_small_file(readonly, 10).await.unwrap().1, b"old");
    assert!(home.write_file(readonly, b"new".to_vec()).await.is_err());

    for path in ["Public/open/x", "Public/outside/x"].map(Path::new) {
        home.write_file(path, b"new".to_vec()).await.unwrap();
        assert_eq!(home.read_small_file(path, 10).await.unwrap().1, b"new");
    }

    // The denied file is found through the link to its parent directory.
    let tree = Path::new("Public/tree/a");
    assert!(home.copy_to(tree, Path::new("copy")).await.is_err());
    assert!(home.move_to(tree, Path::new("moved")).await.is_err());
    assert!(home.send_to_trash(tree).await.is_err());
    assert!(fixture.path("tree/a/denied").exists());
    assert!(!fixture.path("copy").exists());
    // Would end up as tree/a/denied.
    let denied = Path::new("Public/new");
    fs::create_dir(fixture.path("Public/new")).unwrap();
    fs::write(fixture.path("Public/new/denied"), "new").unwrap();
    fs::rename(fixture.path("tree/a"), fixture.path("tree/b")).unwrap();
    assert!(home.move_to(denied, tree).await.is_err());
}

#[tokio::test]
async fn trashed_files_can_be_restored_or_deleted() {
    let fixture = Fixture::new("rw /**\n");
    fs::create_dir_all(fixture.path("dir")).unwrap();
    fs::write(fixture.path("dir/a.txt"), "a").unwrap();
    fs::write(fixture.path("b.txt"), "b").unwrap();
    let home = fixture.web();

    let trashed = home.send_to_trash(Path::new("dir/a.txt")).await.unwrap();
    home.send_to_trash(Path::new("b.txt")).await.unwrap();
    assert!(!fixture.path("dir/a.txt").exists());
    let items = home.read_trash().await.unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .any(|item| item.orig_path == Path::new("dir/a.txt"))
    );

    home.restore_from_trash(&trashed.id).await.unwrap();
    assert_eq!(fs::read_to_string(fixture.path("dir/a.txt")).unwrap(), "a");
    home.delete_from_trash("b.txt").await.unwrap();
    assert!(home.read_trash().await.unwrap().is_empty());
    assert!(home.delete_from_trash("../dir").await.is_err());
}

async fn upload(
    home: &UserHome,
    rel_path: &str,
    chunks: Vec<UploadChunk>,
    policy: UploadPolicy,
) -> Result<UploadOutcome> {
    let (sender, receiver) = mpsc::channel(chunks.len().max(1));
    for chunk in chunks {
        sender.send(chunk).await.unwrap();
    }
    drop(sender);
    home.write_file_stream(
        Path::new(rel_path),
        receiver,
        policy,
        Preconditions::default(),
    )
    .await
}

#[tokio::test]
async fn uploads_follow_the_conflict_policy_and_clean_up_on_abort() {
    let fixture = Fixture::new("rw /**\n");
    fs::write(fixture.path("file.txt"), "old").unwrap();
    let home = fixture.web();
    let data = |text: &str| vec![UploadChunk::Data(text.into()), UploadChunk::Complete];

    assert_eq!(
        upload(&home, "file.txt", data("new"), UploadPolicy::Ask)
            .await
            .unwrap(),
        UploadOutcome::Conflict
    );
    assert_eq!(
        upload(&home, "file.txt", data("new"), UploadPolicy::Skip)
            .await
            .unwrap(),
        UploadOutcome::Skipped
    );
    assert_eq!(fs::read_to_string(fixture.path("file.txt")).unwrap(), "old");
    let outcome = upload(&home, "new/dir/file.txt", data("new"), UploadPolicy::Ask).await;
    let Ok(UploadOutcome::Uploaded(file)) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(file.rel_path, "new/dir/file.txt");

    let aborted = vec![UploadChunk::Data("partial".into()), UploadChunk::Abort];
    assert!(
        upload(&home, "file.txt", aborted, UploadPolicy::Replace)
            .await
            .is_err()
    );
    assert!(
        upload(
            &home,
            "file.txt",
            vec![UploadChunk::Data("x".into())],
            UploadPolicy::Replace
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read_to_string(fixture.path("file.txt")).unwrap(), "old");
    assert_eq!(
        fs::read_dir(fixture.path("")).unwrap().count(),
        3,
        "temporary files were left behind"
    );
}

#[tokio::test]
async fn writes_replace_files_and_keep_their_permissions() {
    let fixture = Fixture::new("rw /**\n");
    fs::write(fixture.path("script.sh"), "old").unwrap();
    fs::set_permissions(fixture.path("script.sh"), fs::Permissions::from_mode(0o750)).unwrap();
    let home = fixture.web();

    home.write_file(Path::new("script.sh"), b"new".to_vec())
        .await
        .unwrap();
    home.create_file(Path::new("script.sh"), b"ignored".to_vec())
        .await
        .unwrap();
    home.write_file(Path::new("notes/new.txt"), b"note".to_vec())
        .await
        .unwrap();

    assert_eq!(
        fs::read_to_string(fixture.path("script.sh")).unwrap(),
        "new"
    );
    let mode = fs::metadata(fixture.path("script.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o750);
    let (file, content) = home
        .read_chunk(Path::new("notes/new.txt"), 1, Some(3))
        .await
        .unwrap();
    assert_eq!(
        (file.name.as_str(), content.as_slice()),
        ("new.txt", b"ot".as_slice())
    );
}

#[tokio::test]
async fn uploads_check_preconditions_again_before_replacing() {
    let fixture = Fixture::new("rw /**\n");
    let home = fixture.web();
    let path = Path::new("a.txt");
    let first = home.write_file(path, b"one".to_vec()).await.unwrap();
    let current = Preconditions::new(first.etag.as_deref(), None);

    let (sender, receiver) = mpsc::channel(1);
    let upload = home.write_file_stream(path, receiver, UploadPolicy::Replace, current);
    let change = async {
        // The channel holds one chunk, so the upload has passed its first check and started
        // to receive when the second is accepted.
        for _ in 0..2 {
            let chunk = UploadChunk::Data(b"two".to_vec());
            sender.send(chunk).await.unwrap();
        }
        fs::write(fixture.path("a.txt"), "changed on disk").unwrap();
        sender.send(UploadChunk::Complete).await.unwrap();
    };
    let (result, ()) = tokio::join!(upload, change);
    assert!(matches!(result, Err(Error::Precondition(_))));
    let content = fs::read_to_string(fixture.path("a.txt")).unwrap();
    assert_eq!(content, "changed on disk");
    assert_eq!(fs::read_dir(fixture.path("")).unwrap().count(), 2);
}

#[tokio::test]
async fn uploads_keep_files_created_in_the_meantime() {
    let fixture = Fixture::new("rw /**\n");
    let home = fixture.web();
    for (policy, expected) in [
        (UploadPolicy::Ask, UploadOutcome::Conflict),
        (UploadPolicy::Skip, UploadOutcome::Skipped),
    ] {
        let _ = fs::remove_file(fixture.path("a.txt"));
        let (sender, receiver) = mpsc::channel(1);
        let conditions = Preconditions::default();
        let upload = home.write_file_stream(Path::new("a.txt"), receiver, policy, conditions);
        let create = async {
            for _ in 0..2 {
                let chunk = UploadChunk::Data(b"uploaded".to_vec());
                sender.send(chunk).await.unwrap();
            }
            fs::write(fixture.path("a.txt"), "created").unwrap();
            sender.send(UploadChunk::Complete).await.unwrap();
        };
        let (outcome, ()) = tokio::join!(upload, create);
        assert_eq!(outcome.unwrap(), expected);
        let content = fs::read_to_string(fixture.path("a.txt")).unwrap();
        assert_eq!(content, "created");
    }
}

#[test]
fn moves_and_new_files_never_replace_each_other() {
    let fixture = Fixture::new("rw /**\n");
    let home = fixture.path("");
    let (from, tmp, to) = (home.join("from"), home.join("tmp"), home.join("to"));
    let new = Preconditions::must_not_exist();
    for _ in 0..2000 {
        let _ = fs::remove_file(&to);
        fs::write(&from, "moved").unwrap();
        fs::write(&tmp, "written").unwrap();
        let barrier = std::sync::Barrier::new(2);
        let (moved, written) = std::thread::scope(|scope| {
            let moved = scope.spawn(|| {
                barrier.wait();
                ops::move_to(&home, Path::new("from"), Path::new("to"), |_, _| Ok(()))
            });
            barrier.wait();
            let written = ops::install_temp_file(&home, &tmp, &to, &new);
            (moved.join().unwrap(), written)
        });
        assert!(moved.is_ok() != written.is_ok(), "one file was lost");
    }
}
