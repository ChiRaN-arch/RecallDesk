//! Shared contracts for a future worker infrastructure extraction.
//! Native launch remains owned by recalldesk-extractor in this migration step.

use std::path::{Component, Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerError {
    TrustRejected,
    LaunchFailed,
    ProtocolFailed,
    TimedOut,
    Cancelled,
    CleanupUnconfirmed,
}

/// File identity captured from the open executable handle, not caller-supplied trust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutableIdentity {
    pub length: u64,
    pub modified_nanos: Option<u128>,
    pub volume: Option<u32>,
    pub file_index: Option<u64>,
}
impl ExecutableIdentity {
    pub fn validate(self) -> Result<Self, WorkerError> {
        if self.length == 0 || (self.volume.is_some() != self.file_index.is_some()) {
            return Err(WorkerError::TrustRejected);
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupOutcome {
    Reaped,
    CleanupUnconfirmed,
}
impl CleanupOutcome {
    pub fn is_confirmed(self) -> bool {
        matches!(self, Self::Reaped)
    }
    pub fn error(self) -> Result<(), WorkerError> {
        if self.is_confirmed() {
            Ok(())
        } else {
            Err(WorkerError::CleanupUnconfirmed)
        }
    }
}

/// Maps only normalized absolute paths; it confers no trust by itself.
pub fn validate_exact_child(
    path: &Path,
    root: &Path,
    expected_basename: &str,
) -> Result<(), WorkerError> {
    let clean = |p: &Path| {
        p.is_absolute()
            && p.components().all(|c| {
                matches!(
                    c,
                    Component::Prefix(_) | Component::RootDir | Component::Normal(_)
                )
            })
    };
    if !clean(path)
        || !clean(root)
        || path.file_name().and_then(|v| v.to_str()) != Some(expected_basename)
        || path.parent() != Some(root)
    {
        return Err(WorkerError::TrustRejected);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_validation_rejects_empty_or_partial_native_ids() {
        assert_eq!(
            ExecutableIdentity {
                length: 0,
                modified_nanos: None,
                volume: None,
                file_index: None
            }
            .validate(),
            Err(WorkerError::TrustRejected)
        );
        assert_eq!(
            ExecutableIdentity {
                length: 1,
                modified_nanos: None,
                volume: Some(1),
                file_index: None
            }
            .validate(),
            Err(WorkerError::TrustRejected)
        );
        assert!(
            ExecutableIdentity {
                length: 1,
                modified_nanos: None,
                volume: Some(1),
                file_index: Some(2)
            }
            .validate()
            .is_ok()
        );
    }
    #[test]
    fn exact_path_validation_rejects_substitution() {
        assert!(
            validate_exact_child(
                Path::new("C:\\trusted\\worker.exe"),
                Path::new("C:\\trusted"),
                "worker.exe"
            )
            .is_ok()
        );
        assert_eq!(
            validate_exact_child(
                Path::new("C:\\other\\worker.exe"),
                Path::new("C:\\trusted"),
                "worker.exe"
            ),
            Err(WorkerError::TrustRejected)
        );
        assert!(
            validate_exact_child(
                Path::new("worker.exe"),
                Path::new("C:\\trusted"),
                "worker.exe"
            )
            .is_err()
        );
    }
    #[test]
    fn cleanup_result_preserves_quarantine_signal() {
        assert_eq!(CleanupOutcome::Reaped.error(), Ok(()));
        assert_eq!(
            CleanupOutcome::CleanupUnconfirmed.error(),
            Err(WorkerError::CleanupUnconfirmed)
        );
    }
}
