use std::io::BufRead;
use std::path::Path;
use std::{convert::Infallible, str::FromStr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Deny,
    Read,
    Write,
    MakeDir,
    ReadDir,
    ReadFile,
    WriteFile,
}

impl Access {
    /// Returns `true` if `self` (the access level granted by an ACL rule) permits `required`
    /// (what the operation needs).
    ///
    /// `Read` and `Write` are umbrella levels that cover all read/write operations.
    /// Granular variants (`ReadFile`, `ReadDir`, etc.) stored in a rule only grant exactly
    /// what they name, allowing future rules to permit e.g. `ReadFile` without `ReadDir`.
    pub fn check(&self, required: Access) -> bool {
        match self {
            Access::Deny => false,
            Access::Write => matches!(
                required,
                Access::Read
                    | Access::Write
                    | Access::MakeDir
                    | Access::ReadDir
                    | Access::ReadFile
                    | Access::WriteFile
            ),
            Access::Read => matches!(required, Access::Read | Access::ReadDir | Access::ReadFile),
            other => *other == required,
        }
    }
}

impl std::fmt::Display for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Access::Deny => write!(f, "All access denied"),
            Access::Read => write!(f, "Can't read"),
            Access::Write => write!(f, "Can't write"),
            Access::MakeDir => write!(f, "Can't make directory"),
            Access::ReadDir => write!(f, "Can't read directory"),
            Access::ReadFile => write!(f, "Can't read file"),
            Access::WriteFile => write!(f, "Can't write file"),
        }
    }
}

impl FromStr for Access {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "r" => Ok(Self::Read),
            "w" => Ok(Self::Write),
            _ => Ok(Self::Deny),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Rule {
    access: Access,
    pattern: String,
}

#[derive(Clone, Debug)]
pub struct Acl {
    rules: Vec<Rule>,
}

impl Acl {
    pub fn find_rule(&self, rel_path: &Path) -> Access {
        let normalized = rel_path.to_string_lossy();
        let normalized = normalized.trim_start_matches('/').trim_end_matches('/');

        // Last-match wins (like .gitignore): rules at the bottom override earlier ones,
        // so a catch-all deny at the top is overridden by specific allows below.
        let access = self
            .rules
            .iter()
            .rev()
            .find(|r| rule_covers(r, normalized))
            .map(|r| r.access)
            .unwrap_or(Access::Deny);

        // Home root is always at least listable regardless of rules.
        if normalized.is_empty() && access == Access::Deny {
            Access::ReadDir
        } else {
            access
        }
    }

    pub fn parse_rules(content: &[u8]) -> Self {
        Self {
            rules: content
                .lines()
                .filter_map(|line| {
                    let line = line.ok()?;
                    let line = line.trim();

                    if line.is_empty() || line.starts_with('#') {
                        return None;
                    }

                    let (access_str, pattern) = line.split_once(' ')?;
                    let access = access_str.parse::<Access>().ok()?;

                    Some(Rule {
                        access,
                        pattern: pattern.trim().to_string(),
                    })
                })
                .collect(),
        }
    }
}

impl Default for Acl {
    #[rustfmt::skip]
    fn default() -> Self {
        Self {
            rules: vec![
                Rule { access: Access::Deny,  pattern: "**".to_string() },
                Rule { access: Access::Read,  pattern: "/Desktop".to_string() },
                Rule { access: Access::Read,  pattern: "/Documents".to_string() },
                Rule { access: Access::Read,  pattern: "/Downloads".to_string() },
                Rule { access: Access::Read,  pattern: "/Music".to_string() },
                Rule { access: Access::Read,  pattern: "/Pictures".to_string() },
                Rule { access: Access::Write, pattern: "/Public".to_string() },
                Rule { access: Access::Read,  pattern: "/Templates".to_string() },
                Rule { access: Access::Read,  pattern: "/Videos".to_string() },
            ],
        }
    }
}

fn rule_covers(rule: &Rule, path: &str) -> bool {
    let Some(pat) = rule.pattern.strip_prefix('/') else {
        return false;
    };

    let mut current = path;
    loop {
        if glob_match(pat.as_bytes(), current.as_bytes()) {
            return true;
        }
        match current.rfind('/') {
            Some(i) => current = &current[..i],
            None => return false,
        }
    }
}

fn glob_match(pat: &[u8], path: &[u8]) -> bool {
    if pat.is_empty() {
        return path.is_empty();
    }

    // `**` — matches any sequence of characters including `/`
    if pat.starts_with(b"**") {
        let after = pat[2..].strip_prefix(b"/").unwrap_or(&pat[2..]);
        return (0..=path.len()).any(|i| glob_match(after, &path[i..]));
    }

    // `*` — matches any characters within a single path segment (no `/`)
    if pat[0] == b'*' {
        let after = &pat[1..];
        let mut i = 0;
        loop {
            if glob_match(after, &path[i..]) {
                return true;
            }
            if i >= path.len() || path[i] == b'/' {
                break;
            }
            i += 1;
        }
        return false;
    }

    // `?` — any single character except `/`
    if pat[0] == b'?' {
        return !path.is_empty() && path[0] != b'/' && glob_match(&pat[1..], &path[1..]);
    }

    // Literal character
    if path.is_empty() || pat[0] != path[0] {
        return false;
    }
    glob_match(&pat[1..], &path[1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_acl_denies_others() {
        let acl = Acl::default();
        assert_eq!(acl.find_rule(Path::new("projects")), Access::Deny);
        assert_eq!(acl.find_rule(Path::new(".ssh")), Access::Deny);
        assert_eq!(acl.find_rule(Path::new(".config")), Access::Deny);
        assert_eq!(acl.find_rule(Path::new(".local")), Access::Deny);
    }

    #[test]
    fn test_root_always_readable() {
        // Home root is always listable, but not writable or file-readable.
        let acl = Acl::parse_rules(b"");
        assert!(acl.find_rule(Path::new("")).check(Access::ReadDir));
        assert!(acl.find_rule(Path::new("/")).check(Access::ReadDir));
        assert!(!acl.find_rule(Path::new("")).check(Access::ReadFile));
        assert!(!acl.find_rule(Path::new("")).check(Access::WriteFile));
    }

    #[test]
    fn test_ancestor_walking() {
        // A rule on a directory implicitly covers all descendants.
        let acl = Acl::parse_rules(b"r /Documents");
        assert!(acl.find_rule(Path::new("Documents")).check(Access::ReadDir));
        assert!(
            acl.find_rule(Path::new("Documents/work"))
                .check(Access::ReadDir)
        );
        assert!(
            acl.find_rule(Path::new("Documents/work/deep"))
                .check(Access::ReadDir)
        );
        assert!(!acl.find_rule(Path::new("photos")).check(Access::ReadDir));
    }

    #[test]
    fn test_last_match_wins() {
        // Later rules override earlier ones — deny after allow overrides, and vice versa.
        let acl = Acl::parse_rules(b"r /Documents\n- /Documents/Secret");
        assert!(
            acl.find_rule(Path::new("Documents/work"))
                .check(Access::ReadDir)
        );
        assert!(
            !acl.find_rule(Path::new("Documents/Secret"))
                .check(Access::ReadDir)
        );
        assert!(
            !acl.find_rule(Path::new("Documents/Secret/file"))
                .check(Access::ReadDir)
        );
    }

    #[test]
    fn test_anchored_only() {
        // Patterns without a leading / are silently ignored.
        let acl = Acl::parse_rules(b"r Desktop");
        assert!(!acl.find_rule(Path::new("Desktop")).check(Access::ReadDir));
    }

    #[test]
    fn test_read_only_access() {
        let acl = Acl::parse_rules(b"r /Documents\nw /Downloads");
        assert!(
            acl.find_rule(Path::new("Documents"))
                .check(Access::ReadFile)
        );
        assert!(
            !acl.find_rule(Path::new("Documents"))
                .check(Access::WriteFile)
        );
        assert!(
            acl.find_rule(Path::new("Downloads"))
                .check(Access::WriteFile)
        );
        assert!(!acl.find_rule(Path::new("other")).check(Access::ReadFile));
    }

    #[test]
    fn test_comments_and_blank_lines() {
        let acl = Acl::parse_rules(b"# comment\n\nr /Documents\n\n# another\n");
        assert!(acl.find_rule(Path::new("Documents")).check(Access::ReadDir));
        assert!(!acl.find_rule(Path::new("photos")).check(Access::ReadDir));
    }

    #[test]
    fn test_default_subdirs_covered() {
        let acl = Acl::default();
        assert!(
            acl.find_rule(Path::new("Documents/work"))
                .check(Access::ReadDir)
        );
        assert!(
            acl.find_rule(Path::new("Public/share/deep"))
                .check(Access::WriteFile)
        );
        assert!(
            !acl.find_rule(Path::new("projects/foo"))
                .check(Access::ReadDir)
        );
    }

    #[test]
    fn test_glob_match_literals() {
        assert!(glob_match(b"documents", b"documents"));
        assert!(!glob_match(b"documents", b"photos"));
        assert!(!glob_match(b"documents", b"documents/sub"));
    }

    #[test]
    fn test_glob_match_single_star() {
        assert!(glob_match(b"doc*", b"documents"));
        assert!(glob_match(b"doc*", b"doc"));
        assert!(!glob_match(b"doc*", b"photos/documents"));
        assert!(!glob_match(b"doc*", b"documents/sub"));
    }

    #[test]
    fn test_glob_match_double_star() {
        assert!(glob_match(b"documents/**", b"documents/work"));
        assert!(glob_match(b"documents/**", b"documents/work/files"));
        assert!(glob_match(b"**", b"any/path/here"));
        assert!(glob_match(b"**", b""));
    }

    #[test]
    fn test_glob_match_question_mark() {
        assert!(glob_match(b"doc?ments", b"documents"));
        assert!(!glob_match(b"doc?ments", b"docments"));
        assert!(!glob_match(b"doc?ments", b"doc/ments"));
    }
}
