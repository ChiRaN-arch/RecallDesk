use recalldesk_database::{
    ContentQueryPart, ContentSearchCitation, ContentSearchFilters, ContentSearchSource,
};

pub type FullTextResult = ContentSearchSource;
pub type FullTextCitation = ContentSearchCitation;

#[derive(Debug, Clone)]
pub struct FullTextQuery {
    pub parts: Vec<ContentQueryPart>,
    pub filters: ContentSearchFilters,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullTextLimits {
    pub max_query_bytes: usize,
    pub max_parts: usize,
    pub max_filters: usize,
    pub max_results: usize,
    pub max_offset: usize,
    pub max_sources: usize,
    pub max_citations_per_source: usize,
    pub max_snippet_bytes: usize,
    pub max_vm_steps: u64,
}

impl Default for FullTextLimits {
    fn default() -> Self {
        Self {
            max_query_bytes: 4096,
            max_parts: 32,
            max_filters: 16,
            max_results: 50,
            max_offset: 1000,
            max_sources: 5000,
            max_citations_per_source: 3,
            max_snippet_bytes: 512,
            max_vm_steps: 5_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FullTextStatus {
    #[default]
    Complete,
    Limited,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullTextLimitReason {
    Sources,
    SqliteWork,
}

#[derive(Debug)]
pub struct FullTextPage {
    pub results: Vec<FullTextResult>,
    pub status: FullTextStatus,
    pub limits: Vec<FullTextLimitReason>,
    pub has_more: bool,
    pub vm_steps_estimate: u64,
}

impl FullTextPage {
    pub(crate) fn cancelled() -> Self {
        Self {
            status: FullTextStatus::Cancelled,
            ..Self::default()
        }
    }
}

pub type Result<T> = std::result::Result<T, FullTextError>;

#[derive(Debug)]
pub enum FullTextError {
    InvalidQuery(&'static str),
    InvalidConfiguration(&'static str),
    Cancelled,
    Database(recalldesk_database::Error),
}

impl std::fmt::Display for FullTextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidQuery(message) => write!(f, "invalid full-text query: {message}"),
            Self::InvalidConfiguration(message) => {
                write!(f, "invalid full-text configuration: {message}")
            }
            Self::Cancelled => write!(f, "full-text query parsing cancelled"),
            Self::Database(error) => write!(f, "full-text database error: {error}"),
        }
    }
}

impl std::error::Error for FullTextError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<recalldesk_database::Error> for FullTextError {
    fn from(error: recalldesk_database::Error) -> Self {
        Self::Database(error)
    }
}

impl Default for FullTextPage {
    fn default() -> Self {
        Self {
            results: Vec::new(),
            status: FullTextStatus::Complete,
            limits: Vec::new(),
            has_more: false,
            vm_steps_estimate: 0,
        }
    }
}
