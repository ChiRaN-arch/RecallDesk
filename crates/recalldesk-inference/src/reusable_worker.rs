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
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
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
    File,
);
type Authorization = (PathBuf, String);

const AUTHORIZATION_STATE: &str = ".recalldesk-authorization";
const STAGE_PREFIX: &str = "recalldesk-minilm-package-";

fn reusable_debug_root() -> Result<PathBuf, Error> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .canonicalize()
        .map_err(|_| Error::WorkerTrustRejected)?;
    native_loader::reparse_free(&root)?;
    Ok(root)
}

fn process_creation_time(process_id: u32) -> Result<u64, Error> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return Err(Error::WorkerTrustRejected);
    }
    let mut created = windows_sys::Win32::Foundation::FILETIME::default();
    let mut exited = windows_sys::Win32::Foundation::FILETIME::default();
    let mut kernel = windows_sys::Win32::Foundation::FILETIME::default();
    let mut user = windows_sys::Win32::Foundation::FILETIME::default();
    let result = unsafe {
        let success =
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) != 0;
        if success {
            Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
        } else {
            Err(Error::WorkerTrustRejected)
        }
    };
    unsafe {
        CloseHandle(process);
    }
    result
}

fn prior_worker_exited(process_id: u32, creation_time: u64) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        },
    };
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | 0x0010_0000,
            0,
            process_id,
        )
    };
    if process.is_null() {
        return unsafe { GetLastError() == ERROR_INVALID_PARAMETER };
    }
    let mut created = windows_sys::Win32::Foundation::FILETIME::default();
    let mut exited_at = windows_sys::Win32::Foundation::FILETIME::default();
    let mut kernel = windows_sys::Win32::Foundation::FILETIME::default();
    let mut user = windows_sys::Win32::Foundation::FILETIME::default();
    let process_identity = unsafe {
        GetProcessTimes(
            process,
            &mut created,
            &mut exited_at,
            &mut kernel,
            &mut user,
        ) != 0
    };
    let current_creation_time =
        (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    let exited = process_identity
        && (current_creation_time != creation_time
            || unsafe { WaitForSingleObject(process, 0) } == WAIT_OBJECT_0);
    unsafe {
        CloseHandle(process);
    }
    exited
}

fn valid_appcontainer_sid(sid: &str) -> bool {
    sid.len() <= 128
        && sid.strip_prefix("S-1-15-2-").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .split('-')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

fn valid_appcontainer_profile(profile: &str) -> bool {
    let Some(suffix) = profile.strip_prefix("RecallDesk.Synthetic.Native.") else {
        return false;
    };
    let mut components = suffix.split('.');
    components
        .next()
        .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && components
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && components.next().is_none()
}

fn write_authorization_state(
    stage: &Path,
    sid: &str,
    profile: &str,
    process_id: u32,
) -> Result<(), Error> {
    if !valid_appcontainer_sid(sid) || !valid_appcontainer_profile(profile) {
        return Err(Error::WorkerTrustRejected);
    }
    let stage_name = stage
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_owned_stage_name(name))
        .ok_or(Error::ArtifactRejected)?;
    let creation_time = process_creation_time(process_id)?;
    let bytes = format!("RDA1\n{stage_name}\n{profile}\n{sid}\n{process_id}\n{creation_time}\n");
    let mut state = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(stage.join(AUTHORIZATION_STATE))
        .map_err(|_| Error::ArtifactRejected)?;
    state
        .write_all(bytes.as_bytes())
        .and_then(|_| state.sync_all())
        .map_err(|_| Error::ArtifactRejected)
}

fn read_authorization_state(stage: &Path) -> Result<(String, String, u32, u64), Error> {
    let file = native_loader::open_locked(&stage.join(AUTHORIZATION_STATE))
        .map_err(|_| Error::CleanupUnconfirmed)?;
    let mut bounded = file.take(512);
    let mut bytes = Vec::new();
    bounded
        .read_to_end(&mut bytes)
        .map_err(|_| Error::CleanupUnconfirmed)?;
    if bytes.len() == 512 {
        return Err(Error::CleanupUnconfirmed);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::CleanupUnconfirmed)?;
    let mut lines = text.lines();
    let (
        Some("RDA1"),
        Some(stage_name),
        Some(profile),
        Some(sid),
        Some(process_id),
        Some(creation_time),
        None,
    ) = (
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
    )
    else {
        return Err(Error::CleanupUnconfirmed);
    };
    let process_id = process_id
        .parse::<u32>()
        .map_err(|_| Error::CleanupUnconfirmed)?;
    let creation_time = creation_time
        .parse::<u64>()
        .map_err(|_| Error::CleanupUnconfirmed)?;
    let expected_stage_name = stage.file_name().and_then(|name| name.to_str());
    if !is_owned_stage_name(stage_name)
        || Some(stage_name) != expected_stage_name
        || !valid_appcontainer_profile(profile)
        || !valid_appcontainer_sid(sid)
        || process_id == 0
        || creation_time == 0
    {
        return Err(Error::CleanupUnconfirmed);
    }
    Ok((
        profile.to_owned(),
        sid.to_owned(),
        process_id,
        creation_time,
    ))
}

fn is_owned_stage_name(name: &str) -> bool {
    name.strip_prefix(STAGE_PREFIX).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn validate_stage_tree(path: &Path) -> Result<(), Error> {
    native_loader::reparse_free(path)?;
    for entry in fs::read_dir(path).map_err(|_| Error::CleanupUnconfirmed)? {
        let entry = entry.map_err(|_| Error::CleanupUnconfirmed)?;
        let child = entry.path();
        let metadata = fs::symlink_metadata(&child).map_err(|_| Error::CleanupUnconfirmed)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(Error::CleanupUnconfirmed);
            }
        }
        if metadata.file_type().is_symlink() {
            return Err(Error::CleanupUnconfirmed);
        }
        if metadata.is_dir() {
            validate_stage_tree(&child)?;
        } else if !metadata.is_file() {
            return Err(Error::CleanupUnconfirmed);
        }
    }
    Ok(())
}

fn cleanup_reusable_stage(stage: &Path, root: &Path) -> Result<(), Error> {
    if !is_owned_stage_name(
        stage
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::CleanupUnconfirmed)?,
    ) || stage
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
        .as_deref()
        != Some(root)
    {
        return Err(Error::CleanupUnconfirmed);
    }
    validate_stage_tree(stage)?;
    fs::remove_dir_all(stage).map_err(|_| Error::CleanupUnconfirmed)?;
    if stage.exists() {
        return Err(Error::CleanupUnconfirmed);
    }
    Ok(())
}

fn recover_abandoned_stages(root: &Path) -> Result<(), Error> {
    for entry in fs::read_dir(root).map_err(|_| Error::CleanupUnconfirmed)? {
        let entry = entry.map_err(|_| Error::CleanupUnconfirmed)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(STAGE_PREFIX) {
            continue;
        }
        if !is_owned_stage_name(name) {
            return Err(Error::CleanupUnconfirmed);
        }
        let stage = entry.path();
        let metadata = fs::symlink_metadata(&stage).map_err(|_| Error::CleanupUnconfirmed)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(Error::CleanupUnconfirmed);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(Error::CleanupUnconfirmed);
            }
        }
        native_loader::reparse_free(&stage).map_err(|_| Error::CleanupUnconfirmed)?;
        let mut locks =
            native_loader::lock_reusable_stage(&stage).map_err(|_| Error::CleanupUnconfirmed)?;
        locks
            .bind_authorization_state()
            .map_err(|_| Error::CleanupUnconfirmed)?;
        let (profile, sid, process_id, creation_time) = read_authorization_state(&stage)?;
        if !prior_worker_exited(process_id, creation_time) {
            return Err(Error::CleanupUnconfirmed);
        }
        locks
            .verify_authorized()
            .map_err(|_| Error::CleanupUnconfirmed)?;
        minilm::VerifiedMiniLm::revoke_debug_model_read(&stage, &sid)?;
        if crate::worker::minilm_sync_probe::has_appcontainer_allow_ace(&stage.join("model.onnx"))?
        {
            return Err(Error::CleanupUnconfirmed);
        }
        recalldesk_worker::windows::appcontainer::remove_orphaned_profile(&profile)
            .map_err(|_| Error::CleanupUnconfirmed)?;
        drop(locks);
        cleanup_reusable_stage(&stage, root)?;
    }
    Ok(())
}

#[derive(Default)]
struct TransportTimings {
    write_ns: AtomicU64,
    read_ns: AtomicU64,
}

struct V2Transport {
    timings: Option<Arc<TransportTimings>>,
}
impl V2Transport {
    fn plain() -> Self {
        Self { timings: None }
    }
    fn profiled() -> Self {
        Self {
            timings: Some(Arc::new(TransportTimings::default())),
        }
    }
    fn records(&self) -> [crate::phase_timing::Record; 2] {
        use crate::phase_timing::{Phase, Record};
        let timings = self.timings.as_ref();
        [
            Record {
                phase: Phase::ParentIpcWrite,
                elapsed_ns: timings.map_or(0, |t| t.write_ns.load(Ordering::Relaxed)),
            },
            Record {
                phase: Phase::ParentIpcRead,
                elapsed_ns: timings.map_or(0, |t| t.read_ns.load(Ordering::Relaxed)),
            },
        ]
    }
}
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
        let timer = self
            .timings
            .as_ref()
            .map(|_| crate::phase_timing::Timer::start());
        let result = writer.write_all(request).map_err(|_| Error::WorkerFailed);
        if let (Some(timings), Some(timer)) = (&self.timings, timer) {
            timings.write_ns.store(
                timer
                    .finish(crate::phase_timing::Phase::ParentIpcWrite)
                    .elapsed_ns,
                Ordering::Relaxed,
            );
        }
        result
    }

    fn read_response(
        &self,
        reader: &mut dyn Read,
        max_wire_bytes: usize,
    ) -> Result<Vec<u8>, Error> {
        if max_wire_bytes > MAX_WIRE {
            return Err(Error::InvalidRequest("v2 response wire bound"));
        }
        let timer = self
            .timings
            .as_ref()
            .map(|_| crate::phase_timing::Timer::start());
        let result = reusable_protocol::frame(&reusable_protocol::read_frame(reader)?);
        if let (Some(timings), Some(timer)) = (&self.timings, timer) {
            timings.read_ns.store(
                timer
                    .finish(crate::phase_timing::Phase::ParentIpcRead)
                    .elapsed_ns,
                Ordering::Relaxed,
            );
        }
        result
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

fn queue_record(timer: Option<crate::phase_timing::Timer>) -> crate::phase_timing::Record {
    use crate::phase_timing::{Phase, Record};
    timer.map_or(
        Record {
            phase: Phase::ParentQueueDelay,
            elapsed_ns: 0,
        },
        |timer| timer.finish(Phase::ParentQueueDelay),
    )
}

fn accept_response_inner<R, A>(
    session: &mut ReusableSession<R, A>,
    wire: &[u8],
    request_id: u64,
    transport: &V2Transport,
    queue_record: crate::phase_timing::Record,
    now_ms: u64,
    profiled: bool,
) -> Result<
    (
        reusable_protocol::Completion,
        Option<crate::phase_timing::ReusableTimingProfile>,
    ),
    Error,
> {
    if !profiled {
        return session
            .accept(wire, now_ms)
            .map(|completion| (completion, None));
    }
    use crate::phase_timing::{Phase, ReusableTimingProfile};
    let validation_timer = crate::phase_timing::Timer::start();
    let result = (|| {
        let payload = reusable_protocol::unframe(wire)?;
        let (plain, worker) = crate::phase_timing::split_trailer(payload, request_id)
            .map_err(|_| Error::InvalidRequest("reusable timing trailer"))?;
        let plain_wire = reusable_protocol::frame(plain)?;
        let completion = session.accept(&plain_wire, now_ms)?;
        let mut parent = vec![queue_record];
        parent.extend(transport.records());
        parent.push(crate::phase_timing::Record {
            phase: Phase::ParentResponseValidation,
            elapsed_ns: 1,
        });
        let mut profile = ReusableTimingProfile {
            request_id,
            parent,
            worker: worker.records,
        };
        profile
            .validate(request_id)
            .map_err(|_| Error::InvalidRequest("reusable timing phases"))?;
        profile.parent[3] = validation_timer.finish(Phase::ParentResponseValidation);
        Ok((completion, Some(profile)))
    })();
    if result.is_err() {
        session.health_failed();
    }
    result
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
    pub request_id: u64,
    pub worker_pid: u32,
    pub session_marker: u64,
    pub elapsed: Duration,
    pub timing_profile: Option<crate::phase_timing::ReusableTimingProfile>,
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
    stage_locks: Option<native_loader::ReusableStageLocks>,
    sid: String,
    scope_process_id: u32,
    started: Instant,
    session_marker: u64,
    staging_elapsed: Duration,
    cleanup_elapsed: Duration,
    simulate_delete_failure_once: bool,
    profiled: bool,
}

impl<'a> ReusableMiniLmWorker<'a> {
    pub fn launch(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        Self::launch_inner(package, ledger, cancellation, false, false, false)
    }

    /// Fault injection is fixed and available only in this test-hook build.
    pub fn launch_delayed(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        Self::launch_inner(package, ledger, cancellation, true, false, false)
    }

    pub fn launch_profiled(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        Self::launch_inner(package, ledger, cancellation, false, true, false)
    }

    #[doc(hidden)]
    pub fn launch_bad_timing(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        Self::launch_inner(package, ledger, cancellation, false, true, true)
    }

    fn launch_inner(
        package: &'a minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        delayed: bool,
        profiled: bool,
        bad_timing: bool,
    ) -> Result<Self, Error> {
        if package.manifest() != &minilm::pinned_manifest() || !minilm::current_cpu_supports_avx2()
        {
            return Err(Error::IncompatibleModel);
        }
        cancellation.check()?;
        let slot = WorkerSlot::acquire()?;
        let debug_root = reusable_debug_root()?;
        let root_lease = native_loader::lock_reusable_root(&debug_root)?;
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
        if recover_abandoned_stages(&debug_root).is_err() {
            std::mem::forget((lease, runtime, slot, root_lease));
            return Err(Error::CleanupUnconfirmed);
        }
        let stage_id = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| Error::WorkerFailed)?
                .as_nanos(),
        )
        .unwrap_or(u64::MAX)
        .wrapping_add(NEXT_STAGE.fetch_add(1, Ordering::Relaxed));
        let staging_started = Instant::now();
        let stage_result = package.stage_debug_package_reusable(stage_id);
        let staging_elapsed = staging_started.elapsed();
        let stage = match stage_result {
            Ok(stage) => stage,
            Err(Error::CleanupUnconfirmed) => {
                std::mem::forget((lease, runtime, slot, root_lease));
                return Err(Error::CleanupUnconfirmed);
            }
            Err(error) => return Err(error),
        };
        let stage_locks = native_loader::lock_reusable_stage(&stage);
        let mut stage_locks = match stage_locks {
            Ok(locks) => locks,
            Err(error) => {
                if cleanup_reusable_stage(&stage, &debug_root).is_err() {
                    std::mem::forget((lease, runtime, slot, root_lease));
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
        if profiled {
            args.push(OsString::from(if bad_timing {
                "--test-reuse-bad-timing"
            } else {
                "--test-reuse-timings"
            }));
        }
        let mut process = match OwnedWorker::launch_debug(verified, &args, WORKER_MEMORY_LIMIT) {
            Ok(process) => process,
            Err(error) => {
                if error == WorkerError::CleanupUnconfirmed {
                    std::mem::forget((lease, runtime, slot, root_lease, stage_locks));
                    return Err(Error::CleanupUnconfirmed);
                }
                drop(stage_locks);
                if cleanup_reusable_stage(&stage, &debug_root).is_err() {
                    std::mem::forget((lease, runtime, slot, root_lease));
                    return Err(Error::CleanupUnconfirmed);
                }
                return Err(map_worker_error(error));
            }
        };
        let sid = process.appcontainer_sid().to_owned();
        let profile_name = process.appcontainer_profile_name().to_owned();
        let scope_process_id = process.process_id();
        let authorization_state =
            write_authorization_state(&stage, &sid, &profile_name, process.process_id()).and_then(
                |()| {
                    stage_locks
                        .bind_authorization_state()
                        .map_err(|_| Error::CleanupUnconfirmed)
                },
            );
        if let Err(error) = authorization_state {
            let exited = process.shutdown().is_confirmed();
            if !exited {
                std::mem::forget((lease, runtime, slot, root_lease, stage_locks));
                return Err(Error::CleanupUnconfirmed);
            }
            drop(stage_locks);
            if cleanup_reusable_stage(&stage, &debug_root).is_err() {
                std::mem::forget((lease, runtime, slot, root_lease));
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(error);
        }
        if let Err(error) = minilm::VerifiedMiniLm::grant_debug_model_read(&stage, &sid) {
            let exited = process.shutdown().is_confirmed();
            if !exited {
                std::mem::forget((lease, runtime, slot, root_lease, stage_locks));
                return Err(Error::CleanupUnconfirmed);
            }
            let revoked = minilm::VerifiedMiniLm::revoke_debug_model_read(&stage, &sid).is_ok();
            drop(stage_locks);
            if !revoked || cleanup_reusable_stage(&stage, &debug_root).is_err() {
                std::mem::forget((lease, runtime, slot, root_lease));
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(error);
        }
        let ownership = RetainedOwnership::new(
            (lease, runtime, slot, root_lease),
            (stage.clone(), sid.clone()),
        );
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
            scope_process_id,
            started,
            session_marker: 0,
            staging_elapsed,
            cleanup_elapsed: Duration::ZERO,
            simulate_delete_failure_once: false,
            profiled,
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
            V2Transport::plain(),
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

    pub fn staging_elapsed(&self) -> Duration {
        self.staging_elapsed
    }

    pub fn cleanup_elapsed(&self) -> Duration {
        self.cleanup_elapsed
    }

    pub fn appcontainer_sid(&self) -> &str {
        &self.sid
    }

    pub fn worker_exited(&mut self) -> bool {
        self.process.try_wait().is_some()
    }

    pub fn is_closed(&self) -> bool {
        self.session.state() == State::Closed
    }

    pub fn simulate_delete_failure_once(&mut self) {
        self.simulate_delete_failure_once = true;
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn accept_response(
        &mut self,
        wire: &[u8],
        request_id: u64,
        transport: &V2Transport,
        queue_record: crate::phase_timing::Record,
    ) -> Result<
        (
            reusable_protocol::Completion,
            Option<crate::phase_timing::ReusableTimingProfile>,
        ),
        Error,
    > {
        let now_ms = self.elapsed_ms();
        accept_response_inner(
            &mut self.session,
            wire,
            request_id,
            transport,
            queue_record,
            now_ms,
            self.profiled,
        )
    }

    /// Call from the owning test harness while idle to reap an expired or
    /// crashed worker and complete the ACL/stage/ledger cleanup sequence.
    pub fn poll(&mut self) -> Result<(), Error> {
        if self.session.state() == State::Closed {
            return Ok(());
        }
        let scope_valid = self.process.process_id() == self.scope_process_id
            && self.process.appcontainer_sid() == self.sid;
        if !scope_valid
            || self
                .stage_locks
                .as_ref()
                .is_none_or(|locks| locks.verify_authorized().is_err())
        {
            self.session.health_failed();
            let cleanup = self.close();
            return Err(cleanup.err().unwrap_or(Error::ArtifactRejected));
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
        self.infer_token_ids(&input.tokens()?, cancellation)
    }

    /// Test-only complete MiniLM input. The caller must independently encode
    /// the complete text; the v2 session validates IDs and response identity.
    pub fn infer_token_ids(
        &mut self,
        tokens: &[u32],
        cancellation: &Cancellation,
    ) -> Result<ReusableResult, Error> {
        if cancellation.check().is_err() {
            self.session.health_failed();
            let cleanup = self.close();
            return Err(cleanup.err().unwrap_or(Error::Cancelled));
        }
        self.poll()?;
        if tokens.len() < 2 || tokens.len() > 128 || tokens[0] != 101 || tokens.last() != Some(&102)
        {
            return Err(Error::InvalidRequest("complete MiniLM token sequence"));
        }
        TokenBatch {
            token_ids: vec![tokens.to_vec()],
        }
        .validate(&minilm::pinned_manifest().tokenizer)?;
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
        let request_id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
        let queue_timer = self.profiled.then(crate::phase_timing::Timer::start);
        let submitted = self.session.submit(
            request_id,
            deadline,
            TokenBatch {
                token_ids: vec![tokens.to_vec()],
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
        let queue_record = queue_record(queue_timer);
        let transport = if self.profiled {
            V2Transport::profiled()
        } else {
            V2Transport::plain()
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
            V2Transport {
                timings: transport.timings.clone(),
            },
        );
        let response = match response {
            Ok(response) => response,
            Err(error) => return self.fail(map_supervision(error), request_lease),
        };
        if cancellation.check().is_err() {
            return self.fail(Error::Cancelled, request_lease);
        }
        let (completion, timing_profile) =
            match self.accept_response(&response, request_id, &transport, queue_record) {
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
            request_id,
            worker_pid: self.worker_pid(),
            session_marker: self.session_marker,
            elapsed: started.elapsed(),
            timing_profile,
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
        let first_queue = self.profiled.then(crate::phase_timing::Timer::start);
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
        let second_queue = self.profiled.then(crate::phase_timing::Timer::start);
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
        let first_queue = queue_record(first_queue);
        let first_transport = if self.profiled {
            V2Transport::profiled()
        } else {
            V2Transport::plain()
        };
        let first_started = Instant::now();
        let first_wire = self.process.exchange_reusable(
            first_frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancellation,
            Duration::from_millis(reusable_protocol::REQUEST_MS),
            V2Transport {
                timings: first_transport.timings.clone(),
            },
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
        let (completion, first_profile) =
            match self.accept_response(&first_wire, first_id, &first_transport, first_queue) {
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
            request_id: first_id,
            worker_pid: self.worker_pid(),
            session_marker: self.session_marker,
            elapsed: first_started.elapsed(),
            timing_profile: first_profile,
        };
        if second_lease.replace(active_amounts).is_err() {
            return self.fail_with_leases(Error::ResourceExhausted, vec![second_lease]);
        }
        let remaining = deadline.saturating_sub(self.elapsed_ms());
        if remaining == 0 {
            return self.fail_with_leases(Error::WorkerTimedOut, vec![second_lease]);
        }
        let second_queue = queue_record(second_queue);
        let second_transport = if self.profiled {
            V2Transport::profiled()
        } else {
            V2Transport::plain()
        };
        let second_started = Instant::now();
        let second_wire = self.process.exchange_reusable(
            second_frame,
            TransportLimits {
                max_request_bytes: MAX_WIRE,
                max_response_bytes: MAX_WIRE,
            },
            cancellation,
            Duration::from_millis(remaining),
            V2Transport {
                timings: second_transport.timings.clone(),
            },
        );
        let second_wire = match second_wire {
            Ok(bytes) => bytes,
            Err(error) => return self.fail_with_leases(map_supervision(error), vec![second_lease]),
        };
        if cancellation.check().is_err() {
            return self.fail_with_leases(Error::Cancelled, vec![second_lease]);
        }
        let (completion, second_profile) =
            match self.accept_response(&second_wire, second_id, &second_transport, second_queue) {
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
            request_id: second_id,
            worker_pid: self.worker_pid(),
            session_marker: self.session_marker,
            elapsed: second_started.elapsed(),
            timing_profile: second_profile,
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
        let started = Instant::now();
        let result = self.close_inner();
        self.cleanup_elapsed = started.elapsed();
        result
    }

    fn close_inner(&mut self) -> Result<(), Error> {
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
        let model_ace_revoked = exited
            && minilm::VerifiedMiniLm::revoke_debug_model_read(&self.stage, &self.sid).is_ok()
            && matches!(
                crate::worker::minilm_sync_probe::has_appcontainer_allow_ace(
                    &self.stage.join("model.onnx")
                ),
                Ok(false)
            );
        let appcontainer_profile_removed =
            model_ace_revoked && self.process.remove_appcontainer_profile().is_ok();
        if appcontainer_profile_removed {
            self.stage_locks.take();
        }
        let removed = if appcontainer_profile_removed && self.simulate_delete_failure_once {
            self.simulate_delete_failure_once = false;
            false
        } else {
            appcontainer_profile_removed
                && reusable_debug_root()
                    .and_then(|root| cleanup_reusable_stage(&self.stage, &root))
                    .is_ok()
        };
        self.session.confirm_cleanup(CleanupConfirmation {
            process_and_io_exited: exited,
            model_ace_revoked,
            appcontainer_profile_removed,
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
    let delayed = args.get(4).is_some_and(|arg| arg == "--test-reuse-delay");
    let timing_arg = args
        .iter()
        .skip(4)
        .find(|arg| arg.starts_with("--test-reuse-") && *arg != "--test-reuse-delay");
    let profiled = timing_arg
        .is_some_and(|arg| arg == "--test-reuse-timings" || arg == "--test-reuse-bad-timing");
    let bad_timing = timing_arg.is_some_and(|arg| arg == "--test-reuse-bad-timing");
    if !(args.len() == 4
        || (args.len() == 5 && (delayed || profiled))
        || (args.len() == 6 && delayed && profiled))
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
    native_loader::audit_after_reusable_execution()?;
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
        let decode_timer = profiled.then(crate::phase_timing::Timer::start);
        let framed = reusable_protocol::frame(&payload)?;
        let request = reusable_protocol::decode_request_frame(&framed, &minilm::pinned_manifest())?;
        match request {
            protocol::Request::Infer {
                request_id, batch, ..
            } => {
                let mut timing_records = if let Some(timer) = decode_timer {
                    vec![timer.finish(crate::phase_timing::Phase::WorkerRequestDecode)]
                } else {
                    Vec::new()
                };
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
                let values = if profiled {
                    session.run_profiled(
                        ids,
                        mask,
                        vec![0; minilm_tensor::SEQUENCE],
                        &mut timing_records,
                    )?
                } else {
                    session.run(ids, mask, vec![0; minilm_tensor::SEQUENCE])?
                };
                if profiled {
                    timing_records.extend(native_loader::audit_after_execution_profiled()?);
                } else {
                    native_loader::audit_after_reusable_execution()?;
                }
                let response = protocol::Response::Result {
                    request_id,
                    embeddings: Embeddings {
                        model: minilm::pinned_manifest().identity,
                        vectors: vec![values],
                    },
                };
                let serialize_timer = profiled.then(crate::phase_timing::Timer::start);
                let mut bytes = reusable_protocol::encode_response_frame(&response)?;
                if profiled {
                    timing_records.push(
                        serialize_timer
                            .ok_or(Error::WorkerFailed)?
                            .finish(crate::phase_timing::Phase::ResponseSerialize),
                    );
                    let mut payload = reusable_protocol::unframe(&bytes)?.to_vec();
                    let records = crate::phase_timing::TimingRecordSet {
                        request_id,
                        records: timing_records,
                    };
                    crate::phase_timing::append_trailer(&mut payload, &records)
                        .map_err(|_| Error::WorkerFailed)?;
                    if bad_timing {
                        let last = payload.len() - 8;
                        payload[last] ^= 0xff;
                    }
                    bytes = reusable_protocol::frame(&payload)?;
                }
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

    struct LocalPackageSource(PathBuf);
    impl crate::OfflineArtifactSource for LocalPackageSource {
        fn open(&self, artifact: &crate::Artifact) -> Result<crate::ArtifactStream, Error> {
            Ok(crate::ArtifactStream {
                name: artifact.name.clone(),
                reader: Box::new(
                    File::open(self.0.join(&artifact.name)).map_err(|_| Error::ArtifactRejected)?,
                ),
            })
        }
    }

    fn acquired_package(ledger: &ResourceLedger) -> minilm::VerifiedMiniLm {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        minilm::prepare(&LocalPackageSource(root), ledger, &Cancellation::default()).unwrap()
    }

    #[test]
    fn valid_reusable_diagnostics_remain_request_bound() {
        use crate::phase_timing::{Phase, Record, TimingRecordSet};
        let manifest = crate::synthetic_manifest();
        let mut session =
            ReusableSession::new(manifest.clone(), RetainedOwnership::new((), ())).unwrap();
        session.start(0).unwrap();
        session.ready(1).unwrap();
        session
            .submit(
                7,
                100,
                TokenBatch {
                    token_ids: vec![vec![1, 2]],
                },
                2,
            )
            .unwrap();
        let response = protocol::Response::Result {
            request_id: 7,
            embeddings: Embeddings {
                model: manifest.identity,
                vectors: vec![vec![1.0, 0.0, 0.0, 0.0]],
            },
        };
        let mut payload = protocol::encode_response(&response).unwrap();
        let phases = [
            Phase::WorkerRequestDecode,
            Phase::TensorCreate,
            Phase::TensorInference,
            Phase::PoolNormalize,
            Phase::ResponseSerialize,
            Phase::ModuleAudit,
            Phase::ModuleEnumeration,
            Phase::ModuleIdentity,
            Phase::ModuleHash,
            Phase::ModuleAuthenticode,
        ];
        let records = TimingRecordSet {
            request_id: 7,
            records: phases
                .into_iter()
                .map(|phase| Record {
                    phase,
                    elapsed_ns: 5,
                })
                .collect(),
        };
        crate::phase_timing::append_trailer(&mut payload, &records).unwrap();
        let wire = reusable_protocol::frame(&payload).unwrap();
        let transport = V2Transport::profiled();
        let timing = transport.timings.as_ref().unwrap();
        timing.write_ns.store(3, Ordering::Relaxed);
        timing.read_ns.store(4, Ordering::Relaxed);
        let (_, profile) = accept_response_inner(
            &mut session,
            &wire,
            7,
            &transport,
            Record {
                phase: Phase::ParentQueueDelay,
                elapsed_ns: 2,
            },
            3,
            true,
        )
        .unwrap();
        let profile = profile.unwrap();
        profile.validate(7).unwrap();
        assert_eq!(profile.worker.len(), 10);
        assert_eq!(session.state(), State::Ready);
    }

    #[test]
    fn malformed_reusable_diagnostics_invalidate_before_cleanup() {
        use crate::phase_timing::{Phase, Record, TimingRecordSet};
        let manifest = crate::synthetic_manifest();
        let mut session =
            ReusableSession::new(manifest.clone(), RetainedOwnership::new((), ())).unwrap();
        session.start(0).unwrap();
        session.ready(1).unwrap();
        session
            .submit(
                7,
                100,
                TokenBatch {
                    token_ids: vec![vec![1, 2]],
                },
                2,
            )
            .unwrap();
        let response = protocol::Response::Result {
            request_id: 7,
            embeddings: Embeddings {
                model: manifest.identity,
                vectors: vec![vec![1.0, 0.0, 0.0, 0.0]],
            },
        };
        let mut payload = protocol::encode_response(&response).unwrap();
        let phases = [
            Phase::WorkerRequestDecode,
            Phase::TensorCreate,
            Phase::TensorInference,
            Phase::PoolNormalize,
            Phase::ResponseSerialize,
            Phase::ModuleAudit,
            Phase::ModuleEnumeration,
            Phase::ModuleIdentity,
            Phase::ModuleHash,
            Phase::ModuleAuthenticode,
        ];
        let records = TimingRecordSet {
            request_id: 7,
            records: phases
                .into_iter()
                .map(|phase| Record {
                    phase,
                    elapsed_ns: 1,
                })
                .collect(),
        };
        crate::phase_timing::append_trailer(&mut payload, &records).unwrap();
        let marker_at = payload.len() - 8;
        payload[marker_at] ^= 1;
        let wire = reusable_protocol::frame(&payload).unwrap();
        let result = accept_response_inner(
            &mut session,
            &wire,
            7,
            &V2Transport::profiled(),
            Record {
                phase: Phase::ParentQueueDelay,
                elapsed_ns: 1,
            },
            3,
            true,
        );
        assert!(result.is_err());
        assert_eq!(session.state(), State::Invalidating);
        assert!(matches!(
            session.confirm_cleanup(CleanupConfirmation::default()),
            Err(Error::CleanupUnconfirmed)
        ));
        assert_eq!(session.state(), State::Quarantined);
        session
            .confirm_cleanup(CleanupConfirmation {
                process_and_io_exited: true,
                model_ace_revoked: true,
                appcontainer_profile_removed: true,
                owned_stage_removed: true,
            })
            .unwrap();
        assert_eq!(session.state(), State::Closed);
    }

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
                V2Transport::plain(),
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
            V2Transport::plain(),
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
                appcontainer_profile_removed: true,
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

    fn disposable_root(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "recalldesk-reuse-{label}-{}-{}",
            std::process::id(),
            NEXT_STAGE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::canonicalize(path).unwrap()
    }

    #[test]
    fn staged_artifact_handles_block_mutation_replacement_and_rename() {
        let root = disposable_root("identity");
        let stage = root.join(format!("{STAGE_PREFIX}91"));
        fs::create_dir(&stage).unwrap();
        let model = stage.join("model.onnx");
        fs::write(&model, b"synthetic staged artifact").unwrap();
        let locks = native_loader::lock_reusable_stage(&stage).unwrap();
        assert!(OpenOptions::new().write(true).open(&model).is_err());
        assert!(fs::write(&model, b"unauthorized replacement").is_err());
        assert!(fs::rename(&model, stage.join("moved.onnx")).is_err());
        assert!(fs::rename(&stage, root.join("renamed-stage")).is_err());
        assert!(locks.verify().is_ok());
        drop(locks);

        let target = root.join("outside-stage");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("model.onnx"), b"synthetic outside artifact").unwrap();
        let reparse_stage = root.join(format!("{STAGE_PREFIX}92"));
        let junction = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&reparse_stage)
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            junction.status.success(),
            "could not create fixture junction: {}",
            String::from_utf8_lossy(&junction.stderr)
        );
        assert!(native_loader::lock_reusable_stage(&reparse_stage).is_err());
        fs::remove_dir(&reparse_stage).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reusable_root_lease_is_exclusive() {
        let root = disposable_root("lease");
        let lease = native_loader::lock_reusable_root(&root).unwrap();
        assert!(native_loader::lock_reusable_root(&root).is_err());
        drop(lease);
        assert!(native_loader::lock_reusable_root(&root).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn uncertain_or_active_orphan_state_is_not_deleted() {
        let root = disposable_root("uncertain");
        let _lease = native_loader::lock_reusable_root(&root).unwrap();
        let stage = root.join(format!("{STAGE_PREFIX}94"));
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("model.onnx"), b"synthetic unresolved artifact").unwrap();
        write_authorization_state(
            &stage,
            "S-1-15-2-90123123-87324566-99881234",
            "RecallDesk.Synthetic.Native.1.1",
            std::process::id(),
        )
        .unwrap();
        assert_eq!(
            recover_abandoned_stages(&root),
            Err(Error::CleanupUnconfirmed)
        );
        assert!(stage.join("model.onnx").is_file());
        drop(_lease);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn orphan_without_authorization_record_fails_closed() {
        let root = disposable_root("missing-auth");
        let _lease = native_loader::lock_reusable_root(&root).unwrap();
        let stage = root.join(format!("{STAGE_PREFIX}95"));
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("model.onnx"), b"synthetic unresolved artifact").unwrap();
        assert_eq!(
            recover_abandoned_stages(&root),
            Err(Error::CleanupUnconfirmed)
        );
        assert!(stage.join("model.onnx").is_file());
        drop(_lease);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn orphan_authorization_fixture_child() {
        let Ok(root) = std::env::var("RECALLDESK_ORPHAN_FIXTURE_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let stage = root.join(format!("{STAGE_PREFIX}93"));
        let _lease = native_loader::lock_reusable_root(&root).unwrap();
        let worker = launch("normal");
        let sid = worker.appcontainer_sid().to_owned();
        let profile = worker.appcontainer_profile_name().to_owned();
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("model.onnx"), b"synthetic parent-crash artifact").unwrap();
        let locks = native_loader::lock_reusable_stage(&stage).unwrap();
        write_authorization_state(&stage, &sid, &profile, worker.process_id()).unwrap();
        minilm::VerifiedMiniLm::grant_debug_model_read(&stage, &sid).unwrap();
        drop(locks);
        std::process::exit(93);
    }

    #[test]
    fn parent_crash_orphan_authorization_is_revoked_before_recovery_deletion() {
        let root = disposable_root("orphan");
        let current_exe = std::env::current_exe().unwrap();
        let child = std::process::Command::new(current_exe)
            .args([
                "--exact",
                "reusable_worker::tests::orphan_authorization_fixture_child",
                "--nocapture",
            ])
            .env("RECALLDESK_ORPHAN_FIXTURE_ROOT", &root)
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(93));
        let _lease = native_loader::lock_reusable_root(&root).unwrap();
        recover_abandoned_stages(&root).unwrap();
        assert!(!root.join(format!("{STAGE_PREFIX}93")).exists());
        drop(_lease);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires the already acquired pinned MiniLM model and verified ORT runtime"]
    fn uncertain_stage_identity_invalidates_session_and_cleans_up() {
        let ledger = ResourceLedger::new(crate::ResourceLedgerLimits::default()).unwrap();
        let package = acquired_package(&ledger);
        let baseline = ledger.snapshot().unwrap().current_total;
        let mut worker =
            ReusableMiniLmWorker::launch(&package, &ledger, &Cancellation::default()).unwrap();
        let staged_model = worker.staged_model_path();
        worker.stage_locks.as_mut().unwrap().invalidate_for_test();
        assert_eq!(worker.poll(), Err(Error::ArtifactRejected));
        assert!(worker.worker_exited());
        assert!(!staged_model.exists());
        assert_eq!(ledger.snapshot().unwrap().current_total, baseline);
        drop(worker);
        drop(package);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    #[ignore = "requires the already acquired pinned MiniLM model and verified ORT runtime"]
    fn actual_contained_reusable_worker_crash_is_reaped_before_acl_and_stage_cleanup() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::{
            Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
            System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
            },
        };
        let ledger = ResourceLedger::new(crate::ResourceLedgerLimits::default()).unwrap();
        let package = acquired_package(&ledger);
        let baseline = ledger.snapshot().unwrap().current_total;
        let mut worker =
            ReusableMiniLmWorker::launch(&package, &ledger, &Cancellation::default()).unwrap();
        let model = worker.staged_model_path();
        let sid = worker.appcontainer_sid().to_owned();
        assert!(
            crate::worker::minilm_sync_probe::model_sid_read_mask(&model, &sid)
                .unwrap()
                .is_some()
        );
        let process = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | 0x0010_0000,
                0,
                worker.worker_pid(),
            )
        };
        assert!(!process.is_null());
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_TIMEOUT
        );
        assert_ne!(
            unsafe { TerminateProcess(process.as_raw_handle(), 0xD4B2) },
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
        assert_eq!(exit_code, 0xD4B2);
        assert_eq!(worker.poll(), Err(Error::WorkerFailed));
        assert!(worker.worker_exited());
        assert!(!model.exists());
        assert_eq!(ledger.snapshot().unwrap().current_total, baseline);
        drop(worker);
        drop(package);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    #[ignore = "requires the already acquired pinned MiniLM model and verified ORT runtime"]
    fn distinct_reusable_sessions_cannot_reuse_an_authorization_scope() {
        let ledger = ResourceLedger::new(crate::ResourceLedgerLimits::default()).unwrap();
        let package = acquired_package(&ledger);
        let mut first =
            ReusableMiniLmWorker::launch(&package, &ledger, &Cancellation::default()).unwrap();
        let first_pid = first.worker_pid();
        let first_sid = first.appcontainer_sid().to_owned();
        first.close().unwrap();
        drop(first);
        let mut second =
            ReusableMiniLmWorker::launch(&package, &ledger, &Cancellation::default()).unwrap();
        assert_ne!(second.worker_pid(), first_pid);
        assert_ne!(second.appcontainer_sid(), first_sid);
        second.close().unwrap();
        drop(second);
        drop(package);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    #[ignore = "requires a real 10-minute contained reusable-session lifetime run"]
    fn real_worker_exits_at_the_ten_minute_lifetime_after_kept_alive_requests() {
        let ledger = ResourceLedger::new(crate::ResourceLedgerLimits::default()).unwrap();
        let package = acquired_package(&ledger);
        let mut worker =
            ReusableMiniLmWorker::launch(&package, &ledger, &Cancellation::default()).unwrap();
        let started = Instant::now();
        let input = SyntheticInput {
            active_tokens: 8,
            variant: 0,
        };
        while started.elapsed() + Duration::from_secs(35)
            < Duration::from_millis(reusable_protocol::LIFETIME_MS)
        {
            std::thread::sleep(Duration::from_secs(25));
            let result = worker
                .infer_synthetic(input, &Cancellation::default())
                .unwrap();
            drop(result);
        }
        let remaining =
            Duration::from_millis(reusable_protocol::LIFETIME_MS).saturating_sub(started.elapsed());
        std::thread::sleep(remaining + Duration::from_secs(3));
        assert!(worker.worker_exited());
        assert_eq!(worker.poll(), Err(Error::WorkerTimedOut));
        assert!(!worker.staged_model_path().exists());
        drop(worker);
        drop(package);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }
}
