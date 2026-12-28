//! Conditions from `If-Match` and `If-None-Match` that a file must meet before it is changed.

use super::{Error, FileEntry};

/// The default has no conditions, so any change is allowed.
#[derive(Clone, Debug, Default)]
pub struct Preconditions {
    if_match: Option<String>,
    if_none_match: Option<String>,
}

impl Preconditions {
    /// Checks the file as it is now, or `None` if it does not exist.
    pub fn check(&self, current: Option<&FileEntry>) -> Result<(), Error> {
        let etag = current.and_then(|file| file.etag.as_deref());
        // Weak ETags never match here, since they do not promise that the content is the same,
        // and "*" is only a wildcard on its own.
        let matches =
            |tags: &str| tags.trim() == "*" || tags.split(',').any(|tag| Some(tag.trim()) == etag);
        if let Some(tags) = &self.if_match
            && (current.is_none() || !matches(tags))
        {
            return Err(Error::Precondition("The file has changed".into()));
        }
        // An entry without an ETag, such as a directory, still matches "*".
        if let Some(tags) = &self.if_none_match
            && current.is_some()
            && matches_weakly(tags, etag.unwrap_or_default())
        {
            return Err(Error::Precondition("The file already exists".into()));
        }
        Ok(())
    }

    /// Only allows creating a new file.
    pub fn must_not_exist() -> Self {
        Self::new(None, Some("*"))
    }

    /// Takes the values of the `If-Match` and `If-None-Match` headers.
    pub fn new(if_match: Option<&str>, if_none_match: Option<&str>) -> Self {
        Self {
            if_match: if_match.map(str::to_owned),
            if_none_match: if_none_match.map(str::to_owned),
        }
    }
}

/// Whether a list of ETags from a header has `etag`, ignoring whether they are weak.
pub fn matches_weakly(header: &str, etag: &str) -> bool {
    // The ETags made by `FileEntry` never contain a comma.
    header.split(',').map(str::trim).any(|tag| {
        tag == "*" || (!etag.is_empty() && tag.strip_prefix("W/").unwrap_or(tag) == etag)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> FileEntry {
        FileEntry {
            etag: Some("\"a\"".into()),
            ..Default::default()
        }
    }

    #[test]
    fn if_match_requires_the_current_strong_etag() {
        let file = file();
        let ok = |value, current| Preconditions::new(Some(value), None).check(current).is_ok();
        assert!(ok("\"a\"", Some(&file)));
        assert!(ok("\"b\", \"a\"", Some(&file)));
        assert!(ok("*", Some(&file)));
        for value in ["\"b\"", "W/\"a\"", "a", "", "\"b\", *", "\"x,*,y\""] {
            assert!(!ok(value, Some(&file)), "{value}");
        }
        assert!(!ok("*", None));
        assert!(!ok("\"a\"", None));
    }

    #[test]
    fn if_none_match_rejects_existing_files() {
        let file = file();
        let check = |value, current| Preconditions::new(None, Some(value)).check(current);
        assert!(Preconditions::must_not_exist().check(Some(&file)).is_err());
        assert!(Preconditions::must_not_exist().check(None).is_ok());
        assert!(check("\"a\"", Some(&file)).is_err());
        assert!(check("\"b\"", Some(&file)).is_ok());
        assert!(Preconditions::default().check(None).is_ok());
    }

    #[test]
    fn weak_matches_ignore_the_weakness_marker() {
        assert!(matches_weakly("\"b\", W/\"a\"", "\"a\""));
        assert!(matches_weakly("*", "\"a\""));
        assert!(!matches_weakly("\"b\"", "\"a\""));
    }
}
