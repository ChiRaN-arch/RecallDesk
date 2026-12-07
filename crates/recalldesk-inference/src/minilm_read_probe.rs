//! Developer-only exact-file AppContainer evidence; no caller path is accepted.
use super::*;
use crate::minilm::VerifiedMiniLm;
use std::path::PathBuf;

const CONTROL: &[u8] = b"RecallDesk C.5.1.A read control v1";
const ALLOWED: &[u8] = b"control-ok:model-verified";
const DENIED: &[u8] = b"control-ok:access-denied:5";

#[derive(Debug)]
pub struct Evidence {
    pub intended_sid: String,
    pub unrelated_sid: String,
    pub staged: PathBuf,
}

/// Launches two ordinary contained workers using the existing trust/stdio policy.
pub fn execute(package: &VerifiedMiniLm, ledger: &ResourceLedger) -> Result<Evidence, Error> {
    // Reject unsupported build profiles before creating any staged artifacts.
    let _verified = VerifiedWorker::inference_debug().map_err(map_launch_error)?;
    let lease = ledger
        .reserve(
            ResourceAmounts::ZERO
                .with(ResourceCategory::ModelBytes, ResourceBytes(23_766_939))
                .with(
                    ResourceCategory::WorkerMemory,
                    ResourceBytes(2 * WORKER_MEMORY_LIMIT),
                )
                .with(
                    ResourceCategory::IpcStaging,
                    ResourceBytes(4 * MAX_WIRE_BYTES as u64),
                ),
        )
        .map_err(|_| Error::ResourceExhausted)?;
    let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    let staged = package.stage_debug_package(id)?;
    let mut workers = Vec::new();
    let outcome = (|| {
        std::fs::write(staged.join("read-control"), CONTROL)
            .map_err(|_| Error::ArtifactRejected)?;
        for _ in 0..2 {
            workers.push(
                OwnedWorker::launch_debug(
                    VerifiedWorker::inference_debug().map_err(map_launch_error)?,
                    &[
                        "--recalldesk-inference-worker".into(),
                        "--minilm-read-probe".into(),
                        staged
                            .file_name()
                            .ok_or(Error::ArtifactRejected)?
                            .to_os_string(),
                    ],
                    WORKER_MEMORY_LIMIT,
                )
                .map_err(map_launch_error)?,
            );
        }
        let intended_sid = workers[0].appcontainer_sid().to_owned();
        let unrelated_sid = workers[1].appcontainer_sid().to_owned();
        if intended_sid == unrelated_sid {
            return Err(Error::WorkerTrustRejected);
        }
        VerifiedMiniLm::grant_debug_model_read(&staged, &intended_sid)?;
        // Both containers must read a known file in the SAME directory first.
        for sid in [&intended_sid, &unrelated_sid] {
            let output = std::process::Command::new("icacls.exe")
                .arg(staged.join("read-control"))
                .args(["/grant", &format!("*{sid}:R")])
                .output()
                .map_err(|_| Error::ArtifactRejected)?;
            if !output.status.success() {
                return Err(Error::ArtifactRejected);
            }
        }
        // Parent also verifies the exact target still exists and has pinned bytes.
        crate::minilm::verify_staged_model(
            &std::fs::read(staged.join("model.onnx")).map_err(|_| Error::ArtifactRejected)?,
        )?;
        for (worker, expected) in workers.iter_mut().zip([ALLOWED, DENIED]) {
            let response = worker
                .exchange(
                    b"read-v1".to_vec(),
                    TransportLimits {
                        max_request_bytes: MAX_WIRE_BYTES,
                        max_response_bytes: MAX_WIRE_BYTES,
                    },
                    &Cancellation::default(),
                    Duration::from_secs(15),
                    InferProtocol,
                )
                .map_err(map_supervision_error)?;
            if response != expected {
                return Err(Error::WorkerFailed);
            }
            eprintln!(
                "C.5.1.A sid={} response={}",
                worker.appcontainer_sid(),
                String::from_utf8_lossy(&response)
            );
        }
        Ok(Evidence {
            intended_sid,
            unrelated_sid,
            staged: staged.clone(),
        })
    })();
    let mut confirmed = !matches!(outcome, Err(Error::CleanupUnconfirmed));
    for worker in &mut workers {
        confirmed &= worker.shutdown().is_confirmed();
        confirmed &= worker.try_wait().is_some();
    }
    if let Some(intended) = workers.first() {
        confirmed &=
            VerifiedMiniLm::revoke_debug_model_read(&staged, intended.appcontainer_sid()).is_ok();
    }
    confirmed &= VerifiedMiniLm::cleanup_debug_package(&staged).is_ok();
    confirmed &= !staged.exists();
    if !confirmed {
        std::mem::forget(lease);
        return Err(Error::CleanupUnconfirmed);
    }
    eprintln!("C.5.1.A both workers reaped; SID revoked; staging removed");
    outcome
}

/// Fixed target names only, debug + test-hooks only; errors other than Win32 5
/// never count as evidence of access denial.
pub fn run_worker() -> Result<(), Error> {
    if env!("RECALLDESK_INFERENCE_BUILD_PROFILE") != "debug" {
        return Err(Error::WorkerTrustRejected);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3
        || args[0] != "--recalldesk-inference-worker"
        || args[1] != "--minilm-read-probe"
        || !args[2]
            .strip_prefix("recalldesk-minilm-package-")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Error::InvalidLifecycle);
    }
    if protocol::read_frame(&mut io::stdin().lock())? != b"read-v1" {
        return Err(Error::InvalidRequest("read probe"));
    }
    let exe = std::env::current_exe().map_err(|_| Error::WorkerFailed)?;
    let root = exe.parent().ok_or(Error::WorkerFailed)?.join(&args[2]);
    if std::fs::read(root.join("read-control")).map_err(|_| Error::WorkerFailed)? != CONTROL {
        return Err(Error::WorkerFailed);
    }
    let response = match std::fs::read(root.join("model.onnx")) {
        Ok(bytes) => {
            crate::minilm::verify_staged_model(&bytes)?;
            ALLOWED
        }
        Err(error) if error.raw_os_error() == Some(5) => DENIED,
        Err(_) => return Err(Error::WorkerFailed),
    };
    protocol::write_frame(&mut io::stdout().lock(), response)
}
