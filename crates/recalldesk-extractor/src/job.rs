use crate::resources::{
    AggregateResourceLimits, ResourceAmounts, ResourceBytes, ResourceCategory as Cat,
    ResourceError, ResourceLedger, ResourceReservation, ResourceSnapshot,
};
use crate::scheduling::{
    DispatchRestriction, MonotonicClock, ObservationProvider, Scheduler, SchedulingClock,
    SchedulingConfig, SchedulingSnapshot, SystemObservationProvider,
};
use crate::{
    Cancellation, ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState,
    ExtractionStatistics, ParserRegistry,
};
use recalldesk_database::ResourceBudget;
use std::sync::Condvar;

#[derive(Debug)]
pub enum AdmissionError {
    Resource(ResourceError),
    Invalid(&'static str),
}
impl From<&'static str> for AdmissionError {
    fn from(s: &'static str) -> Self {
        Self::Invalid(s)
    }
}
impl From<ResourceError> for AdmissionError {
    fn from(e: ResourceError) -> Self {
        Self::Resource(e)
    }
}
impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AdmissionError {}

pub struct ManagedResult {
    result: ExtractionResult,
    _reservation: Option<ResourceReservation>,
    wake: Arc<Condvar>,
}
impl std::ops::Deref for ManagedResult {
    type Target = ExtractionResult;
    fn deref(&self) -> &ExtractionResult {
        &self.result
    }
}
impl ManagedResult {
    pub(crate) fn validated_content(
        &self,
    ) -> Result<crate::ValidatedContent<'_>, crate::ValidatedContentError> {
        crate::ValidatedContent::from_managed(&self.result)
    }
}
impl Drop for ManagedResult {
    fn drop(&mut self) {
        let old = std::mem::replace(
            &mut self.result,
            extraction_failure(crate::JobId(0), ExtractionFailure::Cancelled),
        );
        drop(old);
        drop(self._reservation.take());
        self.wake.notify_all();
    }
}
impl std::fmt::Debug for ManagedResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.result.fmt(f)
    }
}
impl PartialEq for ManagedResult {
    fn eq(&self, other: &Self) -> bool {
        self.result == other.result
    }
}
impl Eq for ManagedResult {}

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
    pub result: Option<Arc<ManagedResult>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    pub status: JobStatus,
}
struct Inner {
    budget: ResourceBudget,
    ledger: ResourceLedger,
    scheduler: Scheduler,
    wake: Arc<Condvar>,
    #[cfg(test)]
    registry: ParserRegistry,
    state: Mutex<JobState>,
    worker_executable: Option<PathBuf>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}
struct JobState {
    reservations: BTreeMap<crate::JobId, ResourceReservation>,
    dispatcher_waiting: bool,
    aggregate_blocked: bool,
    next_id: u64,
    jobs: BTreeMap<crate::JobId, JobRecord>,
    abandoned: std::collections::BTreeSet<crate::JobId>,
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
        Self::with_resource_limits(
            budget,
            registry,
            worker_executable,
            AggregateResourceLimits::default(),
        )
    }
    pub fn with_resource_limits(
        budget: ResourceBudget,
        registry: ParserRegistry,
        worker_executable: Option<PathBuf>,
        limits: AggregateResourceLimits,
    ) -> Result<Self, &'static str> {
        Self::with_scheduling(
            budget,
            registry,
            worker_executable,
            limits,
            SchedulingConfig::default(),
            Box::new(SystemObservationProvider::default()),
            Arc::new(MonotonicClock::default()),
        )
    }
    pub fn with_scheduling(
        budget: ResourceBudget,
        registry: ParserRegistry,
        worker_executable: Option<PathBuf>,
        limits: AggregateResourceLimits,
        config: SchedulingConfig,
        provider: Box<dyn ObservationProvider>,
        clock: Arc<dyn SchedulingClock>,
    ) -> Result<Self, &'static str> {
        let ledger = ResourceLedger::new(limits).map_err(|_| "invalid aggregate limits")?;
        Self::with_shared_ledger(
            budget,
            registry,
            worker_executable,
            ledger,
            config,
            provider,
            clock,
        )
    }

    /// Share one accounting boundary with other local workloads, including inference.
    pub fn with_shared_ledger(
        budget: ResourceBudget,
        registry: ParserRegistry,
        worker_executable: Option<PathBuf>,
        ledger: ResourceLedger,
        config: SchedulingConfig,
        provider: Box<dyn ObservationProvider>,
        clock: Arc<dyn SchedulingClock>,
    ) -> Result<Self, &'static str> {
        #[cfg(not(test))]
        if worker_executable.is_none() {
            return Err("isolated worker required");
        }
        let scheduler = Scheduler::new(
            usize::from(budget.limits.max_concurrent_jobs),
            config,
            provider,
            clock,
        )?;
        budget.validate().map_err(|_| "invalid resource budget")?;
        #[cfg(not(test))]
        let _ = registry;
        if let Some(path) = &worker_executable {
            crate::worker_trust::resolve_extractor(path).map_err(|_| "untrusted worker")?;
        }
        let inner = Arc::new(Inner {
            budget,
            ledger,
            scheduler,
            wake: Arc::new(Condvar::new()),
            #[cfg(test)]
            registry,
            state: Mutex::new(JobState {
                reservations: BTreeMap::new(),
                dispatcher_waiting: false,
                aggregate_blocked: false,
                next_id: 1,
                jobs: BTreeMap::new(),
                abandoned: std::collections::BTreeSet::new(),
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
    pub fn submit(&self, mut request: ExtractionRequest) -> Result<crate::JobId, AdmissionError> {
        self.inner
            .budget
            .reject_input_size(request.bytes.len() as u64)
            .map_err(|_| "input exceeds resource budget")?;
        if request
            .filename_hint
            .as_ref()
            .is_some_and(|name| name.len() > 4096)
        {
            return Err("filename hint exceeds limit".into());
        }
        let input = input_capacity(&request)?;
        let queued = ResourceAmounts::ZERO
            .with(Cat::QueuedInput, ResourceBytes(input))
            .with(Cat::RetainedResults, ResourceBytes(1024));
        // Preflight has its own charge before serialization or shrinking.
        let mut reservation = self.inner.ledger.reserve(queued.with(
            Cat::IpcStaging,
            ResourceBytes(u64::from(self.inner.budget.limits.max_ipc_request_bytes) + 8),
        ))?;
        let active = active_amounts(&self.inner, input)?;
        // Distinguish impossible plans from temporary capacity pressure.
        let limits = self.inner.ledger.snapshot()?.limits;
        for category in Cat::ALL {
            if active.get(category) > limits.categories.get(category) {
                return Err(ResourceError::LimitExceeded {
                    scope: crate::resources::ResourceScope::Category(category),
                    requested: active.get(category),
                    limit: limits.categories.get(category),
                }
                .into());
            }
        }
        if active.total()? > limits.managed_total {
            return Err(ResourceError::LimitExceeded {
                scope: crate::resources::ResourceScope::ManagedTotal,
                requested: active.total()?,
                limit: limits.managed_total,
            }
            .into());
        }
        // Validate serialized expansion before admission; reserve enough digits for any ID.
        request.job_id = crate::JobId(u64::MAX);
        crate::ipc::encode_request(&request, self.inner.budget.limits.max_ipc_request_bytes)
            .map_err(|_| "input exceeds IPC request limit")?;
        reservation.replace(queued)?;
        let target = self.inner.scheduler.snapshot().target;
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| "job manager unavailable")?;
        if state.shutting_down {
            return Err("job manager is shutting down".into());
        }
        // Reserve a terminal-result slot for every accepted job. Never evict silently.
        if state.jobs.len() >= usize::from(self.inner.budget.limits.max_retained_results) {
            return Err("consume completed results before submitting".into());
        }
        let may_start = state.queue.is_empty() && state.cancellations.len() < target;
        let start = may_start && reservation.replace(active).is_ok();
        if may_start {
            state.aggregate_blocked = !start;
        }
        if !start && state.queue.len() >= self.max_queued_jobs() {
            return Err("job queue is full".into());
        }
        let id = crate::JobId(state.next_id);
        state.next_id = state.next_id.checked_add(1).ok_or("job ID exhausted")?;
        request.job_id = id;
        state.reservations.insert(id, reservation);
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
                state.reservations.remove(&id);
                return Err("previous extraction thread is still stopping".into());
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
                    state.reservations.remove(&id);
                    return Err("cannot start extraction thread".into());
                }
            }
        } else {
            state.queue.push_back(request);
            if state.cancellations.is_empty() && !state.dispatcher_waiting {
                let mut threads = self
                    .inner
                    .threads
                    .lock()
                    .map_err(|_| "job manager unavailable")?;
                let mut i = 0;
                while i < threads.len() {
                    if threads[i].is_finished() {
                        let _ = threads.swap_remove(i).join();
                    } else {
                        i += 1;
                    }
                }
                if threads.len() >= self.max_concurrent_jobs() {
                    state.queue.retain(|request| request.job_id != id);
                    state.jobs.remove(&id);
                    state.reservations.remove(&id);
                    return Err("previous extraction thread is still stopping".into());
                }
                state.dispatcher_waiting = true;
                let inner = self.inner.clone();
                match std::thread::Builder::new()
                    .name("extraction-dispatch".into())
                    .spawn(move || dispatch_waiting(inner))
                {
                    Ok(thread) => threads.push(thread),
                    Err(_) => {
                        state.dispatcher_waiting = false;
                        state.queue.retain(|request| request.job_id != id);
                        state.jobs.remove(&id);
                        state.reservations.remove(&id);
                        return Err("cannot start extraction thread".into());
                    }
                }
            }
            self.inner.wake.notify_all();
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
    pub fn take_result(&self, id: crate::JobId) -> Option<Arc<ManagedResult>> {
        let mut state = self.inner.state.lock().ok()?;
        state.jobs.get(&id)?.status.result.as_ref()?;
        state.jobs.remove(&id)?.status.result
    }
    pub fn scheduling_snapshot(&self) -> Option<SchedulingSnapshot> {
        let mut snapshot = self.inner.scheduler.snapshot();
        let state = self.inner.state.lock().ok()?;
        snapshot.active_workers = state.cancellations.len();
        if state.shutting_down {
            snapshot.restriction = DispatchRestriction::Shutdown;
        } else if state.aggregate_blocked
            && !state.queue.is_empty()
            && state.cancellations.len() < snapshot.target
        {
            snapshot.restriction = DispatchRestriction::Aggregate;
        }
        Some(snapshot)
    }
    pub fn resource_snapshot(&self) -> Result<ResourceSnapshot, ResourceError> {
        self.inner.ledger.snapshot()
    }
    pub(crate) fn reserve_consumer_staging(
        &self,
        bytes: u64,
    ) -> Result<ResourceReservation, ResourceError> {
        self.inner
            .ledger
            .reserve(ResourceAmounts::ZERO.with(Cat::IpcStaging, ResourceBytes(bytes)))
    }
    pub(crate) fn response_limit(&self) -> u32 {
        self.inner.budget.limits.max_ipc_response_bytes
    }
    pub(crate) fn resource_budget(&self) -> &ResourceBudget {
        &self.inner.budget
    }
    pub(crate) fn abandon(&self, id: crate::JobId) {
        let _ = self.cancel(id);
        if let Ok(mut state) = self.inner.state.lock() {
            if state
                .jobs
                .get(&id)
                .is_some_and(|record| record.status.result.is_some())
            {
                state.jobs.remove(&id);
            } else if state.jobs.contains_key(&id) {
                state.abandoned.insert(id);
            }
        }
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
        drop(state.queue.remove(index));
        let Some(reservation) = state.reservations.remove(&id) else {
            return false;
        };
        let result = cancelled_result(&self.inner, id, reservation);
        self.inner.wake.notify_all();
        if state.abandoned.remove(&id) {
            state.jobs.remove(&id);
        } else if let Some(record) = state.jobs.get_mut(&id) {
            record.status.state = ExtractionState::Cancelled;
            record.status.result = Some(result);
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
        let cancelled_id = request.job_id;
        drop(request);
        let Some(reservation) = state.reservations.remove(&cancelled_id) else {
            continue;
        };
        let result = cancelled_result(inner, cancelled_id, reservation);
        if let Some(record) = state.jobs.get_mut(&cancelled_id) {
            record.status.state = ExtractionState::Cancelled;
            record.status.result = Some(result);
        }
    }
    let queued_ids: Vec<_> = state
        .reservations
        .keys()
        .filter(|id| !state.cancellations.contains_key(id))
        .copied()
        .collect();
    for id in queued_ids {
        state.reservations.remove(&id);
    }
    inner.wake.notify_all();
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
                    Err(crate::IpcError::CleanupUnconfirmed) => {
                        extraction_failure(id, ExtractionFailure::WorkerCleanupFailed)
                    }
                    Err(_) => extraction_failure(id, ExtractionFailure::WorkerExited),
                }
            } else {
                #[cfg(test)]
                {
                    inner
                        .registry
                        .extract(&request, &inner.budget, &cancellation)
                }
                #[cfg(not(test))]
                {
                    extraction_failure(id, ExtractionFailure::WorkerExited)
                }
            }
        }));
        let worker_panicked = execution.is_err() && inner.worker_executable.is_some();
        let mut result = execution.unwrap_or_else(|_| {
            extraction_failure(id, ExtractionFailure::ParserFailed("parser panic".into()))
        });
        let cleanup_failed =
            worker_panicked || result.failure == Some(ExtractionFailure::WorkerCleanupFailed);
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
                let cancelled_id = queued.job_id;
                drop(queued);
                let Some(reservation) = state.reservations.remove(&cancelled_id) else {
                    continue;
                };
                let result = cancelled_result(&inner, cancelled_id, reservation);
                if let Some(record) = state.jobs.get_mut(&cancelled_id) {
                    record.status.state = ExtractionState::Cancelled;
                    record.status.result = Some(result);
                }
            }
        }
        let Some(reservation) = state.reservations.remove(&id) else {
            return;
        };
        let mut reservation = if cleanup_failed {
            // Deliberate quarantine: unresolved OS ownership cannot release its charge.
            std::mem::forget(reservation);
            None
        } else {
            Some(reservation)
        };
        let retained = retained_size(&result).unwrap_or(u64::MAX);
        if reservation
            .as_ref()
            .is_some_and(|reservation| retained > reservation.amounts().get(Cat::RetainedResults).0)
        {
            result = extraction_failure(id, ExtractionFailure::ResourceLimitExceeded);
        }
        // Drop input before releasing its category at publication.
        drop(request);
        let next = if cleanup_failed {
            ResourceAmounts::ZERO
        } else {
            ResourceAmounts::ZERO.with(
                Cat::RetainedResults,
                ResourceBytes(retained_size(&result).unwrap_or(1024).max(1024)),
            )
        };
        if let Some(reservation) = reservation.as_mut() {
            let _ = reservation.replace(next);
        }
        if state.abandoned.remove(&id) {
            state.jobs.remove(&id);
        } else if let Some(record) = state.jobs.get_mut(&id) {
            record.status.state = result.state;
            // The shared result owner carries the retained allocation charge.
            record.status.result = Some(Arc::new(ManagedResult {
                result,
                _reservation: reservation,
                wake: inner.wake.clone(),
            }));
        }
        inner.wake.notify_all();
        if state.shutting_down {
            return;
        }
        state.dispatcher_waiting = true;
        loop {
            if state.shutting_down {
                return;
            }
            if state.queue.is_empty() {
                state.dispatcher_waiting = false;
                return;
            }
            drop(state);
            let target = inner.scheduler.snapshot().target;
            state = match inner.state.lock() {
                Ok(state) => state,
                Err(_) => return,
            };
            if state.shutting_down {
                return;
            }
            if state.cancellations.len() >= target {
                state = match inner.wake.wait_timeout(state, Duration::from_millis(100)) {
                    Ok((state, _)) => state,
                    Err(_) => return,
                };
                continue;
            }
            let Some(next) = state.queue.front() else {
                state.dispatcher_waiting = false;
                return;
            };
            let next_id = next.job_id;
            let amounts = match input_capacity(next)
                .and_then(|input| active_amounts(&inner, input).map_err(AdmissionError::from))
            {
                Ok(a) => a,
                Err(_) => return,
            };
            if state
                .reservations
                .get_mut(&next_id)
                .is_some_and(|r| r.replace(amounts).is_ok())
            {
                state.aggregate_blocked = false;
                break;
            }
            state.aggregate_blocked = true;
            state = match inner.wake.wait_timeout(state, Duration::from_millis(100)) {
                Ok((s, _)) => s,
                Err(_) => return,
            };
        }
        let Some(next) = state.queue.pop_front() else {
            return;
        };
        state.dispatcher_waiting = false;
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
fn dispatch_waiting(inner: Arc<Inner>) {
    let Ok(mut state) = inner.state.lock() else {
        return;
    };
    loop {
        if state.shutting_down {
            state.dispatcher_waiting = false;
            return;
        }
        if state.queue.is_empty() {
            state.dispatcher_waiting = false;
            return;
        }
        drop(state);
        let target = inner.scheduler.snapshot().target;
        state = match inner.state.lock() {
            Ok(state) => state,
            Err(_) => return,
        };
        if state.shutting_down {
            state.dispatcher_waiting = false;
            return;
        }
        if state.cancellations.len() >= target {
            state.aggregate_blocked = true;
            state = match inner.wake.wait_timeout(state, Duration::from_millis(100)) {
                Ok((state, _)) => state,
                Err(_) => return,
            };
            continue;
        }
        let Some(request) = state.queue.front() else {
            state.dispatcher_waiting = false;
            return;
        };
        let id = request.job_id;
        let Ok(amounts) = input_capacity(request)
            .and_then(|input| active_amounts(&inner, input).map_err(AdmissionError::from))
        else {
            return;
        };
        if state
            .reservations
            .get_mut(&id)
            .is_some_and(|r| r.replace(amounts).is_ok())
        {
            state.aggregate_blocked = false;
            let Some(request) = state.queue.pop_front() else {
                return;
            };
            let cancellation = Cancellation::default();
            state.cancellations.insert(id, cancellation.clone());
            if let Some(record) = state.jobs.get_mut(&id) {
                record.status.state = ExtractionState::Running;
            }
            state.dispatcher_waiting = false;
            drop(state);
            run_jobs(inner, request, cancellation);
            return;
        }
        state = match inner.wake.wait_timeout(state, Duration::from_millis(100)) {
            Ok((state, _)) => state,
            Err(_) => return,
        };
    }
}
fn input_capacity(request: &ExtractionRequest) -> Result<u64, AdmissionError> {
    let size = request
        .bytes
        .capacity()
        .checked_add(request.filename_hint.as_ref().map_or(0, String::capacity))
        .ok_or(ResourceError::ArithmeticOverflow)?;
    u64::try_from(size).map_err(|_| ResourceError::ArithmeticOverflow.into())
}
fn active_amounts(inner: &Inner, input: u64) -> Result<ResourceAmounts, ResourceError> {
    let limits = &inner.budget.limits;
    let response = u64::from(limits.max_ipc_response_bytes);
    let scratch = response
        .checked_mul(3)
        .and_then(|n| n.checked_add(u64::from(limits.max_ipc_request_bytes)))
        .and_then(|n| n.checked_add(24))
        .ok_or(ResourceError::ArithmeticOverflow)?;
    let output = response
        .checked_mul(3)
        .and_then(|n| {
            n.checked_add(
                u64::from(limits.max_segments) * std::mem::size_of::<crate::TextSegment>() as u64,
            )
        })
        .and_then(|n| n.checked_add(4096))
        .ok_or(ResourceError::ArithmeticOverflow)?;
    Ok(ResourceAmounts::ZERO
        .with(Cat::ActiveInput, ResourceBytes(input))
        .with(
            Cat::WorkerMemory,
            ResourceBytes(if inner.worker_executable.is_some() {
                limits.max_worker_memory_bytes
            } else {
                0
            }),
        )
        .with(Cat::IpcStaging, ResourceBytes(scratch))
        .with(Cat::RetainedResults, ResourceBytes(output)))
}
fn cancelled_result(
    inner: &Inner,
    id: crate::JobId,
    mut reservation: ResourceReservation,
) -> Arc<ManagedResult> {
    let _ =
        reservation.replace(ResourceAmounts::ZERO.with(Cat::RetainedResults, ResourceBytes(1024)));
    Arc::new(ManagedResult {
        result: extraction_failure(id, ExtractionFailure::Cancelled),
        _reservation: Some(reservation),
        wake: inner.wake.clone(),
    })
}
fn retained_size(result: &ExtractionResult) -> Option<u64> {
    use crate::SourceLocation as L;
    let mut bytes = std::mem::size_of::<ManagedResult>().checked_add(32)?;
    macro_rules! add {
        ($n:expr) => {
            bytes = bytes.checked_add($n)?
        };
    }
    // Count vector storage even for empty vectors with spare capacity.
    fn storage<T>(v: &Vec<T>) -> Option<usize> {
        v.capacity().checked_mul(std::mem::size_of::<T>())
    }
    add!(storage(&result.segments)?);
    for segment in &result.segments {
        add!(segment.text.capacity());
        match &segment.location {
            L::PresentationText { ancestors, .. } | L::PresentationTableCell { ancestors, .. } => {
                add!(storage(ancestors)?)
            }
            L::TableParagraph { ancestors, .. } => add!(storage(ancestors)?),
            L::DocumentPart {
                location: crate::DocumentPartLocation::TableParagraph { ancestors, .. },
                ..
            } => add!(storage(ancestors)?),
            L::Section { name, .. } | L::Sheet { name, .. } => add!(name.capacity()),
            _ => {}
        }
    }
    add!(storage(&result.warnings)?);
    for warning in &result.warnings {
        add!(warning.message.capacity());
    }
    add!(storage(&result.document_parts)?);
    for part in &result.document_parts {
        add!(part.package_part.capacity());
        add!(storage(&part.associations)?);
    }
    add!(storage(&result.worksheets)?);
    for sheet in &result.worksheets {
        add!(sheet.name.capacity());
        add!(sheet.package_part.capacity());
    }
    add!(storage(&result.presentation_slides)?);
    for slide in &result.presentation_slides {
        add!(slide.package_part.capacity());
        if let Some(notes) = &slide.notes_part {
            add!(notes.capacity());
        }
    }
    if let Some(identity) = &result.parser_identity {
        add!(identity.capacity());
    }
    if let Some(ExtractionFailure::ParserFailed(message)) = &result.failure {
        add!(message.capacity());
    }
    u64::try_from(bytes).ok()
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
    #[test]
    fn manager_and_inference_can_share_one_ledger() {
        let ledger = ResourceLedger::new(AggregateResourceLimits::default()).unwrap();
        let manager = JobManager::with_shared_ledger(
            ResourceBudget::default(),
            ParserRegistry::new(),
            None,
            ledger.clone(),
            SchedulingConfig::default(),
            Box::new(SystemObservationProvider::default()),
            Arc::new(MonotonicClock::default()),
        )
        .unwrap();
        let inference = ledger
            .reserve(ResourceAmounts::ZERO.with(Cat::ModelBytes, ResourceBytes(128)))
            .unwrap();
        assert_eq!(
            manager
                .resource_snapshot()
                .unwrap()
                .current
                .get(Cat::ModelBytes),
            ResourceBytes(128)
        );
        drop(inference);
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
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
    fn completed(manager: &JobManager, id: crate::JobId) -> Arc<ManagedResult> {
        let mut state = manager.inner.state.lock().unwrap();
        loop {
            if state.jobs.get(&id).unwrap().status.result.is_some() {
                break;
            }
            let (next, timeout) = manager
                .inner
                .wake
                .wait_timeout(state, Duration::from_secs(5))
                .unwrap();
            state = next;
            assert!(!timeout.timed_out(), "completion notification missing");
        }
        drop(state);
        manager.take_result(id).unwrap()
    }
    fn echo_manager(limits: AggregateResourceLimits) -> JobManager {
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(crate::SyntheticEchoParser))
            .unwrap();
        JobManager::with_resource_limits(ResourceBudget::default(), registry, None, limits).unwrap()
    }
    #[test]
    fn manager_capacity_exact_limit_and_one_byte_over() {
        let limits = AggregateResourceLimits {
            categories: AggregateResourceLimits::default()
                .categories
                .with(Cat::QueuedInput, ResourceBytes(64)),
            ..AggregateResourceLimits::default()
        };
        let manager = echo_manager(limits);
        let mut oversized = request();
        oversized.bytes = Vec::with_capacity(65);
        oversized.bytes.extend_from_slice(b"a");
        assert!(matches!(
            manager.submit(oversized),
            Err(AdmissionError::Resource(_))
        ));
        assert_eq!(manager.retained_job_count(), 0);
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
        let mut exact = request();
        exact.bytes = Vec::with_capacity(64);
        exact.bytes.extend_from_slice(b"a");
        let result = completed(&manager, manager.submit(exact).unwrap());
        assert_eq!(result.state, ExtractionState::Completed);
    }
    #[test]
    fn preflight_rejection_leaves_no_job_or_charge() {
        let limits = AggregateResourceLimits {
            categories: AggregateResourceLimits::default()
                .categories
                .with(Cat::IpcStaging, ResourceBytes(1024)),
            ..AggregateResourceLimits::default()
        };
        let manager = echo_manager(limits);
        assert!(matches!(
            manager.submit(request()),
            Err(AdmissionError::Resource(_))
        ));
        assert_eq!(manager.retained_job_count(), 0);
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn impossible_active_plan_never_enters_queue() {
        let limits = AggregateResourceLimits {
            categories: AggregateResourceLimits::default()
                .categories
                .with(Cat::RetainedResults, ResourceBytes(1024)),
            ..AggregateResourceLimits::default()
        };
        let manager = echo_manager(limits);
        assert!(matches!(
            manager.submit(request()),
            Err(AdmissionError::Resource(_))
        ));
        assert!(manager.inner.state.lock().unwrap().queue.is_empty());
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn result_handles_share_storage_and_hold_charge_after_manager_drop() {
        let manager = echo_manager(AggregateResourceLimits::default());
        let id = manager.submit(request()).unwrap();
        let result = completed(&manager, id);
        let observer = manager.inner.ledger.clone();
        let shared = result.clone();
        assert!(Arc::ptr_eq(&result, &shared));
        assert!(observer.snapshot().unwrap().current_total.0 > 0);
        drop(result);
        drop(manager);
        assert!(observer.snapshot().unwrap().current_total.0 > 0);
        drop(shared);
        assert_eq!(observer.snapshot().unwrap().current_total, ResourceBytes(0));
    }
    #[test]
    fn queued_cancel_and_active_cancel_keep_distinct_lifetimes() {
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(Gated(gate.clone(), tx)))
            .unwrap();
        let mut budget = ResourceBudget::default();
        budget.limits.max_concurrent_jobs = 1;
        let manager = JobManager::new(budget, registry, None).unwrap();
        let active = manager.submit(request()).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let queued = manager.submit(request()).unwrap();
        assert!(
            manager
                .resource_snapshot()
                .unwrap()
                .current
                .get(Cat::QueuedInput)
                .0
                > 0
        );
        manager.cancel(queued);
        assert_eq!(
            manager
                .resource_snapshot()
                .unwrap()
                .current
                .get(Cat::QueuedInput),
            ResourceBytes(0)
        );
        let before = manager.resource_snapshot().unwrap().current;
        manager.cancel(active);
        assert_eq!(manager.resource_snapshot().unwrap().current, before);
        gate.store(true, std::sync::atomic::Ordering::Release);
        drop(completed(&manager, active));
        drop(manager.take_result(queued));
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn repeated_managed_jobs_release_all_reservations() {
        let manager = echo_manager(AggregateResourceLimits::default());
        for _ in 0..20 {
            let id = manager.submit(request()).unwrap();
            drop(completed(&manager, id));
        }
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn unresolved_cleanup_quarantines_charge_after_result_drop() {
        struct Unresolved;
        impl crate::Parser for Unresolved {
            fn capabilities(&self) -> crate::ParserCapabilities {
                crate::ParserCapabilities {
                    name: "unresolved".into(),
                    version: 1,
                    formats: vec![crate::DocumentFormat::Synthetic],
                }
            }
            fn extract(
                &self,
                r: &ExtractionRequest,
                _: &ResourceBudget,
                _: &Cancellation,
            ) -> ExtractionResult {
                extraction_failure(r.job_id, ExtractionFailure::WorkerCleanupFailed)
            }
        }
        let mut registry = ParserRegistry::new();
        registry.register(Box::new(Unresolved)).unwrap();
        let manager = JobManager::new(ResourceBudget::default(), registry, None).unwrap();
        let result = completed(&manager, manager.submit(request()).unwrap());
        assert_eq!(result.failure, Some(ExtractionFailure::WorkerCleanupFailed));
        drop(result);
        assert!(manager.resource_snapshot().unwrap().current_total.0 > 0);
        assert!(manager.submit(request()).is_err());
    }

    #[test]
    fn unavailable_ledger_still_publishes_cleanup_failure() {
        struct Unresolved(std::sync::Arc<std::sync::Mutex<Option<ResourceLedger>>>);
        impl crate::Parser for Unresolved {
            fn capabilities(&self) -> crate::ParserCapabilities {
                crate::ParserCapabilities {
                    name: "unresolved-ledger".into(),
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
                self.0.lock().unwrap().as_ref().unwrap().poison_for_test();
                extraction_failure(request.job_id, ExtractionFailure::WorkerCleanupFailed)
            }
        }

        let ledger = Arc::new(Mutex::new(None));
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(Unresolved(ledger.clone())))
            .unwrap();
        let manager = JobManager::new(ResourceBudget::default(), registry, None).unwrap();
        *ledger.lock().unwrap() = Some(manager.inner.ledger.clone());

        let id = manager.submit(request()).unwrap();
        let result = completed(&manager, id);
        assert_eq!(result.failure, Some(ExtractionFailure::WorkerCleanupFailed));
        drop(result);
        let snapshot = manager.resource_snapshot().unwrap();
        assert!(snapshot.accounting_unavailable);
        assert!(snapshot.current_total.0 > 0);
        assert!(manager.submit(request()).is_err());
    }

    #[test]
    fn untrusted_worker_is_rejected_before_reservation() {
        let fixture = tempfile::tempdir().unwrap();
        let executable = fixture.path().join(if cfg!(windows) {
            "recalldesk-extractor-worker.exe"
        } else {
            "recalldesk-extractor-worker"
        });
        std::fs::write(&executable, b"synthetic invalid executable").unwrap();
        assert!(
            JobManager::new(
                ResourceBudget::default(),
                ParserRegistry::new(),
                Some(executable),
            )
            .is_err()
        );
    }
    #[test]
    fn concurrent_submitters_share_one_ledger() {
        let manager = echo_manager(AggregateResourceLimits::default());
        let barrier = std::sync::Barrier::new(8);
        let ids = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let (manager, barrier) = (&manager, &barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        manager.submit(request())
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap().ok())
                .collect::<Vec<_>>()
        });
        assert!(!ids.is_empty());
        for id in ids {
            drop(completed(&manager, id));
        }
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn temporary_active_pressure_keeps_queue_then_dispatches() {
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(Gated(gate.clone(), tx)))
            .unwrap();
        let limits = AggregateResourceLimits {
            categories: AggregateResourceLimits::default().categories.with(
                Cat::ActiveInput,
                ResourceBytes(request().bytes.capacity() as u64),
            ),
            ..AggregateResourceLimits::default()
        };
        let manager =
            JobManager::with_resource_limits(ResourceBudget::default(), registry, None, limits)
                .unwrap();
        let first = manager.submit(request()).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = manager.submit(request()).unwrap();
        assert_eq!(
            manager.status(second).unwrap().state,
            ExtractionState::Queued
        );
        assert!(
            manager
                .resource_snapshot()
                .unwrap()
                .current
                .get(Cat::QueuedInput)
                .0
                > 0
        );
        gate.store(true, std::sync::atomic::Ordering::Release);
        drop(completed(&manager, first));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(completed(&manager, second));
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn publication_checks_spare_text_capacity() {
        struct Spare;
        impl crate::Parser for Spare {
            fn capabilities(&self) -> crate::ParserCapabilities {
                crate::SyntheticEchoParser.capabilities()
            }
            fn extract(
                &self,
                r: &ExtractionRequest,
                b: &ResourceBudget,
                c: &Cancellation,
            ) -> ExtractionResult {
                let mut result = crate::SyntheticEchoParser.extract(r, b, c);
                result.segments[0].text.reserve(1024 * 1024);
                result
            }
        }
        let mut registry = ParserRegistry::new();
        registry.register(Box::new(Spare)).unwrap();
        let mut budget = ResourceBudget::default();
        budget.limits.max_ipc_response_bytes = 1024;
        budget.limits.max_segments = 1;
        let manager = JobManager::new(budget, registry, None).unwrap();
        let result = completed(&manager, manager.submit(request()).unwrap());
        assert_eq!(
            result.failure,
            Some(ExtractionFailure::ResourceLimitExceeded)
        );
        assert!(result.segments.is_empty());
        drop(result);
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn idle_dispatcher_resumes_when_external_result_capacity_returns() {
        let manager = echo_manager(AggregateResourceLimits::default());
        let held = manager
            .inner
            .ledger
            .reserve(
                ResourceAmounts::ZERO.with(Cat::RetainedResults, ResourceBytes(64 * 1024 * 1024)),
            )
            .unwrap();
        let id = manager.submit(request()).unwrap();
        assert_eq!(manager.status(id).unwrap().state, ExtractionState::Queued);
        drop(held);
        manager.inner.wake.notify_all();
        let result = completed(&manager, id);
        assert_eq!(result.state, ExtractionState::Completed);
        drop(result);
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    fn adaptive_fixture(
        budget: ResourceBudget,
        registry: ParserRegistry,
    ) -> (
        JobManager,
        Arc<Mutex<crate::scheduling::Observations>>,
        Arc<crate::scheduling::tests::ManualClock>,
    ) {
        use crate::scheduling::{
            SchedulingMode,
            tests::{Injected, ManualClock, healthy},
        };
        let observations = Arc::new(Mutex::new(healthy()));
        let clock = Arc::new(ManualClock(std::sync::atomic::AtomicU64::new(0)));
        let manager = JobManager::with_scheduling(
            budget,
            registry,
            None,
            AggregateResourceLimits::default(),
            SchedulingConfig {
                mode: SchedulingMode::Adaptive,
                ..SchedulingConfig::default()
            },
            Box::new(Injected(observations.clone())),
            clock.clone(),
        )
        .unwrap();
        (manager, observations, clock)
    }
    #[test]
    fn adaptive_pause_recovery_preserves_queue_and_accounting() {
        use crate::scheduling::{Observation, tests::healthy};
        use std::sync::atomic::Ordering;
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(crate::SyntheticEchoParser))
            .unwrap();
        let (manager, o, c) = adaptive_fixture(ResourceBudget::default(), registry);
        o.lock().unwrap().available_memory = Observation::Known(1);
        let id = manager.submit(request()).unwrap();
        assert_eq!(manager.status(id).unwrap().state, ExtractionState::Queued);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 0);
        assert_eq!(
            manager
                .resource_snapshot()
                .unwrap()
                .current
                .get(Cat::ActiveInput),
            ResourceBytes(0)
        );
        *o.lock().unwrap() = healthy();
        c.0.store(1, Ordering::SeqCst);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 0);
        c.0.store(11, Ordering::SeqCst);
        manager.inner.wake.notify_all();
        let result = completed(&manager, id);
        assert_eq!(result.state, ExtractionState::Completed);
        drop(result);
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn adaptive_paused_cancel_and_shutdown_are_responsive() {
        use crate::scheduling::Observation;
        let (manager, o, _) = adaptive_fixture(ResourceBudget::default(), ParserRegistry::new());
        o.lock().unwrap().available_memory = Observation::Known(1);
        let first = manager.submit(request()).unwrap();
        assert!(manager.cancel(first));
        drop(manager.take_result(first));
        let second = manager.submit(request()).unwrap();
        manager.shutdown();
        assert_eq!(
            manager.status(second).unwrap().state,
            ExtractionState::Cancelled
        );
        drop(manager.take_result(second));
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn smaller_jobs_run_two_and_target_reduction_does_not_kill_them() {
        use crate::scheduling::Observation;
        use std::sync::atomic::Ordering;
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(Gated(gate.clone(), tx)))
            .unwrap();
        let mut budget = ResourceBudget::default();
        budget.limits.max_ipc_request_bytes = 1024 * 1024;
        budget.limits.max_ipc_response_bytes = 1024 * 1024;
        budget.limits.max_segments = 128;
        let (manager, o, c) = adaptive_fixture(budget, registry);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 1);
        c.0.store(10, Ordering::SeqCst);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 2);
        let first = manager.submit(request()).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = manager.submit(request()).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(manager.scheduling_snapshot().unwrap().active_workers, 2);
        o.lock().unwrap().available_memory = Observation::Known(1);
        c.0.store(11, Ordering::SeqCst);
        let snapshot = manager.scheduling_snapshot().unwrap();
        assert_eq!(snapshot.target, 0);
        assert_eq!(snapshot.active_workers, 2);
        let queued = manager.submit(request()).unwrap();
        assert_eq!(
            manager.status(queued).unwrap().state,
            ExtractionState::Queued
        );
        manager.cancel(queued);
        drop(manager.take_result(queued));
        gate.store(true, Ordering::Release);
        drop(completed(&manager, first));
        drop(completed(&manager, second));
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
    #[test]
    fn default_budget_ledger_limits_dispatch_even_when_adaptive_target_is_two() {
        use std::sync::atomic::Ordering;
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(Gated(gate.clone(), tx)))
            .unwrap();
        let (manager, _, c) = adaptive_fixture(ResourceBudget::default(), registry);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 1);
        c.0.store(10, Ordering::SeqCst);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 2);
        let first = manager.submit(request()).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = manager.submit(request()).unwrap();
        assert_eq!(
            manager.status(second).unwrap().state,
            ExtractionState::Queued
        );
        assert_eq!(manager.scheduling_snapshot().unwrap().active_workers, 1);
        gate.store(true, Ordering::Release);
        drop(completed(&manager, first));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(completed(&manager, second));
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }

    #[test]
    fn adaptive_drains_bounded_multi_job_backlog() {
        use std::sync::atomic::Ordering;

        struct BacklogParser(
            Arc<std::sync::atomic::AtomicBool>,
            std::sync::mpsc::Sender<crate::JobId>,
        );
        impl crate::Parser for BacklogParser {
            fn capabilities(&self) -> crate::ParserCapabilities {
                crate::SyntheticEchoParser.capabilities()
            }

            fn extract(
                &self,
                request: &ExtractionRequest,
                budget: &ResourceBudget,
                cancellation: &Cancellation,
            ) -> ExtractionResult {
                self.1.send(request.job_id).unwrap();
                while !self.0.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                crate::SyntheticEchoParser.extract(request, budget, cancellation)
            }
        }

        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut registry = ParserRegistry::new();
        registry
            .register(Box::new(BacklogParser(gate.clone(), tx)))
            .unwrap();
        let mut budget = ResourceBudget::default();
        budget.limits.max_concurrent_jobs = 2;
        budget.limits.max_queued_jobs = 4;
        budget.limits.max_ipc_request_bytes = 1024 * 1024;
        budget.limits.max_ipc_response_bytes = 1024 * 1024;
        budget.limits.max_segments = 128;
        let (manager, _, clock) = adaptive_fixture(budget, registry);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 1);
        clock.0.store(10, Ordering::SeqCst);
        assert_eq!(manager.scheduling_snapshot().unwrap().target, 2);

        let ids: Vec<_> = (0..6).map(|_| manager.submit(request()).unwrap()).collect();
        let started: Vec<_> = (0..2)
            .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        assert!(started.iter().all(|id| ids[..2].contains(id)));
        assert_ne!(started[0], started[1]);
        assert_eq!(manager.scheduling_snapshot().unwrap().active_workers, 2);
        for id in &ids[2..] {
            assert_eq!(manager.status(*id).unwrap().state, ExtractionState::Queued);
        }
        assert!(manager.submit(request()).is_err());
        let queued = manager
            .resource_snapshot()
            .unwrap()
            .current
            .get(Cat::QueuedInput);
        assert!(queued.0 > 0);

        gate.store(true, Ordering::Release);
        for id in ids {
            let result = completed(&manager, id);
            assert_eq!(result.state, ExtractionState::Completed);
            drop(result);
        }
        assert_eq!(
            manager.resource_snapshot().unwrap().current_total,
            ResourceBytes(0)
        );
    }
}
