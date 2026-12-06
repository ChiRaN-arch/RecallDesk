#![cfg(all(windows, debug_assertions))]

use recalldesk_extractor::resources::ResourceScope;
use recalldesk_extractor::{
    AuthorizedSourceIdentity, DocumentFormat, ExtractionRequest, ExtractionState, JobId,
    JobManager, ParserRegistry, ResourceBudget,
    scheduling::{MonotonicClock, SchedulingConfig, SystemObservationProvider},
};
use recalldesk_inference::{
    Cancellation as InferenceCancellation, Error as InferenceError, NativeRuntimeWorker,
    ResourceAmounts, ResourceBytes, ResourceCategory as Cat, ResourceLedger, ResourceLedgerLimits,
    SyntheticInferenceWorker, TokenBatch,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
        },
    },
};

static ACCEPTANCE_LOCK: Mutex<()> = Mutex::new(());
const MIB: u64 = 1024 * 1024;

fn ledger(total_mib: u64) -> ResourceLedger {
    ResourceLedger::new(ResourceLedgerLimits {
        managed_total: ResourceBytes(total_mib * MIB),
        ..ResourceLedgerLimits::default()
    })
    .unwrap()
}

fn budget() -> ResourceBudget {
    let mut budget = ResourceBudget::default();
    budget.limits.max_worker_memory_bytes = 128 * MIB;
    budget.limits.max_ipc_request_bytes = MIB as u32;
    budget.limits.max_ipc_response_bytes = MIB as u32;
    budget.limits.max_segments = 16;
    budget.limits.parsing_duration = Duration::from_secs(8);
    budget
}

fn manager(ledger: &ResourceLedger) -> JobManager {
    JobManager::with_shared_ledger(
        budget(),
        ParserRegistry::new(),
        Some(PathBuf::from(env!(
            "CARGO_BIN_EXE_recalldesk-extractor-worker"
        ))),
        ledger.clone(),
        SchedulingConfig::default(),
        Box::new(SystemObservationProvider::default()),
        Arc::new(MonotonicClock::default()),
    )
    .unwrap()
}

fn request(id: u64, bytes: &[u8]) -> ExtractionRequest {
    ExtractionRequest {
        job_id: JobId(0),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: id as i64,
            observation_id: id,
        },
        format_hint: DocumentFormat::Synthetic,
        filename_hint: None,
        bytes: bytes.to_vec(),
    }
}

fn take(manager: &JobManager, id: JobId) -> Arc<recalldesk_extractor::job::ManagedResult> {
    let until = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(result) = manager.take_result(id) {
            return result;
        }
        assert!(Instant::now() < until, "extraction job did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[derive(Default)]
struct OsSample {
    extractor: usize,
    inference: usize,
    both: usize,
    parent_working_set: usize,
    child_working_set: usize,
    samples: usize,
}

fn working_set(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<usize> {
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let size = counters.cb;
    (unsafe { GetProcessMemoryInfo(handle, &mut counters, size) } != 0)
        .then_some(counters.WorkingSetSize)
}

fn sample_os() -> Option<OsSample> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut sample = OsSample {
        parent_working_set: working_set(unsafe { GetCurrentProcess() }).unwrap_or(0),
        ..Default::default()
    };
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while found {
        if entry.th32ParentProcessID == std::process::id() {
            let name_end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..name_end]).to_ascii_lowercase();
            let relevant = if name.starts_with("recalldesk-extractor-worker") {
                sample.extractor += 1;
                true
            } else if name.starts_with("recalldesk-inference-worker") {
                sample.inference += 1;
                true
            } else {
                false
            };
            if relevant {
                let process = unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                        0,
                        entry.th32ProcessID,
                    )
                };
                if !process.is_null() {
                    sample.child_working_set += working_set(process).unwrap_or(0);
                    unsafe { CloseHandle(process) };
                }
            }
        }
        found = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
    sample.both = sample.extractor + sample.inference;
    sample.samples = 1;
    Some(sample)
}

fn start_sampler(stop: Arc<AtomicBool>) -> std::thread::JoinHandle<OsSample> {
    std::thread::spawn(move || {
        let mut peak = OsSample::default();
        while !stop.load(Ordering::Acquire) {
            if let Some(sample) = sample_os() {
                peak.extractor = peak.extractor.max(sample.extractor);
                peak.inference = peak.inference.max(sample.inference);
                peak.both = peak.both.max(sample.both);
                peak.parent_working_set = peak.parent_working_set.max(sample.parent_working_set);
                peak.child_working_set = peak.child_working_set.max(sample.child_working_set);
                peak.samples += 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        peak
    })
}

#[test]
fn actual_mixed_workers_obey_shared_pressure_and_recover() {
    let _guard = ACCEPTANCE_LOCK.lock().unwrap();
    let ledger = ledger(700);
    let manager = manager(&ledger);
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = start_sampler(stop.clone());

    // Hold a real extraction worker while the contained ONNX worker runs.
    let blocker = manager.submit(request(1, b"timeout")).unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    while manager.scheduling_snapshot().unwrap().active_workers == 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    let inference_ledger = ledger.clone();
    let inference = std::thread::spawn(move || {
        NativeRuntimeWorker::infer_synthetic_fixture_admitted(
            "timeout",
            &[1., 2., 3., 4.],
            &inference_ledger,
            &InferenceCancellation::default(),
            Duration::from_secs(5),
        )
    });
    let until = Instant::now() + Duration::from_secs(4);
    while ledger.snapshot().unwrap().current.get(Cat::RuntimeMemory).0 == 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    let overlap = ledger.snapshot().unwrap();
    assert_eq!(
        overlap.current.get(Cat::WorkerMemory),
        ResourceBytes(384 * MIB)
    );
    assert!(overlap.current_total <= overlap.limits.managed_total);

    // The second native call must be rejected before it can launch a worker.
    assert!(matches!(
        NativeRuntimeWorker::infer_synthetic_admitted(
            &[1., 2., 3., 4.],
            &ledger,
            &InferenceCancellation::default(),
            Duration::from_secs(2),
        ),
        Err(InferenceError::ResourceExhausted)
    ));
    assert_eq!(
        ledger.snapshot().unwrap().current.get(Cat::WorkerMemory),
        ResourceBytes(384 * MIB)
    );
    let aggregate = ledger
        .reserve(ResourceAmounts::ZERO.with(Cat::ActiveInput, ResourceBytes(60 * MIB)))
        .err()
        .unwrap();
    assert!(matches!(
        aggregate,
        recalldesk_extractor::resources::ResourceError::LimitExceeded {
            scope: ResourceScope::ManagedTotal,
            ..
        }
    ));
    let category = ledger
        .reserve(ResourceAmounts::ZERO.with(Cat::RuntimeMemory, ResourceBytes(1)))
        .err()
        .unwrap();
    assert!(matches!(
        category,
        recalldesk_extractor::resources::ResourceError::LimitExceeded {
            scope: ResourceScope::Category(Cat::RuntimeMemory),
            ..
        }
    ));
    let pressure = ledger.snapshot().unwrap();
    assert!(pressure.rejected_operations >= 3);
    assert_eq!(pressure.current, overlap.current);
    assert_eq!(
        inference.join().unwrap().err(),
        Some(InferenceError::WorkerTimedOut)
    );
    assert!(manager.cancel(blocker));
    assert_eq!(take(&manager, blocker).state, ExtractionState::Cancelled);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));

    let started = Instant::now();
    let mut latency_ms = Vec::new();
    let mut extracted = Vec::new();
    let mut inferred = Vec::new();
    for index in 0..4 {
        let submitted = Instant::now();
        let id = manager
            .submit(request(10 + index, b"shared synthetic extraction"))
            .unwrap();
        let inference_ledger = ledger.clone();
        let inference = std::thread::spawn(move || {
            NativeRuntimeWorker::infer_synthetic_admitted(
                &[1., 2., 3., 4.],
                &inference_ledger,
                &InferenceCancellation::default(),
                Duration::from_secs(15),
            )
        });
        let extraction = take(&manager, id);
        assert_eq!(extraction.state, ExtractionState::Completed);
        extracted.push(extraction);
        let result = inference.join().unwrap().unwrap();
        assert_eq!(*result, [2., 4., 6., 8.]);
        inferred.push(result);
        latency_ms.push(submitted.elapsed().as_millis());
    }
    let elapsed = started.elapsed();
    assert_eq!(extracted.len() + inferred.len(), 8);
    let retained = ledger.snapshot().unwrap();
    assert_eq!(
        retained.current_total,
        retained.current.get(Cat::RetainedResults)
    );
    assert!(retained.current_total.0 > 0);
    let shared_result = extracted[0].clone();
    drop(extracted);
    assert!(
        ledger
            .snapshot()
            .unwrap()
            .current
            .get(Cat::RetainedResults)
            .0
            > 16
    );
    drop(shared_result);
    drop(inferred);
    manager.shutdown();
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    stop.store(true, Ordering::Release);
    let os = sampler.join().unwrap();
    assert!(os.samples > 0 && os.parent_working_set > 0);
    assert!(
        os.extractor >= 1 && os.inference >= 1 && os.both >= 2,
        "OS sampler missed worker overlap"
    );
    assert_eq!(os.both, 2, "denied admission must not spawn another worker");
    latency_ms.sort_unstable();
    let peak = ledger.snapshot().unwrap();
    eprintln!(
        "C.3 mixed: operations=8 elapsed_ms={} throughput_ops_s={:.2} pair_p50_ms={} pair_p95_ms={} reservation_peak_total_bytes={} reservation_peak_worker_bytes={} os_peak_workers={} os_peak_parent_ws_bytes={} os_peak_child_ws_sum_bytes={} os_samples={}",
        elapsed.as_millis(),
        8.0 / elapsed.as_secs_f64(),
        latency_ms[2],
        latency_ms[3],
        peak.high_water_total.0,
        peak.high_water.get(Cat::WorkerMemory).0,
        os.both,
        os.parent_working_set,
        os.child_working_set,
        os.samples
    );
}

#[test]
fn failures_release_or_quarantine_without_accounting_bypass() {
    let _guard = ACCEPTANCE_LOCK.lock().unwrap();
    let ledger = ledger(600);
    let extractor = manager(&ledger);
    let crashed = take(
        &extractor,
        extractor.submit(request(100, b"crash")).unwrap(),
    );
    assert_eq!(crashed.state, ExtractionState::ParserFailed);
    drop(crashed);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    extractor.shutdown();
    let batch = TokenBatch {
        token_ids: vec![vec![1, 2, 3]],
    };
    for mode in ["crash", "forged-id", "timeout"] {
        let deadline = if mode == "timeout" {
            Duration::from_millis(80)
        } else {
            Duration::from_secs(3)
        };
        assert!(
            SyntheticInferenceWorker::infer_fixture_admitted(
                mode,
                &batch,
                &ledger,
                &InferenceCancellation::default(),
                deadline
            )
            .is_err()
        );
        assert_eq!(
            ledger.snapshot().unwrap().current_total,
            ResourceBytes(0),
            "{mode}"
        );
    }
    let cancelled = InferenceCancellation::default();
    let signal = cancelled.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        signal.cancel();
    });
    assert!(matches!(
        SyntheticInferenceWorker::infer_fixture_admitted(
            "timeout",
            &batch,
            &ledger,
            &cancelled,
            Duration::from_secs(3)
        ),
        Err(InferenceError::Cancelled)
    ));
    canceller.join().unwrap();
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    let managed = NativeRuntimeWorker::infer_synthetic_admitted(
        &[1., 2., 3., 4.],
        &ledger,
        &InferenceCancellation::default(),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(
        ledger.snapshot().unwrap().current.get(Cat::RetainedResults),
        ResourceBytes(16)
    );
    drop(managed);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    assert!(matches!(
        NativeRuntimeWorker::infer_synthetic_fixture_admitted(
            "cleanup-failure",
            &[1., 2., 3., 4.],
            &ledger,
            &InferenceCancellation::default(),
            Duration::from_secs(15)
        ),
        Err(InferenceError::CleanupUnconfirmed)
    ));
    let quarantined = ledger.snapshot().unwrap();
    assert_eq!(
        quarantined.current.get(Cat::WorkerMemory),
        ResourceBytes(256 * MIB)
    );
    assert!(quarantined.current_total.0 > 512 * MIB);
    assert!(matches!(
        NativeRuntimeWorker::infer_synthetic_admitted(
            &[1., 2., 3., 4.],
            &ledger,
            &InferenceCancellation::default(),
            Duration::from_secs(2)
        ),
        Err(InferenceError::ResourceExhausted)
    ));
    assert_eq!(ledger.snapshot().unwrap().current, quarantined.current);
}
