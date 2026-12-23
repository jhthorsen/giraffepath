use super::budget;

/// Text files that open in a page of their own instead of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialFile {
    Budget,
}

impl SpecialFile {
    const ALL: [Self; 1] = [Self::Budget];

    /// The content of new files.
    pub fn example(self) -> &'static str {
        match self {
            Self::Budget => budget::EXAMPLE,
        }
    }

    /// The end of the file names, after a name and a dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Budget => "budget.ini",
        }
    }

    /// Finds the type by the name of a file.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        Self::ALL.into_iter().find(|special| {
            name.strip_suffix(special.extension())
                .and_then(|name| name.strip_suffix('.'))
                .is_some_and(|stem| !stem.is_empty())
        })
    }

    /// The route of the page: `/<user>/<route>/<path>`.
    pub fn route(self) -> &'static str {
        match self {
            Self::Budget => "budget",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_files_have_a_name_and_both_extensions() {
        for (name, expected) in [
            ("household.budget.ini", true),
            ("My.Home.Budget.INI", true),
            ("budget.ini", false),
            (".budget.ini", false),
            ("mybudget.ini", false),
            ("household.budget.ini.bak", false),
        ] {
            let expected = expected.then_some(SpecialFile::Budget);
            assert_eq!(SpecialFile::from_name(name), expected, "{name}");
        }
    }
}
