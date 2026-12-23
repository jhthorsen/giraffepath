//! Budget overviews of the CSV files below a directory with a `<name>.budget.ini` file.
//!
//! Nothing here touches the filesystem: `UserHome::read_tree` finds the files.

mod config;
mod csv;

pub use config::Config;

use super::text;
use config::single_spaced;
use std::collections::HashMap;
use std::path::Path;
use time::Date;

/// The content of new budget files, which also has the column names used by files without them.
pub const EXAMPLE: &str = include_str!("budget/example.budget.ini");

/// What transactions without a category are shown and filtered as.
pub const UNCATEGORIZED: &str = "Uncategorized";

/// A CSV file to read transactions from.
pub struct Source {
    /// Path relative to the budget file.
    pub path: String,
    /// Account of the transactions when the file names none.
    pub account: String,
    pub content: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transaction {
    pub account: String,
    /// Positive for income and negative for spending.
    pub amount: f64,
    pub billed: Option<Date>,
    pub category: String,
    pub date: Date,
    pub description: String,
    /// The first file with the transaction, relative to the budget file.
    pub path: String,
}

/// A file, or some rows in it, that the overview does not include.
#[derive(Debug, PartialEq)]
pub struct Problem {
    /// Whether `path` is a CSV file, and not a directory.
    pub is_file: bool,
    pub path: String,
    pub message: String,
}

/// The account of files that name none: the name of the file without numbers, such as dates. Files
/// with nothing else in their name get the name of their directory.
pub fn account_from_path(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = name.replace(|c: char| c.is_numeric() || "-_".contains(c), " ");
    let name = single_spaced(&name);
    match name.trim_matches(|c: char| !c.is_alphanumeric()) {
        "" => path
            .parent()
            .and_then(Path::file_name)
            .map_or("Home".into(), |name| name.to_string_lossy().into()),
        name => name.to_owned(),
    }
}

/// Reads the transactions of all files, and lists what could not be read.
pub fn load(config: &Config, sources: &[Source]) -> (Vec<Transaction>, Vec<Problem>) {
    let mut files = Vec::new();
    let mut problems = Vec::new();
    for source in sources {
        let parsed = text::decode(&source.content, None)
            .and_then(|document| csv::parse(&document.source, config, &source.account));
        let mut report = |message| {
            problems.push(Problem {
                is_file: true,
                path: source.path.clone(),
                message,
            })
        };
        match parsed {
            Ok((mut transactions, skipped)) => {
                for transaction in &mut transactions {
                    transaction.path = source.path.clone();
                    // Before merging, since files can have different names for the same account.
                    transaction.account = config.account_name(&transaction.account).to_owned();
                }
                files.push(transactions);
                skipped.into_iter().for_each(&mut report);
            }
            Err(message) => report(message),
        }
    }
    let mut transactions = merge(files);
    for transaction in &mut transactions {
        if let Some(category) = config.category_for(&transaction.description) {
            transaction.category = category.to_owned();
        } else if transaction.category.is_empty() {
            transaction.category = UNCATEGORIZED.to_owned();
        }
    }
    (transactions, problems)
}

/// Joins the transactions of several files. Exports often overlap, so a transaction found in
/// several files counts once, while identical ones in the same file are separate purchases.
fn merge(files: Vec<Vec<Transaction>>) -> Vec<Transaction> {
    let mut merged: Vec<Transaction> = Vec::new();
    let mut known: HashMap<_, Vec<usize>> = HashMap::new();
    for file in files {
        let mut seen = HashMap::new();
        for transaction in file {
            let key = (
                transaction.account.clone(),
                transaction.date,
                (transaction.amount * 100.0).round() as i64,
                transaction.description.clone(),
            );
            let count: &mut usize = seen.entry(key.clone()).or_default();
            let copies = known.entry(key).or_default();
            if let Some(index) = copies.get(*count) {
                let existing = &mut merged[*index];
                existing.billed = existing.billed.or(transaction.billed);
                if existing.category.is_empty() {
                    existing.category = transaction.category;
                }
            } else {
                copies.push(merged.len());
                merged.push(transaction);
            }
            *count += 1;
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_with_the_same_name_are_joined() {
        let config = Config::parse("[accounts]\nAnna = M1, 見本 花子 様").unwrap();
        let sources = [
            source(
                "a.csv",
                "利用日,利用者,利用内容,新規利用額\n2025/1/5,M1,Cafe,500\n2025/1/5,M2,Cafe,500\n",
            ),
            source(
                "b.csv",
                "利用日,利用内容,利用金額\n,【見本　花子　様】,\n2025/1/5,Cafe,500\n2025/1/6,Cafe,500\n",
            ),
        ];
        let (transactions, problems) = load(&config, &sources);
        assert_eq!(problems, []);
        let accounts: Vec<_> = transactions.iter().map(|t| t.account.as_str()).collect();
        assert_eq!(accounts, ["Anna", "M2", "Anna"]);
    }

    #[test]
    fn accounts_are_named_after_files_without_numbers() {
        for (path, account) in [
            ("money/01 foo_bar.csv", "foo bar"),
            ("money/2026-02-03-foo bar-1.csv", "foo bar"),
            ("money/foo bar (2).csv", "foo bar"),
            ("money/01.2026 Visa.csv", "Visa"),
            ("money/2026-02.csv", "money"),
            ("2026-02.csv", "Home"),
        ] {
            assert_eq!(account_from_path(Path::new(path)), account, "{path}");
        }
    }

    #[test]
    fn categories_come_from_rules_before_the_file() {
        let config = Config::parse("[categories]\nGroceries = rema").unwrap();
        let source = source(
            "a.csv",
            "Date,Description,Out,Category\n2026-01-01,REMA 1000,10,Shop\n2026-01-02,Cafe,20,Food\n2026-01-03,Kiosk,30,\n",
        );
        let (transactions, problems) = load(&config, &[source]);
        assert_eq!(problems, []);
        let categories: Vec<_> = transactions.iter().map(|t| t.category.as_str()).collect();
        assert_eq!(categories, ["Groceries", "Food", UNCATEGORIZED]);
    }

    #[test]
    fn overlapping_files_count_once_but_identical_rows_are_kept() {
        let january = "Date,Description,Out\n2026-01-01,Coffee,10\n2026-01-01,Coffee,10\n";
        let year = "Date,Billing date,Description,Out\n2026-01-01,2026-02-10,Coffee,10\n2026-01-02,,Tea,5\n";
        for files in [[january, year], [year, january]] {
            let sources = [source("0.csv", files[0]), source("1.csv", files[1])];
            let (transactions, problems) = load(&Config::parse("").unwrap(), &sources);
            assert_eq!(problems, []);
            let coffees: Vec<_> = transactions
                .iter()
                .filter(|transaction| transaction.description == "Coffee")
                .collect();
            assert_eq!((coffees.len(), transactions.len()), (2, 3));
            assert_eq!(coffees[0].path, "0.csv");
            // Only January has two.
            let second = if files[0] == january {
                "0.csv"
            } else {
                "1.csv"
            };
            assert_eq!(coffees[1].path, second);
            assert_eq!(coffees[0].billed, Some(time::macros::date!(2026 - 02 - 10)));
        }
    }

    #[test]
    fn same_transaction_in_two_accounts_is_kept() {
        let content = "Date,Description,Out\n2026-01-01,Coffee,10\n";
        let mut sources = [source("a.csv", content), source("b.csv", content)];
        sources[1].account = "Other".into();
        assert_eq!(load(&Config::parse("").unwrap(), &sources).0.len(), 2);
    }

    #[test]
    fn shift_jis_files_are_read() {
        let text = "利用日,利用内容,利用金額\r\n2026/1/5,東京ガス,500\r\n";
        let (content, _, _) = encoding_rs::SHIFT_JIS.encode(text);
        let mut source = source("a.csv", "");
        source.content = content.into_owned();
        let (transactions, problems) = load(&Config::parse("").unwrap(), &[source]);
        assert_eq!(problems, []);
        assert_eq!(transactions[0].description, "東京ガス");
    }

    fn source(path: &str, content: &str) -> Source {
        Source {
            path: path.into(),
            account: "Card".into(),
            content: content.into(),
        }
    }

    #[test]
    fn unreadable_files_are_reported() {
        let sources = [
            source("bad.csv", "A,B\n1,2\n"),
            source("binary.csv", "a\0b"),
            source("good.csv", "Date,Description,Out\n2026-01-01,Coffee,10\n"),
        ];
        let (transactions, problems) = load(&Config::parse("").unwrap(), &sources);
        assert_eq!(transactions.len(), 1);
        let paths: Vec<_> = problems.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, ["bad.csv", "binary.csv"]);
        assert!(problems[0].message.contains("A, B"), "{problems:?}");
    }
}
