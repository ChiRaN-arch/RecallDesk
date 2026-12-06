use recalldesk_inference::{Cancellation, Error, SyntheticInferenceWorker, TokenBatch};
use std::time::Duration;

fn batch() -> TokenBatch {
    TokenBatch {
        token_ids: vec![vec![1, 2, 3], vec![4, 5]],
    }
}

fn run_fixture(mode: &str, timeout: Duration) -> Result<recalldesk_inference::Embeddings, Error> {
    SyntheticInferenceWorker::infer_fixture(mode, &batch(), &Cancellation::default(), timeout)
}

#[test]
fn actual_worker_subprocess_returns_parent_validated_synthetic_embeddings() {
    let result =
        SyntheticInferenceWorker::infer(&batch(), &Cancellation::default(), Duration::from_secs(3))
            .unwrap();
    assert_eq!(
        result.model,
        recalldesk_inference::synthetic_manifest().identity
    );
    result
        .validate(&recalldesk_inference::synthetic_manifest(), 2)
        .unwrap();
}

#[test]
fn actual_worker_malformed_response_fails_closed() {
    assert!(matches!(
        run_fixture("malformed", Duration::from_secs(3)),
        Err(Error::WorkerFailed | Error::InvalidRequest(_))
    ));
}

#[test]
fn actual_worker_forged_request_identity_is_rejected_by_parent() {
    assert_eq!(
        run_fixture("forged-id", Duration::from_secs(3)),
        Err(Error::IncompatibleModel)
    );
}

#[test]
fn actual_worker_forged_model_identity_is_rejected_by_parent() {
    assert_eq!(
        run_fixture("forged-model", Duration::from_secs(3)),
        Err(Error::IncompatibleModel)
    );
}

#[test]
fn actual_worker_oversized_frame_is_rejected() {
    assert!(matches!(
        run_fixture("oversized", Duration::from_secs(3)),
        Err(Error::WorkerFailed | Error::InvalidRequest(_))
    ));
}

#[test]
fn actual_worker_cancellation_terminates_and_reaps_child() {
    let cancellation = Cancellation::default();
    let signal = cancellation.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        signal.cancel();
    });
    let result = SyntheticInferenceWorker::infer_fixture(
        "timeout",
        &batch(),
        &cancellation,
        Duration::from_secs(5),
    );
    canceller.join().unwrap();
    assert_eq!(result, Err(Error::Cancelled));
}

#[test]
fn actual_worker_deadline_terminates_and_reaps_child() {
    assert_eq!(
        run_fixture("timeout", Duration::from_millis(80)),
        Err(Error::WorkerTimedOut)
    );
}

#[test]
fn actual_worker_crash_is_reported_without_fallback() {
    assert_eq!(
        run_fixture("crash", Duration::from_secs(3)),
        Err(Error::WorkerFailed)
    );
}

#[test]
fn cleanup_failure_propagates_after_subprocess_cleanup_attempt() {
    assert_eq!(
        SyntheticInferenceWorker::infer_fixture(
            "cleanup-failure",
            &batch(),
            &Cancellation::default(),
            Duration::from_secs(3)
        ),
        Err(Error::CleanupUnconfirmed)
    );
}
