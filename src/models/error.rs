#[derive(Debug)]
pub enum Error {
    Io(String),
    Ssh(String),
    Sftp(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(err) => write!(f, "{err}"),
            Error::Ssh(err) => write!(f, "{err}"),
            Error::Sftp(err) => write!(f, "{err}"),
        }
    }
}

impl From<ssh2::Error> for Error {
    fn from(err: ssh2::Error) -> Self {
        Error::Ssh(err.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err.to_string())
    }
}
#[macro_export]
macro_rules! assert_err {
    ($result:expr, $expected:expr) => {
        match $result {
            Ok(_) => panic!("Expected error, got Ok"),
            Err(err) => {
                if err.to_string() != $expected.to_string() {
                    panic!("Expected error matching '{}', got '{}'", $expected, err);
                }
            }
        }
    };
}
