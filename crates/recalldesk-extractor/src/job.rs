use crate::{
    Cancellation, ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState,
    ExtractionStatistics, ParserRegistry,
};
use recalldesk_database::ResourceBudget;
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobStatus {
    pub id: crate::JobId,
    pub state: ExtractionState,
    pub result: Option<ExtractionResult>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    pub status: JobStatus,
}
struct Inner {
    budget: ResourceBudget,
    registry: ParserRegistry,
    state: Mutex<JobState>,
    worker_executable: Option<PathBuf>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}
struct JobState {
    next_id: u64,
    jobs: BTreeMap<crate::JobId, JobRecord>,
    queue: VecDeque<ExtractionRequest>,
    cancellations: BTreeMap<crate::JobId, Cancellation>,
    shutting_down: bool,
}
#[derive(Clone)]
pub struct JobManager {
    inner: Arc<Inner>,
    _owners: Arc<ManagerOwner>,
}
struct ManagerOwner(Arc<Inner>);
impl Drop for ManagerOwner {
    fn drop(&mut self) {
        shutdown_inner(&self.0);
    }
}
impl JobManager {
    pub fn new(
        budget: ResourceBudget,
        registry: ParserRegistry,
        worker_executable: Option<PathBuf>,
    ) -> Result<Self, &'static str> {
        budget.validate().map_err(|_| "invalid resource budget")?;
        if let Some(path) = &worker_executable {
            crate::worker::validate_executable(path).map_err(|_| "untrusted worker path")?;
        }
        let inner = Arc::new(Inner {
            budget,
            registry,
            state: Mutex::new(JobState {
                next_id: 1,
                jobs: BTreeMap::new(),
                queue: VecDeque::new(),
                cancellations: BTreeMap::new(),
                shutting_down: false,
            }),
            worker_executable,
            threads: Mutex::new(Vec::new()),
        });
        Ok(Self {
            _owners: Arc::new(ManagerOwner(inner.clone())),
            inner,
        })
    }
    pub fn submit(&self, mut request: ExtractionRequest) -> Result<crate::JobId, &'static str> {
        self.inner
            .budget
            .reject_input_size(request.bytes.len() as u64)
            .map_err(|_| "input exceeds resource budget")?;
        if request
            .filename_hint
            .as_ref()
            .is_some_and(|name| name.len() > 4096)
        {
            return Err("filename hint exceeds limit");
        }
        // Validate serialized expansion before admission; reserve enough digits for any ID.
        request.job_id = crate::JobId(u64::MAX);
        crate::ipc::encode_request(&request, self.inner.budget.limits.max_ipc_request_bytes)
            .map_err(|_| "input exceeds IPC request limit")?;
        request.bytes.shrink_to_fit();
        if let Some(name) = &mut request.filename_hint {
            name.shrink_to_fit();
        }
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| "job manager unavailable")?;
        if state.shutting_down {
            return Err("job manager is shutting down");
        }
        // Reserve a terminal-result slot for every accepted job. Never evict silently.
        if state.jobs.len() >= usize::from(self.inner.budget.limits.max_retained_results) {
            return Err("consume completed results before submitting");
        }
        let start = state.cancellations.len() < self.max_concurrent_jobs();
        if !start && state.queue.len() >= self.max_queued_jobs() {
            return Err("job queue is full");
        }
        let id = crate::JobId(state.next_id);
        state.next_id = state.next_id.checked_add(1).ok_or("job ID exhausted")?;
        request.job_id = id;
        state.jobs.insert(
            id,
            JobRecord {
                status: JobStatus {
                    id,
                    state: if start {
                        ExtractionState::Running
                    } else {
                        ExtractionState::Queued
                    },
                    result: None,
                },
            },
        );
        if start {
            let cancellation = Cancellation::default();
            state.cancellations.insert(id, cancellation.clone());
            // State -> threads is the only nested lock order. Publish the handle before
            // shutdown can observe the active reservation.
            let mut threads = self
                .inner
                .threads
                .lock()
                .map_err(|_| "job manager unavailable")?;
            let mut index = 0;
            while index < threads.len() {
                if threads[index].is_finished() {
                    let _ = threads.swap_remove(index).join();
                } else {
                    index += 1;
                }
            }
            if threads.len() >= self.max_concurrent_jobs() {
                state.cancellations.remove(&id);
                state.jobs.remove(&id);
                return Err("previous extraction thread is still stopping");
            }
            let inner = self.inner.clone();
            match std::thread::Builder::new()
                .name("extraction-job".into())
                .spawn(move || run_jobs(inner, request, cancellation))
            {
                Ok(handle) => threads.push(handle),
                Err(_) => {
                    state.cancellations.remove(&id);
                    state.jobs.remove(&id);
                    return Err("cannot start extraction thread");
                }
            }
        } else {
            state.queue.push_back(request);
        }
        Ok(id)
    }
    pub fn status(&self, id: crate::JobId) -> Option<JobStatus> {
        self.inner
            .state
            .lock()
            .ok()?
            .jobs
            .get(&id)
            .map(|record| record.status.clone())
    }
    /// Move the completed result out and release its admission slot. Active jobs cannot be removed.
    pub fn take_result(&self, id: crate::JobId) -> Option<ExtractionResult> {
        let mut state = self.inner.state.lock().ok()?;
        state.jobs.get(&id)?.status.result.as_ref()?;
        state.jobs.remove(&id)?.status.result
    }
    pub fn retained_job_count(&self) -> usize {
        self.inner.state.lock().map_or(0, |state| state.jobs.len())
    }
    pub fn cancel(&self, id: crate::JobId) -> bool {
        let Ok(mut state) = self.inner.state.lock() else {
            return false;
        };
        if let Some(token) = state.cancellations.get(&id) {
            token.cancel();
            return true;
        }
        let Some(index) = state.queue.iter().position(|request| request.job_id == id) else {
            return false;
        };
        state.queue.remove(index);
        if let Some(record) = state.jobs.get_mut(&id) {
            record.status.state = ExtractionState::Cancelled;
            record.status.result = Some(extraction_failure(id, ExtractionFailure::Cancelled));
        }
        true
    }
    /// Stops admission and cancels work. Joins finished threads only; arbitrary
    /// in-process parser code is cooperative and cannot safely be killed.
    pub fn shutdown(&self) -> usize {
        shutdown_inner(&self.inner)
    }
    pub fn max_queued_jobs(&self) -> usize {
        usize::from(self.inner.budget.limits.max_queued_jobs)
    }
    pub fn max_concurrent_jobs(&self) -> usize {
        usize::from(self.inner.budget.limits.max_concurrent_jobs)
    }
}
fn shutdown_inner(inner: &Arc<Inner>) -> usize {
    let Ok(mut state) = inner.state.lock() else {
        return 0;
    };
    state.shutting_down = true;
    let stopped = state.queue.len() + state.cancellations.len();
    while let Some(request) = state.queue.pop_front() {
        if let Some(record) = state.jobs.get_mut(&request.job_id) {
            record.status.state = ExtractionState::Cancelled;
            record.status.result = Some(extraction_failure(
                request.job_id,
                ExtractionFailure::Cancelled,
            ));
        }
    }
    for token in state.cancellations.values() {
        token.cancel();
    }
    drop(state);
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let Ok(mut threads) = inner.threads.lock() else {
            break;
        };
        let mut index = 0;
        while index < threads.len() {
            if threads[index].is_finished() {
                let _ = threads.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
        if threads.is_empty() || Instant::now() >= deadline {
            break;
        }
        drop(threads);
        std::thread::sleep(Duration::from_millis(5));
    }
    stopped
}
fn run_jobs(inner: Arc<Inner>, mut request: ExtractionRequest, mut cancellation: Cancellation) {
    loop {
        let id = request.job_id;
        let started = Instant::now();
        let execution = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if cancellation.is_cancelled() {
                return extraction_failure(id, ExtractionFailure::Cancelled);
            }
            if let Some(executable) = &inner.worker_executable {
                match crate::SpawnedWorker::spawn_with_budget(executable, &inner.budget) {
                    Ok(mut worker) => worker
                        .send_request(
                            &request,
                            &inner.budget,
                            &cancellation,
                            inner
                                .budget
                                .limits
                                .parsing_duration
                                .saturating_sub(started.elapsed()),
                        )
                        .unwrap_or_else(|failure| extraction_failure(id, failure)),
                    Err(_) => extraction_failure(id, ExtractionFailure::WorkerExited),
                }
            } else {
                inner
                    .registry
                    .extract(&request, &inner.budget, &cancellation)
            }
        }));
        let mut result = execution.unwrap_or_else(|_| {
            extraction_failure(id, ExtractionFailure::ParserFailed("parser panic".into()))
        });
        let cleanup_failed = result.failure == Some(ExtractionFailure::WorkerCleanupFailed);
        if cleanup_failed {
            // Preserve the fail-closed cleanup signal even if cancellation races it.
        } else if cancellation.is_cancelled() {
            result = extraction_failure(id, ExtractionFailure::Cancelled);
        } else if started.elapsed() >= inner.budget.limits.parsing_duration {
            result = extraction_failure(id, ExtractionFailure::TimedOut);
        } else if let Err(failure) =
            crate::worker::validate_result(&request, &result, &inner.budget)
        {
            result = extraction_failure(id, failure);
        }
        let Ok(mut state) = inner.state.lock() else {
            return;
        };
        // Linearize cancellation and final publication under the same state lock.
        if !cleanup_failed {
            if cancellation.is_cancelled() {
                result = extraction_failure(id, ExtractionFailure::Cancelled);
            } else if started.elapsed() >= inner.budget.limits.parsing_duration {
                result = extraction_failure(id, ExtractionFailure::TimedOut);
            }
        }
        if matches!(result.failure, Some(ExtractionFailure::ParserFailed(_))) {
            result.failure = Some(ExtractionFailure::ParserFailed("parser failed".into()));
        }
        state.cancellations.remove(&id);
        if cleanup_failed {
            state.shutting_down = true;
            for token in state.cancellations.values() {
                token.cancel();
            }
            while let Some(queued) = state.queue.pop_front() {
                if let Some(record) = state.jobs.get_mut(&queued.job_id) {
                    record.status.state = ExtractionState::Cancelled;
                    record.status.result = Some(extraction_failure(
                        queued.job_id,
                        ExtractionFailure::Cancelled,
                    ));
                }
            }
        }
        if let Some(record) = state.jobs.get_mut(&id) {
            record.status.state = result.state;
            record.status.result = Some(result);
        }
        if state.shutting_down {
            return;
        }
        let Some(next) = state.queue.pop_front() else {
            return;
        };
        request = next;
        cancellation = Cancellation::default();
        state
            .cancellations
            .insert(request.job_id, cancellation.clone());
        if let Some(record) = state.jobs.get_mut(&request.job_id) {
            record.status.state = ExtractionState::Running;
        }
    }
}
pub(crate) fn extraction_failure(id: crate::JobId, failure: ExtractionFailure) -> ExtractionResult {
    let state = match failure {
        ExtractionFailure::Cancelled => ExtractionState::Cancelled,
        ExtractionFailure::TimedOut => ExtractionState::TimedOut,
        ExtractionFailure::ResourceLimitExceeded => ExtractionState::ResourceLimitExceeded,
        ExtractionFailure::SourceChanged => ExtractionState::SourceChanged,
        ExtractionFailure::UnsupportedFormat => ExtractionState::Unsupported,
        ExtractionFailure::EncryptedDocument => ExtractionState::Encrypted,
        _ => ExtractionState::ParserFailed,
    };
    ExtractionResult {
        job_id: id,
        state,
        segments: Vec::new(),
        warnings: Vec::new(),
        statistics: ExtractionStatistics {
            input_bytes: 0,
            output_text_bytes: 0,
            segment_count: 0,
            elapsed_ms: 0,
        },
        failure: Some(failure),
        text_metadata: None,
        pdf_metadata: None,
        document_parts: vec![],
        parser_identity: None,
        worksheets: vec![],
        presentation_slides: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> ExtractionRequest {
        ExtractionRequest {
            job_id: crate::JobId(0),
            source: crate::AuthorizedSourceIdentity {
                root_id: 1,
                file_id: 1,
                observation_id: 1,
            },
            format_hint: crate::DocumentFormat::Synthetic,
            filename_hint: None,
            bytes: b"synthetic".to_vec(),
        }
    }
    #[test]
    fn exhausted_ids_fail_without_wrapping_or_retaining_jobs() {
        let manager =
            JobManager::new(ResourceBudget::default(), ParserRegistry::new(), None).unwrap();
        manager.inner.state.lock().unwrap().next_id = u64::MAX;
        assert!(manager.submit(request()).is_err());
        assert_eq!(manager.retained_job_count(), 0);
    }
    struct Panics;
    impl crate::Parser for Panics {
        fn capabilities(&self) -> crate::ParserCapabilities {
            crate::ParserCapabilities {
                name: "panic-test".into(),
                version: 1,
                formats: vec![crate::DocumentFormat::Synthetic],
            }
        }
        fn extract(
            &self,
            _: &ExtractionRequest,
            _: &ResourceBudget,
            _: &Cancellation,
        ) -> ExtractionResult {
            panic!("synthetic panic")
        }
    }
    #[test]
    fn parser_panic_releases_slots_and_threads_remain_bounded() {
        let mut registry = ParserRegistry::new();
        registry.register(Box::new(Panics)).unwrap();
        let manager = JobManager::new(ResourceBudget::default(), registry, None).unwrap();
        for _ in 0..10 {
            let id = manager.submit(request()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(result) = manager.take_result(id) {
                    assert_eq!(result.state, ExtractionState::ParserFailed);
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(manager.inner.threads.lock().unwrap().len() <= manager.max_concurrent_jobs());
        }
        manager.shutdown();
        assert!(manager.inner.threads.lock().unwrap().is_empty());
        assert!(manager.inner.state.lock().unwrap().cancellations.is_empty());
    }

    struct Gated(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::sync::mpsc::SyncSender<()>,
    );
    impl crate::Parser for Gated {
        fn capabilities(&self) -> crate::ParserCapabilities {
            crate::ParserCapabilities {
                name: "gated".into(),
                version: 1,
                formats: vec![crate::DocumentFormat::Synthetic],
            }
        }
        fn extract(
            &self,
            request: &ExtractionRequest,
            _: &ResourceBudget,
            _: &Cancellation,
        ) -> ExtractionResult {
            self.1.send(()).unwrap();
            while !self.0.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            extraction_failure(request.job_id, ExtractionFailure::Cancelled)
        }
    }
    #[test]
    fn uncooperative_inprocess_parser_does_not_block_shutdown_forever() {
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(Gated(gate.clone(), tx)))
            .unwrap();
        let manager = JobManager::new(ResourceBudget::default(), registry, None).unwrap();
        manager.submit(request()).unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let start = Instant::now();
        manager.shutdown();
        gate.store(true, std::sync::atomic::Ordering::Release);
        assert!(start.elapsed() < Duration::from_millis(1500));
        manager.shutdown();
        assert!(manager.inner.threads.lock().unwrap().is_empty());
    }
}
