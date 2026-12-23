use super::super::{Change, Extractor, Indexer, SearchResults};
use super::*;
use sqlx::Connection;
use sqlx::sqlite::{Sqlite, SqliteConnectOptions, SqliteConnection};
use std::time::{Duration, Instant};

/// Prints the input of the extraction process as the text of a document.
const ECHO: &str =
    r#"printf '{"Document":{"title":"","author":"","metadata":{},"text":"%s"}}' "$(cat)""#;

/// Runs the indexer when told to, instead of in the background.
struct TestIndexer {
    fixture: Fixture,
    extractor: Extractor,
    changes: std::sync::Mutex<super::super::indexer::ChangeReceiver>,
}

impl TestIndexer {
    fn new(base_acl: &str) -> Self {
        Self::with_extractor(
            base_acl,
            Extractor::for_tests(ECHO, Duration::from_secs(10)),
        )
    }

    fn with_extractor(base_acl: &str, extractor: Extractor) -> Self {
        let mut fixture = Fixture::new(base_acl);
        let (sender, changes) = super::super::indexer::change_channel();
        fixture.homes.changes = sender;
        Self {
            fixture,
            extractor,
            changes: changes.into(),
        }
    }

    /// Applies the changes made through `UserHome`, without scanning everything.
    async fn apply_changes(&self) {
        let changes = self.changes.lock().unwrap().take();
        assert!(!changes.is_empty(), "no changes were reported");
        self.run(async move |indexer, home| {
            for (path, change) in &changes {
                assert_eq!(path, home.home());
                indexer.apply(home, change).await.unwrap();
            }
        })
        .await;
    }

    async fn connect(&self) -> SqliteConnection {
        let path = self.fixture.path(".cache/giraffepath/search.db");
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path))
            .await
            .unwrap()
    }

    async fn run(&self, job: impl AsyncFnOnce(&mut Indexer, &UserHome)) {
        let mut indexer = Indexer::new(self.fixture.homes.clone(), self.extractor.clone());
        let home = self.fixture.web();
        job(&mut indexer, &home).await;
        while indexer.extract_batch(&home).await.unwrap() {}
    }

    async fn scan(&self) {
        self.run(async |indexer, home| indexer.scan(home, "").await.unwrap())
            .await;
    }

    async fn search(&self, query: &str) -> SearchResults {
        let home = self.fixture.web();
        home.search(query, Path::new(""), 60).await.unwrap()
    }

    async fn sql<T>(&self, sql: &'static str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, Sqlite> + sqlx::Type<Sqlite>,
    {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.connect().await)
            .await
            .unwrap()
    }

    fn write(&self, rel_path: &str, content: &str) {
        let path = self.fixture.path(rel_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

/// Measures scanning, indexing and searching. Run it with `contrib/benchmark-search`.
/// `GIRAFFEPATH_BENCH_FILES` sets the number of files (100,000); every fifth is a text
/// document of about 20 KB.
#[tokio::test]
#[ignore]
async fn benchmark_search() {
    let count = std::env::var("GIRAFFEPATH_BENCH_FILES")
        .map_or(100_000, |count| count.parse::<usize>().unwrap());
    let test = TestIndexer::new("rw /**\n");
    let words = [
        "walrus", "penguin", "giraffe", "report", "invoice", "summer", "oslo", "tokyo", "river",
        "mountain", "kaffe", "data", "ab", "x",
    ];
    let mut seed = 1_u64;
    let mut random = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    for i in 0..count {
        let dir = format!("d{}/e{}", i % 100, i % 37);
        if i % 5 > 0 {
            test.write(&format!("{dir}/file{i}.bin"), "");
            continue;
        }
        let mut text = String::new();
        while text.len() < 20_000 {
            text.push_str(words[random() % words.len()]);
            text.push(' ');
        }
        if i == count / 2 {
            text.push_str("zebrafinch");
        }
        test.write(&format!("{dir}/doc{i}.txt"), &text);
    }

    let mut indexer = Indexer::new(test.fixture.homes.clone(), test.extractor.clone());
    let home = test.fixture.web();
    let started = Instant::now();
    indexer.scan(&home, "").await.unwrap();
    println!("scan: {:.2?}", started.elapsed());
    let started = Instant::now();
    while indexer.extract_batch(&home).await.unwrap() {}
    println!("index: {:.2?}", started.elapsed());
    let database = test.fixture.path(".cache/giraffepath/search.db");
    println!(
        "database: {} MB",
        fs::metadata(&database).unwrap().len() / 1_000_000
    );

    let rare = format!("doc{}", count / 2);
    let queries = [
        "walrus",
        "zebrafinch",
        "walrus report",
        "walrus ab",
        "ab",
        "x",
        "qq",
        &rare,
    ];
    for query in queries {
        let started = Instant::now();
        let results = test.search(query).await;
        println!(
            "search {query:?}: {:.2?}, {} by content, {} by name",
            started.elapsed(),
            results.contents.len(),
            results.names.len(),
        );
    }
}

#[tokio::test]
async fn changes_made_through_giraffepath_are_indexed() {
    let test = TestIndexer::new("rw /**\n");
    test.write("dir/pic.pdf", "walrus");
    test.write("dir/note.txt", "penguin");
    test.write("dir2/other.txt", "ostrich");
    test.scan().await;
    let home = test.fixture.web();

    home.write_file(Path::new("dir/new.txt"), b"narwhal".to_vec())
        .await
        .unwrap();
    test.apply_changes().await;
    assert_eq!(
        content_paths(&test.search("narwhal").await),
        ["dir/new.txt"]
    );

    home.move_to(Path::new("dir"), Path::new("moved"))
        .await
        .unwrap();
    test.apply_changes().await;
    assert_eq!(
        content_paths(&test.search("walrus").await),
        ["moved/pic.pdf"]
    );
    assert_eq!(
        content_paths(&test.search("ostrich").await),
        ["dir2/other.txt"]
    );
    assert_eq!(test.sql::<i64>("SELECT count(*) FROM files").await, 4);

    home.copy_to(Path::new("moved"), Path::new("copy"))
        .await
        .unwrap();
    test.apply_changes().await;
    assert_eq!(content_paths(&test.search("walrus").await).len(), 2);

    let trashed = home.send_to_trash(Path::new("moved")).await.unwrap();
    test.apply_changes().await;
    assert_eq!(
        content_paths(&test.search("walrus").await),
        ["copy/pic.pdf"]
    );
    home.restore_from_trash(&trashed.id).await.unwrap();
    test.apply_changes().await;
    assert_eq!(content_paths(&test.search("walrus").await).len(), 2);
}

fn content_paths(results: &SearchResults) -> Vec<&str> {
    let mut paths: Vec<_> = results
        .contents
        .iter()
        .map(|found| found.file.rel_path.as_str())
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn code_is_searchable_by_content_only_in_repositories() {
    let test = TestIndexer::new("r /**\n");
    fs::create_dir(test.fixture.path(".git")).unwrap();
    test.write("loose/main.rs", "walrus");
    test.write("repo/src/main.rs", "walrus");
    test.write("repo/out.rs", "walrus");
    test.write("repo/.gitignore", "out.rs\n");
    fs::create_dir(test.fixture.path("repo/.git")).unwrap();
    test.scan().await;
    let results = test.search("walrus").await;
    assert_eq!(content_paths(&results), ["repo/src/main.rs"]);
    assert_eq!(test.search("main.rs").await.names.len(), 2);
    assert_eq!(test.search("out.rs").await.names.len(), 0);

    fs::rename(
        test.fixture.path("repo/.git"),
        test.fixture.path("loose/.git"),
    )
    .unwrap();
    test.scan().await;
    let results = test.search("walrus").await;
    assert_eq!(content_paths(&results), ["loose/main.rs"]);
    assert_eq!(test.sql::<i64>("SELECT count(*) FROM file_text").await, 1);
}

#[tokio::test]
async fn damaged_and_outdated_databases_are_rebuilt() {
    let test = TestIndexer::new("rw /**\n");
    test.write("a.txt", "walrus");
    test.scan().await;
    let database = test.fixture.path(".cache/giraffepath/search.db");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&database), 0o600);
    assert_eq!(mode(database.parent().unwrap()), 0o700);

    sqlx::query("PRAGMA user_version = 999")
        .execute(&mut test.connect().await)
        .await
        .unwrap();
    assert_eq!(test.fixture.web().pending_files().await.unwrap(), None);
    test.scan().await;
    assert_eq!(content_paths(&test.search("walrus").await), ["a.txt"]);
    let home = test.fixture.web();
    assert_eq!(home.pending_files().await.unwrap(), Some(0));

    fs::write(
        &database,
        "not a database, but long enough to look at".repeat(100),
    )
    .unwrap();
    test.scan().await;
    assert_eq!(content_paths(&test.search("walrus").await), ["a.txt"]);
}

#[tokio::test]
async fn default_rules_keep_generated_files_out() {
    let test = TestIndexer::new("");
    fs::remove_file(test.fixture.path(".config/giraffepath/acl/base.acl")).unwrap();
    for path in [
        "Documents/app/README.md",
        "Documents/app/node_modules/x/README.md",
        "Documents/app/target/doc.txt",
        "Downloads/mytarget/doc.txt",
        "Downloads/cache/doc.txt",
        "projects/doc.txt",
    ] {
        test.write(path, "walrus");
    }
    test.scan().await;
    let found = ["Documents/app/README.md", "Downloads/mytarget/doc.txt"];
    assert_eq!(content_paths(&test.search("walrus").await), found);

    // Uploads follow the same rules.
    let home = test.fixture.web();
    for path in ["Downloads/new.txt", "Downloads/cache/new.txt"] {
        home.write_file(Path::new(path), b"penguin".to_vec())
            .await
            .unwrap();
    }
    test.apply_changes().await;
    assert_eq!(
        content_paths(&test.search("penguin").await),
        ["Downloads/new.txt"]
    );
}

#[tokio::test]
async fn denied_files_are_neither_indexed_nor_found() {
    let test = TestIndexer::new("r /**\n- /secret\nr /secret/open\n");
    for index in 0..5 {
        test.write(&format!("walrus{index}.txt"), "walrus");
    }
    test.write("secret/walrus.txt", "walrus");
    test.write("secret/open/walrus.txt", "walrus");
    test.scan().await;
    assert_eq!(
        test.sql::<i64>("SELECT count(*) FROM files WHERE path = 'secret/walrus.txt'")
            .await,
        0
    );
    assert_eq!(content_paths(&test.search("walrus").await).len(), 6);

    // Without a new scan, only the ACL check when searching can hide these.
    let acl = test.fixture.path(".config/giraffepath/acl/base.acl");
    fs::write(acl, "- **\nr /walrus4.txt\n").unwrap();
    let home = test.fixture.web();
    let results = home.search("walrus", Path::new(""), 1).await.unwrap();
    assert_eq!(content_paths(&results), ["walrus4.txt"]);
    assert_eq!(results.names.len(), 1);
    assert_eq!(results.names[0].rel_path, "walrus4.txt");

    test.scan().await;
    assert_eq!(test.sql::<i64>("SELECT count(*) FROM file_text").await, 1);
}

#[tokio::test]
async fn failing_extraction_does_not_stop_the_indexer() {
    let too_much = "head -c 9000000 /dev/zero";
    for script in [
        "kill -9 $$",
        "exit 1",
        "echo nonsense",
        "sleep 30",
        too_much,
    ] {
        let extractor = Extractor::for_tests(script, Duration::from_secs(1));
        let test = TestIndexer::with_extractor("r /**\n", extractor);
        test.write("bad.pdf", "%PDF");
        test.write("good.txt", "walrus");
        test.scan().await;

        let status: String = test
            .sql("SELECT status FROM files WHERE path = 'bad.pdf'")
            .await;
        assert_eq!(status, "failed", "{script}");
        assert_eq!(content_paths(&test.search("walrus").await), ["good.txt"]);
        assert_eq!(test.search("bad").await.names.len(), 1, "{script}");
    }
}

#[tokio::test]
async fn index_rules_include_and_exclude_files() {
    let rules = "r /**\n- /denied\n-i **/build\ni /mine/build\ni /**/.notes\ni /denied\n";
    let test = TestIndexer::new(rules);
    for path in [
        "a.txt",
        "app/build/a.txt",
        "app/.notes/a.txt",
        "app/.other/a.txt",
        "denied/a.txt",
        "mine/build/a.txt",
    ] {
        test.write(path, "walrus");
    }
    test.write("mine/.gitignore", "build\n");
    test.scan().await;
    let found = ["a.txt", "app/.notes/a.txt", "mine/build/a.txt"];
    assert_eq!(content_paths(&test.search("walrus").await), found);

    // A new rule hides results before the next scan.
    let acl = test.fixture.path(".config/giraffepath/acl/base.acl");
    fs::write(acl, format!("{rules}-i /mine\n")).unwrap();
    let found = ["a.txt", "app/.notes/a.txt"];
    let results = test.search("walrus").await;
    assert_eq!(content_paths(&results), found);
    test.scan().await;
    assert_eq!(test.sql::<i64>("SELECT count(*) FROM files").await, 2);
}

#[tokio::test]
async fn hidden_entries_in_home_are_not_indexed() {
    let mut test = TestIndexer::new("rw /**\ni /.notes.txt\ni /.docs\n");
    test.write(".notes.txt", "walrus");
    test.write(".docs/a.txt", "walrus");
    test.scan().await;
    assert!(content_paths(&test.search("walrus").await).is_empty());

    test.fixture.homes.allow_hidden = true;
    test.scan().await;
    let paths = [".docs/a.txt", ".notes.txt"];
    assert_eq!(content_paths(&test.search("walrus").await), paths);

    // Files that were indexed before are not shown either.
    test.fixture.homes.allow_hidden = false;
    assert!(content_paths(&test.search("walrus").await).is_empty());
}

#[tokio::test]
async fn index_is_unreachable_even_with_full_access() {
    let mut test = TestIndexer::new("rw /**\n");
    test.fixture.homes.allow_hidden = true;
    test.write("a.txt", "walrus");
    test.scan().await;
    std::os::unix::fs::symlink(
        test.fixture.path(".cache/giraffepath"),
        test.fixture.path("link"),
    )
    .unwrap();
    let home = test.fixture.web();

    for dir in [".cache/giraffepath", "link"] {
        let file = Path::new(dir).join("search.db");
        assert!(home.read_dir(Path::new(dir)).await.is_err(), "{dir}");
        assert!(home.read_file_stream(&file, 0, None).await.is_err());
        assert!(home.write_file(&file, b"x".to_vec()).await.is_err());
        assert!(home.send_to_trash(&file).await.is_err(), "{dir}");
    }
    let moved = home.move_to(Path::new(".cache"), Path::new("moved")).await;
    assert!(moved.is_err());
}

#[tokio::test]
async fn moved_files_are_not_extracted_again() {
    let test = TestIndexer::new("rw /**\n");
    test.write("dir/a.pdf", "walrus");
    test.write("b.pdf", "walrus");
    test.scan().await;

    let extractor = Extractor::for_tests("exit 1", Duration::from_secs(10));
    let test = TestIndexer { extractor, ..test };
    let home = test.fixture.web();
    for (from, to) in [("dir", "moved"), ("b.pdf", "c.pdf")] {
        home.move_to(Path::new(from), Path::new(to)).await.unwrap();
    }
    test.apply_changes().await;
    test.scan().await;
    assert_eq!(
        content_paths(&test.search("walrus").await),
        ["c.pdf", "moved/a.pdf"]
    );
}

#[tokio::test]
async fn queries_are_literal_and_support_short_and_japanese_terms() {
    let test = TestIndexer::new("r /**\n");
    test.write("tokyo.txt", "明日は東京都庁へ行きます");
    test.write("syntax.txt", "say \"hello\" AND wild* go");
    test.write("plain.txt", "say hello wild go");
    test.write("sub/tokyo.txt", "東京");
    test.scan().await;

    for (query, expected) in [
        ("東京都", vec!["tokyo.txt"]),
        ("東京", vec!["sub/tokyo.txt", "tokyo.txt"]),
        ("東京 行きます", vec!["tokyo.txt"]),
        ("京 都庁へ", vec!["tokyo.txt"]),
        ("庁", vec!["tokyo.txt"]),
        ("東 庁", vec!["tokyo.txt"]),
        // Both characters occur, but not next to each other.
        ("東庁", vec![]),
        ("庁東", vec![]),
        ("GO", vec!["plain.txt", "syntax.txt"]),
        ("go d*", vec!["syntax.txt"]),
        ("*", vec!["syntax.txt"]),
        ("\"", vec!["syntax.txt"]),
        ("o\"", vec!["syntax.txt"]),
        ("hello zz", vec![]),
        ("\"hello\"", vec!["syntax.txt"]),
        ("wild*", vec!["syntax.txt"]),
        ("say AND", vec!["syntax.txt"]),
        ("HELLO go", vec!["plain.txt", "syntax.txt"]),
        ("%", vec![]),
        ("title:hello", vec![]),
    ] {
        assert_eq!(
            content_paths(&test.search(query).await),
            expected,
            "{query}"
        );
    }

    let home = test.fixture.web();
    let scoped = home.search("東京", Path::new("sub"), 60).await.unwrap();
    assert_eq!(content_paths(&scoped), ["sub/tokyo.txt"]);
    assert_eq!(scoped.contents[0].snippet[0].text, "東京");
}

#[tokio::test]
async fn scans_find_outside_changes_and_skip_unchanged_files() {
    let test = TestIndexer::new("r /**\n");
    test.write("same.pdf", "walrus");
    test.write("changed.txt", "walrus");
    test.write("removed.txt", "walrus");
    test.write("project/.hidden.txt", "walrus");
    test.write("project/.gitignore", "build\n");
    test.write("project/build/out.txt", "walrus");
    std::os::unix::fs::symlink("same.pdf", test.fixture.path("link.pdf")).unwrap();
    test.scan().await;
    assert_eq!(
        content_paths(&test.search("walrus").await),
        ["changed.txt", "removed.txt", "same.pdf"]
    );

    // Extracting same.pdf again would now fail.
    let extractor = Extractor::for_tests("exit 1", Duration::from_secs(10));
    let test = TestIndexer { extractor, ..test };
    test.write("changed.txt", "penguin!");
    test.write("project/build/new.txt", "walrus");
    fs::remove_file(test.fixture.path("removed.txt")).unwrap();
    test.scan().await;
    assert_eq!(content_paths(&test.search("walrus").await), ["same.pdf"]);
    assert_eq!(
        content_paths(&test.search("penguin").await),
        ["changed.txt"]
    );

    // The same rules apply when only one path is scanned.
    test.run(async |indexer, home| {
        for path in ["project/build/new.txt", "link.pdf", "project/.hidden.txt"] {
            indexer
                .apply(home, &Change::Changed(path.into()))
                .await
                .unwrap();
        }
    })
    .await;
    assert_eq!(content_paths(&test.search("walrus").await), ["same.pdf"]);
}

#[tokio::test]
async fn short_words_follow_changed_moved_and_deleted_files() {
    let test = TestIndexer::new("rw /**\n");
    test.write("dir/a.txt", "東京");
    test.write("b.txt", "大阪");
    test.scan().await;
    let home = test.fixture.web();

    home.write_file(Path::new("b.txt"), "京都".into())
        .await
        .unwrap();
    test.apply_changes().await;
    assert!(content_paths(&test.search("大阪").await).is_empty());
    assert_eq!(
        content_paths(&test.search("京").await),
        ["b.txt", "dir/a.txt"]
    );

    home.move_to(Path::new("dir"), Path::new("moved"))
        .await
        .unwrap();
    test.apply_changes().await;
    assert_eq!(content_paths(&test.search("東京").await), ["moved/a.txt"]);

    // The index does not know yet that the destination was removed.
    fs::remove_file(test.fixture.path("moved/a.txt")).unwrap();
    home.move_to(Path::new("b.txt"), Path::new("moved/a.txt"))
        .await
        .unwrap();
    test.apply_changes().await;
    assert!(content_paths(&test.search("東").await).is_empty());
    let rows = "SELECT count(*) FROM file_grams";
    assert_eq!(test.sql::<i64>(rows).await, 1);

    fs::remove_file(test.fixture.path("moved/a.txt")).unwrap();
    test.scan().await;
    assert!(content_paths(&test.search("京").await).is_empty());
    assert_eq!(test.sql::<i64>(rows).await, 0);
}

#[tokio::test]
async fn unreadable_directories_keep_their_files() {
    let test = TestIndexer::new("r /**\n");
    test.write("dir/a.txt", "walrus");
    test.scan().await;
    let dir = test.fixture.path("dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    test.scan().await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(content_paths(&test.search("walrus").await), ["dir/a.txt"]);
}
