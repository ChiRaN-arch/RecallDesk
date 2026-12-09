//! Local, single-writer metadata storage. No file contents are read.
mod authorization;
mod authorized_read;
mod content;
mod database;
mod error;
mod managed_storage;
mod migrations;
mod path;
mod query;
mod resource_budget;
mod semantic_events;
#[cfg(test)]
mod semantic_publication;
pub mod vector_codec;

pub use authorized_read::{AuthorizedRead, AuthorizedReadMetadata};
pub use content::{
    BorrowedContentSegment, ContentHighlight, ContentHit, ContentLimits, ContentQueryPart,
    ContentSearchBatch, ContentSearchCitation, ContentSearchFilters, ContentSearchRequest,
    ContentSearchSource, ContentSegment, ContentSource, ContentState, LocationKind,
    SyntheticContentObservation, SyntheticContentPublication,
};
pub use database::{
    Database, DatabaseOptions, Root, RootOptions, ScanOutcome, Session, SessionState, StoredFile,
};
pub use error::{Error, Result};
pub use managed_storage::{ManagedStorage, ManagedStorageReport};
pub use path::{decode_native_path, encode_native_path};
pub use query::{
    Candidate, CandidateBatch, CandidateRequest, CandidateSort, CandidateStage, MetadataFilters,
    RootObservation, SqliteCapabilities, sqlite_capabilities,
};
pub use recalldesk_indexer::CancellationToken;
pub use resource_budget::{ResourceBudget, ResourceBudgetLimits};

/// Returns the intended per-user location. The caller creates the parent directory explicitly.
pub fn default_database_path() -> Result<std::path::PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .ok_or(Error::InvalidInput("LOCALAPPDATA is unavailable"))?;
    #[cfg(unix)]
    let base = std::env::var_os("XDG_DATA_HOME")
        .or_else(|| {
            std::env::var_os("HOME").map(|p| {
                std::path::PathBuf::from(p)
                    .join(".local/share")
                    .into_os_string()
            })
        })
        .ok_or(Error::InvalidInput("user data directory is unavailable"))?;
    let base = std::path::PathBuf::from(base);
    if !base.is_absolute() {
        return Err(Error::InvalidInput("user data directory must be absolute"));
    }
    Ok(base.join("RecallDesk").join("metadata.sqlite3"))
}
