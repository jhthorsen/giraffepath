use crate::helpers::*;
use serde::Deserialize;
use std::path::{Component, Path as FsPath, PathBuf};

const MAX_NAME_BYTES: usize = 255;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CreateKind {
    Csv,
    Document,
    Folder,
    Presentation,
    Spreadsheet,
    Text,
}

#[derive(Deserialize)]
pub(super) struct CreateForm {
    csrf: String,
    kind: CreateKind,
    name: String,
    #[serde(default)]
    ext: String,
}

pub async fn create(
    State(app): State<AppState>,
    Path((username, directory)): Path<(String, String)>,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<CreateForm>,
) -> HttpResult {
    create_request(app, username, directory, session, url, form).await
}

pub async fn create_from_root(
    State(app): State<AppState>,
    Path(username): Path<String>,
    session: Session,
    url: OriginalUri,
    QsForm(form): QsForm<CreateForm>,
) -> HttpResult {
    create_request(app, username, String::new(), session, url, form).await
}

async fn create_request(
    app: AppState,
    username: String,
    directory: String,
    session: Session,
    url: OriginalUri,
    form: CreateForm,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let csrf = session.get::<String>("upload_csrf").await.ok().flatten();
    if csrf.as_deref() != Some(form.csrf.as_str()) || form.csrf.is_empty() {
        return Err(err(StatusCode::FORBIDDEN, "Invalid creation session"));
    }

    let directory_path = PathBuf::from(&directory);
    if !directory.is_empty() {
        valid_path(&directory_path)?;
    }
    validate_name(&form.name)?;
    let filename = filename_for(form.kind, &form.name, &form.ext)?;
    validate_name(&filename)?;
    let path = directory_path.join(&filename);
    valid_path(&path)?;

    let ssh = app.ssh_connection_pool.open(&username, "web").await?;
    match form.kind {
        CreateKind::Folder => ssh.make_dir(&path, 0o700).await?,
        CreateKind::Text
        | CreateKind::Csv
        | CreateKind::Document
        | CreateKind::Spreadsheet
        | CreateKind::Presentation => {
            let content = match form.kind {
                CreateKind::Csv | CreateKind::Text => &[][..],
                CreateKind::Document => include_bytes!("../office_templates/blank.docx"),
                CreateKind::Spreadsheet => include_bytes!("../office_templates/blank.xlsx"),
                CreateKind::Presentation => include_bytes!("../office_templates/blank.pptx"),
                CreateKind::Folder => unreachable!(),
            };
            ssh.create_file(&path, content.to_vec()).await?;
        }
    }

    let encoded_target = encode_path(&directory_path);
    Ok(Redirect::to(&format!(
        "/{}/browse{}{}",
        urlencoding::encode(&username),
        if encoded_target.is_empty() { "" } else { "/" },
        encoded_target
    ))
    .into_response())
}

fn encode_path(path: &FsPath) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => {
                Some(urlencoding::encode(&part.to_string_lossy()).into_owned())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn filename_for(kind: CreateKind, name: &str, ext: &str) -> Result<String, ErrorTemplate> {
    if !ext.is_empty()
        && !ext
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid file extension"));
    }

    let expected_extension = match kind {
        CreateKind::Csv => Some("csv"),
        CreateKind::Document => Some("docx"),
        CreateKind::Spreadsheet => Some("xlsx"),
        CreateKind::Presentation => Some("pptx"),
        CreateKind::Folder | CreateKind::Text => None,
    };
    if let Some(expected) = expected_extension
        && !ext.eq_ignore_ascii_case(expected)
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            &format!("This type requires the .{expected} extension"),
        ));
    }
    if matches!(kind, CreateKind::Folder) && !ext.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Folders cannot have a file extension",
        ));
    }
    if ext.is_empty() {
        return Ok(name.to_owned());
    }
    match FsPath::new(name)
        .extension()
        .and_then(|value| value.to_str())
    {
        None => Ok(format!("{name}.{ext}")),
        Some(existing) if existing.eq_ignore_ascii_case(ext) => Ok(name.to_owned()),
        Some(_) => Err(err(
            StatusCode::BAD_REQUEST,
            "Filename extension does not match",
        )),
    }
}

fn validate_name(name: &str) -> Result<(), ErrorTemplate> {
    let path = FsPath::new(name);
    if name.is_empty()
        || name.len() > MAX_NAME_BYTES
        || !matches!(path.components().next(), Some(Component::Normal(_)))
        || path.components().count() != 1
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid filename"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CreateKind, filename_for, validate_name};

    #[test]
    fn creation_names_are_single_safe_components() {
        for name in ["", ".", "..", "../secret", "folder/file", "folder\\file"] {
            assert!(validate_name(name).is_err(), "accepted {name:?}");
        }
        for name in ["notes", "notes.md", "my file (draft).txt"] {
            assert!(validate_name(name).is_ok(), "rejected {name:?}");
        }
    }

    #[test]
    fn office_and_csv_extensions_match_the_selected_type() {
        assert_eq!(
            filename_for(CreateKind::Document, "letter", "docx").unwrap(),
            "letter.docx"
        );
        assert_eq!(
            filename_for(CreateKind::Spreadsheet, "budget.xlsx", "xlsx").unwrap(),
            "budget.xlsx"
        );
        assert!(filename_for(CreateKind::Presentation, "slides.ppt", "pptx").is_err());
        assert_eq!(
            filename_for(CreateKind::Csv, "data", "csv").unwrap(),
            "data.csv"
        );
        assert_eq!(
            filename_for(CreateKind::Text, "notes", "md").unwrap(),
            "notes.md"
        );
        assert!(filename_for(CreateKind::Text, "notes", "md/txt").is_err());
    }
}
