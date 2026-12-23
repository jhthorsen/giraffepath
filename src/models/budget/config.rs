//! The `.budget.ini` format: `[accounts]`, `[categories]` and `[columns]` sections.

use super::EXAMPLE;

/// Lowercase names, or parts of them, that columns are found by. The first ones are preferred.
#[derive(Debug, Default)]
pub(super) struct ColumnNames {
    pub account: Vec<String>,
    pub amount: Vec<String>,
    pub billing: Vec<String>,
    pub category: Vec<String>,
    pub date: Vec<String>,
    pub description: Vec<String>,
    pub expense: Vec<String>,
    pub income: Vec<String>,
}

/// A name to show instead of the one in the CSV files.
#[derive(Debug)]
struct Account {
    /// Lowercase account in the CSV files.
    account: String,
    name: String,
}

/// The settings in a budget file.
#[derive(Debug, Default)]
pub struct Config {
    accounts: Vec<Account>,
    category_rules: Vec<CategoryRule>,
    pub(super) columns: ColumnNames,
}

/// Gives a category to the transactions with a text in their description.
#[derive(Debug)]
struct CategoryRule {
    category: String,
    /// Lowercase text to find.
    text: String,
}

enum Section {
    Accounts,
    Categories,
    Columns,
    /// Anything else, which is ignored.
    Unknown,
}

impl ColumnNames {
    fn field(&mut self, key: &str) -> Option<&mut Vec<String>> {
        self.fields()
            .into_iter()
            .find_map(|(name, names)| (name == key).then_some(names))
    }

    fn fields(&mut self) -> [(&'static str, &mut Vec<String>); 8] {
        [
            ("account", &mut self.account),
            ("amount", &mut self.amount),
            ("billing", &mut self.billing),
            ("category", &mut self.category),
            ("date", &mut self.date),
            ("description", &mut self.description),
            ("expense", &mut self.expense),
            ("income", &mut self.income),
        ]
    }

    /// Uses the other names for the columns that have none.
    fn fill(&mut self, mut other: Self) {
        for ((_, names), (_, others)) in self.fields().into_iter().zip(other.fields()) {
            if names.is_empty() {
                *names = std::mem::take(others);
            }
        }
    }
}

impl Config {
    /// The name to show for an account in the CSV files.
    pub fn account_name<'a>(&'a self, account: &'a str) -> &'a str {
        let key = single_spaced(account).to_lowercase();
        self.accounts
            .iter()
            .rev()
            .find(|renamed| renamed.account == key)
            .map_or(account, |renamed| &renamed.name)
    }

    /// The category of the longest text in the description. The last one of equal length is used.
    pub fn category_for(&self, description: &str) -> Option<&str> {
        let description = description.to_lowercase();
        self.category_rules
            .iter()
            .filter(|rule| description.contains(&rule.text))
            .max_by_key(|rule| rule.text.chars().count())
            .map(|rule| rule.category.as_str())
    }

    /// Reads a budget file. Columns it has no names for get those of the example.
    pub fn parse(source: &str) -> Result<Self, String> {
        let mut config = Self::parse_lines(source)?;
        config.columns.fill(Self::parse_lines(EXAMPLE)?.columns);
        Ok(config)
    }

    fn parse_line(&mut self, line: &str, section: &mut Section) -> Result<(), String> {
        if line.starts_with('[') {
            let name = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
                .ok_or("Expected \"]\" at the end")?
                .trim();
            *section = Self::start_section(name);
            return Ok(());
        }
        let (key, value) = line.split_once('=').ok_or("Expected \"name = value\"")?;
        let (key, value) = (key.trim(), value.trim());
        let is_known = match section {
            Section::Accounts | Section::Categories => true,
            Section::Columns => self.columns.field(key).is_some(),
            Section::Unknown => false,
        };
        if !is_known {
            return Ok(());
        }
        if key.is_empty() || value.is_empty() {
            return Err("Expected text on both sides of \"=\"".into());
        }
        match section {
            Section::Accounts => {
                self.accounts
                    .extend(comma_separated(value).map(|account| Account {
                        account,
                        name: key.to_owned(),
                    }))
            }
            Section::Categories => self
                .category_rules
                .extend(comma_separated(value).map(|text| CategoryRule {
                    category: key.to_owned(),
                    text,
                })),
            Section::Columns => {
                if let Some(names) = self.columns.field(key) {
                    names.extend(comma_separated(value));
                }
            }
            Section::Unknown => {}
        }
        Ok(())
    }

    fn parse_lines(source: &str) -> Result<Self, String> {
        let mut config = Self::default();
        let mut section = Section::Unknown;
        for (index, line) in source.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with([';', '#']) {
                continue;
            }
            config
                .parse_line(line, &mut section)
                .map_err(|error| format!("Line {}: {error}", index + 1))?;
        }
        Ok(config)
    }

    fn start_section(name: &str) -> Section {
        match name {
            "accounts" => Section::Accounts,
            "categories" => Section::Categories,
            "columns" => Section::Columns,
            _ => Section::Unknown,
        }
    }
}

/// Collapses white space, since banks pad descriptions differently.
pub(super) fn single_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The lowercase names or texts in a list.
fn comma_separated(value: &str) -> impl Iterator<Item = String> {
    value
        .split(',')
        .map(|item| single_spaced(item).to_lowercase())
        .filter(|item| !item.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names_replace_those_of_the_example() {
        let config = Config::parse("[columns]\naccount = Card User, 利用者\naccount = Owner\n");
        let columns = config.unwrap().columns;
        assert_eq!(columns.account, ["card user", "利用者", "owner"]);
        let defaults = Config::parse("").unwrap().columns;
        assert!(defaults.account.contains(&"利用者".to_owned()));
        assert_eq!(columns.expense, defaults.expense);
        assert!(!columns.expense.is_empty());
    }

    #[test]
    fn errors_name_the_line() {
        for (source, line) in [
            ("[accounts]\n= M1", "Line 2"),
            ("[columns]\n\n; comment\ndate", "Line 4"),
            ("[categories]\nGroceries =", "Line 2"),
            ("[categories", "Line 1"),
            ("[accounts]\nAnna =", "Line 2"),
        ] {
            let error = Config::parse(source).unwrap_err();
            assert!(error.contains(line), "{source:?}: {error}");
        }
    }

    #[test]
    fn ignores_unknown_names() {
        let config = Config::parse(
            "a = b\n[budget]\ncurrency = JPY\nnote =\n[columns]\nday = Date\n[categories]\nFood = Rema\n",
        )
        .unwrap();
        assert_eq!(config.category_for("REMA 1000"), Some("Food"));
        assert_eq!(config.columns.date, Config::parse("").unwrap().columns.date);
    }

    #[test]
    fn longest_text_gives_the_category() {
        let source = "[categories]\nCafe = Espresso, Coffee  Shop,\nThings = shop\nCafe = Tea\n";
        let config = Config::parse(source).unwrap();
        assert_eq!(config.category_for("Green tea"), Some("Cafe"));
        assert_eq!(config.category_for("THE COFFEE SHOP"), Some("Cafe"));
        assert_eq!(config.category_for("Book shop"), Some("Things"));
        assert_eq!(config.category_for("Rent"), None);
    }

    #[test]
    fn reads_all_sections() {
        let config = Config::parse(
            "\n# a comment\n[categories]\nMath = 1+1=2\n[accounts]\nOld = M1\nAnna = Card  One, m1\n",
        )
        .unwrap();
        assert_eq!(config.category_for("about 1+1=2"), Some("Math"));
        for (account, name) in [("M1", "Anna"), ("card one", "Anna"), ("M12", "M12")] {
            assert_eq!(config.account_name(account), name);
        }
    }
}
