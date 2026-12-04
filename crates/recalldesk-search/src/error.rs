use std::fmt;
#[derive(Debug)]
pub enum SearchError {
    InvalidQuery(&'static str),
    InvalidConfiguration(&'static str),
    Cancelled,
    Database(recalldesk_database::Error),
}
impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidQuery(s) => write!(f, "invalid search query: {s}"),
            Self::InvalidConfiguration(s) => write!(f, "invalid search configuration: {s}"),
            Self::Cancelled => write!(f, "search cancelled"),
            Self::Database(error) => write!(f, "search database error: {error}"),
        }
    }
}
impl std::error::Error for SearchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Database(error) = self {
            Some(error)
        } else {
            None
        }
    }
}
impl From<recalldesk_database::Error> for SearchError {
    fn from(error: recalldesk_database::Error) -> Self {
        Self::Database(error)
    }
}
pub type Result<T> = std::result::Result<T, SearchError>;
