use crate::helpers::*;
use crate::models::SpecialFile;
use crate::models::home::UserHome;
use std::path::{Component, Path as FsPath, PathBuf};

const MAX_NAME_BYTES: usize = 255;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CreateKind {
    Budget,
    Csv,
    Document,
    Folder,
    Presentation,
    Spreadsheet,
    Text,
}

impl CreateKind {
    /// The value of `kind` in requests.
    fn as_str(self) -> &'static str {
        match self {
            CreateKind::Budget => "budget",
            CreateKind::Csv => "csv",
            CreateKind::Document => "document",
            CreateKind::Folder => "folder",
            CreateKind::Presentation => "presentation",
            CreateKind::Spreadsheet => "spreadsheet",
            CreateKind::Text => "text",
        }
    }

    /// The extension that names must have, if any.
    fn extension(self) -> Option<&'static str> {
        match self {
            CreateKind::Csv => Some("csv"),
            CreateKind::Document => Some("docx"),
            CreateKind::Presentation => Some("pptx"),
            CreateKind::Spreadsheet => Some("xlsx"),
            CreateKind::Text => Some("txt"),
            _ => self.special().map(SpecialFile::extension),
        }
    }

    fn is_folder(self) -> bool {
        matches!(self, CreateKind::Folder)
    }

    fn special(self) -> Option<SpecialFile> {
        match self {
            CreateKind::Budget => Some(SpecialFile::Budget),
            _ => None,
        }
    }

    /// "New file.txt", "New file 2.txt" and so on.
    fn suggested_name(self, n: usize) -> String {
        let mut name = match self {
            CreateKind::Budget => "New budget",
            CreateKind::Csv | CreateKind::Text => "New file",
            CreateKind::Document => "New document",
            CreateKind::Folder => "New folder",
            CreateKind::Presentation => "New presentation",
            CreateKind::Spreadsheet => "New spreadsheet",
        }
        .to_owned();
        if n > 1 {
            name.push_str(&format!(" {n}"));
        }
        if let Some(ext) = self.extension() {
            name.push_str(&format!(".{ext}"));
        }
        name
    }
}

#[derive(Deserialize)]
pub(super) struct CreateForm {
    csrf: String,
    kind: CreateKind,
    name: String,
}

#[derive(Deserialize)]
pub(super) struct FormQuery {
    kind: CreateKind,
}

/// A row for naming a new file or folder, shown at the top of the file list.
#[derive(Template)]
#[template(path = "browse/create_form.html")]
struct FormPartial {
    kind: CreateKind,
    name: String,
    rel_dir: String,
    upload_csrf: String,
    username: String,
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

pub async fn form(
    State(app): State<AppState>,
    Path((username, rel_dir)): Path<(String, String)>,
    Query(query): Query<FormQuery>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    let username = get_username_from_session(&session, &username, &url).await?;
    let directory = FsPath::new(&rel_dir);
    if !rel_dir.is_empty() {
        valid_path(directory)?;
    }
    let home = app.homes.open(&username, "web")?;
    let name = unused_name(&home, directory, query.kind).await?;
    let upload_csrf = get_or_create_csrf_token(
        &session,
        "upload_csrf",
        "Unable to initialize upload session",
    )
    .await?;

    let partial = FormPartial {
        kind: query.kind,
        name,
        rel_dir,
        upload_csrf,
        username,
    };
    Ok(Html(partial.render()?).into_response())
}

pub async fn form_from_root(
    state: State<AppState>,
    Path(username): Path<String>,
    query: Query<FormQuery>,
    session: Session,
    url: OriginalUri,
) -> HttpResult {
    form(state, Path((username, String::new())), query, session, url).await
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
    verify_csrf(
        &session,
        "upload_csrf",
        &form.csrf,
        "Invalid creation session",
    )
    .await?;

    let directory_path = PathBuf::from(&directory);
    if !directory.is_empty() {
        valid_path(&directory_path)?;
    }
    validate_name(&form.name)?;
    let filename = filename_for(form.kind, &form.name)?;
    validate_name(&filename)?;
    let path = directory_path.join(&filename);
    valid_path(&path)?;

    let home = app.homes.open(&username, "web")?;
    if home.check_upload_conflict(&path).await? {
        return Err(err(
            StatusCode::CONFLICT,
            &format!("{filename} already exists"),
        ));
    }
    match form.kind {
        CreateKind::Folder => home.make_dir(&path, 0o700).await?,
        _ => {
            let content = match form.kind {
                CreateKind::Document => &include_bytes!("../office_templates/blank.docx")[..],
                CreateKind::Spreadsheet => include_bytes!("../office_templates/blank.xlsx"),
                CreateKind::Presentation => include_bytes!("../office_templates/blank.pptx"),
                kind => kind.special().map_or("", SpecialFile::example).as_bytes(),
            };
            home.create_file(&path, content.to_vec()).await?;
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

fn filename_for(kind: CreateKind, name: &str) -> Result<String, ErrorTemplate> {
    let Some(expected) = kind.extension() else {
        return Ok(name.to_owned());
    };
    if let Some(special) = kind.special() {
        return Ok(match SpecialFile::from_name(name) == Some(special) {
            true => name.to_owned(),
            false => format!("{name}.{expected}"),
        });
    }
    match FsPath::new(name)
        .extension()
        .and_then(|value| value.to_str())
    {
        None => Ok(format!("{name}.{expected}")),
        Some(existing) if existing.eq_ignore_ascii_case(expected) => Ok(name.to_owned()),
        Some(_) => Err(err(
            StatusCode::BAD_REQUEST,
            &format!("This type requires the .{expected} extension"),
        )),
    }
}

/// The first suggested name that is not in use. Fails where the ACL does not allow creating it.
async fn unused_name(
    home: &UserHome,
    directory: &FsPath,
    kind: CreateKind,
) -> Result<String, ErrorTemplate> {
    let mut n = 1;
    loop {
        let name = kind.suggested_name(n);
        if !home.check_upload_conflict(&directory.join(&name)).await? {
            return Ok(name);
        }
        n += 1;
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
    use super::*;
    use crate::models::home::Homes;
    use std::fs;

    struct Fixture {
        app: AppState,
        root: PathBuf,
        session: Session,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        async fn new(acl: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("giraffepath-create-{:016x}", rand::random::<u64>()));
            let acl_dir = root.join("alice/.config/giraffepath/acl");
            fs::create_dir_all(&acl_dir).unwrap();
            fs::write(acl_dir.join("base.acl"), acl).unwrap();
            fs::create_dir(root.join("alice/docs")).unwrap();

            let mut app = AppState::for_tests();
            app.homes = Homes::new(&root, &root.join("data"), false);
            let session = Session::new(
                None,
                std::sync::Arc::new(tower_sessions::MemoryStore::default()),
                None,
            );
            session.insert("username", "alice").await.unwrap();
            session.insert("upload_csrf", "token").await.unwrap();
            Self { app, root, session }
        }

        async fn create(&self, kind: CreateKind, name: &str) -> StatusCode {
            let form = CreateForm {
                csrf: "token".into(),
                kind,
                name: name.into(),
            };
            create(
                State(self.app.clone()),
                Path(("alice".into(), "docs".into())),
                self.session.clone(),
                OriginalUri("/alice/create/docs".parse().unwrap()),
                QsForm(form),
            )
            .await
            .into_response()
            .status()
        }

        async fn form(&self, directory: &str, kind: CreateKind) -> (StatusCode, String) {
            let response = form(
                State(self.app.clone()),
                Path(("alice".into(), directory.into())),
                Query(FormQuery { kind }),
                self.session.clone(),
                OriginalUri("/alice/create/docs".parse().unwrap()),
            )
            .await
            .into_response();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.join("alice/docs").join(name)
        }
    }

    #[tokio::test]
    async fn creating_does_not_accept_a_name_in_use() {
        let fixture = Fixture::new("rw /**\n").await;
        fs::write(fixture.path("notes.txt"), "keep").unwrap();
        fs::write(fixture.path("letter.docx"), "keep").unwrap();
        fs::create_dir(fixture.path("folder")).unwrap();
        for (kind, name) in [
            (CreateKind::Text, "notes.txt"),
            (CreateKind::Document, "letter"),
            (CreateKind::Folder, "folder"),
        ] {
            assert_eq!(
                fixture.create(kind, name).await,
                StatusCode::CONFLICT,
                "{name}"
            );
        }
        assert_eq!(fs::read(fixture.path("notes.txt")).unwrap(), b"keep");

        let status = fixture.create(CreateKind::Text, "new.txt").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(fixture.path("new.txt").is_file());
    }

    #[test]
    fn budget_files_get_both_extensions() {
        for name in ["home", "home.budget.ini"] {
            assert_eq!(
                filename_for(CreateKind::Budget, name).unwrap(),
                "home.budget.ini"
            );
        }
    }

    #[test]
    fn creation_names_are_single_safe_components() {
        for name in ["", ".", "..", "../secret", "folder/file", "folder\\file"] {
            assert!(validate_name(name).is_err(), "accepted {name:?}");
        }
        for name in ["notes", "notes.md", "my file (draft).txt"] {
            assert!(validate_name(name).is_ok(), "rejected {name:?}");
        }
    }

    #[tokio::test]
    async fn form_is_refused_where_creating_is_not_allowed() {
        let fixture = Fixture::new("r /**\n").await;
        let (status, _) = fixture.form("docs", CreateKind::Text).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let fixture = Fixture::new("rw /**\n").await;
        let (status, _) = fixture.form("../bob", CreateKind::Text).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn form_suggests_a_name_that_is_not_in_use() {
        let fixture = Fixture::new("rw /**\n").await;
        for expected in [
            "New document.docx",
            "New document 2.docx",
            "New document 3.docx",
        ] {
            let (status, html) = fixture.form("docs", CreateKind::Document).await;
            assert_eq!(status, StatusCode::OK);
            assert!(html.contains(&format!("\"{expected}\"")), "{expected}");
            fs::write(fixture.path(expected), "").unwrap();
        }
    }

    #[test]
    fn names_get_the_extension_of_the_selected_type() {
        for (kind, name, expected) in [
            (CreateKind::Csv, "data", "data.csv"),
            (CreateKind::Document, "letter", "letter.docx"),
            (CreateKind::Folder, "v1.2", "v1.2"),
            (CreateKind::Spreadsheet, "budget.XLSX", "budget.XLSX"),
            (CreateKind::Text, "notes", "notes.txt"),
        ] {
            assert_eq!(filename_for(kind, name).unwrap(), expected);
        }
        assert!(filename_for(CreateKind::Presentation, "slides.ppt").is_err());
        assert!(filename_for(CreateKind::Text, "notes.md").is_err());
    }
}
