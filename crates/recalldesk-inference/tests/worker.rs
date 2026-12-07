use recalldesk_inference::{Cancellation, Error};
#[cfg(debug_assertions)]
use recalldesk_inference::{SyntheticInferenceWorker, TokenBatch};
use std::time::Duration;

// The tamper regression temporarily changes the shared debug DLL files. Guard
// every native probe in this test binary so parallel test scheduling is safe.
#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
static NATIVE_ARTIFACT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
fn native_lock() -> std::sync::MutexGuard<'static, ()> {
    NATIVE_ARTIFACT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
#[ignore = "requires the developer-acquired verified MiniLM package; Windows AppContainer probe"]
fn acquired_minilm_unrelated_appcontainer_read_is_denied() {
    use recalldesk_inference::{
        Artifact, ArtifactStream, OfflineArtifactSource, ResourceLedger, ResourceLedgerLimits,
    };
    use std::{fs::File, path::PathBuf};
    struct LocalSource(PathBuf);
    impl OfflineArtifactSource for LocalSource {
        fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
            Ok(ArtifactStream {
                name: artifact.name.clone(),
                reader: Box::new(
                    File::open(self.0.join(&artifact.name)).map_err(|_| Error::ArtifactRejected)?,
                ),
            })
        }
    }
    let _guard = native_lock();
    let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
    let package = recalldesk_inference::minilm::prepare(
        &LocalSource(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"),
        ),
        &ledger,
        &Cancellation::default(),
    )
    .unwrap();
    let before = ledger.snapshot().unwrap().current_total;
    let evidence =
        recalldesk_inference::worker::minilm_read_probe::execute(&package, &ledger).unwrap();
    assert_ne!(evidence.intended_sid, evidence.unrelated_sid);
    assert!(!evidence.staged.exists());
    assert_eq!(ledger.snapshot().unwrap().current_total, before);
    drop(package);
    assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    eprintln!("C.5.1.A staging/worker reservations released; package released; ledger=0");
}

#[cfg(debug_assertions)]
fn batch() -> TokenBatch {
    TokenBatch {
        token_ids: vec![vec![1, 2, 3], vec![4, 5]],
    }
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
#[ignore = "requires developer-acquired MiniLM and ORT; actual contained synchronization probe"]
fn acquired_minilm_verified_read_barrier_is_live_and_supervised() {
    use recalldesk_inference::worker::minilm_sync_probe;
    use recalldesk_inference::{
        Artifact, ArtifactStream, NativeRuntimeWorker, OfflineArtifactSource, ResourceCategory,
        ResourceLedger, ResourceLedgerLimits,
    };
    use std::{fs::File, path::PathBuf};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    struct LocalSource(PathBuf);
    impl OfflineArtifactSource for LocalSource {
        fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
            Ok(ArtifactStream {
                name: artifact.name.clone(),
                reader: Box::new(
                    File::open(self.0.join(&artifact.name)).map_err(|_| Error::ArtifactRejected)?,
                ),
            })
        }
    }
    let _guard = native_lock();
    let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
    let package = recalldesk_inference::minilm::prepare(
        &LocalSource(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"),
        ),
        &ledger,
        &Cancellation::default(),
    )
    .unwrap();
    let tokenizer = recalldesk_inference::tokenizer::MiniLmTokenizer::from_verified(
        &package,
        &ledger,
        &Cancellation::default(),
    )
    .unwrap();
    let encoding = tokenizer
        .encode_batch(
            &["C.5.1.B synthetic synchronization control"],
            &ledger,
            &Cancellation::default(),
        )
        .unwrap();
    let baseline = ledger.snapshot().unwrap().current_total;
    for action in ["resume", "cancel", "deadline"] {
        let cancellation = Cancellation::default();
        let (hook, control) = minilm_sync_probe::channel();
        let deadline = Duration::from_secs(if action == "deadline" { 5 } else { 30 });
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                NativeRuntimeWorker::infer_minilm_synchronized(
                    &package,
                    &encoding,
                    &ledger,
                    &cancellation,
                    deadline,
                    hook,
                )
            });
            let ready = control
                .ready
                .recv_timeout(Duration::from_secs(15))
                .expect("verified-read readiness");
            assert!(!task.is_finished(), "worker must pause before completion");
            let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, ready.process_id) };
            assert!(!process.is_null(), "open actual contained worker");
            let status = unsafe { WaitForSingleObject(process, 0) };
            unsafe { CloseHandle(process) };
            assert_eq!(
                status, WAIT_TIMEOUT,
                "worker must remain alive at readiness"
            );
            assert_eq!(
                ledger
                    .snapshot()
                    .unwrap()
                    .current
                    .get(ResourceCategory::WorkerMemory)
                    .0,
                256 * 1024 * 1024
            );
            let staged = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
                "../../target/debug/recalldesk-minilm-package-{}",
                ready.request_id
            ));
            assert!(staged.join("model.onnx").is_file());
            eprintln!(
                "C.5.1.B action={action} pid={} request={} verified-read ready; process alive; reservation held",
                ready.process_id, ready.request_id
            );
            let mut cancel_started = None;
            let mut cancel_to_result_ms = None;
            match action {
                "resume" => control.resume.send(()).unwrap(),
                "cancel" => {
                    cancel_started = Some(std::time::Instant::now());
                    cancellation.cancel();
                }
                "deadline" => {}
                _ => unreachable!(),
            }
            let result = task.join().unwrap();
            if let Some(started) = cancel_started {
                cancel_to_result_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
            }
            match action {
                "resume" => {
                    let embedding = result.unwrap();
                    assert_eq!(embedding.len(), 384);
                    let norm = embedding
                        .iter()
                        .map(|v| f64::from(*v).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    assert!((norm - 1.0).abs() < 0.01);
                    drop(embedding);
                }
                "cancel" => assert!(matches!(result, Err(Error::Cancelled))),
                "deadline" => assert!(matches!(result, Err(Error::WorkerTimedOut))),
                _ => unreachable!(),
            }
            let lifecycle = control
                .lifecycle
                .recv_timeout(Duration::from_secs(5))
                .expect("confirmed cleanup lifecycle");
            assert!(lifecycle.shutdown_confirmed);
            assert!(lifecycle.acl_revoked_before_delete);
            assert!(lifecycle.model_present_after_revoke);
            assert!(lifecycle.staging_removed);
            if let Some(started) = cancel_started {
                eprintln!(
                    "RDPERF1\tcancel_to_result_ms={:.3}",
                    cancel_to_result_ms.expect("cancel result timing")
                );
                eprintln!(
                    "RDPERF1\tcancel_to_confirmed_cleanup_ms={:.3}",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
            assert!(!staged.exists());
            assert_eq!(ledger.snapshot().unwrap().current_total, baseline);
            eprintln!(
                "C.5.1.B action={action} expected outcome; confirmed shutdown; staging removed; reservations restored"
            );
        });
    }
    drop(encoding);
    drop(tokenizer);
    drop(package);
    assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
}

#[cfg(debug_assertions)]
fn run_fixture(mode: &str, timeout: Duration) -> Result<recalldesk_inference::Embeddings, Error> {
    SyntheticInferenceWorker::infer_fixture(mode, &batch(), &Cancellation::default(), timeout)
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
#[ignore = "requires developer-acquired MiniLM and ORT; actual Windows forced-crash probe"]
fn acquired_minilm_forced_crash_revokes_acl_and_releases_or_quarantines() {
    use recalldesk_inference::worker::minilm_sync_probe;
    use recalldesk_inference::{
        Artifact, ArtifactStream, NativeRuntimeWorker, OfflineArtifactSource, ResourceCategory,
        ResourceLedger, ResourceLedgerLimits,
    };
    use std::{
        fs::File,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::PathBuf,
    };
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
    };
    struct LocalSource(PathBuf);
    impl OfflineArtifactSource for LocalSource {
        fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
            Ok(ArtifactStream {
                name: artifact.name.clone(),
                reader: Box::new(
                    File::open(self.0.join(&artifact.name)).map_err(|_| Error::ArtifactRejected)?,
                ),
            })
        }
    }
    let _guard = native_lock();
    let parent_id = std::process::id();
    for simulated_failure in [false, true] {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let package = recalldesk_inference::minilm::prepare(
            &LocalSource(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"),
            ),
            &ledger,
            &Cancellation::default(),
        )
        .unwrap();
        let tokenizer = recalldesk_inference::tokenizer::MiniLmTokenizer::from_verified(
            &package,
            &ledger,
            &Cancellation::default(),
        )
        .unwrap();
        let encoding = tokenizer
            .encode_batch(
                &["C.5.1.C synthetic forced crash"],
                &ledger,
                &Cancellation::default(),
            )
            .unwrap();
        let baseline = ledger.snapshot().unwrap().current_total;
        let cancellation = Cancellation::default();
        let (mut hook, control) = minilm_sync_probe::channel();
        if simulated_failure {
            hook.simulate_delete_failure();
        }
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                NativeRuntimeWorker::infer_minilm_synchronized(
                    &package,
                    &encoding,
                    &ledger,
                    &cancellation,
                    Duration::from_secs(30),
                    hook,
                )
            });
            let ready = control
                .ready
                .recv_timeout(Duration::from_secs(15))
                .expect("verified model readiness");
            assert!(!task.is_finished());
            assert_ne!(ready.process_id, parent_id);
            let staged = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
                "../../target/debug/recalldesk-minilm-package-{}",
                ready.request_id
            ));
            let model = staged.join("model.onnx");
            assert!(model.is_file());
            let mask = minilm_sync_probe::model_sid_read_mask(&model, &ready.appcontainer_sid)
                .unwrap()
                .expect("worker-specific allowed ACE");
            assert_ne!(mask & 1, 0, "FILE_READ_DATA must be granted");
            assert_eq!(
                mask & (2 | 4 | 0x10000 | 0x40000 | 0x80000),
                0,
                "no write/delete/owner/DACL permission"
            );
            let held = ledger.snapshot().unwrap();
            assert!(held.current_total.0 > baseline.0);
            assert_eq!(
                held.current.get(ResourceCategory::WorkerMemory).0,
                256 * 1024 * 1024
            );
            let raw = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    ready.process_id,
                )
            };
            assert!(!raw.is_null());
            let process = unsafe { OwnedHandle::from_raw_handle(raw) };
            assert_eq!(
                unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
                WAIT_TIMEOUT
            );
            eprintln!(
                "C.5.1.C parent={parent_id} worker={} request={} verified-read ready; model present; SID={} read-only mask={mask:#x}; held={} bytes; simulated_delete_failure={simulated_failure}",
                ready.process_id, ready.request_id, ready.appcontainer_sid, held.current_total.0
            );
            // This is actual forced process termination, with no cancellation,
            // deadline expiry, continuation, or worker-side synthetic crash.
            const FORCED_EXIT: u32 = 0xC51C;
            assert_ne!(
                unsafe { TerminateProcess(process.as_raw_handle(), FORCED_EXIT) },
                0
            );
            assert_eq!(
                unsafe { WaitForSingleObject(process.as_raw_handle(), 3000) },
                WAIT_OBJECT_0
            );
            let mut exit_code = 0;
            assert_ne!(
                unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut exit_code) },
                0
            );
            assert_eq!(exit_code, FORCED_EXIT);
            let result = task.join().unwrap();
            let evidence = control
                .lifecycle
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
            assert!(
                evidence.worker_crashed,
                "raw supervisor must classify WorkerCrashed: {evidence:?}"
            );
            assert!(evidence.shutdown_confirmed);
            assert_eq!(evidence.exit_code, Some(FORCED_EXIT as i32));
            assert!(evidence.acl_revoked_before_delete);
            assert!(evidence.model_present_after_revoke);
            assert_eq!(evidence.simulated_delete_failure, simulated_failure);
            assert_eq!(std::process::id(), parent_id);
            if simulated_failure {
                assert!(matches!(result, Err(Error::CleanupUnconfirmed)));
                assert!(!evidence.staging_removed);
                assert!(model.is_file());
                assert!(
                    minilm_sync_probe::model_sid_read_mask(&model, &ready.appcontainer_sid)
                        .unwrap()
                        .is_none()
                );
                assert_eq!(
                    ledger.snapshot().unwrap().current,
                    held.current,
                    "entire worker lease quarantined"
                );
                // Only this owned synthetic fixture is removed after assertions.
                // The service's deliberately quarantined ledger charge remains.
                std::fs::remove_dir_all(&staged).unwrap();
            } else {
                assert!(matches!(result, Err(Error::WorkerFailed)));
                assert!(evidence.staging_removed);
                assert_eq!(ledger.snapshot().unwrap().current_total, baseline);
            }
            assert!(!staged.exists());
            eprintln!(
                "C.5.1.C exit={exit_code:#x}; {evidence:?}; parent alive; ledger_current={} bytes",
                ledger.snapshot().unwrap().current_total.0
            );
        });
        drop(encoding);
        drop(tokenizer);
        drop(package);
        let remaining = ledger.snapshot().unwrap().current_total.0;
        if simulated_failure {
            assert!(remaining > 0);
        } else {
            assert_eq!(remaining, 0);
        }
        eprintln!(
            "C.5.1.C simulated_delete_failure={simulated_failure}; final ledger={remaining} bytes"
        );
    }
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

#[cfg(debug_assertions)]
#[test]
fn shared_ledger_inference_admission_and_result_lifetime() {
    use recalldesk_inference::{
        ResourceAmounts, ResourceBytes, ResourceCategory as Cat, ResourceLedger,
        ResourceLedgerLimits,
    };
    let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
    let held = ledger
        .reserve(ResourceAmounts::ZERO.with(Cat::WorkerMemory, ResourceBytes(512 * 1024 * 1024)))
        .unwrap();
    assert!(matches!(
        SyntheticInferenceWorker::infer_admitted(
            &batch(),
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(3)
        ),
        Err(Error::ResourceExhausted)
    ));
    assert_eq!(
        ledger.snapshot().unwrap().current.get(Cat::WorkerMemory).0,
        512 * 1024 * 1024
    );
    drop(held);
    let result = SyntheticInferenceWorker::infer_admitted(
        &batch(),
        &ledger,
        &Cancellation::default(),
        Duration::from_secs(3),
    )
    .unwrap();
    assert_eq!(
        ledger
            .snapshot()
            .unwrap()
            .current
            .get(Cat::RetainedResults)
            .0,
        (recalldesk_inference::protocol::MAX_FRAME_BYTES
            + recalldesk_inference::protocol::HEADER_BYTES) as u64
    );
    assert_eq!(
        ledger.snapshot().unwrap().current.get(Cat::WorkerMemory).0,
        0
    );
    result
        .validate(&recalldesk_inference::synthetic_manifest(), 2)
        .unwrap();
    drop(result);
    assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
}

#[cfg(debug_assertions)]
#[test]
fn shared_ledger_failures_release_or_quarantine() {
    use recalldesk_inference::{ResourceCategory as Cat, ResourceLedger, ResourceLedgerLimits};
    for mode in ["timeout", "crash", "forged-id", "forged-model"] {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let timeout = if mode == "timeout" {
            Duration::from_millis(80)
        } else {
            Duration::from_secs(3)
        };
        assert!(
            SyntheticInferenceWorker::infer_fixture_admitted(
                mode,
                &batch(),
                &ledger,
                &Cancellation::default(),
                timeout
            )
            .is_err()
        );
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0, "{mode}");
    }
    let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
    let cancellation = Cancellation::default();
    cancellation.cancel();
    assert!(matches!(
        SyntheticInferenceWorker::infer_admitted(
            &batch(),
            &ledger,
            &cancellation,
            Duration::from_secs(3)
        ),
        Err(Error::Cancelled)
    ));
    assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    assert!(matches!(
        SyntheticInferenceWorker::infer_fixture_admitted(
            "cleanup-failure",
            &batch(),
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(3)
        ),
        Err(Error::CleanupUnconfirmed)
    ));
    assert_eq!(
        ledger.snapshot().unwrap().current.get(Cat::WorkerMemory).0,
        256 * 1024 * 1024
    );
    assert!(ledger.snapshot().unwrap().current_total.0 > 256 * 1024 * 1024);
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn pinned_native_runtime_initializes_inside_isolated_worker() {
    let _guard = native_lock();
    recalldesk_inference::NativeRuntimeWorker::initialize(
        &Cancellation::default(),
        Duration::from_secs(15),
    )
    .unwrap();
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn pinned_synthetic_model_validates_inside_isolated_worker() {
    let _guard = native_lock();
    recalldesk_inference::NativeRuntimeWorker::validate_synthetic_model(
        &Cancellation::default(),
        Duration::from_secs(15),
    )
    .unwrap();
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
#[ignore = "requires the developer-acquired MiniLM package and verified ORT runtime"]
fn acquired_minilm_executes_contained_cpu_session() {
    use recalldesk_inference::{
        Artifact, ArtifactStream, OfflineArtifactSource, ResourceLedger, ResourceLedgerLimits,
    };
    use std::{fs::File, path::PathBuf};
    struct LocalSource(PathBuf);
    impl OfflineArtifactSource for LocalSource {
        fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
            let file =
                File::open(self.0.join(&artifact.name)).map_err(|_| Error::ArtifactRejected)?;
            Ok(ArtifactStream {
                name: artifact.name.clone(),
                reader: Box::new(file),
            })
        }
    }
    let _guard = native_lock();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
    let staged = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/recalldesk-minilm-package");
    let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
    let package = recalldesk_inference::minilm::prepare(
        &LocalSource(root),
        &ledger,
        &Cancellation::default(),
    )
    .unwrap();
    let tokenizer = recalldesk_inference::tokenizer::MiniLmTokenizer::from_verified(
        &package,
        &ledger,
        &Cancellation::default(),
    )
    .unwrap();
    let maximum = "the ".repeat(120);
    for input in ["Hello, Unicode 世界!", "Hello, Unicode 世界!", &maximum] {
        let encoding = tokenizer
            .encode_batch(&[input], &ledger, &Cancellation::default())
            .unwrap();
        let started = std::time::Instant::now();
        let result = recalldesk_inference::NativeRuntimeWorker::infer_minilm(
            &package,
            &encoding,
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(60),
        )
        .unwrap();
        let profile = result.timing_profile();
        profile.validate(profile.request_id).unwrap();
        assert!(!profile.parent.is_empty());
        assert!(profile.worker.iter().any(|record| {
            record.phase == recalldesk_inference::phase_timing::Phase::SessionCreate
        }));
        assert!(profile.worker.iter().any(|record| {
            record.phase == recalldesk_inference::phase_timing::Phase::TensorInference
        }));
        eprintln!(
            "MiniLM contained inference: {:?}, output={} floats",
            started.elapsed(),
            result.len()
        );
        assert_eq!(result.len(), 384);
        assert!(result.iter().all(|value| value.is_finite()));
        let norm = result
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        assert!((norm - 1.0).abs() < 0.01);
        drop(result);
        drop(encoding);
    }
    let peak = ledger.snapshot().unwrap();
    let categories = recalldesk_inference::ResourceCategory::ALL
        .into_iter()
        .map(|category| format!("{category:?}={}", peak.high_water.get(category).0))
        .collect::<Vec<_>>()
        .join(",");
    drop(tokenizer);
    drop(package);
    let final_total = ledger.snapshot().unwrap().current_total.0;
    assert_eq!(final_total, 0);
    eprintln!(
        "RDPERF1\treservation\thigh_water_total={}\tfinal_total={}\tcategories={categories}",
        peak.high_water_total.0, final_total
    );
    assert!(!staged.join("model.onnx").exists());
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn actual_contained_add_tensor_results() {
    let _guard = native_lock();
    for (input, expected) in [
        ([1., 2., 3., 4.], [2., 4., 6., 8.]),
        ([0., 0., 0., 0.], [1., 2., 3., 4.]),
        ([-1., -2., -3., -4.], [0., 0., 0., 0.]),
    ] {
        let actual = recalldesk_inference::NativeRuntimeWorker::infer_synthetic(
            &input,
            &Cancellation::default(),
            Duration::from_secs(15),
        )
        .unwrap();
        assert_eq!(actual, expected);
    }
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn repeated_parallel_contained_add_tensor_calls() {
    let _guard = native_lock();
    std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for worker in 0..4 {
            threads.push(scope.spawn(move || {
                for iteration in 0..3 {
                    let input = [worker as f32 + 1., iteration as f32 + 2., 3., 4.];
                    let actual = recalldesk_inference::NativeRuntimeWorker::infer_synthetic(
                        &input,
                        &Cancellation::default(),
                        Duration::from_secs(15),
                    )
                    .unwrap();
                    assert_eq!(
                        actual,
                        [input[0] + 1., input[1] + 2., input[2] + 3., input[3] + 4.,]
                    );
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
    });
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn shared_ledger_mixed_admission_release_and_failed_transition() {
    let _guard = native_lock();
    use recalldesk_inference::ResourceLedger;
    let ledger =
        ResourceLedger::new(recalldesk_inference::ResourceLedgerLimits::default()).unwrap();
    let inference = recalldesk_inference::NativeRuntimeWorker::infer_synthetic_admitted(
        &[1., 2., 3., 4.],
        &ledger,
        &Cancellation::default(),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(*inference, [2., 4., 6., 8.]);
    assert_eq!(
        ledger
            .snapshot()
            .unwrap()
            .current
            .get(recalldesk_inference::ResourceCategory::RetainedResults)
            .0,
        16
    );
    drop(inference);
    assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);

    let mut categories = recalldesk_inference::ResourceAmounts::ZERO;
    for category in recalldesk_inference::ResourceCategory::ALL {
        categories = categories.with(category, recalldesk_inference::ResourceBytes(64));
    }
    let limits = recalldesk_inference::ResourceLedgerLimits {
        managed_total: recalldesk_inference::ResourceBytes(64),
        categories,
    };
    let ledger = ResourceLedger::new(limits).unwrap();
    let _held = ledger
        .reserve(recalldesk_inference::ResourceAmounts::ZERO.with(
            recalldesk_inference::ResourceCategory::IpcStaging,
            recalldesk_inference::ResourceBytes(64),
        ))
        .unwrap();
    assert!(
        ledger
            .reserve(recalldesk_inference::ResourceAmounts::ZERO.with(
                recalldesk_inference::ResourceCategory::WorkerMemory,
                recalldesk_inference::ResourceBytes(1),
            ))
            .is_err()
    );
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn native_admission_denial_and_cleanup_quarantine() {
    use recalldesk_inference::{
        NativeRuntimeWorker, ResourceAmounts, ResourceBytes, ResourceCategory as Cat,
        ResourceLedger, ResourceLedgerLimits,
    };
    let _guard = native_lock();
    let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
    let held = ledger
        .reserve(ResourceAmounts::ZERO.with(Cat::WorkerMemory, ResourceBytes(512 * 1024 * 1024)))
        .unwrap();
    assert!(matches!(
        NativeRuntimeWorker::infer_synthetic_admitted(
            &[1., 2., 3., 4.],
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(3)
        ),
        Err(Error::ResourceExhausted)
    ));
    assert_eq!(
        ledger.snapshot().unwrap().current_total.0,
        512 * 1024 * 1024
    );
    drop(held);
    assert!(matches!(
        NativeRuntimeWorker::infer_synthetic_fixture_admitted(
            "forged-id",
            &[1., 2., 3., 4.],
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(15)
        ),
        Err(Error::IncompatibleModel)
    ));
    assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    assert!(matches!(
        NativeRuntimeWorker::infer_synthetic_fixture_admitted(
            "cleanup-failure",
            &[1., 2., 3., 4.],
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(15)
        ),
        Err(Error::CleanupUnconfirmed)
    ));
    assert_eq!(
        ledger.snapshot().unwrap().current.get(Cat::WorkerMemory).0,
        256 * 1024 * 1024
    );
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn model_tensor_input_and_forged_outputs_fail_closed() {
    let _guard = native_lock();
    let run = |input: &[f32]| {
        recalldesk_inference::NativeRuntimeWorker::infer_synthetic(
            input,
            &Cancellation::default(),
            Duration::from_secs(5),
        )
    };
    assert!(matches!(run(&[1., 2., 3.]), Err(Error::InvalidRequest(_))));
    assert!(matches!(
        run(&[f32::NAN, 0., 0., 0.]),
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        run(&[f32::INFINITY, 0., 0., 0.]),
        Err(Error::InvalidRequest(_))
    ));
    for (fixture, expected) in [
        ("forged-output", Error::InvalidEmbedding("tensor values")),
        ("forged-shape", Error::InvalidEmbedding("tensor metadata")),
        ("forged-id", Error::IncompatibleModel),
    ] {
        assert_eq!(
            recalldesk_inference::NativeRuntimeWorker::infer_synthetic_fixture(
                fixture,
                &[1., 2., 3., 4.],
                &Cancellation::default(),
                Duration::from_secs(15),
            ),
            Err(expected)
        );
    }
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn model_tensor_cancellation_timeout_and_cleanup() {
    let _guard = native_lock();
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::infer_synthetic(
            &[1., 2., 3., 4.],
            &cancelled,
            Duration::from_secs(1),
        ),
        Err(Error::Cancelled)
    );
    let cancellation = Cancellation::default();
    let signal = cancellation.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        signal.cancel();
    });
    let result = recalldesk_inference::NativeRuntimeWorker::infer_synthetic_fixture(
        "timeout",
        &[1., 2., 3., 4.],
        &cancellation,
        Duration::from_secs(5),
    );
    canceller.join().unwrap();
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::infer_synthetic_fixture(
            "timeout",
            &[1., 2., 3., 4.],
            &Cancellation::default(),
            Duration::from_millis(80),
        ),
        Err(Error::WorkerTimedOut)
    );
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::infer_synthetic_fixture(
            "cleanup-failure",
            &[1., 2., 3., 4.],
            &Cancellation::default(),
            Duration::from_secs(15),
        ),
        Err(Error::CleanupUnconfirmed)
    );
}

#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
#[test]
fn synthetic_model_probe_honors_cancellation_and_deadline() {
    let _guard = native_lock();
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
    let _guard = native_lock();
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
    let _guard = native_lock();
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
    let _guard = native_lock();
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
    assert_eq!(
        recalldesk_inference::NativeRuntimeWorker::infer_synthetic(
            &[1., 2., 3., 4.],
            &Cancellation::default(),
            Duration::from_secs(1),
        ),
        Err(Error::WorkerTrustRejected)
    );
}
