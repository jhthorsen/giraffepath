//! Extraction of searchable text and metadata from files.
//!
//! Plain text is decoded here. Other formats are parsed by omniparse in a child process
//! with time and memory limits, because damaged or hostile files can make a parser crash,
//! hang or use too much memory. On Linux, that process is also in a sandbox without access
//! to files, TCP or other processes, in case a hostile file can take it over.

use crate::models::{FileEntry, text};
use omniparse::{Content, ExtractionResult, MetadataValue};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// The command line argument that makes this program extract one file.
pub const EXTRACT_COMMAND: &str = "extract";

const MAX_INPUT_SIZE: u64 = 64 * 1024 * 1024;
const MAX_MEMORY: u64 = 1024 * 1024 * 1024;
const MAX_METADATA_SIZE: usize = 64 * 1024;
/// JSON escaping can make the text several times larger.
const MAX_OUTPUT_SIZE: u64 = 8 * 1024 * 1024;
const MAX_TEXT_SIZE: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

/// Metadata fields naming the creator of a file, by preference.
const AUTHOR_FIELDS: [&str; 5] = ["author", "creator", "artist", "from", "og_author"];
const TITLE_FIELDS: [&str; 3] = ["title", "subject", "og_title"];

/// The types omniparse can extract something from.
pub(super) static SUPPORTED_MIME_TYPES: LazyLock<HashSet<String>> =
    LazyLock::new(|| omniparse::supported_mime_types().into_iter().collect());

#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
pub(super) struct Document {
    pub title: String,
    pub author: String,
    pub metadata: serde_json::Value,
    pub text: String,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub(super) enum Extracted {
    Document(Document),
    /// The file has no text to extract, or is too large.
    NameOnly,
    Failed(String),
}

/// Runs the extraction process, which is given the file on stdin and its MIME type as the
/// last argument, and prints an `Extracted` as JSON.
#[derive(Clone)]
pub struct Extractor {
    program: PathBuf,
    args: Vec<OsString>,
    timeout: Duration,
}

impl Extractor {
    #[cfg(test)]
    pub fn for_tests(script: &str, timeout: Duration) -> Self {
        Self {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into(), "sh".into()],
            timeout,
        }
    }

    /// Extracts files with this same program.
    pub fn this_program() -> std::io::Result<Self> {
        // This link keeps working when the program file is replaced by an upgrade.
        let link = Path::new("/proc/self/exe");
        let program = match link.exists() {
            true => link.to_path_buf(),
            false => std::env::current_exe()?,
        };
        Ok(Self {
            program,
            args: vec![EXTRACT_COMMAND.into()],
            timeout: TIMEOUT,
        })
    }

    pub(super) async fn extract(&self, path: &Path, entry: &FileEntry) -> Extracted {
        let mime = entry.guess_mime();
        let max_size = match entry.is_text() {
            true => text::MAX_BYTES as u64,
            false if SUPPORTED_MIME_TYPES.contains(mime.essence_str()) => MAX_INPUT_SIZE,
            false => return Extracted::NameOnly,
        };
        let file = match open_regular_file(path) {
            Ok(file) => file,
            Err(error) => return Extracted::Failed(error.to_string()),
        };
        match file.metadata() {
            Ok(metadata) if metadata.len() == 0 || metadata.len() > max_size => Extracted::NameOnly,
            Ok(_) if entry.is_text() => extract_text(file),
            Ok(_) => self.run(file, mime.essence_str()).await,
            Err(error) => Extracted::Failed(error.to_string()),
        }
    }

    async fn run(&self, file: File, mime: &str) -> Extracted {
        let run = async {
            // The environment holds secrets that a parser has no use for.
            let mut child = Command::new(&self.program)
                .args(&self.args)
                .arg(mime)
                .env_clear()
                .current_dir("/")
                .stdin(file)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|error| format!("Unable to start extraction: {error}"))?;
            let mut output = Vec::new();
            if let Some(stdout) = child.stdout.take() {
                stdout
                    .take(MAX_OUTPUT_SIZE + 1)
                    .read_to_end(&mut output)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            if output.len() as u64 > MAX_OUTPUT_SIZE {
                return Err("Extraction gave too much output".to_string());
            }
            let status = child.wait().await.map_err(|error| error.to_string())?;
            if !status.success() {
                return Err(format!("Extraction failed: {status}"));
            }
            serde_json::from_slice(&output)
                .map_err(|error| format!("Invalid extraction output: {error}"))
        };
        // Dropping the future on timeout kills the process.
        match tokio::time::timeout(self.timeout, run).await {
            Ok(Ok(extracted)) => extracted,
            Ok(Err(error)) => Extracted::Failed(error),
            Err(_) => Extracted::Failed("Extraction timed out".into()),
        }
    }
}

/// The extraction process: reads a file of type `mime` from stdin and prints the result.
pub fn run_extract_command(mime: &str) -> std::io::Result<()> {
    limit_resources();
    let extracted = match enter_sandbox() {
        Ok(()) => extract_stdin(mime)?,
        Err(error) => Extracted::Failed(format!("Unable to sandbox the extraction: {error}")),
    };
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &extracted)?;
    stdout.flush()
}

/// Takes away access to files, TCP and other processes from this thread, and the threads it
/// starts later. Files that are already open, such as stdin, keep working.
#[cfg(target_os = "linux")]
fn enter_sandbox() -> Result<(), landlock::RulesetError> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, Ruleset, RulesetAttr, Scope,
    };
    // No rules are added, so everything handled here is denied. File access must be denied,
    // while older kernels cannot deny the rest: TCP needs Linux 6.7, and signals 6.12.
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V1))?
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(ABI::V6))?
        .handle_access(AccessNet::from_all(ABI::V6))?
        .scope(Scope::from_all(ABI::V6))?
        .create()?
        .restrict_self()?;
    Ok(())
}

/// Other systems have no Landlock.
#[cfg(not(target_os = "linux"))]
fn enter_sandbox() -> std::io::Result<()> {
    Ok(())
}

fn extract_stdin(mime: &str) -> std::io::Result<Extracted> {
    let mut content = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_INPUT_SIZE + 1)
        .read_to_end(&mut content)?;
    Ok(match content.len() as u64 > MAX_INPUT_SIZE {
        true => Extracted::NameOnly,
        false => parse(&content, mime),
    })
}

fn extract_text(file: File) -> Extracted {
    let mut content = Vec::new();
    // One byte more than the limit makes decoding reject a file that grew meanwhile.
    if let Err(error) = file
        .take(text::MAX_BYTES as u64 + 1)
        .read_to_end(&mut content)
    {
        return Extracted::Failed(error.to_string());
    }
    match text::decode(&content, None) {
        Ok(document) => Extracted::Document(Document {
            text: truncate(document.source),
            ..Document::default()
        }),
        Err(_) => Extracted::NameOnly,
    }
}

fn first_text(result: &ExtractionResult, fields: &[&str]) -> String {
    fields
        .iter()
        .find_map(|field| match result.metadata.get(field) {
            Some(MetadataValue::Text(value)) if !value.trim().is_empty() => Some(value.clone()),
            _ => None,
        })
        .map(truncate)
        .unwrap_or_default()
}

/// Lowers the priority and limits the memory and CPU time of this process, which may not
/// write to files or leave a core dump, since that would hold the content of the file.
fn limit_resources() {
    let limit = |max: u64| libc::rlimit {
        rlim_cur: max as libc::rlim_t,
        rlim_max: max as libc::rlim_t,
    };
    // SAFETY: the calls only read the limits passed to them. They are extra precautions
    // (macOS does not support RLIMIT_AS), so failures are ignored.
    unsafe {
        libc::setrlimit(libc::RLIMIT_AS, &limit(MAX_MEMORY));
        // Ends the process even if the server is no longer there to do it.
        libc::setrlimit(libc::RLIMIT_CPU, &limit(TIMEOUT.as_secs()));
        // Pipes, such as stdout, are not limited by this.
        libc::setrlimit(libc::RLIMIT_FSIZE, &limit(0));
        libc::setrlimit(libc::RLIMIT_CORE, &limit(0));
        libc::nice(10);
    }
}

fn metadata_json(result: &ExtractionResult) -> serde_json::Value {
    let fields = result
        .metadata
        .keys()
        .filter_map(|key| Some((key.clone(), value_json(result.metadata.get(key)?))))
        .collect();
    let json = serde_json::Value::Object(fields);
    match json.to_string().len() > MAX_METADATA_SIZE {
        true => serde_json::Value::Null,
        false => json,
    }
}

/// Opens a file without following a symlink or waiting for a FIFO.
fn open_regular_file(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(std::io::Error::other("Not a regular file")),
    }
}

fn parse(content: &[u8], mime: &str) -> Extracted {
    let result = match omniparse::extract_from_bytes(content, Some(mime)) {
        Ok(result) => result,
        Err(omniparse::Error::PartialExtraction { partial_result, .. }) => *partial_result,
        Err(omniparse::Error::UnsupportedFormat(_)) => return Extracted::NameOnly,
        Err(error) => return Extracted::Failed(error.to_string()),
    };
    Extracted::Document(Document {
        title: first_text(&result, &TITLE_FIELDS),
        author: first_text(&result, &AUTHOR_FIELDS),
        metadata: metadata_json(&result),
        text: match result.content {
            Content::Text(text) => truncate(text),
            Content::Binary(_) | Content::None => String::new(),
        },
    })
}

fn truncate(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(MAX_TEXT_SIZE));
    match text.contains('\0') {
        true => text.replace('\0', " "),
        false => text,
    }
}

fn value_json(value: &MetadataValue) -> serde_json::Value {
    match value {
        MetadataValue::Text(text) => text.as_str().into(),
        MetadataValue::Number(number) => (*number).into(),
        MetadataValue::Float(number) => (*number).into(),
        MetadataValue::Boolean(value) => (*value).into(),
        MetadataValue::DateTime(time) => time.to_string().into(),
        MetadataValue::List(values) => values.iter().map(value_json).collect(),
        _ => serde_json::Value::Null,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::ErrorKind::PermissionDenied;
    use std::net::{TcpListener, TcpStream};

    // Needs Linux 6.12 or newer. The sandbox only applies to the thread that enters it.
    #[test]
    fn sandbox_denies_files_tcp_and_signals() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let parent = std::os::unix::process::parent_id();
        let environ = format!("/proc/{parent}/environ");
        let new_file = std::env::temp_dir().join(format!("sandbox-{}", std::process::id()));
        // SAFETY: signal 0 only checks if a signal could be sent.
        let signal = move || unsafe { libc::kill(parent as libc::pid_t, 0) };

        File::open(&environ).unwrap();
        TcpStream::connect(address).unwrap();
        assert_eq!(signal(), 0);
        let mut open_file = File::open("Cargo.toml").unwrap();

        std::thread::spawn(move || {
            enter_sandbox().unwrap();
            for path in ["Cargo.toml", "/etc/passwd", "/proc/self/environ", &environ] {
                assert_eq!(File::open(path).unwrap_err().kind(), PermissionDenied);
            }
            assert_eq!(std::fs::read_dir("/").unwrap_err().kind(), PermissionDenied);
            assert_eq!(
                File::create(&new_file).unwrap_err().kind(),
                PermissionDenied
            );
            let error = std::process::Command::new("/bin/true")
                .status()
                .unwrap_err();
            assert_eq!(error.kind(), PermissionDenied);
            let error = TcpStream::connect(address).unwrap_err();
            assert_eq!(error.kind(), PermissionDenied);
            assert_eq!(signal(), -1);

            let mut content = String::new();
            open_file.read_to_string(&mut content).unwrap();
            assert!(content.contains("giraffepath"));
        })
        .join()
        .unwrap();
    }
}
