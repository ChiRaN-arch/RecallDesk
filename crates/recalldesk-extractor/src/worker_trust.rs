//! Extraction adapter for the shared executable trust boundary.
use crate::IpcError;
use recalldesk_worker::{WorkerError, trust::VerifiedWorker};
use std::path::Path;

pub(crate) fn map_worker_error(error: WorkerError) -> IpcError {
    match error {
        WorkerError::CleanupUnconfirmed => IpcError::CleanupUnconfirmed,
        WorkerError::TrustRejected | WorkerError::LaunchFailed => IpcError::Io,
        WorkerError::ProtocolFailed => IpcError::MalformedMessage,
        WorkerError::TimedOut | WorkerError::Cancelled => IpcError::Io,
    }
}

pub(crate) fn resolve_extractor(path: &Path) -> Result<VerifiedWorker, WorkerError> {
    let verified = VerifiedWorker::extractor_debug()?;
    if path != verified.path() && path != verified.canonical_path() {
        return Err(WorkerError::TrustRejected);
    }
    Ok(verified)
}

pub(crate) fn apply_controlled_environment(
    command: &mut std::process::Command,
) -> Result<(), WorkerError> {
    command.env_clear();
    for (key, value) in recalldesk_worker::trust::controlled_environment()? {
        command.env(key, value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use recalldesk_worker::CleanupOutcome;

    #[test]
    fn worker_errors_map_explicitly_at_the_ipc_boundary() {
        for (worker, ipc) in [
            (WorkerError::TrustRejected, IpcError::Io),
            (WorkerError::LaunchFailed, IpcError::Io),
            (WorkerError::ProtocolFailed, IpcError::MalformedMessage),
            (WorkerError::TimedOut, IpcError::Io),
            (WorkerError::Cancelled, IpcError::Io),
            (
                WorkerError::CleanupUnconfirmed,
                IpcError::CleanupUnconfirmed,
            ),
        ] {
            assert_eq!(map_worker_error(worker), ipc);
        }
        assert_eq!(
            CleanupOutcome::CleanupUnconfirmed
                .error()
                .map_err(map_worker_error),
            Err(IpcError::CleanupUnconfirmed)
        );
        assert_eq!(
            CleanupOutcome::Reaped.error().map_err(map_worker_error),
            Ok(())
        );
    }

    #[test]
    fn supplied_worker_path_cannot_override_shared_debug_resolver() {
        assert_eq!(
            resolve_extractor(Path::new("recalldesk-extractor-worker.exe")).err(),
            Some(WorkerError::TrustRejected)
        );
        assert_eq!(
            resolve_extractor(Path::new("C:\\other\\recalldesk-extractor-worker.exe")).err(),
            Some(WorkerError::TrustRejected)
        );
        if let Ok(verified) = VerifiedWorker::extractor_debug() {
            assert!(resolve_extractor(verified.path()).is_ok());
            assert!(resolve_extractor(verified.canonical_path()).is_ok());
            assert_eq!(
                resolve_extractor(&verified.path().with_file_name("other-worker.exe")).err(),
                Some(WorkerError::TrustRejected)
            );
        }
    }

    #[test]
    fn controlled_environment_drops_inherited_sentinel() {
        let mut command = std::process::Command::new("ignored");
        command.env("RECALLDESK_SYNTHETIC_SECRET", "sentinel");
        apply_controlled_environment(&mut command).unwrap();
        assert!(
            !command
                .get_envs()
                .any(|(key, _)| key == "RECALLDESK_SYNTHETIC_SECRET")
        );
    }
}
