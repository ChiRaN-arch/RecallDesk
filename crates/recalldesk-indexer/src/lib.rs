//! Local, read-only discovery. This crate does not open or read file contents.
mod cancellation;
mod config;
mod discovery;
mod metadata;
mod platform;
mod progress;

pub use cancellation::CancellationToken;
pub use config::{ExclusionReason, ScanConfig};
pub use discovery::{ScanError, ScanEvent, scan};
pub use metadata::{FileKind, FileMetadata};
pub use progress::{ScanProgress, ScanState};
