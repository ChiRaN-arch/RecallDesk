use std::{fmt, io};

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    InvalidInput(&'static str),
    UnsupportedSchema(i64),
    InvalidTransition,
    NumericRange,
    InvalidPathEncoding,
    UnauthorizedRoot,
    Cancelled,
    Security(&'static str),
    ResourceLimit(&'static str),
}
pub type Result<T> = std::result::Result<T, Error>;
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "database error: {e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::InvalidInput(s) => write!(f, "invalid input: {s}"),
            Self::UnsupportedSchema(v) => write!(f, "unsupported schema version {v}"),
            Self::InvalidTransition => write!(f, "invalid session transition"),
            Self::NumericRange => write!(f, "numeric value exceeds database range"),
            Self::InvalidPathEncoding => write!(f, "invalid or incompatible native path encoding"),
            Self::UnauthorizedRoot => write!(
                f,
                "root is not authorized or no longer matches its registered identity"
            ),
            Self::Cancelled => write!(f, "operation cancelled"),
            Self::Security(s) => write!(f, "managed security validation failed: {s}"),
            Self::ResourceLimit(s) => write!(f, "resource limit exceeded: {s}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
