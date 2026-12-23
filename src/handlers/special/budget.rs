use crate::handlers::Breadcrumb;
use crate::helpers::*;
use crate::models::budget::{self, Config, Problem, Source, Transaction};
use crate::models::home::UserHome;
use crate::models::text::{self, MAX_BYTES};
use crate::models::{FileEntry, SpecialFile};
use axum::http::header;
use std::collections::{BTreeSet, HashMap};
use std::path::Path as FilePath;

#[derive(Template)]
#[template(path = "budget/index.html")]
struct Page {
    ctx: RequestContext,
    username: String,
    breadcrumbs: Vec<Breadcrumb>,
    file: FileEntry,
    /// Why the budget file cannot be used.
    error: Option<String>,
    /// The options to filter by, which the transactions have the positions of.
    accounts: Vec<String>,
    categories: Vec<String>,
    files: Vec<String>,
    problems: Vec<Problem>,
    /// The transactions as JSON, which the page filters and sums.
    transactions: String,
}

impl Page {
    /// Start of the links to the CSV files, whose paths are relative to the budget file.
    fn files_path(&self) -> String {
        let directory = match self.parent_directory() {
            "" => String::new(),
            directory => format!("{directory}/"),
        };
        format!(
            "/{}/blob/{}",
            urlencoding::encode(&self.username),
            urlencoding::encode(&directory)
        )
    }

    /// Links must be absolute, since the page may be shown at the `/blob/` URL it was opened with.
    fn page_path(&self) -> String {
        format!(
            "/{}/budget/{}",
            urlencoding::encode(&self.username),
            urlencoding::encode(&self.file.rel_path)
        )
    }

    fn parent_directory(&self) -> &str {
        self.file
            .rel_path
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
    }

    /// Reads the CSV files next to the budget file and below.
    async fn read_files(&mut self, home: &UserHome, config: Config) -> Result<(), ErrorTemplate> {
        let directory = self.parent_directory().to_owned();
        let tree = home
            .read_tree(FilePath::new(&directory), "csv", MAX_BYTES as u64)
            .await?;
        (
            self.accounts,
            self.categories,
            self.files,
            self.problems,
            self.transactions,
        ) = tokio::task::spawn_blocking(move || {
            let sources: Vec<_> = tree
                .files
                .into_iter()
                .map(|(path, content)| Source {
                    path: path.to_string_lossy().into_owned(),
                    account: budget::account_from_path(&FilePath::new(&directory).join(&path)),
                    content,
                })
                .collect();
            let (transactions, mut problems) = budget::load(&config, &sources);
            let skipped = tree.skipped.into_iter().map(|(path, message)| Problem {
                is_file: path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("csv")),
                path: path.to_string_lossy().into_owned(),
                message,
            });
            problems.extend(skipped);
            let accounts = option_names(transactions.iter().map(|t| &t.account));
            let mut categories = option_names(transactions.iter().map(|t| &t.category));
            categories.retain(|name| name != budget::UNCATEGORIZED);
            categories.insert(0, budget::UNCATEGORIZED.to_owned());
            let files = option_names(sources.iter().map(|source| &source.path));
            let json = transactions_json(&transactions, &accounts, &categories, &files);
            (accounts, categories, files, problems, json)
        })
        .await
        .map_err(|_| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to read the CSV files",
            )
        })?;
        Ok(())
    }
}

pub async fn get(
    State(app): State<AppState>,
    Path((username, rel_path)): Path<(String, String)>,
    ctx: RequestContext,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let path = FilePath::new(&rel_path);
    valid_path(path)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if SpecialFile::from_name(&name) != Some(SpecialFile::Budget) {
        return Err(err(StatusCode::NOT_FOUND, "Not a budget file"));
    }

    let home = app.homes.open(&username, "web")?;
    let (file, content) = home.read_chunk(path, 0, Some(MAX_BYTES as u64 + 1)).await?;
    let config = text::decode(&content, None).and_then(|document| Config::parse(&document.source));
    let mut page = Page {
        ctx,
        username,
        breadcrumbs: Breadcrumb::make_breadcrumbs(&rel_path),
        file,
        error: None,
        accounts: Vec::new(),
        categories: Vec::new(),
        files: Vec::new(),
        problems: Vec::new(),
        transactions: String::new(),
    };
    match config {
        Ok(config) => page.read_files(&home, config).await?,
        Err(error) => page.error = Some(error),
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Html(page.render()?)).into_response())
}

/// Each name once, sorted without regard to case.
fn option_names<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut names: Vec<_> = names
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect();
    names.sort_by_cached_key(|name| name.to_lowercase());
    names
}

/// The transactions as JSON, with the positions of their account, category and file, since the
/// page has the names as options.
fn transactions_json(
    transactions: &[Transaction],
    accounts: &[String],
    categories: &[String],
    files: &[String],
) -> String {
    fn positions(names: &[String]) -> HashMap<&str, usize> {
        let names = names.iter().enumerate();
        names.map(|(index, name)| (name.as_str(), index)).collect()
    }
    let accounts = positions(accounts);
    let categories = positions(categories);
    let files = positions(files);
    let rows: Vec<_> = transactions
        .iter()
        .map(|transaction| {
            (
                transaction.date.to_string(),
                transaction.billed.map(|date| date.to_string()),
                &transaction.description,
                accounts.get(transaction.account.as_str()),
                categories.get(transaction.category.as_str()),
                transaction.amount,
                files.get(transaction.path.as_str()),
            )
        })
        .collect();
    serde_json::json!(rows).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const CSV: &str = "Date,Description,Out\n2026-01-01,<b>Coffee</b>,10\n";

    /// Serves a temporary home directory of `alice`, with a CSV file in `money/visa`.
    struct Fixture {
        app: AppState,
        dir: PathBuf,
        session: Session,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    impl Fixture {
        async fn new(acl: &str, budget: &str) -> Self {
            let name = format!("giraffepath-budget-{:016x}", rand::random::<u64>());
            let dir = std::env::temp_dir().join(name);
            let home = dir.join("alice");
            let acl_dir = home.join(crate::models::home::USER_DATA_DIR).join("acl");
            fs::create_dir_all(&acl_dir).unwrap();
            fs::write(acl_dir.join("base.acl"), acl).unwrap();
            fs::create_dir_all(home.join("money/visa")).unwrap();
            fs::write(home.join("money/visa/a.csv"), CSV).unwrap();
            fs::write(home.join("money/my.budget.ini"), budget).unwrap();
            let mut app = AppState::for_tests();
            app.homes = crate::models::home::Homes::new(&dir, &dir.join("data"), false);
            let store = std::sync::Arc::new(tower_sessions::MemoryStore::default());
            let session = Session::new(None, store, None);
            session.insert("username", "alice").await.unwrap();
            Self { app, dir, session }
        }

        async fn page(&self, path: &str) -> Result<String, StatusCode> {
            let ctx = RequestContext {
                csr: false,
                nonce: "test".into(),
            };
            let response = get(
                State(self.app.clone()),
                Path(("alice".into(), path.into())),
                ctx,
                self.session.clone(),
                url(),
            )
            .await
            .map_err(|error| error.status_code())?;
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
            Ok(String::from_utf8(body.unwrap().to_vec()).unwrap())
        }
    }

    #[tokio::test]
    async fn budget_files_with_errors_can_still_be_edited() {
        let fixture = Fixture::new("rw **\n", "[categories]\nFood").await;
        let html = fixture.page("money/my.budget.ini").await.unwrap();
        assert!(html.contains("Line 2"));
        assert!(html.contains("?edit=true"));
        assert!(!html.contains("Coffee"));
    }

    #[tokio::test]
    async fn only_files_with_problems_are_links() {
        let fixture = Fixture::new("r **\n- /money/private\n", "").await;
        fs::create_dir(fixture.dir.join("alice/money/private")).unwrap();
        let bad = fixture.dir.join("alice/money/visa/bad #1.csv");
        fs::write(bad, "A,B\n1,2\n").unwrap();
        let html = fixture.page("money/my.budget.ini").await.unwrap();
        assert!(html.contains("/alice/blob/money%2Fvisa/bad%20%231.csv"));
        assert!(html.contains("private"));
        assert!(!html.contains("/alice/blob/money%2Fprivate"));
    }

    #[tokio::test]
    async fn page_escapes_descriptions_and_links_to_the_files() {
        let fixture = Fixture::new("r **\n", "").await;
        let html = fixture.page("money/my.budget.ini").await.unwrap();
        assert!(!html.contains("<b>Coffee"));
        assert!(html.contains("Coffee"));
        assert!(html.contains("visa"));
        assert!(html.contains("/alice/blob/money%2F"));
        assert!(html.contains("visa/a.csv"));
        assert_eq!(
            fixture.page("money/visa/a.csv").await.unwrap_err(),
            StatusCode::NOT_FOUND
        );
    }

    fn url() -> OriginalUri {
        let uri = "/alice/budget/money/my.budget.ini";
        OriginalUri(axum::http::Uri::from_static(uri))
    }
}
