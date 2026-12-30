//! The search database of one home directory: file names, extracted text and metadata.
//!
//! Everything in it is derived from the files, so it is deleted and rebuilt whenever the
//! schema or the extraction changes, or when it is damaged.

use super::extract::Extracted;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteSynchronous};
use sqlx::{ConnectOptions, Connection};
use std::collections::HashMap;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Directory inside each served home with that user's search database and thumbnails.
pub(super) const INDEX_DIR: &str = ".cache/giraffepath";

const DATABASE_NAME: &str = "search.db";

/// SQLite's primary result codes, as returned by `result_code`.
const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;

/// Increase when the schema changes, or when files must be extracted again.
const VERSION: i64 = 3;

/// `contrib/sqlx-schema` puts the same tables in the database that queries are checked against.
const SCHEMA: &str = include_str!("schema.sql");

/// The state of a file, used to detect changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fingerprint {
    pub size: i64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

impl From<&fs::Metadata> for Fingerprint {
    fn from(metadata: &fs::Metadata) -> Self {
        let nanos = |seconds: i64, nanos: i64| seconds.saturating_mul(1_000_000_000) + nanos;
        Self {
            size: metadata.len() as i64,
            mtime_ns: nanos(metadata.mtime(), metadata.mtime_nsec()),
            ctime_ns: nanos(metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// A file found by a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FoundFile {
    pub fingerprint: Fingerprint,
    /// Whether to index only the name, and not the contents.
    pub names_only: bool,
}

/// The only writer of a search database.
pub(super) struct Index {
    pub connection: SqliteConnection,
}

impl Index {
    /// Opens the database of `home`, creating or rebuilding it when needed.
    pub async fn open(home: &Path) -> Result<Self, IndexError> {
        let path = database_path(home);
        let dir = home.join(INDEX_DIR);
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        fs::set_permissions(&dir, Permissions::from_mode(0o700))?;

        match Self::open_file(&path).await {
            Ok(Some(index)) => return Ok(index),
            Ok(None) => {}
            Err(error) if error.is_damaged() => {
                tracing::warn!(%error, path = %path.display(), "Rebuilding damaged search index");
            }
            Err(error) => return Err(error),
        }
        remove(home)?;
        Self::open_file(&path)
            .await?
            .ok_or_else(|| io::Error::other("New search index has the wrong version").into())
    }

    /// Moves the rows of `from` and everything below it, replacing any rows at `to`.
    /// `moved_file` is the new state of a moved file, which keeps its extracted text if
    /// only the inode change time differs.
    pub async fn rename(
        &mut self,
        from: &str,
        to: &str,
        moved_file: Option<Fingerprint>,
    ) -> sqlx::Result<()> {
        let mut transaction = self.connection.begin().await?;
        let (start, end) = descendants(from);
        delete_scope(&mut transaction, to).await?;
        sqlx::query!(
            "UPDATE files SET path = ?2 || substr(path, length(?1) + 1)
             WHERE path = ?1 OR (path >= ?3 AND path < ?4)",
            from,
            to,
            start,
            end
        )
        .execute(&mut *transaction)
        .await?;
        if let Some(file) = moved_file {
            sqlx::query!(
                "UPDATE files SET ctime_ns = ?1 WHERE path = ?2 AND size = ?3 AND mtime_ns = ?4",
                file.ctime_ns,
                to,
                file.size,
                file.mtime_ns
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await
    }

    /// Makes the rows at and below `scope` match the `found` files. Missing files are
    /// removed unless they are below one of the `unreadable` directories.
    pub async fn sync(
        &mut self,
        scope: &str,
        found: Vec<(String, FoundFile)>,
        unreadable: &[String],
    ) -> sqlx::Result<()> {
        let mut known = self.known(scope).await?;
        let mut transaction = self.connection.begin().await?;
        for (path, file) in found {
            let before = known.remove(&path);
            if before.is_some_and(|(_, before)| before == file) {
                continue;
            }
            if let Some((id, _)) = before
                && file.names_only
            {
                delete_text(&mut transaction, id).await?;
            }
            let FoundFile {
                fingerprint,
                names_only,
            } = file;
            sqlx::query!(
                "INSERT INTO files (path, size, mtime_ns, ctime_ns, names_only, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, iif(?5, 'name_only', 'pending'))
                 ON CONFLICT (path) DO UPDATE SET size = excluded.size,
                   mtime_ns = excluded.mtime_ns, ctime_ns = excluded.ctime_ns,
                   names_only = excluded.names_only, status = excluded.status,
                   metadata = iif(?5, NULL, metadata), error = NULL",
                path,
                fingerprint.size,
                fingerprint.mtime_ns,
                fingerprint.ctime_ns,
                names_only
            )
            .execute(&mut *transaction)
            .await?;
        }
        for (path, (id, _)) in known {
            if !unreadable
                .iter()
                .any(|dir| Path::new(&path).starts_with(dir))
            {
                delete_text(&mut transaction, id).await?;
                sqlx::query!("DELETE FROM files WHERE id = ?1", id)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        transaction.commit().await
    }

    async fn known(&mut self, scope: &str) -> sqlx::Result<HashMap<String, (i64, FoundFile)>> {
        let (start, end) = descendants(scope);
        let rows = sqlx::query!(
            r#"SELECT path, id AS "id!: i64", size, mtime_ns, ctime_ns,
                 names_only AS "names_only: bool"
               FROM files WHERE ?1 = '' OR path = ?1 OR (path >= ?2 AND path < ?3)"#,
            scope,
            start,
            end
        )
        .fetch_all(&mut self.connection)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let file = FoundFile {
                    fingerprint: Fingerprint {
                        size: row.size,
                        mtime_ns: row.mtime_ns,
                        ctime_ns: row.ctime_ns,
                    },
                    names_only: row.names_only,
                };
                (row.path, (row.id, file))
            })
            .collect())
    }

    /// Returns `None` when the database was made by another version.
    async fn open_file(path: &Path) -> Result<Option<Self>, IndexError> {
        // SQLite gives its journal files the permissions of the database.
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        let mut connection = SqliteConnectOptions::new()
            .filename(path)
            .busy_timeout(Duration::from_secs(10))
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(false)
            .disable_statement_logging()
            .connect()
            .await?;
        let version = read_version(&mut connection).await?;
        let tables = sqlx::query_scalar!(r#"SELECT count(*) AS "count!: i64" FROM sqlite_schema"#)
            .fetch_one(&mut connection)
            .await?;
        if version == 0 && tables == 0 {
            // Only constants are put together here.
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "BEGIN; {SCHEMA} PRAGMA user_version = {VERSION}; COMMIT;"
            )))
            .execute(&mut connection)
            .await?;
        } else if version != VERSION {
            return Ok(None);
        }
        Ok(Some(Self { connection }))
    }
}

#[derive(Debug)]
pub(super) enum IndexError {
    Io(io::Error),
    Sql(sqlx::Error),
}

impl IndexError {
    /// Whether the database must be rebuilt.
    pub fn is_damaged(&self) -> bool {
        match self {
            Self::Sql(error) => matches!(result_code(error), Some(SQLITE_CORRUPT | SQLITE_NOTADB)),
            Self::Io(_) => false,
        }
    }
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Sql(error) => error.fmt(f),
        }
    }
}

impl From<io::Error> for IndexError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<sqlx::Error> for IndexError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
    }
}

/// The half-open range of paths below the directory `path`; '0' follows '/'.
pub(super) fn descendants(path: &str) -> (String, String) {
    (format!("{path}/"), format!("{path}0"))
}

/// Lowercases without changing the number of characters.
pub(super) fn fold(text: &str) -> Vec<char> {
    text.chars()
        .map(|character| character.to_lowercase().next().unwrap_or(character))
        .collect()
}

/// How one or two folded characters are written in `file_grams`: as hexadecimal numbers,
/// since the tokenizer would drop punctuation.
pub(super) fn gram(characters: &[char]) -> String {
    let codes = characters
        .iter()
        .map(|character| format!("{:x}", u32::from(*character)));
    codes.collect::<Vec<_>>().join("x")
}

/// The most recently modified file waiting for extraction.
pub(super) async fn next_pending(
    connection: &mut SqliteConnection,
) -> sqlx::Result<Option<(i64, String)>> {
    let row = sqlx::query!(
        r#"SELECT id AS "id!: i64", path FROM files
           WHERE status = 'pending' ORDER BY mtime_ns DESC LIMIT 1"#
    )
    .fetch_optional(connection)
    .await?;
    Ok(row.map(|row| (row.id, row.path)))
}

/// Opens the database for searching, or returns `None` when it has not been built yet.
pub(super) async fn open_reader(home: &Path) -> sqlx::Result<Option<SqliteConnection>> {
    let path = database_path(home);
    if !path.exists() {
        return Ok(None);
    }
    // Readers of a WAL database need write access to its shared memory file.
    let mut connection = SqliteConnectOptions::new()
        .filename(path)
        .busy_timeout(Duration::from_secs(2))
        .foreign_keys(false)
        .pragma("query_only", "true")
        .disable_statement_logging()
        .connect()
        .await?;
    Ok((read_version(&mut connection).await? == VERSION).then_some(connection))
}

/// Deletes the database of `home`.
pub(super) fn remove(home: &Path) -> io::Result<()> {
    let path = database_path(home);
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.clone().into_os_string();
        file.push(suffix);
        match fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Stores the outcome of extracting the file with row `id`.
pub(super) async fn store(
    connection: &mut SqliteConnection,
    id: i64,
    mime: &str,
    extracted: &Extracted,
) -> sqlx::Result<()> {
    delete_text(connection, id).await?;
    let (status, metadata, error) = match extracted {
        Extracted::Document(document) => {
            sqlx::query!(
                "INSERT INTO file_text (rowid, title, author, body) VALUES (?1, ?2, ?3, ?4)",
                id,
                document.title,
                document.author,
                document.text
            )
            .execute(&mut *connection)
            .await?;
            let grams = grams([&document.title, &document.author, &document.text]);
            sqlx::query!(
                "INSERT INTO file_grams (rowid, grams) VALUES (?1, ?2)",
                id,
                grams
            )
            .execute(&mut *connection)
            .await?;
            ("indexed", Some(document.metadata.to_string()), None)
        }
        Extracted::NameOnly => ("name_only", None, None),
        Extracted::Failed(error) => ("failed", None, Some(error)),
    };
    sqlx::query!(
        "UPDATE files SET status = ?2, mime = ?3, metadata = ?4, error = ?5 WHERE id = ?1",
        id,
        status,
        mime,
        metadata,
        error
    )
    .execute(connection)
    .await?;
    Ok(())
}

fn database_path(home: &Path) -> PathBuf {
    home.join(INDEX_DIR).join(DATABASE_NAME)
}

async fn delete_scope(connection: &mut SqliteConnection, scope: &str) -> sqlx::Result<()> {
    let (start, end) = descendants(scope);
    sqlx::query!(
        "DELETE FROM file_text WHERE rowid IN
           (SELECT id FROM files WHERE path = ?1 OR (path >= ?2 AND path < ?3))",
        scope,
        start,
        end
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!(
        "DELETE FROM file_grams WHERE rowid IN
           (SELECT id FROM files WHERE path = ?1 OR (path >= ?2 AND path < ?3))",
        scope,
        start,
        end
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!(
        "DELETE FROM files WHERE path = ?1 OR (path >= ?2 AND path < ?3)",
        scope,
        start,
        end
    )
    .execute(connection)
    .await?;
    Ok(())
}

async fn delete_text(connection: &mut SqliteConnection, id: i64) -> sqlx::Result<()> {
    sqlx::query!("DELETE FROM file_text WHERE rowid = ?1", id)
        .execute(&mut *connection)
        .await?;
    sqlx::query!("DELETE FROM file_grams WHERE rowid = ?1", id)
        .execute(connection)
        .await?;
    Ok(())
}

/// Every distinct character and pair of adjacent characters in `texts`, except those with
/// whitespace, which search terms never contain.
fn grams(texts: [&str; 3]) -> String {
    let mut found = Vec::new();
    for text in texts {
        let mut before = None;
        for character in fold(text) {
            if character.is_whitespace() {
                before = None;
                continue;
            }
            found.push((character, None));
            if let Some(before) = before.replace(character) {
                found.push((before, Some(character)));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let grams = found.into_iter().map(|(first, second)| match second {
        Some(second) => gram(&[first, second]),
        None => gram(&[first]),
    });
    grams.collect::<Vec<_>>().join(" ")
}

async fn read_version(connection: &mut SqliteConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(connection)
        .await
}

/// The primary SQLite result code of `error`, if it came from SQLite.
fn result_code(error: &sqlx::Error) -> Option<i32> {
    let code = error.as_database_error()?.code()?.parse::<i32>().ok()?;
    Some(code & 0xff)
}
