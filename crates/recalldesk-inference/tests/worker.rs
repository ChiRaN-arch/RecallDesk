use recalldesk_inference::{Cancellation, Error};
#[cfg(debug_assertions)]
use recalldesk_inference::{SyntheticInferenceWorker, TokenBatch};
use std::time::Duration;

#[cfg(debug_assertions)]
fn batch() -> TokenBatch {
    TokenBatch {
        token_ids: vec![vec![1, 2, 3], vec![4, 5]],
    }
}

#[cfg(debug_assertions)]
fn run_fixture(mode: &str, timeout: Duration) -> Result<recalldesk_inference::Embeddings, Error> {
    SyntheticInferenceWorker::infer_fixture(mode, &batch(), &Cancellation::default(), timeout)
}

#[cfg(debug_assertions)]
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

#[cfg(debug_assertions)]
#[test]
fn actual_worker_malformed_response_fails_closed() {
    assert!(matches!(
        run_fixture("malformed", Duration::from_secs(3)),
        Err(Error::WorkerFailed | Error::InvalidRequest(_))
    ));
}

#[cfg(debug_assertions)]
#[test]
fn actual_worker_forged_request_identity_is_rejected_by_parent() {
    assert_eq!(
        run_fixture("forged-id", Duration::from_secs(3)),
        Err(Error::IncompatibleModel)
    );
}

#[cfg(debug_assertions)]
#[test]
fn actual_worker_forged_model_identity_is_rejected_by_parent() {
    assert_eq!(
        run_fixture("forged-model", Duration::from_secs(3)),
        Err(Error::IncompatibleModel)
    );
}

#[cfg(debug_assertions)]
#[test]
fn actual_worker_oversized_frame_is_rejected() {
    assert!(matches!(
        run_fixture("oversized", Duration::from_secs(3)),
        Err(Error::WorkerFailed | Error::InvalidRequest(_))
    ));
}

#[cfg(debug_assertions)]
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

#[cfg(debug_assertions)]
#[test]
fn actual_worker_deadline_terminates_and_reaps_child() {
    assert_eq!(
        run_fixture("timeout", Duration::from_millis(80)),
        Err(Error::WorkerTimedOut)
    );
}

#[cfg(debug_assertions)]
#[test]
fn actual_worker_crash_is_reported_without_fallback() {
    assert_eq!(
        run_fixture("crash", Duration::from_secs(3)),
        Err(Error::WorkerFailed)
    );
}

#[cfg(debug_assertions)]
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

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn pinned_native_runtime_initializes_inside_isolated_worker() {
    recalldesk_inference::NativeRuntimeWorker::initialize(
        &Cancellation::default(),
        Duration::from_secs(15),
    )
    .unwrap();
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn pinned_synthetic_model_validates_inside_isolated_worker() {
    recalldesk_inference::NativeRuntimeWorker::validate_synthetic_model(
        &Cancellation::default(),
        Duration::from_secs(15),
    )
    .unwrap();
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn synthetic_model_probe_honors_cancellation_and_deadline() {
    let cancellation = Cancellation::default();
    cancellation.cancel();
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::validate_synthetic_model(
            &cancellation,
            Duration::from_secs(1)
        ),
        Err(Error::Cancelled)
    );
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::validate_synthetic_model(
            &Cancellation::default(),
            Duration::ZERO
        ),
        Err(Error::WorkerTimedOut)
    );
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn native_runtime_preflight_honors_cancellation_and_deadline() {
    let cancellation = Cancellation::default();
    cancellation.cancel();
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::initialize(
            &cancellation,
            Duration::from_secs(1)
        ),
        Err(Error::Cancelled)
    );
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::initialize(
            &Cancellation::default(),
            Duration::ZERO
        ),
        Err(Error::WorkerTimedOut)
    );
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn native_runtime_actual_cancellation_and_short_deadline_fail_closed() {
    let cancellation = Cancellation::default();
    let signal = cancellation.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        signal.cancel();
    });
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::initialize(
            &cancellation,
            Duration::from_secs(5)
        ),
        Err(Error::Cancelled)
    );
    canceller.join().unwrap();
    assert!(matches!(
        recalldesk_inference::NativeRuntimeWorker::initialize(
            &Cancellation::default(),
            Duration::from_millis(1)
        ),
        Err(Error::WorkerTimedOut | Error::CleanupUnconfirmed)
    ));
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn native_runtime_missing_and_tampered_artifacts_fail_closed() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/onnxruntime-acquisition/extracted/win-x64");
    let core = directory.join("onnxruntime.dll");
    let missing = directory.join("onnxruntime.acceptance-missing");
    if core.exists() {
        std::fs::rename(&core, &missing).unwrap();
        let result = recalldesk_inference::NativeRuntimeWorker::initialize(
            &Cancellation::default(),
            Duration::from_secs(5),
        );
        std::fs::rename(&missing, &core).unwrap();
        assert_eq!(result, Err(Error::ArtifactRejected));
    }

    let helper = directory.join("onnxruntime_providers_shared.dll");
    if helper.exists() {
        let backup = directory.join("onnxruntime_providers_shared.acceptance-backup");
        std::fs::copy(&helper, &backup).unwrap();
        std::fs::write(&helper, b"tampered acceptance fixture").unwrap();
        let result = recalldesk_inference::NativeRuntimeWorker::initialize(
            &Cancellation::default(),
            Duration::from_secs(5),
        );
        std::fs::copy(&backup, &helper).unwrap();
        std::fs::remove_file(&backup).unwrap();
        assert_eq!(result, Err(Error::ArtifactRejected));
    }
}

#[cfg(all(windows, feature = "onnx-runtime", not(debug_assertions)))]
#[test]
fn release_profile_denies_native_runtime_worker() {
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::initialize(
            &Cancellation::default(),
            Duration::from_secs(1)
        ),
        Err(Error::WorkerTrustRejected)
    );
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::validate_synthetic_model(
            &Cancellation::default(),
            Duration::from_secs(1)
        ),
        Err(Error::WorkerTrustRejected)
    );
}
