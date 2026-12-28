#[derive(Debug)]
pub enum Error {
    Acl((String, String)),
    Fs(String),
    NotFound(String),
    /// The file is not in the state the client requires, such as another version of it.
    Precondition(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Acl((file, err)) => write!(f, "{err} | {file}"),
            Error::Fs(err) => write!(f, "{err}"),
            Error::NotFound(err) => write!(f, "{err}"),
            Error::Precondition(err) => write!(f, "{err}"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Fs(err.to_string())
    }
}

/// A filesystem error message mentioning `$file`.
#[macro_export]
macro_rules! ioerr {
    ($file:expr, $err:expr) => {
        Error::Fs(format!(
            "{} | {}",
            $err,
            std::path::Path::new(&$file).display()
        ))
    };
}
