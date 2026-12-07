//! Debug/test-hook-only contained MiniLM session prototype. No production path calls this.
use crate::{
    Cancellation, Embeddings, Error, ResourceAmounts, ResourceBytes, ResourceCategory,
    ResourceLedger, TokenBatch, minilm, minilm_tensor, native_loader, protocol,
    reusable_protocol::{
        self, CleanupConfirmation, RetainedOwnership, ReusableSession, State, Submission,
    },
};
use recalldesk_worker::{
    WorkerError,
    resources::ResourceReservation,
    supervisor::{OwnedWorker, SupervisionError, TransportLimits, WorkerProtocol},
    trust::VerifiedWorker,
};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::File,
    io::{self, Read, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const WORKER_MEMORY_LIMIT: u64 = 256 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const MAX_WIRE: usize = protocol::MAX_FRAME_BYTES + protocol::HEADER_BYTES;
static NEXT_STAGE: AtomicU64 = AtomicU64::new(1);
static ACTIVE_WORKER: AtomicBool = AtomicBool::new(false);

struct WorkerSlot;
impl WorkerSlot {
    fn acquire() -> Result<Self, Error> {
        ACTIVE_WORKER
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::ResourceExhausted)?;
        Ok(Self)
    }
}
impl Drop for WorkerSlot {
    fn drop(&mut self) {
        ACTIVE_WORKER.store(false, Ordering::Release);
    }
}

type Standing = (
    ResourceReservation,
    native_loader::PreparedRuntime,
    WorkerSlot,
);
type Authorization = (PathBuf, String);

struct V2Transport;
impl WorkerProtocol for V2Transport {
    type Error = Error;

    fn write_request(
        &self,
        writer: &mut dyn Write,
        request: &[u8],
        max_wire_bytes: usize,
    ) -> Result<(), Error> {
        if request.len() > max_wire_bytes {
            return Err(Error::InvalidRequest("v2 request wire bound"));
        }
        reusable_protocol::unframe(request)?;
        writer.write_all(request).map_err(|_| Error::WorkerFailed)
    }

    fn read_response(
        &self,
        reader: &mut dyn Read,
        max_wire_bytes: usize,
    ) -> Result<Vec<u8>, Error> {
        if max_wire_bytes > MAX_WIRE {
            return Err(Error::InvalidRequest("v2 response wire bound"));
        }
        reusable_protocol::frame(&reusable_protocol::read_frame(reader)?)
    }

    fn is_disconnect(&self, _error: &Error) -> bool {
        true
    }
}

fn map_worker_error(error: WorkerError) -> Error {
    match error {
        WorkerError::CleanupUnconfirmed => Error::CleanupUnconfirmed,
        WorkerError::TrustRejected => Error::WorkerTrustRejected,
        _ => Error::WorkerFailed,
    }
}

fn map_supervision(error: SupervisionError<Error>) -> Error {
    match error {
        SupervisionError::Cancelled => Error::Cancelled,
        SupervisionError::TimedOut => Error::WorkerTimedOut,
        SupervisionError::CleanupUnconfirmed => Error::CleanupUnconfirmed,
        _ => Error::WorkerFailed,
    }
}

/// Fixed, non-user-data inputs under one package authorization scope.
#[derive(Debug, Clone, Copy)]
pub struct SyntheticInput {
    pub active_tokens: usize,
    pub variant: u8,
}

impl SyntheticInput {
    fn tokens(self) -> Result<Vec<u32>, Error> {
        if ![8, 64, 128].contains(&self.active_tokens) || self.variant > 3 {
            return Err(Error::InvalidRequest("synthetic input profile"));
        }
        let mut tokens = vec![1000 + u32::from(self.variant); self.active_tokens];
        tokens[0] = 101;
        tokens[self.active_tokens - 1] = 102;
        Ok(tokens)
    }
}

/// The fresh-worker parity reference uses the exact same fixed input values.
pub fn synthetic_encoding(
    input: SyntheticInput,
    ledger: &ResourceLedger,
) -> Result<crate::tokenizer::MiniLmEncoding, Error> {
    let tokens = input.tokens()?;
    let lease = ledger
        .reserve(
            ResourceAmounts::ZERO.with(ResourceCategory::TensorBytes, ResourceBytes(128 * 3 * 4)),
        )
        .map_err(|_| Error::ResourceExhausted)?;
    let mut ids = vec![0; 128];
    let mut mask = vec![0; 128];
    ids[..tokens.len()].copy_from_slice(&tokens);
    mask[..tokens.len()].fill(1);
    Ok(crate::tokenizer::MiniLmEncoding {
        input_ids: vec![ids],
        attention_mask: vec![mask],
        token_type_ids: vec![vec![0; 128]],
        _lease: lease,
    })
}

pub struct ReusableResult {
    values: Vec<f32>,
    _reservation: ResourceReservation,
    pub worker_pid: u32,
    pub session_marker: u64,
    pub elapsed: Duration,
}

impl std::ops::Deref for ReusableResult {
    type Target = [f32];
    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

/// Owns exactly one verified contained worker. Call `close` to receive cleanup
/// status; Drop still attempts shutdown, then quarantines uncertain owners.
pub struct ReusableMiniLmWorker<'a> {
    _package: &'a minilm::VerifiedMiniLm,
    ledger: ResourceLedger,
    process: OwnedWorker,
    session: ReusableSession<Standing, Authorization>,
    stage: PathBuf,
    stage_locks: Option<(File, File)>,
    sid: String,
    started: Instant,
    session_marker: u64,
    simulate_delete_failure_once: bool,
}

impl<'a> ReusableMiniLmWorker<'a> {
    pub fn launch(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        Self::launch_inner(package, ledger, cancellation, false)
    }

    /// Fault injection is fixed and available only in this test-hook build.
    pub fn launch_delayed(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        Self::launch_inner(package, ledger, cancellation, true)
    }

    fn launch_inner(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        delayed: bool,
    ) -> Result<Self, Error> {
        if package.manifest() != &minilm::pinned_manifest() || !minilm::current_cpu_supports_avx2()
        {
            return Err(Error::IncompatibleModel);
        }
        cancellation.check()?;
        let slot = WorkerSlot::acquire()?;
        let verified = VerifiedWorker::inference_debug().map_err(map_worker_error)?;
        let lease = ledger
            .reserve(
                ResourceAmounts::ZERO
                    .with(ResourceCategory::ModelBytes, ResourceBytes(23_766_939))
                    .with(ResourceCategory::RuntimeMemory, ResourceBytes(252 * MIB))
                    .with(
                        ResourceCategory::WorkerMemory,
                        ResourceBytes(WORKER_MEMORY_LIMIT),
                    ),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        let runtime = native_loader::prepare_parent(cancellation)?;
        let stage_id = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| Error::WorkerFailed)?
                .as_nanos(),
        )
        .unwrap_or(u64::MAX)
        .wrapping_add(NEXT_STAGE.fetch_add(1, Ordering::Relaxed));
        let stage = match package.stage_debug_package_reusable(stage_id) {
            Ok(stage) => stage,
            Err(Error::CleanupUnconfirmed) => {
                std::mem::forget((lease, runtime, slot));
                return Err(Error::CleanupUnconfirmed);
            }
            Err(error) => return Err(error),
        };
        let stage_locks = (|| {
            native_loader::reparse_free(&stage)?;
            let directory = native_loader::lock_directory(&stage)?;
            let model = native_loader::open_locked(&stage.join("model.onnx"))?;
            Ok::<_, Error>((directory, model))
        })();
        let stage_locks = match stage_locks {
            Ok(locks) => locks,
            Err(error) => {
                if minilm::VerifiedMiniLm::cleanup_debug_package(&stage).is_err() {
                    std::mem::forget((lease, runtime, slot));
                    return Err(Error::CleanupUnconfirmed);
                }
                return Err(error);
            }
        };
        let mut args = vec![
            OsString::from("--recalldesk-inference-worker"),
            OsString::from("--minilm-reuse"),
            OsString::from("--minilm-package"),
            stage
                .file_name()
                .ok_or(Error::ArtifactRejected)?
                .to_os_string(),
        ];
        if delayed {
            args.push(OsString::from("--test-reuse-delay"));
        }
        let mut process = match OwnedWorker::launch_debug(verified, &args, WORKER_MEMORY_LIMIT) {
            Ok(process) => process,
            Err(error) => {
                if error == WorkerError::CleanupUnconfirmed {
                    std::mem::forget((lease, runtime, slot, stage_locks));
                    return Err(Error::CleanupUnconfirmed);
                }
                drop(stage_locks);
                if minilm::VerifiedMiniLm::cleanup_debug_package(&stage).is_err() {
                    std::mem::forget((lease, runtime, slot));
                    return Err(Error::CleanupUnconfirmed);
                }
                return Err(map_worker_error(error));
            }
        };
        let sid = process.appcontainer_sid().to_owned();
        if let Err(error) = minilm::VerifiedMiniLm::grant_debug_model_read(&stage, &sid) {
            let exited = process.shutdown().is_confirmed();
            if !exited {
                std::mem::forget((lease, runtime, slot, stage_locks));
                return Err(Error::CleanupUnconfirmed);
            }
            drop(stage_locks);
            if minilm::VerifiedMiniLm::cleanup_debug_package_for_sid(&stage, &sid).is_err() {
                std::mem::forget((lease, runtime, slot));
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(error);
        }
        let ownership =
            RetainedOwnership::new((lease, runtime, slot), (stage.clone(), sid.clone()));
        let mut session = ReusableSession::new(minilm::pinned_manifest(), ownership)?;
        session.start(0)?;
        let started = Instant::now();
        let mut this = Self {
            _package: package,
            ledger: ledger.clone(),
            process,
            session,
            stage,
            stage_locks: Some(stage_locks),
            sid,
            started,
            session_marker: 0,
            simulate_delete_failure_once: false,
        };
        let start_frame = reusable_protocol::frame(b"start")?;
        let ready = this.process.exchange_reusable(
            start_frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancellation,
            Duration::from_millis(reusable_protocol::STARTUP_MS),
            V2Transport,
        );
        let marker = match ready {
            Ok(bytes) => {
                let payload = match reusable_protocol::unframe(&bytes) {
                    Ok(payload) => payload,
                    Err(error) => {
                        this.session.health_failed();
                        let cleanup = this.close();
                        return Err(cleanup.err().unwrap_or(error));
                    }
                };
                if payload.len() != 12 || &payload[..4] != b"RDY2" {
                    this.session.health_failed();
                    let _ = this.close();
                    return Err(Error::WorkerFailed);
                }
                u64::from_le_bytes(payload[4..12].try_into().map_err(|_| Error::WorkerFailed)?)
            }
            Err(error) => {
                this.session.health_failed();
                let cleanup = this.close();
                return Err(cleanup.err().unwrap_or_else(|| map_supervision(error)));
            }
        };
        if (marker >> 32) as u32 != this.process.process_id() {
            this.session.health_failed();
            let cleanup = this.close();
            return Err(cleanup.err().unwrap_or(Error::WorkerFailed));
        }
        this.session_marker = marker;
        let now_ms = this.elapsed_ms();
        if let Err(error) = this.session.ready(now_ms) {
            let cleanup = this.close();
            return Err(cleanup.err().unwrap_or(error));
        }
        Ok(this)
    }

    pub fn worker_pid(&self) -> u32 {
        self.process.process_id()
    }

    pub fn session_marker(&self) -> u64 {
        self.session_marker
    }

    pub fn staged_model_path(&self) -> PathBuf {
        self.stage.join("model.onnx")
    }

    pub fn appcontainer_sid(&self) -> &str {
        &self.sid
    }

    pub fn worker_exited(&mut self) -> bool {
        self.process.try_wait().is_some()
    }

    pub fn simulate_delete_failure_once(&mut self) {
        self.simulate_delete_failure_once = true;
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Call from the owning test harness while idle to reap an expired or
    /// crashed worker and complete the ACL/stage/ledger cleanup sequence.
    pub fn poll(&mut self) -> Result<(), Error> {
        if self.session.state() == State::Closed {
            return Ok(());
        }
        if let Err(error) = self.session.tick(self.elapsed_ms()) {
            let cleanup = self.close();
            return Err(cleanup.err().unwrap_or(error));
        }
        if self.process.try_wait().is_some() {
            self.session.worker_crashed();
            return self.close().and(Err(Error::WorkerFailed));
        }
        Ok(())
    }

    pub fn infer_synthetic(
        &mut self,
        input: SyntheticInput,
        cancellation: &Cancellation,
    ) -> Result<ReusableResult, Error> {
        if cancellation.check().is_err() {
            self.session.health_failed();
            let cleanup = self.close();
            return Err(cleanup.err().unwrap_or(Error::Cancelled));
        }
        self.poll()?;
        let tokens = input.tokens()?;
        let request_lease = self
            .ledger
            .reserve(
                ResourceAmounts::ZERO
                    .with(
                        ResourceCategory::TensorBytes,
                        ResourceBytes((128 * 3 * 4 + 128 * 384 * 4) as u64),
                    )
                    .with(
                        ResourceCategory::IpcStaging,
                        ResourceBytes(2 * MAX_WIRE as u64),
                    ),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        let now = self.elapsed_ms();
        let deadline = now
            .checked_add(reusable_protocol::REQUEST_MS)
            .ok_or(Error::WorkerTimedOut)?;
        let submitted = self.session.submit(
            NEXT_STAGE.fetch_add(1, Ordering::Relaxed),
            deadline,
            TokenBatch {
                token_ids: vec![tokens],
            },
            now,
        );
        let (status, frame) = match submitted {
            Ok(value) => value,
            Err(error) if self.session.state() == State::Invalidating => {
                return self.fail(error, request_lease);
            }
            Err(error) => return Err(error),
        };
        if status != Submission::Sent {
            return self.fail(Error::InvalidLifecycle, request_lease);
        }
        let Some(frame) = frame else {
            return self.fail(Error::InvalidLifecycle, request_lease);
        };
        let started = Instant::now();
        let response = self.process.exchange_reusable(
            frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancellation,
            Duration::from_millis(reusable_protocol::REQUEST_MS),
            V2Transport,
        );
        let response = match response {
            Ok(response) => response,
            Err(error) => return self.fail(map_supervision(error), request_lease),
        };
        if cancellation.check().is_err() {
            return self.fail(Error::Cancelled, request_lease);
        }
        let completion = match self.session.accept(&response, self.elapsed_ms()) {
            Ok(completion) => completion,
            Err(error) => return self.fail(error, request_lease),
        };
        let protocol::Response::Result { embeddings, .. } = completion.response else {
            return self.fail(Error::WorkerFailed, request_lease);
        };
        let Some(values) = embeddings.vectors.into_iter().next() else {
            return self.fail(
                Error::InvalidEmbedding("empty reusable output"),
                request_lease,
            );
        };
        let result_lease = match self.ledger.reserve(
            ResourceAmounts::ZERO.with(ResourceCategory::RetainedResults, ResourceBytes(384 * 4)),
        ) {
            Ok(lease) => lease,
            Err(_) => return self.fail(Error::ResourceExhausted, request_lease),
        };
        drop(request_lease);
        let result = ReusableResult {
            values,
            _reservation: result_lease,
            worker_pid: self.worker_pid(),
            session_marker: self.session_marker,
            elapsed: started.elapsed(),
        };
        if self.session.state() == State::Invalidating {
            self.close()?;
        }
        Ok(result)
    }

    /// Submits a second fixed fixture into the single queue slot while the
    /// first request is active, then drives both through the same pipe/session.
    pub fn infer_pair_synthetic(
        &mut self,
        first: SyntheticInput,
        second: SyntheticInput,
        cancellation: &Cancellation,
    ) -> Result<[ReusableResult; 2], Error> {
        self.poll()?;
        if cancellation.check().is_err() {
            self.session.health_failed();
            let cleanup = self.close();
            return Err(cleanup.err().unwrap_or(Error::Cancelled));
        }
        let first_tokens = first.tokens()?;
        let second_tokens = second.tokens()?;
        let active_amounts = ResourceAmounts::ZERO
            .with(
                ResourceCategory::TensorBytes,
                ResourceBytes((128 * 3 * 4 + 128 * 384 * 4) as u64),
            )
            .with(
                ResourceCategory::IpcStaging,
                ResourceBytes(2 * MAX_WIRE as u64),
            );
        let queued_amounts =
            ResourceAmounts::ZERO.with(ResourceCategory::QueuedInput, ResourceBytes(128 * 4 + 64));
        let first_lease = self
            .ledger
            .reserve(active_amounts)
            .map_err(|_| Error::ResourceExhausted)?;
        let mut second_lease = self
            .ledger
            .reserve(queued_amounts)
            .map_err(|_| Error::ResourceExhausted)?;
        let now = self.elapsed_ms();
        let deadline = now
            .checked_add(reusable_protocol::REQUEST_MS)
            .ok_or(Error::WorkerTimedOut)?;
        let first_id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
        let second_id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
        let first_frame = match self.session.submit(
            first_id,
            deadline,
            TokenBatch {
                token_ids: vec![first_tokens],
            },
            now,
        ) {
            Ok((Submission::Sent, Some(frame))) => frame,
            Ok(_) => {
                return self
                    .fail_with_leases(Error::InvalidLifecycle, vec![first_lease, second_lease]);
            }
            Err(error) => return self.fail_with_leases(error, vec![first_lease, second_lease]),
        };
        match self.session.submit(
            second_id,
            deadline,
            TokenBatch {
                token_ids: vec![second_tokens],
            },
            now,
        ) {
            Ok((Submission::Queued, None)) => {}
            Ok(_) => {
                return self
                    .fail_with_leases(Error::InvalidLifecycle, vec![first_lease, second_lease]);
            }
            Err(error) => return self.fail_with_leases(error, vec![first_lease, second_lease]),
        }
        let first_started = Instant::now();
        let first_wire = self.process.exchange_reusable(
            first_frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancellation,
            Duration::from_millis(reusable_protocol::REQUEST_MS),
            V2Transport,
        );
        let first_wire = match first_wire {
            Ok(bytes) => bytes,
            Err(error) => {
                return self
                    .fail_with_leases(map_supervision(error), vec![first_lease, second_lease]);
            }
        };
        if cancellation.check().is_err() {
            return self.fail_with_leases(Error::Cancelled, vec![first_lease, second_lease]);
        }
        let completion = match self.session.accept(&first_wire, self.elapsed_ms()) {
            Ok(completion) => completion,
            Err(error) => return self.fail_with_leases(error, vec![first_lease, second_lease]),
        };
        let Some(second_frame) = completion.next_frame else {
            return self.fail_with_leases(Error::InvalidLifecycle, vec![first_lease, second_lease]);
        };
        let protocol::Response::Result { embeddings, .. } = completion.response else {
            return self.fail_with_leases(Error::WorkerFailed, vec![first_lease, second_lease]);
        };
        let Some(first_values) = embeddings.vectors.into_iter().next() else {
            return self.fail_with_leases(
                Error::InvalidEmbedding("first reusable output"),
                vec![first_lease, second_lease],
            );
        };
        let first_result_lease = match self.ledger.reserve(
            ResourceAmounts::ZERO.with(ResourceCategory::RetainedResults, ResourceBytes(384 * 4)),
        ) {
            Ok(lease) => lease,
            Err(_) => {
                return self
                    .fail_with_leases(Error::ResourceExhausted, vec![first_lease, second_lease]);
            }
        };
        drop(first_lease);
        let first_result = ReusableResult {
            values: first_values,
            _reservation: first_result_lease,
            worker_pid: self.worker_pid(),
            session_marker: self.session_marker,
            elapsed: first_started.elapsed(),
        };
        if second_lease.replace(active_amounts).is_err() {
            return self.fail_with_leases(Error::ResourceExhausted, vec![second_lease]);
        }
        let remaining = deadline.saturating_sub(self.elapsed_ms());
        if remaining == 0 {
            return self.fail_with_leases(Error::WorkerTimedOut, vec![second_lease]);
        }
        let second_started = Instant::now();
        let second_wire = self.process.exchange_reusable(
            second_frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancellation,
            Duration::from_millis(remaining),
            V2Transport,
        );
        let second_wire = match second_wire {
            Ok(bytes) => bytes,
            Err(error) => return self.fail_with_leases(map_supervision(error), vec![second_lease]),
        };
        if cancellation.check().is_err() {
            return self.fail_with_leases(Error::Cancelled, vec![second_lease]);
        }
        let completion = match self.session.accept(&second_wire, self.elapsed_ms()) {
            Ok(completion) => completion,
            Err(error) => return self.fail_with_leases(error, vec![second_lease]),
        };
        let protocol::Response::Result { embeddings, .. } = completion.response else {
            return self.fail_with_leases(Error::WorkerFailed, vec![second_lease]);
        };
        let Some(second_values) = embeddings.vectors.into_iter().next() else {
            return self.fail_with_leases(
                Error::InvalidEmbedding("second reusable output"),
                vec![second_lease],
            );
        };
        let second_result_lease = match self.ledger.reserve(
            ResourceAmounts::ZERO.with(ResourceCategory::RetainedResults, ResourceBytes(384 * 4)),
        ) {
            Ok(lease) => lease,
            Err(_) => return self.fail_with_leases(Error::ResourceExhausted, vec![second_lease]),
        };
        drop(second_lease);
        let second_result = ReusableResult {
            values: second_values,
            _reservation: second_result_lease,
            worker_pid: self.worker_pid(),
            session_marker: self.session_marker,
            elapsed: second_started.elapsed(),
        };
        if self.session.state() == State::Invalidating {
            self.close()?;
        }
        Ok([first_result, second_result])
    }

    fn fail(&mut self, error: Error, lease: ResourceReservation) -> Result<ReusableResult, Error> {
        self.fail_with_leases(error, vec![lease])
    }

    fn fail_with_leases<T>(
        &mut self,
        error: Error,
        leases: Vec<ResourceReservation>,
    ) -> Result<T, Error> {
        self.session.health_failed();
        if let Err(cleanup) = self.close() {
            for lease in leases {
                std::mem::forget(lease);
            }
            return Err(cleanup);
        }
        Err(error)
    }

    pub fn close(&mut self) -> Result<(), Error> {
        if self.session.state() == State::Closed {
            return Ok(());
        }
        if self.session.state() == State::Ready {
            self.session.recycle()?;
        } else if !matches!(
            self.session.state(),
            State::Invalidating | State::Quarantined
        ) {
            self.session.health_failed();
        }
        let exited = self.process.shutdown().is_confirmed();
        let revoked = exited
            && minilm::VerifiedMiniLm::revoke_debug_model_read(&self.stage, &self.sid).is_ok();
        if revoked {
            self.stage_locks.take();
        }
        let removed = if revoked && self.simulate_delete_failure_once {
            self.simulate_delete_failure_once = false;
            false
        } else {
            revoked && minilm::VerifiedMiniLm::cleanup_debug_package(&self.stage).is_ok()
        };
        self.session.confirm_cleanup(CleanupConfirmation {
            process_and_io_exited: exited,
            model_ace_revoked: revoked,
            owned_stage_removed: removed,
        })
    }
}

impl Drop for ReusableMiniLmWorker<'_> {
    fn drop(&mut self) {
        if self.close().is_err()
            && let Some(locks) = self.stage_locks.take()
        {
            std::mem::forget(locks);
        }
    }
}

/// Worker entry point. It keeps one verified model buffer and one ORT session
/// outside the request loop; each request's tensors and response are scoped to
/// one loop iteration. Any malformed input or failed audit exits the process.
pub fn run_worker() -> Result<(), Error> {
    if env!("RECALLDESK_INFERENCE_BUILD_PROFILE") != "debug" {
        return Err(Error::WorkerTrustRejected);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let delayed = args.len() == 5 && args[4] == "--test-reuse-delay";
    if !(args.len() == 4 || delayed)
        || args[0] != "--recalldesk-inference-worker"
        || args[1] != "--minilm-reuse"
        || args[2] != "--minilm-package"
        || !args[3].starts_with("recalldesk-minilm-package-")
        || args[3]
            .chars()
            .any(|ch| matches!(ch, '\\' | '/' | ':' | '.'))
    {
        return Err(Error::InvalidLifecycle);
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    if reusable_protocol::read_frame(&mut reader)? != b"start" {
        return Err(Error::InvalidRequest("v2 startup"));
    }
    native_loader::initialize()?;
    let root = std::env::current_exe()
        .map_err(|_| Error::ArtifactRejected)?
        .parent()
        .ok_or(Error::ArtifactRejected)?
        .join(&args[3]);
    let model_bytes =
        std::fs::read(root.join("model.onnx")).map_err(|_| Error::ArtifactRejected)?;
    minilm::verify_staged_model(&model_bytes)?;
    let mut session = minilm_tensor::ReusableMiniLmSession::create(&model_bytes)?;
    native_loader::audit_after_execution()?;
    let marker = (u64::from(std::process::id()) << 32) | 1;
    let mut ready = Vec::with_capacity(12);
    ready.extend_from_slice(b"RDY2");
    ready.extend_from_slice(&marker.to_le_bytes());
    reusable_protocol::write_frame(&mut writer, &ready)?;
    writer.flush().map_err(|_| Error::WorkerFailed)?;
    drop(reader);
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("reusable-worker-input".into())
        .spawn(move || {
            let stdin = io::stdin();
            let mut reader = stdin.lock();
            loop {
                let next = reusable_protocol::read_frame(&mut reader);
                let failed = next.is_err();
                if tx.send(next).is_err() || failed {
                    break;
                }
            }
        })
        .map_err(|_| Error::WorkerFailed)?;
    let started = Instant::now();
    let mut last_request = Instant::now();
    let mut seen = HashSet::new();
    loop {
        if started.elapsed() >= Duration::from_millis(reusable_protocol::LIFETIME_MS)
            || last_request.elapsed() >= Duration::from_millis(reusable_protocol::IDLE_MS)
            || seen.len() >= reusable_protocol::MAX_REQUESTS
        {
            return Ok(());
        }
        let until_lifetime =
            Duration::from_millis(reusable_protocol::LIFETIME_MS).saturating_sub(started.elapsed());
        let until_idle = Duration::from_millis(reusable_protocol::IDLE_MS)
            .saturating_sub(last_request.elapsed());
        let payload = match rx.recv_timeout(until_lifetime.min(until_idle)) {
            Ok(result) => result?,
            Err(mpsc::RecvTimeoutError::Timeout) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::WorkerFailed),
        };
        let framed = reusable_protocol::frame(&payload)?;
        let request = reusable_protocol::decode_request_frame(&framed, &minilm::pinned_manifest())?;
        match request {
            protocol::Request::Infer {
                request_id, batch, ..
            } => {
                if !seen.insert(request_id) || batch.token_ids.len() != 1 {
                    return Err(Error::InvalidRequest("v2 duplicate ID or batch"));
                }
                let tokens = &batch.token_ids[0];
                let mut ids = vec![0i64; minilm_tensor::SEQUENCE];
                let mut mask = vec![0i64; minilm_tensor::SEQUENCE];
                for (index, token) in tokens.iter().enumerate() {
                    ids[index] = i64::from(*token);
                    mask[index] = 1;
                }
                if delayed {
                    std::thread::sleep(Duration::from_secs(2));
                }
                let values = session.run(ids, mask, vec![0; minilm_tensor::SEQUENCE])?;
                native_loader::audit_after_execution()?;
                let response = protocol::Response::Result {
                    request_id,
                    embeddings: Embeddings {
                        model: minilm::pinned_manifest().identity,
                        vectors: vec![values],
                    },
                };
                let bytes = reusable_protocol::encode_response_frame(&response)?;
                writer.write_all(&bytes).map_err(|_| Error::WorkerFailed)?;
                writer.flush().map_err(|_| Error::WorkerFailed)?;
                last_request = Instant::now();
            }
            protocol::Request::Shutdown => return Ok(()),
            _ => return Err(Error::InvalidRequest("v2 unsupported request")),
        }
    }
}

/// Contained transport fixture for actual supervisor tests without acquired
/// artifacts. It never initializes ORT or accepts caller text/path data.
pub fn run_synthetic_fixture_worker() -> Result<(), Error> {
    use crate::{InferenceRuntime, SyntheticRuntime};
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3
        || args[0] != "--recalldesk-inference-worker"
        || args[1] != "--synthetic-reuse"
        || !["normal", "timeout", "crash", "malformed"].contains(&args[2].as_str())
    {
        return Err(Error::InvalidRequest("synthetic v2 fixture arguments"));
    }
    let manifest = crate::synthetic_manifest();
    let mut runtime = SyntheticRuntime::default();
    runtime.load(manifest.clone(), &Cancellation::default())?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    if reusable_protocol::read_frame(&mut reader)? != b"start" {
        return Err(Error::InvalidRequest("synthetic v2 startup"));
    }
    let marker = (u64::from(std::process::id()) << 32) | 1;
    let mut ready = b"RDY2".to_vec();
    ready.extend_from_slice(&marker.to_le_bytes());
    reusable_protocol::write_frame(&mut writer, &ready)?;
    writer.flush().map_err(|_| Error::WorkerFailed)?;
    let mut seen = HashSet::new();
    loop {
        let payload = reusable_protocol::read_frame(&mut reader)?;
        let framed = reusable_protocol::frame(&payload)?;
        let request = reusable_protocol::decode_request_frame(&framed, &manifest)?;
        let protocol::Request::Infer { request_id, .. } = &request else {
            return Err(Error::InvalidRequest("synthetic v2 inference only"));
        };
        if !seen.insert(*request_id) || seen.len() > reusable_protocol::MAX_REQUESTS {
            return Err(Error::InvalidRequest("synthetic v2 request limit"));
        }
        match args[2].as_str() {
            "timeout" => std::thread::sleep(Duration::from_secs(2)),
            "crash" => std::process::exit(17),
            "malformed" => {
                let mut bytes = reusable_protocol::frame(b"bad")?;
                bytes[4] = 7;
                writer.write_all(&bytes).map_err(|_| Error::WorkerFailed)?;
                writer.flush().map_err(|_| Error::WorkerFailed)?;
                continue;
            }
            _ => {}
        }
        let response = protocol::handle_synthetic(
            &mut runtime,
            request,
            &manifest,
            &Cancellation::default(),
            1,
        )?;
        let bytes = reusable_protocol::encode_response_frame(&response)?;
        writer.write_all(&bytes).map_err(|_| Error::WorkerFailed)?;
        writer.flush().map_err(|_| Error::WorkerFailed)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(mode: &str) -> OwnedWorker {
        let verified = VerifiedWorker::inference_debug().unwrap();
        let args = [
            OsString::from("--recalldesk-inference-worker"),
            OsString::from("--synthetic-reuse"),
            OsString::from(mode),
        ];
        let mut worker = OwnedWorker::launch_debug(verified, &args, WORKER_MEMORY_LIMIT).unwrap();
        let ready = worker
            .exchange_reusable(
                reusable_protocol::frame(b"start").unwrap(),
                TransportLimits {
                    max_request_bytes: MAX_WIRE,
                    max_response_bytes: MAX_WIRE,
                },
                &Cancellation::default(),
                Duration::from_secs(5),
                V2Transport,
            )
            .unwrap();
        let payload = reusable_protocol::unframe(&ready).unwrap();
        assert_eq!(&payload[..4], b"RDY2");
        let marker = u64::from_le_bytes(payload[4..12].try_into().unwrap());
        assert_eq!((marker >> 32) as u32, worker.process_id());
        worker
    }

    fn exchange(
        worker: &mut OwnedWorker,
        frame: Vec<u8>,
        cancel: &Cancellation,
        deadline: Duration,
    ) -> Result<Vec<u8>, SupervisionError<Error>> {
        worker.exchange_reusable(
            frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancel,
            deadline,
            V2Transport,
        )
    }

    #[test]
    #[ignore = "requires a freshly built debug/test-hooks inference worker"]
    fn contained_v2_pipe_reuse_queue_and_cleanup() {
        let mut worker = launch("normal");
        let pid = worker.process_id();
        assert!(worker.appcontainer_sid().starts_with("S-1-15-2-"));
        let mut state =
            ReusableSession::new(crate::synthetic_manifest(), RetainedOwnership::new((), ()))
                .unwrap();
        state.start(0).unwrap();
        state.ready(1).unwrap();
        let first = state
            .submit(
                1,
                100,
                TokenBatch {
                    token_ids: vec![vec![1, 2]],
                },
                2,
            )
            .unwrap()
            .1
            .unwrap();
        assert_eq!(
            state
                .submit(
                    2,
                    100,
                    TokenBatch {
                        token_ids: vec![vec![3, 4]]
                    },
                    2
                )
                .unwrap()
                .0,
            Submission::Queued
        );
        assert_eq!(state.queued(), 1);
        assert_eq!(
            state.submit(
                3,
                100,
                TokenBatch {
                    token_ids: vec![vec![5]]
                },
                2
            ),
            Err(Error::ResourceExhausted)
        );
        let response = exchange(
            &mut worker,
            first,
            &Cancellation::default(),
            Duration::from_secs(1),
        )
        .unwrap();
        let second = state.accept(&response, 3).unwrap().next_frame.unwrap();
        let response = exchange(
            &mut worker,
            second,
            &Cancellation::default(),
            Duration::from_secs(1),
        )
        .unwrap();
        assert!(state.accept(&response, 4).unwrap().next_frame.is_none());
        for id in 3..=reusable_protocol::MAX_REQUESTS as u64 {
            let now = id * 2;
            let frame = state
                .submit(
                    id,
                    100,
                    TokenBatch {
                        token_ids: vec![vec![1, 2]],
                    },
                    now,
                )
                .unwrap()
                .1
                .unwrap();
            let response = exchange(
                &mut worker,
                frame,
                &Cancellation::default(),
                Duration::from_secs(1),
            )
            .unwrap();
            state.accept(&response, now + 1).unwrap();
        }
        assert_eq!(worker.process_id(), pid);
        assert_eq!(state.dispatched(), reusable_protocol::MAX_REQUESTS);
        assert_eq!(state.state(), State::Invalidating);
        assert!(worker.shutdown().is_confirmed());
        state
            .confirm_cleanup(CleanupConfirmation {
                process_and_io_exited: true,
                model_ace_revoked: true,
                owned_stage_removed: true,
            })
            .unwrap();
    }

    #[test]
    #[ignore = "requires a freshly built debug/test-hooks inference worker"]
    fn contained_v2_cancel_deadline_crash_and_bad_frame() {
        let manifest = crate::synthetic_manifest();
        let request = protocol::Request::Infer {
            request_id: 9,
            deadline_unix_ms: 10_000,
            model: manifest.identity,
            batch: TokenBatch {
                token_ids: vec![vec![1, 2]],
            },
        };
        let frame = reusable_protocol::frame(&protocol::encode_request(&request).unwrap()).unwrap();
        let mut worker = launch("timeout");
        let cancel = Cancellation::default();
        let trigger = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            trigger.cancel();
        });
        assert!(matches!(
            exchange(&mut worker, frame.clone(), &cancel, Duration::from_secs(1)),
            Err(SupervisionError::Cancelled)
        ));
        canceller.join().unwrap();
        assert!(worker.shutdown().is_confirmed());
        let mut worker = launch("timeout");
        assert!(matches!(
            exchange(
                &mut worker,
                frame.clone(),
                &Cancellation::default(),
                Duration::from_millis(100)
            ),
            Err(SupervisionError::TimedOut)
        ));
        assert!(worker.shutdown().is_confirmed());
        let mut worker = launch("malformed");
        assert!(matches!(
            exchange(
                &mut worker,
                frame.clone(),
                &Cancellation::default(),
                Duration::from_secs(1)
            ),
            Err(SupervisionError::Transport(_))
        ));
        assert!(worker.shutdown().is_confirmed());
        let mut worker = launch("crash");
        assert!(
            exchange(
                &mut worker,
                frame,
                &Cancellation::default(),
                Duration::from_secs(1)
            )
            .is_err()
        );
        assert!(worker.shutdown().is_confirmed());
    }
}
