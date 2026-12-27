//! Error type of the audio core.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// Opening or reading the source failed.
    Io(std::io::Error),
    /// The container or codec is not supported, or the data is invalid.
    Media(String),
    /// The audio output could not be opened or failed.
    Output(String),
    /// The requested operation is not available (yet) for this input.
    Unsupported(&'static str),
    /// The stream URL expired (HTTP 401/403/410): resolve it again.
    StreamExpired,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Media(m) => write!(f, "media error: {m}"),
            Error::Output(m) => write!(f, "audio output error: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
            Error::StreamExpired => write!(f, "stream URL expired"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<symphonia::core::errors::Error> for Error {
    fn from(e: symphonia::core::errors::Error) -> Self {
        match e {
            symphonia::core::errors::Error::IoError(io) => Error::Io(io),
            other => Error::Media(other.to_string()),
        }
    }
}
