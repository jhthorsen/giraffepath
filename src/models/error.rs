#[derive(Debug)]
pub enum Error {
    Auth(String),
    Io((String, String)),
    Ssh(String),
    Acl((String, String)),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Acl((file, err)) => write!(f, "{err} | {file}"),
            Error::Auth(err) => write!(f, "{err}"),
            Error::Io((file, err)) => write!(f, "{err} | {file}"),
            Error::Ssh(err) => write!(f, "{err}"),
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
        Error::Io(("null".to_string(), err.to_string()))
    }
}

impl From<tokio::sync::mpsc::error::SendError<super::ssh::SshCommand>> for Error {
    fn from(value: tokio::sync::mpsc::error::SendError<super::ssh::SshCommand>) -> Self {
        Error::Ssh(format!("Unable to send command to SSH | {:?}", value.0))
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

#[macro_export]
macro_rules! ioerr {
    ($file:expr, $err:expr) => {
        Error::Io(($file.to_str().unwrap_or("null").into(), $err.to_string()))
    };
}
