use super::*;

pub(in crate::models) fn modify_bookmarks(
    sftp: &Sftp,
    home: &Path,
    rel_path: &Path,
    add: bool,
) -> Result<()> {
    if rel_path.is_absolute()
        || rel_path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(Error::Ssh("Invalid bookmark path".into()));
    }

    let existing = read_bookmarks_content(sftp, home)?;
    let updated = modify_bookmarks_content(&existing, home, &rel_path.to_string_lossy(), add)
        .ok_or_else(|| Error::Ssh("Invalid GTK bookmarks file encoding".into()))?;
    if updated != existing {
        super::write_file(sftp, home, Path::new(".config/gtk-3.0/bookmarks"), &updated)?;
    }
    Ok(())
}

pub(in crate::models) fn read_bookmarks(sftp: &Sftp, home: &Path) -> Result<Vec<String>> {
    parse_bookmarks(&read_bookmarks_content(sftp, home)?, home)
}

pub(in crate::models) fn rewrite_bookmarks_for_move(
    sftp: &Sftp,
    home: &Path,
    from: &Path,
    to: &Path,
) -> Result<()> {
    let existing = read_bookmarks_content(sftp, home)?;
    let updated = rewrite_bookmarks_content(
        &existing,
        home,
        &from.to_string_lossy(),
        &to.to_string_lossy(),
    )
    .ok_or_else(|| Error::Ssh("Invalid GTK bookmarks file encoding".into()))?;
    if updated != existing {
        super::write_file(sftp, home, Path::new(".config/gtk-3.0/bookmarks"), &updated)?;
    }
    Ok(())
}

fn parse_bookmarks(content: &[u8], home: &Path) -> Result<Vec<String>> {
    let Some(text) = std::str::from_utf8(content).ok() else {
        return Err(Error::Io(("bookmarks".into(), "Not valid UTF-8".into())));
    };

    Ok(text
        .lines()
        .filter_map(|line| {
            let uri = line.split_whitespace().next()?;
            let path = uri.strip_prefix("file://")?;
            let decoded = urlencoding::decode(path).ok()?;
            let full = PathBuf::from(decoded.as_ref());
            if !full.is_absolute() {
                return None;
            }
            let rel_path = full.strip_prefix(home).ok()?;
            if rel_path.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            }) {
                return None;
            }
            let rel = rel_path.to_string_lossy().to_string();
            Some(rel)
        })
        .collect())
}

fn modify_bookmarks_content(
    content: &[u8],
    home: &Path,
    rel_path: &str,
    add: bool,
) -> Option<Vec<u8>> {
    let content = std::str::from_utf8(content).ok()?;
    let wanted = bookmark_uri(home, rel_path);
    let mut found = false;
    let mut lines = Vec::new();
    for line in content.lines() {
        if line.split_whitespace().next() == Some(wanted.as_str()) {
            found = true;
            if add {
                lines.push(line.to_string());
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if add && !found {
        lines.push(format!(
            "{} {}",
            wanted,
            Path::new(rel_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(rel_path)
        ));
    }
    if (add && found) || (!add && !found) {
        return Some(content.as_bytes().to_vec());
    }
    let mut updated = lines.join("\n");
    if !updated.is_empty() || content.ends_with('\n') {
        updated.push('\n');
    }
    Some(updated.into_bytes())
}

fn rewrite_bookmarks_content(content: &[u8], home: &Path, from: &str, to: &str) -> Option<Vec<u8>> {
    let content = std::str::from_utf8(content).ok()?;
    let old_uri = bookmark_uri(home, from);
    let new_uri = bookmark_uri(home, to);
    let mut changed = false;
    let result = content
        .lines()
        .map(|line| {
            let uri = line.split_whitespace().next().unwrap_or("");
            let label = &line[uri.len()..];
            let old_path = old_uri.trim_end_matches('/');
            if uri == old_path
                || uri
                    .strip_prefix(old_path)
                    .is_some_and(|s| s.starts_with('/'))
            {
                changed = true;
                format!(
                    "{}{}{}",
                    new_uri.trim_end_matches('/'),
                    &uri[old_path.len()..],
                    label
                )
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !changed {
        return Some(content.as_bytes().to_vec());
    }
    Some(if content.ends_with('\n') {
        format!("{result}\n").into_bytes()
    } else {
        result.into_bytes()
    })
}

fn bookmark_uri(home: &Path, rel_path: &str) -> String {
    let encoded_path = home
        .join(rel_path)
        .to_string_lossy()
        .split('/')
        .map(|segment| urlencoding::encode(segment).to_string())
        .collect::<Vec<_>>()
        .join("/");
    format!("file:///{}", encoded_path.trim_start_matches('/'))
}

fn read_bookmarks_content(sftp: &Sftp, home: &Path) -> Result<Vec<u8>> {
    let path = home.join(".config/gtk-3.0/bookmarks");
    match sftp.stat(&path) {
        Ok(_) => {}
        Err(err)
            if matches!(
                err.code(),
                ssh2::ErrorCode::SFTP(2) | ssh2::ErrorCode::SFTP(10)
            ) =>
        {
            return Ok(vec![]);
        }
        Err(err) => {
            return Err(Error::Io((
                path.to_string_lossy().into_owned(),
                format!("stat bookmarks file: {err}"),
            )));
        }
    }
    let mut content = Vec::new();
    sftp.open(&path)
        .map_err(|err| {
            Error::Io((
                path.to_string_lossy().into_owned(),
                format!("open bookmarks file: {err}"),
            ))
        })?
        .read_to_end(&mut content)?;
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parses_nautilus_file_uri_bookmarks_and_ignores_other_schemes() {
        let home = Path::new("/home/alex");
        let bookmarks = parse_bookmarks(
            b"file:///home/alex/projects/site Website\nfile:///home/alex/Photos Photos\nsftp://host/path ignored\n",
            home,
        )
        .unwrap();
        assert_eq!(bookmarks.len(), 2);
        assert_eq!(bookmarks[0], "projects/site");
        assert_eq!(bookmarks[1], "Photos");
    }

    #[test]
    fn modifies_bookmark_without_dropping_unrelated_lines() {
        let home = Path::new("/srv/alice");
        let existing = b"file:///tmp Temporary\n";
        let added = modify_bookmarks_content(existing, home, "docs", true).unwrap();
        let added = String::from_utf8(added).unwrap();
        assert!(added.contains("file:///tmp Temporary"));
        assert!(added.contains("file:///srv/alice/docs"));
        let removed = modify_bookmarks_content(added.as_bytes(), home, "docs", false).unwrap();
        assert_eq!(removed, existing);
    }

    #[test]
    fn move_rewrites_matching_path_and_descendants_only() {
        let home = Path::new("/srv/alice");
        let content = format!(
            "{} Docs\n{} File\n{} Not a child\n",
            bookmark_uri(home, "docs"),
            bookmark_uri(home, "docs/file"),
            bookmark_uri(home, "docs-old/old"),
        );
        let updated = String::from_utf8(
            rewrite_bookmarks_content(content.as_bytes(), home, "docs", "archive/docs").unwrap(),
        )
        .unwrap();
        assert!(updated.contains(&format!("{} Docs", bookmark_uri(home, "archive/docs"))));
        assert!(updated.contains(&format!("{} File", bookmark_uri(home, "archive/docs/file"))));
        assert!(updated.contains(&format!(
            "{} Not a child",
            bookmark_uri(home, "docs-old/old")
        )));
    }

    #[test]
    fn invalid_utf8_bookmarks_are_rejected() {
        assert!(parse_bookmarks(&[0xff], Path::new("/home/alice")).is_err());
        assert!(
            modify_bookmarks_content(&[0xff], Path::new("/home/alice"), "docs", true).is_none()
        );
    }

    #[test]
    fn ignores_bookmarks_that_escape_remote_home() {
        let home = Path::new("/home/alice");
        let outside = bookmark_uri(home, "../etc/passwd");
        let bookmarks = parse_bookmarks(outside.as_bytes(), home).unwrap();
        assert!(bookmarks.is_empty());
    }
}
