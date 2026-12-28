//! Queries on the search database of a home directory.

use super::UserHome;
use super::index::{descendants, fold, gram, open_reader};
use crate::models::acl::Access;
use crate::models::{Error, FileEntry};
use futures_util::TryStreamExt;
use sqlx::Arguments;
use sqlx::sqlite::{SqliteArguments, SqliteConnection};
use std::path::Path;

type Result<T> = std::result::Result<T, Error>;

const SNIPPET_BEFORE: usize = 60;
const SNIPPET_LENGTH: usize = 200;
/// The trigram index can only find terms of at least this many characters. Shorter ones are
/// found in `file_grams`.
const TRIGRAM_LENGTH: usize = 3;

#[derive(Debug, Default)]
pub struct SearchResults {
    /// Files with matching text or metadata, the best matches first.
    pub contents: Vec<ContentMatch>,
    /// Files with a matching name, the best matches first.
    pub names: Vec<FileEntry>,
}

#[derive(Debug)]
pub struct ContentMatch {
    pub file: FileEntry,
    pub snippet: Vec<SnippetPart>,
}

#[derive(Debug, PartialEq)]
pub struct SnippetPart {
    pub is_match: bool,
    pub text: String,
}

/// A query for the files containing every search term.
struct ContentQuery {
    sql: String,
    values: SqliteArguments,
    /// All terms, folded.
    terms: Vec<Vec<char>>,
}

impl ContentQuery {
    /// Terms are passed as quoted strings, so nothing in them is interpreted as query syntax.
    fn new(query: &str, directory: &str) -> Self {
        let terms = query.split_whitespace().collect::<Vec<_>>();
        let (long, short): (Vec<&str>, Vec<&str>) = terms
            .iter()
            .partition(|term| term.chars().count() >= TRIGRAM_LENGTH);
        let mut sql = String::from(
            "SELECT files.id, files.path, files.size, files.mtime_ns FROM file_text JOIN files ON files.id = file_text.rowid WHERE 1",
        );
        let mut values = SqliteArguments::default();
        let mut add = |value: String| values.add(value).expect("a string can be encoded");
        if !long.is_empty() {
            let phrases = long
                .iter()
                .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
                .collect::<Vec<_>>();
            sql.push_str(" AND file_text MATCH ?");
            add(phrases.join(" "));
        }
        if !short.is_empty() {
            let grams = short
                .iter()
                .map(|term| format!("\"{}\"", gram(&fold(term))))
                .collect::<Vec<_>>();
            sql.push_str(
                " AND files.id IN (SELECT rowid FROM file_grams WHERE file_grams MATCH ?)",
            );
            add(grams.join(" AND "));
        }
        if !directory.is_empty() {
            let (start, end) = descendants(directory);
            sql.push_str(" AND files.path >= ? AND files.path < ?");
            add(start);
            add(end);
        }
        if !long.is_empty() {
            sql.push_str(" ORDER BY bm25(file_text, 10.0, 5.0, 1.0)");
        }
        Self {
            sql,
            values,
            terms: terms.iter().map(|term| fold(term)).collect(),
        }
    }
}

/// Splits `name` into parts, marking every occurrence of a search term in it.
pub fn highlight_name(query: &str, name: &str) -> Vec<SnippetPart> {
    let folded = fold(name);
    let mut highlighted = vec![false; folded.len()];
    for term in query.split_whitespace().map(fold) {
        let mut from = 0;
        while let Some(position) = find(&folded, &term, from) {
            from = position + term.len();
            highlighted[position..from].fill(true);
        }
    }
    let mut parts = Vec::new();
    for (character, is_match) in name.chars().zip(highlighted) {
        push_part(&mut parts, character, is_match);
    }
    parts
}

/// Counts the files whose text has not been extracted yet, or returns `None` when the
/// database has not been built.
pub(super) async fn pending_files(home: &UserHome) -> Result<Option<u64>> {
    let Some(mut connection) = open_reader(home.home()).await.map_err(database_error)? else {
        return Ok(None);
    };
    let pending = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!: i64" FROM files WHERE status = 'pending'"#
    )
    .fetch_one(&mut connection)
    .await
    .map_err(database_error)?;
    Ok(Some(pending as u64))
}

/// Finds up to `limit` files by name and by content below `directory`, leaving out
/// everything that `home` does not give access to.
pub(super) async fn search(
    home: &UserHome,
    query: &str,
    directory: &str,
    limit: usize,
) -> Result<SearchResults> {
    let Some(mut connection) = open_reader(home.home()).await.map_err(database_error)? else {
        return Ok(SearchResults::default());
    };
    let names = search_names(home, &mut connection, query, directory, limit).await?;
    let contents = search_contents(home, &mut connection, query, directory, limit).await?;
    Ok(SearchResults { contents, names })
}

fn database_error(error: sqlx::Error) -> Error {
    Error::Fs(format!("Search index error: {error}"))
}

/// Describes a file as it was when it was indexed.
fn file_entry(rel_path: String, size: i64, mtime_ns: i64) -> FileEntry {
    FileEntry {
        name: rel_path.rsplit('/').next().unwrap_or_default().into(),
        rel_path,
        is_dir: false,
        mtime: Some(mtime_ns.div_euclid(1_000_000_000)),
        size: size as u64,
        etag: None,
    }
}

/// Finds the first position of `needle` at or after `from`.
fn find(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len())
        .find(|start| haystack[*start] == needle[0] && haystack[*start..].starts_with(needle))
}

/// Cuts out the text around the first match of any term, or returns `None` without one.
fn make_snippet(
    text: &str,
    folded: &[char],
    folded_terms: &[Vec<char>],
) -> Option<Vec<SnippetPart>> {
    let first = folded_terms
        .iter()
        .filter_map(|term| find(folded, term, 0))
        .min()?;
    let start = first.saturating_sub(SNIPPET_BEFORE);
    let end = (start + SNIPPET_LENGTH).min(folded.len());

    let window = &folded[start..end];
    let mut highlighted = vec![false; window.len()];
    for term in folded_terms {
        let mut from = 0;
        while let Some(position) = find(window, term, from) {
            from = position + term.len();
            highlighted[position..from].fill(true);
        }
    }

    let mut parts = Vec::new();
    if start > 0 {
        push_part(&mut parts, '…', false);
    }
    for (character, is_match) in text.chars().skip(start).zip(highlighted) {
        push_part(&mut parts, character, is_match);
    }
    if end < folded.len() {
        push_part(&mut parts, '…', false);
    }
    Some(parts)
}

/// Whether the current rules let a file from the database be found and read. They may have
/// changed since it was indexed.
fn may_show(home: &UserHome, rel_path: &str) -> bool {
    let (acl, rel_path) = (home.acl(), Path::new(rel_path));
    acl.can_index(rel_path) != Some(false) && acl.check(rel_path, Access::ReadFile)
}

/// Scores the basename of `path` when it contains every search term, ignoring case. Terms
/// that start a word count most, then terms found early, then short names.
fn name_score(query: &str, path: &str) -> Option<i64> {
    let name = fold(path.rsplit('/').next()?);
    let terms = query.split_whitespace().map(fold).collect::<Vec<_>>();
    if terms.is_empty() {
        return None;
    }
    let starts_word = |position: usize| {
        position == 0 || matches!(name[position - 1], '/' | '_' | '-' | '.' | ' ')
    };
    let (mut word_starts, mut positions) = (0_i64, 0_i64);
    for term in &terms {
        let first = find(&name, term, 0)?;
        let mut position = first;
        while !starts_word(position) {
            match find(&name, term, position + 1) {
                Some(next) => position = next,
                None => {
                    position = first;
                    break;
                }
            }
        }
        word_starts += i64::from(starts_word(position));
        positions += position.min(999) as i64;
    }
    let length = name.len().min(999) as i64;
    Some(word_starts * 1_000_000 - positions.min(999) * 1_000 - length)
}

/// Adds `character` to the last part if it is marked the same, or else as a new part.
fn push_part(parts: &mut Vec<SnippetPart>, character: char, is_match: bool) {
    match parts.last_mut() {
        Some(part) if part.is_match == is_match => part.text.push(character),
        _ => parts.push(SnippetPart {
            is_match,
            text: character.into(),
        }),
    }
}

/// Finds up to `limit` files by content, the best matches first.
async fn search_contents(
    home: &UserHome,
    connection: &mut SqliteConnection,
    query: &str,
    directory: &str,
    limit: usize,
) -> Result<Vec<ContentMatch>> {
    let mut contents = Vec::new();
    if query.trim().is_empty() {
        return Ok(contents);
    }
    // The text of each match is read from here, while `connection` is busy with the matches.
    let Some(mut texts) = open_reader(home.home()).await.map_err(database_error)? else {
        return Ok(contents);
    };
    let ContentQuery { sql, values, terms } = ContentQuery::new(query, directory);
    // The terms are bound as values, never put into the SQL.
    let sql = sqlx::AssertSqlSafe(sql);
    let mut rows =
        sqlx::query_as_with::<_, (i64, String, i64, i64), _>(sql, values).fetch(connection);
    while contents.len() < limit
        && let Some((id, path, size, mtime_ns)) = rows.try_next().await.map_err(database_error)?
    {
        if !may_show(home, &path) {
            continue;
        }
        let row = sqlx::query!(
            r#"SELECT body AS "body!: String", title AS "title!: String",
                     author AS "author!: String"
                   FROM file_text WHERE rowid = ?1"#,
            id
        )
        .fetch_optional(&mut texts)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            continue;
        };
        let columns = [row.body, row.title, row.author].map(|text| (fold(&text), text));
        let snippet = columns
            .iter()
            .find_map(|(folded, text)| make_snippet(text, folded, &terms))
            .unwrap_or_default();
        let file = file_entry(path, size, mtime_ns);
        contents.push(ContentMatch { file, snippet });
    }
    Ok(contents)
}

async fn search_names(
    home: &UserHome,
    connection: &mut SqliteConnection,
    query: &str,
    directory: &str,
    limit: usize,
) -> Result<Vec<FileEntry>> {
    let (start, end) = descendants(directory);
    let files = sqlx::query!(
        "SELECT path, size, mtime_ns FROM files WHERE ?1 = '' OR (path >= ?2 AND path < ?3)",
        directory,
        start,
        end
    )
    .fetch_all(connection)
    .await
    .map_err(database_error)?;
    let mut matches = files
        .into_iter()
        .filter_map(|file| {
            Some((
                name_score(query, &file.path)?,
                file.path.to_lowercase(),
                file,
            ))
        })
        .collect::<Vec<_>>();
    matches.sort_by(|(score_a, path_a, _), (score_b, path_b, _)| {
        score_b.cmp(score_a).then_with(|| path_a.cmp(path_b))
    });
    Ok(matches
        .into_iter()
        .filter(|(_, _, file)| may_show(home, &file.path))
        .take(limit)
        .map(|(_, _, file)| file_entry(file.path, file.size, file.mtime_ns))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_characters_of_names_are_marked() {
        let marked = |query: &str, name: &str| {
            highlight_name(query, name)
                .into_iter()
                .map(|part| match part.is_match {
                    true => format!("[{}]", part.text),
                    false => part.text,
                })
                .collect::<String>()
        };
        assert_eq!(marked("fbr", "Foo_bar.rs"), "Foo_bar.rs");
        assert_eq!(marked("REPORT", "q3-report.pdf"), "q3-[report].pdf");
        assert_eq!(marked("walrus tusk", "walrus.txt"), "[walrus].txt");
        assert_eq!(marked("penguin", "walrus.txt"), "walrus.txt");
        assert_eq!(marked("a", "Banana"), "B[a]n[a]n[a]");
    }

    #[test]
    fn names_match_when_they_contain_every_term() {
        let example = "2023-04-21 Melding om registrering av bemanningsforetak.pdf";
        assert!(name_score("GRIMSTAD", example).is_none());
        assert!(name_score("fbr", "foo_bar.rs").is_none());
        assert!(name_score("walrus report", "report-walrus.txt").is_some());
        assert!(name_score("walrus tusk", "walrus.txt").is_none());
        assert!(name_score("MELDING", example).is_some());
        assert!(name_score("", "walrus.txt").is_none());
    }

    #[test]
    fn names_rank_word_starts_then_early_terms_then_short_names() {
        let score = |query: &str, path: &str| name_score(query, path).unwrap();
        assert!(score("port", "port-list.txt") > score("port", "report.txt"));
        assert!(score("port", "a-report-port.txt") > score("port", "report.txt"));
        assert!(score("port", "port.txt") > score("port", "notes port.txt"));
        assert!(score("port", "port.txt") > score("port", "port-list.txt"));
    }

    #[test]
    fn name_search_matches_only_the_basename() {
        assert!(name_score("src", "src/other/file.txt").is_none());
        assert!(name_score("file", "src/files/file.txt").is_some());
    }

    #[test]
    fn snippets_surround_the_first_match_and_mark_every_term() {
        let text = format!(
            "{}The Quick <b>fox</b>{}",
            "a ".repeat(100),
            " z".repeat(200)
        );
        let snippet = make_snippet(&text, &fold(&text), &[fold("quick"), fold("FOX")]).unwrap();
        let marked = snippet
            .iter()
            .filter(|part| part.is_match)
            .map(|part| part.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(marked, ["Quick", "fox"]);
        let all = snippet.iter().map(|part| part.text.as_str());
        let all = all.collect::<String>();
        assert!(all.starts_with('…') && all.ends_with('…'));
        assert_eq!(all.chars().count(), SNIPPET_LENGTH + 2);
        assert!(make_snippet("nothing", &fold("nothing"), &[fold("fox")]).is_none());
    }
}
