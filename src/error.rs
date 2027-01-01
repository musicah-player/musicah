//! Error type of the crate.

use std::fmt;

use crate::logging;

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
    /// The network, or the server, cannot be reached.
    Offline(String),
    /// yt-dlp cannot be started.
    NoYtDlp(String),
    /// Only ffmpeg can read this file, and there is none.
    NoFfmpeg,
    /// yt-dlp failed, and it may be its own fault.
    YtDlp(String),
    /// The source refuses to answer for a while: too many requests, or it takes
    /// us for a bot. Insisting makes it worse.
    Limited(String),
    /// YouTube wants to know the age of who listens.
    AgeRestricted,
    /// Protected by DRM.
    Protected,
    /// Removed, private, or for members only.
    Unavailable(String),
}

impl Error {
    /// A refusal for too many requests. The log always says it with the same
    /// words, to find out how often it happens.
    pub(crate) fn limited(message: impl Into<String>) -> Self {
        let message = message.into();
        logging::warn("limits", &format!("a request was refused: {message}"));
        Error::Limited(message)
    }

    /// A direct request to `what` that failed.
    pub(crate) fn from_request(what: &str, error: ureq::Error) -> Self {
        let message = format!("{what}: {error}");
        match error {
            ureq::Error::StatusCode(429) => Error::limited(message),
            ureq::Error::Io(_)
            | ureq::Error::Timeout(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed => Error::Offline(message),
            _ => Error::Io(std::io::Error::other(message)),
        }
    }

    /// It goes away by itself, and nothing else would work meanwhile.
    pub(crate) fn is_worth_waiting(&self) -> bool {
        matches!(self, Error::Offline(_) | Error::Limited(_))
    }

    /// Whether a new attempt, with a new URL, may play an online track.
    pub fn is_retryable(&self) -> bool {
        !matches!(
            self,
            Error::Output(_)
                | Error::NoYtDlp(_)
                | Error::NoFfmpeg
                | Error::Limited(_)
                | Error::AgeRestricted
                | Error::Protected
                | Error::Unavailable(_)
        )
    }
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
            Error::Offline(m) => write!(f, "network error: {m}"),
            Error::NoYtDlp(m) | Error::YtDlp(m) | Error::Unavailable(m) => write!(f, "{m}"),
            Error::NoFfmpeg => write!(
                f,
                "rare format: run the installer again to add it, or install ffmpeg"
            ),
            Error::Limited(m) => write!(f, "requests limited: {m}"),
            Error::AgeRestricted => write!(f, "YouTube asks to confirm the age"),
            Error::Protected => write!(f, "protected by DRM"),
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
