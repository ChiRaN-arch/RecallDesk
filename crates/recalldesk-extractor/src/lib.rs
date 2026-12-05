mod consumer;
pub mod contracts;
mod index_location;
pub mod ipc;
pub mod isolation;
pub mod job;
mod office;
pub mod pdf;
pub mod registry;
pub mod resources;
pub mod scheduling;
mod synthetic_index;
pub mod text;
pub mod worker;
mod worker_trust;

pub use consumer::{
    LocationResolutionError, ResolvedMetadata, ResolvedSegment, ValidatedContent,
    ValidatedContentError,
};
pub use contracts::{
    AuthorizedSourceIdentity, Cancellation, DetectedEncoding, DocumentFormat, DocumentPartId,
    DocumentPartKind, DocumentPartLocation, DocumentPartMetadata, ExtractionFailure,
    ExtractionRequest, ExtractionResult, ExtractionState, ExtractionStatistics, ExtractionWarning,
    ExtractionWarningKind, JobId, ParserCapabilities, PdfMetadata, PresentationContentRole,
    PresentationSlideId, PresentationSlideMetadata, PresentationTitleKind, SectionAssociation,
    SectionReferenceType, SegmentKind, SourceLanguage, SourceLocation, SpreadsheetContentRole,
    SpreadsheetValueKind, TextMetadata, TextSegment, WorksheetId, WorksheetMetadata,
};
pub use index_location::{
    DecodedIndexLocation, IndexLocationError, IndexMetadata, decode_index_location,
    encode_index_location, encode_synthetic_inline_location,
};
pub use ipc::{IpcEnvelope, IpcError, IpcMessage, PROTOCOL_VERSION};
pub use job::{JobManager, JobRecord, JobStatus};
pub use pdf::PdfParser;
pub use recalldesk_database::ResourceBudget;
pub use registry::{Parser, ParserRegistry, SyntheticEchoParser};
pub use synthetic_index::{SyntheticIndexError, SyntheticIndexTicket, submit_synthetic_index};
pub use worker::{SpawnedWorker, SyntheticWorkerMode};

#[cfg(windows)]
mod windows_job;
