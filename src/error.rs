//! Error type shared by the whole crate.

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("database error: {0}")]
    MySql(#[from] mysql::Error),

    /// A query that expected a row matched none. `OptionalExtension` turns this
    /// back into `Ok(None)`.
    #[error("query returned no rows")]
    NoRows,

    #[error("database type error: {0}")]
    DbType(String),

    #[error("Not enough local storage for {0}")]
    LowStorage(&'static str),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("config error: {0}")]
    Config(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid input: {0}")]
    Invalid(String),

    #[error("template error: {0}")]
    Template(#[from] minijinja::Error),

    #[error("image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("telegram error: {0}")]
    Telegram(String),

    /// Part of an operation completed and must not be retried blindly
    /// (for example, some messages of a backup album were already sent).
    #[error("partial delivery: {0}")]
    Partial(String),

    #[error("{cmd} failed{}: {stderr}", match .code { Some(c) => format!(" (exit {c})"), None => String::new() })]
    Process {
        cmd: String,
        code: Option<i32>,
        stderr: String,
    },

    #[error("timed out: {0}")]
    Timeout(String),

    #[error("join error: {0}")]
    Join(#[from] tokio::task::JoinError),

    #[error("{0}")]
    Other(String),
}

impl Error {
    pub(crate) fn is_storage_full(&self) -> bool {
        match self {
            Self::LowStorage(_) => true,
            Self::Io(err) | Self::Image(image::ImageError::IoError(err)) => storage_full_io(err),
            Self::Db(err) => err.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull),
            _ => false,
        }
    }

    pub fn other(msg: impl Into<String>) -> Self {
        Error::Other(msg.into())
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }

    pub fn config(msg: impl Into<String>) -> Self {
        Error::Config(msg.into())
    }
}

fn storage_full_io(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::StorageFull {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(nix::errno::Errno::EDQUOT as i32) {
        return true;
    }
    false
}
