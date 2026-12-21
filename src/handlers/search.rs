use crate::helpers::*;
use crate::models::FileEntry;
use crate::models::home::{ContentMatch, SearchResults, SnippetPart, highlight_name};
use std::path::Path as FsPath;

const DEFAULT_RESULTS_LIMIT: usize = 60;
const MAX_RESULTS_LIMIT: usize = 200;

#[derive(Deserialize)]
pub struct SearchQuery {
    q: Option<String>,
    directory: Option<String>,
    limit: Option<usize>,
}

#[derive(Template)]
#[template(path = "search/index.html")]
pub struct Page {
    pub ctx: RequestContext,
    pub username: String,
    pub breadcrumbs: Vec<super::Breadcrumb>,
    pub directory: String,
    pub query: String,
    pub limit: usize,
    pub bookmarked_paths: Vec<String>,
    pub return_to: String,
    /// Files matching by name and content first, then by name, then by content.
    pub results: Vec<SearchResult>,
    /// Files waiting to be indexed, or `None` without an index. Only looked up when
    /// nothing was found.
    pub pending: Option<u64>,
    pub summary: crate::models::file_entry::FileSummary,
}

pub struct SearchResult {
    pub file: FileEntry,
    /// The file name, with what was found marked.
    pub name: Vec<SnippetPart>,
    pub parent: String,
    /// The text around a content match.
    pub snippet: Vec<SnippetPart>,
}

impl SearchResult {
    /// Lists each found file once: those found by both name and content first, then
    /// those found by name, then those found by content.
    fn merge(query: &str, found: SearchResults) -> Vec<Self> {
        let mut contents = found.contents;
        let (mut results, mut names) = (Vec::new(), Vec::new());
        for file in found.names {
            match contents
                .iter()
                .position(|content| content.file.rel_path == file.rel_path)
            {
                Some(index) => {
                    let ContentMatch { file, snippet } = contents.remove(index);
                    results.push(Self::new(query, file, snippet));
                }
                None => names.push(Self::new(query, file, Vec::new())),
            }
        }
        results.extend(names);
        results.extend(
            contents
                .into_iter()
                .map(|found| Self::new(query, found.file, found.snippet)),
        );
        results
    }

    fn new(query: &str, file: FileEntry, snippet: Vec<SnippetPart>) -> Self {
        let parent = FsPath::new(&file.rel_path)
            .parent()
            .map(|parent| parent.to_string_lossy().to_string())
            .unwrap_or_default();
        Self {
            name: highlight_name(query, &file.name),
            file,
            parent,
            snippet,
        }
    }
}

pub async fn search(
    State(app): State<AppState>,
    Path(username): Path<String>,
    Query(params): Query<SearchQuery>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;

    let raw_directory = params
        .directory
        .unwrap_or_default()
        .chars()
        .take(4096)
        .collect::<String>();
    if !raw_directory.is_empty() {
        valid_path(FsPath::new(&raw_directory))
            .map_err(|_| err(StatusCode::BAD_REQUEST, "Invalid search directory"))?;
    }
    let directory = raw_directory.trim_end_matches('/').to_string();

    let query = params
        .q
        .unwrap_or_default()
        .chars()
        .take(256)
        .collect::<String>();
    let limit = params
        .limit
        .unwrap_or(DEFAULT_RESULTS_LIMIT)
        .min(MAX_RESULTS_LIMIT);
    let mut bookmarked_paths = Vec::new();
    let mut pending = None;
    let mut results = Vec::new();
    if !query.trim().is_empty() {
        let home = app.homes.open(&username, "web")?;
        bookmarked_paths = home.read_bookmarks().await.unwrap_or_default();
        let found = home.search(&query, FsPath::new(&directory), limit).await?;
        results = SearchResult::merge(&query, found);
        if results.is_empty() {
            pending = home.pending_files().await?;
        }
    }

    let return_to = format!(
        "/{}/search?directory={}&q={}&limit={limit}",
        urlencoding::encode(&username),
        urlencoding::encode(&directory),
        urlencoding::encode(&query),
    );
    let summary = crate::models::file_entry::FileSummary::from_entries(
        results.iter().map(|result| &result.file),
    );

    Ok(Html(
        Page {
            ctx,
            username,
            breadcrumbs: super::Breadcrumb::make_breadcrumbs(&directory),
            directory,
            query,
            limit,
            bookmarked_paths,
            return_to,
            results,
            pending,
            summary,
        }
        .render()?,
    )
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(rel_path: &str) -> FileEntry {
        FileEntry {
            name: rel_path.rsplit('/').next().unwrap().to_string(),
            rel_path: rel_path.to_string(),
            ..FileEntry::default()
        }
    }

    #[test]
    fn found_files_are_listed_once_with_both_matches_first() {
        let snippet = |text: &str| {
            vec![SnippetPart {
                is_match: true,
                text: text.to_string(),
            }]
        };
        let found = SearchResults {
            names: vec![file("a/walrus.txt"), file("walrus.pdf")],
            contents: vec![
                ContentMatch {
                    file: file("notes.txt"),
                    snippet: snippet("walrus"),
                },
                ContentMatch {
                    file: file("walrus.pdf"),
                    snippet: snippet("Walrus"),
                },
            ],
        };
        let results = SearchResult::merge("walrus", found);
        let paths = results
            .iter()
            .map(|result| result.file.rel_path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["walrus.pdf", "a/walrus.txt", "notes.txt"]);
        assert_eq!(results[0].snippet[0].text, "Walrus");
        assert!(results[1].snippet.is_empty());
        assert!(results[2].name.iter().all(|part| !part.is_match));
        assert_eq!(results[0].parent, "");
        assert_eq!(results[1].parent, "a");
    }
}
