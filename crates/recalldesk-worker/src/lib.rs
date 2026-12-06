//! Shared worker executable trust and lifecycle contracts.
//! Native launch remains owned by recalldesk-extractor in this migration step.

pub mod trust;

#[cfg(windows)]
pub mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerError {
    TrustRejected,
    LaunchFailed,
    ProtocolFailed,
    TimedOut,
    Cancelled,
    CleanupUnconfirmed,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_result_preserves_quarantine_signal() {
        assert_eq!(CleanupOutcome::Reaped.error(), Ok(()));
        assert_eq!(
            CleanupOutcome::CleanupUnconfirmed.error(),
            Err(WorkerError::CleanupUnconfirmed)
        );
    }
}
