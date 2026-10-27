use crate::helpers::*;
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
    pub results: Vec<SearchResult>,
    pub summary: crate::models::file_entry::FileSummary,
}

pub struct SearchResult {
    pub file: crate::models::FileEntry,
    pub parent: String,
}

pub async fn search(
    State(app): State<AppState>,
    Query(params): Query<SearchQuery>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let Ok(Some(username)) = session.get::<String>("username").await else {
        return login(&url);
    };

    let directory = params
        .directory
        .unwrap_or_default()
        .chars()
        .take(4096)
        .collect::<String>();
    let directory = directory.trim_end_matches('/').to_string();
    let directory_path = FsPath::new(&directory);
    if directory_path.is_absolute()
        || directory_path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Ok(err(StatusCode::BAD_REQUEST, "Invalid search directory").into_response());
    }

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
    let results: Vec<SearchResult> = if query.trim().is_empty() {
        Vec::new()
    } else {
        let ssh = app.ssh_connection_pool.open(&username, "web").await?;
        bookmarked_paths = ssh.read_bookmarks().await.unwrap_or_default();
        let index = ssh.read_file_index().await?;
        let paths = String::from_utf8_lossy(&index)
            .lines()
            .map(|line| line.trim_end_matches('\r').to_string())
            .collect::<Vec<_>>();
        let candidates = if directory.is_empty() {
            paths.iter().map(String::as_str).collect()
        } else {
            paths_in_directory(&paths, &directory)
        };
        let mut matches = candidates
            .into_iter()
            .filter_map(|path| {
                let path_buf = FsPath::new(path);
                if path.is_empty()
                    || path_buf.is_absolute()
                    || !path_buf
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_)))
                {
                    return None;
                }
                let score = fuzzy_score_path(&query, path)?;
                Some((score, path.to_string()))
            })
            .collect::<Vec<_>>();

        matches.sort_by(|(score_a, path_a), (score_b, path_b)| {
            score_b
                .cmp(score_a)
                .then_with(|| path_a.to_lowercase().cmp(&path_b.to_lowercase()))
        });

        let mut results = Vec::new();
        for (_, path) in matches.into_iter().take(limit) {
            let Ok(file) = ssh.stat_file(FsPath::new(&path)).await else {
                continue;
            };
            let parent = FsPath::new(&file.rel_path)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.to_string_lossy().to_string())
                .unwrap_or_default();
            results.push(SearchResult { file, parent });
        }
        results
    };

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
            summary,
        }
        .render()?,
    )
    .into_response())
}

fn paths_in_directory<'a>(paths: &'a [String], directory: &str) -> Vec<&'a str> {
    let prefix = format!("{directory}/");
    let mut candidates = Vec::new();

    if paths.windows(2).all(|pair| pair[0] <= pair[1]) {
        let start = paths.partition_point(|path| path.as_str() < prefix.as_str());
        for path in paths[start..]
            .iter()
            .take_while(|path| path.starts_with(&prefix))
        {
            candidates.push(path.as_str());
        }
    } else {
        // Keep search correct for older or manually maintained unsorted indexes.
        for path in paths.iter().filter(|path| path.starts_with(&prefix)) {
            candidates.push(path.as_str());
        }
    }

    candidates
}

fn fuzzy_score_path(query: &str, path: &str) -> Option<i64> {
    fuzzy_score(query, path.rsplit('/').next()?)
}

fn fuzzy_score(query: &str, candidate: &str) -> Option<i64> {
    if query.is_empty() {
        return None;
    }

    let needle = query.to_lowercase().chars().collect::<Vec<_>>();
    let haystack = candidate.to_lowercase().chars().collect::<Vec<_>>();
    let mut last_match = None;
    let mut score = 0_i64;
    let mut matched = 0;

    for character in needle {
        let start = last_match.map_or(0, |position| position + 1);
        let position = haystack
            .iter()
            .enumerate()
            .skip(start)
            .find_map(|(index, candidate)| (*candidate == character).then_some(index))?;

        score += 10;
        if last_match.is_some_and(|previous| previous + 1 == position) {
            score += 12;
        }
        if position == 0
            || candidate
                .chars()
                .nth(position - 1)
                .is_some_and(|previous| matches!(previous, '/' | '_' | '-' | '.' | ' '))
        {
            score += 8;
        }
        score -= position as i64;
        last_match = Some(position);
        matched += 1;
    }

    score -= last_match.unwrap_or_default() as i64 + 1 - matched as i64;
    Some(score)
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_shell_renders_shared_navigation_sidebar_and_summary() {
        use super::*;

        for csr in [false, true] {
            let html = Page {
                ctx: RequestContext {
                    csr,
                    nonce: "test".into(),
                },
                username: "alice".into(),
                breadcrumbs: super::super::Breadcrumb::make_breadcrumbs("Documents/projects"),
                directory: "Documents/projects".into(),
                query: "missing".into(),
                limit: 60,
                bookmarked_paths: Vec::new(),
                return_to: "/alice/search?q=missing".into(),
                results: Vec::new(),
                summary: Default::default(),
            }
            .render()
            .unwrap();

            assert!(html.contains("class=\"browser-shell\""));
            assert!(!html.contains(">Browse</a>"));
            assert!(html.contains(
                "href=\"/alice/browse/Documents/projects\" aria-label=\"Browse directory\""
            ));
            assert!(html.contains("<span class=\"icon\" aria-hidden=\"true\">&#xf07b;</span>"));
            assert!(html.contains("id=\"browse-sidebar\""));
            assert!(html.contains("class=\"browser-summary\""));
            assert!(html.contains("No matching indexed files."));
            assert_eq!(html.matches("id=\"breadcrumbs\"").count(), 1);
            assert!(html.contains("Documents</a>"));
            assert!(html.contains("projects</a>"));
            assert!(html.contains(
                "<input type=\"hidden\" name=\"directory\" value=\"Documents/projects\">"
            ));
            assert!(!html.contains("placeholder=\"Search from /\""));
        }
    }

    use super::{fuzzy_score, fuzzy_score_path, paths_in_directory};

    #[test]
    fn fuzzy_search_matches_subsequences_and_ranks_compact_matches_higher() {
        let compact = fuzzy_score("fbr", "foo_bar.rs").unwrap();
        let spread = fuzzy_score("fbr", "files_backup_reports.txt").unwrap();
        assert!(compact > spread);
        assert!(fuzzy_score("xyz", "foo_bar.rs").is_none());
        assert!(fuzzy_score("", "foo_bar.rs").is_none());
    }

    #[test]
    fn fuzzy_search_matches_only_the_basename() {
        assert!(fuzzy_score_path("src", "src/other/file.txt").is_none());
        assert!(fuzzy_score_path("file", "src/files/file.txt").is_some());
    }

    #[test]
    fn directory_scope_includes_descendants_in_sorted_or_unsorted_paths() {
        let sorted = vec![
            "other/file.txt".to_string(),
            "some/directory/a.txt".to_string(),
            "some/directory/b.txt".to_string(),
            "some/directory/nested/c.txt".to_string(),
            "some/else/file.txt".to_string(),
        ];
        assert_eq!(
            paths_in_directory(&sorted, "some/directory"),
            vec![
                "some/directory/a.txt",
                "some/directory/b.txt",
                "some/directory/nested/c.txt"
            ]
        );

        let unsorted = vec![
            "some/directory/b.txt".to_string(),
            "other/file.txt".to_string(),
            "some/directory/nested/c.txt".to_string(),
            "some/directory/a.txt".to_string(),
        ];
        assert_eq!(
            paths_in_directory(&unsorted, "some/directory"),
            vec![
                "some/directory/b.txt",
                "some/directory/nested/c.txt",
                "some/directory/a.txt"
            ]
        );
    }
}
