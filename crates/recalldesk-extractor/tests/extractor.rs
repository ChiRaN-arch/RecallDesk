#![cfg(debug_assertions)]

use recalldesk_extractor::{
    AuthorizedSourceIdentity, Cancellation, DocumentFormat, ExtractionFailure, ExtractionRequest,
    ExtractionState, IpcError, IpcMessage, JobManager, Parser, ParserCapabilities, ParserRegistry,
    ResourceBudget, SyntheticEchoParser,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn source() -> AuthorizedSourceIdentity {
    AuthorizedSourceIdentity {
        root_id: 1,
        file_id: 2,
        observation_id: 3,
    }
}

fn request(bytes: &[u8]) -> ExtractionRequest {
    ExtractionRequest {
        job_id: recalldesk_extractor::JobId(0),
        source: source(),
        format_hint: DocumentFormat::Synthetic,
        filename_hint: None,
        bytes: bytes.to_vec(),
    }
}

fn wait(manager: &JobManager, id: recalldesk_extractor::JobId) -> recalldesk_extractor::JobStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = manager.status(id)
            && status.result.is_some()
        {
            return status;
        }
        if Instant::now() >= deadline {
            panic!("job did not finish");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Clone)]
struct DuplicateSyntheticParser;

impl Parser for DuplicateSyntheticParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "synthetic-echo".into(),
            version: 1,
            formats: vec![DocumentFormat::Synthetic],
        }
    }
    fn extract(
        &self,
        request: &ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &Cancellation,
    ) -> recalldesk_extractor::ExtractionResult {
        SyntheticEchoParser.extract(request, budget, cancellation)
    }
}

#[test]
fn registry_registration_selection_and_duplicate_rejection() {
    let mut registry = ParserRegistry::new();
    registry.register(Box::new(SyntheticEchoParser)).unwrap();
    assert!(
        registry
            .register(Box::new(DuplicateSyntheticParser))
            .is_err()
    );
    assert_eq!(
        registry
            .select(DocumentFormat::Synthetic)
            .unwrap()
            .capabilities()
            .name,
        "synthetic-echo"
    );
    assert!(registry.select(DocumentFormat::Pdf).is_none());
}

#[test]
fn unsupported_and_partial_structured_results() {
    let registry = ParserRegistry::new();
    let budget = ResourceBudget::default();
    let unsupported = registry.extract(&request(b"unsupported"), &budget, &Cancellation::default());
    assert_eq!(unsupported.state, ExtractionState::Unsupported);
    assert_eq!(
        unsupported.failure,
        Some(ExtractionFailure::UnsupportedFormat)
    );

    let mut registry = ParserRegistry::new();
    registry.register(Box::new(SyntheticEchoParser)).unwrap();
    let completed = registry.extract(
        &request(b"synthetic data"),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(completed.state, ExtractionState::Completed);
    assert_eq!(completed.segments.len(), 1);
}

#[test]
fn output_and_invalid_resource_limits_are_structured() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1024;
    let mut registry = ParserRegistry::new();
    registry.register(Box::new(SyntheticEchoParser)).unwrap();
    let bytes = vec![b'x'; 2048];
    let result = registry.extract(&request(&bytes), &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
    assert_eq!(
        result.failure,
        Some(ExtractionFailure::ResourceLimitExceeded)
    );

    budget.limits.max_output_text_bytes = 1024;
    budget.limits.max_input_bytes = 1024;
    let result = registry.extract(&request(&bytes), &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);

    let mut invalid = ResourceBudget::default();
    invalid.limits.max_concurrent_jobs = 0;
    assert!(invalid.validate().is_err());
}

#[test]
fn ipc_rejects_malformed_oversized_and_invalid_versions() {
    let budget = ResourceBudget::default();
    let frame = recalldesk_extractor::ipc::encode_message(
        &IpcMessage::Request(request(b"synthetic")),
        budget.limits.max_ipc_request_bytes,
    )
    .unwrap();
    assert_eq!(
        recalldesk_extractor::ipc::decode_message(&frame, budget.limits.max_ipc_request_bytes,)
            .unwrap(),
        IpcMessage::Request(request(b"synthetic"))
    );
    assert!(matches!(
        recalldesk_extractor::ipc::decode_message(&[], 1024),
        Err(IpcError::MalformedMessage)
    ));
    assert!(matches!(
        recalldesk_extractor::ipc::encode_message(
            &IpcMessage::Request(request(&vec![b'x'; 4096])),
            1024,
        ),
        Err(IpcError::OversizedMessage)
    ));
    let mut invalid = frame.clone();
    invalid[4..8].copy_from_slice(&99u32.to_le_bytes());
    assert!(matches!(
        recalldesk_extractor::ipc::decode_message(&invalid, budget.limits.max_ipc_request_bytes,),
        Err(IpcError::InvalidProtocolVersion)
    ));
}

#[test]
fn queue_saturation_and_cancelled_jobs_are_bounded() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_concurrent_jobs = 1;
    budget.limits.max_queued_jobs = 1;
    budget.limits.parsing_duration = Duration::from_secs(3);
    let executable = worker_executable();
    let manager = JobManager::new(budget.clone(), ParserRegistry::new(), Some(executable)).unwrap();

    let first = manager.submit(request(b"timeout")).unwrap();
    let second = manager.submit(request(b"synthetic")).unwrap();
    assert!(manager.cancel(second));
    assert_eq!(
        manager.status(second).unwrap().state,
        ExtractionState::Cancelled
    );
    let replacement = manager.submit(request(b"synthetic")).unwrap();
    assert!(manager.submit(request(b"synthetic")).is_err());
    let replacement_status = wait(&manager, replacement);
    assert_eq!(replacement_status.state, ExtractionState::Completed);

    let first_status = wait(&manager, first);
    assert!(matches!(
        first_status.state,
        ExtractionState::TimedOut | ExtractionState::Cancelled
    ));
}

#[test]
fn worker_timeout_crash_cancel_and_partial_results() {
    let mut budget = ResourceBudget::default();
    budget.limits.parsing_duration = Duration::from_millis(100);
    let executable = worker_executable();

    let manager = JobManager::new(
        budget.clone(),
        ParserRegistry::new(),
        Some(executable.clone()),
    )
    .unwrap();
    let timeout = wait(&manager, manager.submit(request(b"timeout")).unwrap());
    assert_eq!(timeout.state, ExtractionState::TimedOut);
    manager.shutdown();

    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::new(),
        Some(executable.clone()),
    )
    .unwrap();
    let crash = wait(&manager, manager.submit(request(b"crash")).unwrap());
    assert!(matches!(crash.state, ExtractionState::ParserFailed));

    let partial = wait(&manager, manager.submit(request(b"partial")).unwrap());
    assert_eq!(partial.state, ExtractionState::Partial);
    manager.shutdown();

    let cancel_manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::new(),
        Some(executable),
    )
    .unwrap();
    let active = cancel_manager.submit(request(b"timeout")).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(cancel_manager.cancel(active));
    let cancelled = wait(&cancel_manager, active);
    assert_eq!(cancelled.state, ExtractionState::Cancelled);

    cancel_manager.shutdown();
}

#[cfg(windows)]
#[test]
fn confirmed_worker_failure_releases_managed_reservation() {
    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::new(),
        Some(worker_executable()),
    )
    .unwrap();
    let id = manager.submit(request(b"crash")).unwrap();
    let status = wait(&manager, id);
    assert_eq!(status.state, ExtractionState::ParserFailed);
    drop(status);
    let result = manager.take_result(id).unwrap();
    drop(result);
    assert_eq!(manager.resource_snapshot().unwrap().current_total.0, 0);
}

#[test]
fn synthetic_original_file_is_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("synthetic.txt");
    std::fs::write(&file, b"original synthetic").unwrap();
    let budget = ResourceBudget::default();
    let mut registry = ParserRegistry::new();
    registry.register(Box::new(SyntheticEchoParser)).unwrap();
    let _ = registry.extract(&request(b"input"), &budget, &Cancellation::default());
    assert_eq!(std::fs::read(&file).unwrap(), b"original synthetic");
}

fn worker_executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"))
}

fn fixture(mode: &str, budget: &ResourceBudget) -> recalldesk_extractor::SpawnedWorker {
    recalldesk_extractor::SpawnedWorker::spawn_synthetic_fixture(&worker_executable(), budget, mode)
        .unwrap()
}
#[cfg(windows)]
#[test]
fn contained_worker_uses_controlled_environment_and_directory() {
    let budget = ResourceBudget::default();
    let mut worker = fixture("trust-probe", &budget);
    let result = worker.send_request(
        &request(b"synthetic"),
        &budget,
        &Cancellation::default(),
        Duration::from_secs(3),
    );
    assert_eq!(
        result
            .unwrap_or_else(|e| panic!("{e:?}; process status {:?}", worker.try_wait()))
            .state,
        ExtractionState::Completed
    );
}
#[test]
fn blocked_stdin_has_a_deadline_and_cancellation_and_is_reaped() {
    let budget = ResourceBudget::default();
    let mut input = request(&vec![b'x'; 256 * 1024]);
    input.job_id = recalldesk_extractor::JobId(17);
    for cancel in [false, true] {
        let mut worker = fixture("never-read", &budget);
        let token = Cancellation::default();
        let trigger = token.clone();
        let handle = std::thread::spawn(move || {
            if cancel {
                std::thread::sleep(Duration::from_millis(40));
                trigger.cancel();
            }
        });
        let started = Instant::now();
        let result = worker.send_request(&input, &budget, &token, Duration::from_millis(200));
        assert_eq!(
            result.unwrap_err(),
            if cancel {
                ExtractionFailure::Cancelled
            } else {
                ExtractionFailure::TimedOut
            }
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(worker.try_wait().is_some());
        handle.join().unwrap();
    }
}
#[test]
fn incomplete_stdout_and_hold_open_cannot_stall_cleanup() {
    let budget = ResourceBudget::default();
    for mode in ["incomplete", "hold-open", "stderr"] {
        let mut worker = fixture(mode, &budget);
        let started = Instant::now();
        let result = worker.send_request(
            &request(b"synthetic"),
            &budget,
            &Cancellation::default(),
            Duration::from_millis(200),
        );
        if mode == "incomplete" {
            assert_eq!(result.unwrap_err(), ExtractionFailure::TimedOut);
        } else {
            assert_eq!(result.unwrap().state, ExtractionState::Completed);
        }
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(worker.try_wait().is_some());
    }
}
#[test]
fn parent_rejects_forged_and_oversized_worker_responses() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1024;
    for (mode, expected) in [
        ("wrong-id", ExtractionFailure::IpcProtocol),
        ("bad-stats", ExtractionFailure::IpcProtocol),
        ("bad-state", ExtractionFailure::IpcProtocol),
        ("large-text", ExtractionFailure::ResourceLimitExceeded),
        ("oversized", ExtractionFailure::ResourceLimitExceeded),
        ("invalid-version", ExtractionFailure::IpcProtocol),
    ] {
        let mut worker = fixture(mode, &budget);
        assert_eq!(
            worker
                .send_request(
                    &request(b"synthetic"),
                    &budget,
                    &Cancellation::default(),
                    Duration::from_secs(2)
                )
                .unwrap_err(),
            expected,
            "{mode}"
        );
        assert!(worker.try_wait().is_some());
    }
}
#[test]
fn truncated_frames_are_rejected_by_parent_and_worker() {
    let budget = ResourceBudget::default();
    let mut worker = fixture("truncated", &budget);
    assert!(
        worker
            .send_request(
                &request(b"x"),
                &budget,
                &Cancellation::default(),
                Duration::from_secs(1)
            )
            .is_err()
    );
    let mut frame =
        recalldesk_extractor::ipc::encode_message(&IpcMessage::Request(request(b"x")), 1024)
            .unwrap();
    frame.pop();
    assert!(recalldesk_extractor::ipc::decode_message(&frame, 1024).is_err());
    assert!(
        recalldesk_extractor::worker::run_synthetic_worker(
            std::io::Cursor::new(frame),
            Vec::new(),
            &budget
        )
        .is_err()
    );
    let mut header = Vec::new();
    header.extend_from_slice(&u32::MAX.to_le_bytes());
    header.extend_from_slice(&recalldesk_extractor::PROTOCOL_VERSION.to_le_bytes());
    assert_eq!(
        recalldesk_extractor::ipc::read_frame(&mut std::io::Cursor::new(header), 1024).unwrap_err(),
        IpcError::OversizedMessage
    );
}
#[test]
fn repeated_results_are_consumed_and_retention_is_bounded() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_retained_results = 2;
    let mut registry = ParserRegistry::new();
    registry.register(Box::new(SyntheticEchoParser)).unwrap();
    let manager = JobManager::new(budget, registry, Some(worker_executable())).unwrap();
    let mut previous = 0;
    for _ in 0..100 {
        let id = manager.submit(request(b"synthetic")).unwrap();
        assert!(id.0 > previous);
        previous = id.0;
        let status = wait(&manager, id);
        assert_eq!(status.result.unwrap().job_id, id);
        assert_eq!(
            manager.take_result(id).unwrap().state,
            ExtractionState::Completed
        );
        assert!(manager.take_result(id).is_none());
        assert!(manager.status(id).is_none());
        assert_eq!(manager.retained_job_count(), 0);
        // Let the completed thread publish its exit before the next admission.
        std::thread::sleep(Duration::from_millis(1));
    }
    let a = manager.submit(request(b"a")).unwrap();
    wait(&manager, a);
    let b = manager.submit(request(b"b")).unwrap();
    wait(&manager, b);
    assert!(manager.submit(request(b"c")).is_err());
    assert_eq!(manager.retained_job_count(), 2);
    manager.take_result(a).unwrap();
    let c = manager.submit(request(b"c")).unwrap();
    wait(&manager, c);
    manager.shutdown();
}
#[test]
fn concurrent_submit_cancel_and_shutdown_preserve_association() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_concurrent_jobs = 2;
    budget.limits.max_queued_jobs = 16;
    budget.limits.parsing_duration = Duration::from_secs(2);
    let manager =
        JobManager::new(budget, ParserRegistry::new(), Some(worker_executable())).unwrap();
    let mut threads = Vec::new();
    // Keep the first two workers active until every submit has been admitted;
    // cancellation can otherwise publish completion before its thread exits,
    // where bounded admission may legitimately reject a replacement thread.
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(13));
    for _ in 0..12 {
        let manager = manager.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            let id = manager.submit(request(b"timeout")).unwrap();
            barrier.wait();
            assert!(manager.cancel(id));
            id
        }));
    }
    barrier.wait();
    let ids: std::collections::BTreeSet<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(ids.len(), 12);
    for id in ids {
        assert_eq!(wait(&manager, id).result.unwrap().job_id, id);
        manager.take_result(id).unwrap();
    }
    let active = manager.submit(request(b"timeout")).unwrap();
    let queued = manager.submit(request(b"timeout")).unwrap();
    let extra = manager.submit(request(b"timeout")).unwrap();
    let started = Instant::now();
    manager.shutdown();
    assert!(started.elapsed() < Duration::from_secs(2));
    for id in [active, queued, extra] {
        assert_eq!(wait(&manager, id).state, ExtractionState::Cancelled);
    }
    assert!(manager.submit(request(b"after shutdown")).is_err());
}
#[test]
fn resource_contract_new_limits_and_serialization_expansion() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_retained_results = 0;
    assert!(budget.validate().is_err());
    budget.limits.max_retained_results = 129;
    assert!(budget.validate().is_err());
    budget.limits.max_retained_results = 32;
    budget.limits.max_worker_memory_bytes = 1;
    assert!(budget.validate().is_err());
    budget.limits.max_worker_memory_bytes = 1024 * 1024 * 1024 + 1;
    assert!(budget.validate().is_err());
    budget = ResourceBudget::default();
    budget.limits.max_ipc_request_bytes = 1024;
    let manager =
        JobManager::new(budget, ParserRegistry::new(), Some(worker_executable())).unwrap();
    // JSON byte arrays expand beyond raw input bytes.
    assert!(manager.submit(request(&vec![255; 512])).is_err());
    assert_eq!(manager.retained_job_count(), 0);
}
#[test]
fn job_manager_rejects_dispatch_without_an_isolated_worker() {
    assert!(JobManager::new(ResourceBudget::default(), ParserRegistry::new(), None).is_err());
}
#[cfg(windows)]
#[test]
fn job_object_rejects_child_process_creation() {
    let budget = ResourceBudget::default();
    let mut worker = fixture("child-attempt", &budget);
    let result = worker
        .send_request(
            &request(b"synthetic"),
            &budget,
            &Cancellation::default(),
            Duration::from_secs(2),
        )
        .unwrap();
    assert_eq!(result.state, ExtractionState::Completed);
    assert!(worker.try_wait().is_some());
}

#[test]
fn shutdown_racing_submission_rejects_or_cancels_every_request() {
    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::new(),
        Some(worker_executable()),
    )
    .unwrap();
    let active = manager.submit(request(b"timeout")).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(5));
    let mut threads = Vec::new();
    for _ in 0..4 {
        let manager = manager.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            manager.submit(request(b"timeout"))
        }));
    }
    barrier.wait();
    manager.shutdown();
    assert_eq!(wait(&manager, active).state, ExtractionState::Cancelled);
    for thread in threads {
        if let Ok(id) = thread.join().unwrap() {
            assert_eq!(wait(&manager, id).state, ExtractionState::Cancelled);
        }
    }
    assert!(manager.submit(request(b"late")).is_err());
}
#[test]
fn worker_limits_are_propagated_instead_of_using_worker_defaults() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1024;
    let mut worker =
        recalldesk_extractor::SpawnedWorker::spawn_with_budget(&worker_executable(), &budget)
            .unwrap();
    let result = worker
        .send_request(
            &request(&vec![b'x'; 2048]),
            &budget,
            &Cancellation::default(),
            Duration::from_secs(2),
        )
        .unwrap();
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
    assert_eq!(result.statistics.output_text_bytes, 0);
}

#[test]
fn adaptive_pressure_stress_dispatches_two_contained_workers() {
    use recalldesk_extractor::{resources::AggregateResourceLimits, scheduling::*};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    };
    struct Clock(AtomicU64);
    impl SchedulingClock for Clock {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.load(Ordering::SeqCst))
        }
    }
    struct Provider(Arc<Mutex<Observations>>);
    impl ObservationProvider for Provider {
        fn observe(&mut self) -> Observations {
            *self.0.lock().unwrap()
        }
    }
    let observations = Arc::new(Mutex::new(Observations {
        available_memory: Observation::Known(1),
        total_memory: Observation::Known(16 * 1024 * 1024 * 1024),
        cpu_percent: Observation::Known(20),
        logical_processors: Observation::Known(8),
        power: Observation::Known(PowerSource::Ac),
        battery_saver: Observation::Known(false),
    }));
    let clock = Arc::new(Clock(AtomicU64::new(0)));
    let mut budget = ResourceBudget::default();
    budget.limits.max_concurrent_jobs = 2;
    budget.limits.max_queued_jobs = 2;
    budget.limits.max_ipc_request_bytes = 1024 * 1024;
    budget.limits.max_ipc_response_bytes = 1024 * 1024;
    budget.limits.parsing_duration = Duration::from_secs(15);
    let manager = JobManager::with_scheduling(
        budget.clone(),
        ParserRegistry::new(),
        Some(worker_executable()),
        AggregateResourceLimits::default(),
        SchedulingConfig {
            mode: SchedulingMode::Adaptive,
            ..SchedulingConfig::default()
        },
        Box::new(Provider(observations.clone())),
        clock.clone(),
    )
    .unwrap();
    let queued = manager
        .submit(request(b"timeout under simulated pressure"))
        .unwrap();
    assert_eq!(
        manager.status(queued).unwrap().state,
        ExtractionState::Queued
    );
    observations.lock().unwrap().available_memory = Observation::Known(8 * 1024 * 1024 * 1024);
    clock.0.store(1, Ordering::SeqCst);
    assert_eq!(manager.scheduling_snapshot().unwrap().target, 0);
    clock.0.store(11, Ordering::SeqCst);
    assert_eq!(manager.scheduling_snapshot().unwrap().target, 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    while manager.scheduling_snapshot().unwrap().active_workers < 1 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    clock.0.store(21, Ordering::SeqCst);
    assert_eq!(manager.scheduling_snapshot().unwrap().target, 2);
    let second = manager
        .submit(request(b"timeout under simulated pressure"))
        .unwrap();
    let ids = [queued, second];
    let concurrency_deadline = Instant::now() + Duration::from_secs(5);
    while manager.scheduling_snapshot().unwrap().active_workers < 2 {
        assert!(Instant::now() < concurrency_deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let snapshot = manager.resource_snapshot().unwrap();
    assert_eq!(
        snapshot
            .high_water
            .get(recalldesk_extractor::resources::ResourceCategory::WorkerMemory)
            .0,
        2 * budget.limits.max_worker_memory_bytes
    );
    eprintln!(
        "G6 adaptive: active_peak=2 worker_memory_reserved_bytes={} recovered_queued_jobs=1",
        snapshot
            .high_water
            .get(recalldesk_extractor::resources::ResourceCategory::WorkerMemory)
            .0
    );
    for id in ids {
        let deadline = Instant::now() + Duration::from_secs(12);
        let status = loop {
            if let Some(status) = manager.status(id)
                && status.result.is_some()
            {
                break status;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(status.state, ExtractionState::Completed);
        drop(status);
        drop(manager.take_result(id).unwrap());
    }
    assert_eq!(manager.resource_snapshot().unwrap().current_total.0, 0);
    manager.shutdown();
}

#[test]
fn repeated_isolated_crash_timeout_and_cancel_release_reservations() {
    let executable = worker_executable();
    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::new(),
        Some(executable),
    )
    .unwrap();
    for _ in 0..3 {
        let id = manager.submit(request(b"crash")).unwrap();
        let status = wait(&manager, id);
        assert_eq!(status.state, ExtractionState::ParserFailed);
        drop(status);
        drop(manager.take_result(id).unwrap());
        assert_eq!(manager.resource_snapshot().unwrap().current_total.0, 0);
    }
    for _ in 0..3 {
        let id = manager.submit(request(b"timeout")).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(manager.cancel(id));
        let status = wait(&manager, id);
        assert_eq!(status.state, ExtractionState::Cancelled);
        drop(status);
        drop(manager.take_result(id).unwrap());
        assert_eq!(manager.resource_snapshot().unwrap().current_total.0, 0);
    }
    manager.shutdown();

    let mut budget = ResourceBudget::default();
    budget.limits.parsing_duration = Duration::from_millis(100);
    let timeout_manager =
        JobManager::new(budget, ParserRegistry::new(), Some(worker_executable())).unwrap();
    for _ in 0..3 {
        let id = timeout_manager.submit(request(b"timeout")).unwrap();
        let status = wait(&timeout_manager, id);
        assert_eq!(status.state, ExtractionState::TimedOut);
        drop(status);
        drop(timeout_manager.take_result(id).unwrap());
        assert_eq!(
            timeout_manager.resource_snapshot().unwrap().current_total.0,
            0
        );
    }
    timeout_manager.shutdown();
}
