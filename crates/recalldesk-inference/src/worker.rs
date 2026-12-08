//! Debug-only synthetic inference process adapter using shared worker trust and supervision.
use crate::protocol::{Request, Response};
use crate::{
    Cancellation, Embeddings, Error, InferenceRuntime, SyntheticRuntime, TokenBatch, protocol,
};
use recalldesk_worker::{
    WorkerError,
    resources::{
        AggregateResourceLimits, ResourceAmounts, ResourceBytes, ResourceCategory, ResourceLedger,
        ResourceReservation,
    },
    supervisor::{
        CancellationToken, OwnedWorker, SupervisionError, TransportLimits, WorkerProtocol,
    },
    trust::VerifiedWorker,
};
#[cfg(all(windows, feature = "onnx-runtime"))]
use std::sync::{Arc, atomic::AtomicBool};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const WORKER_MEMORY_LIMIT: u64 = 256 * 1024 * 1024;
const MAX_WIRE_BYTES: usize = protocol::MAX_FRAME_BYTES + protocol::HEADER_BYTES;
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(all(
    windows,
    feature = "onnx-runtime",
    feature = "test-hooks",
    debug_assertions
))]
#[path = "minilm_read_probe.rs"]
pub mod minilm_read_probe;

#[cfg(all(
    windows,
    feature = "onnx-runtime",
    feature = "test-hooks",
    debug_assertions
))]
#[path = "minilm_sync_probe.rs"]
pub mod minilm_sync_probe;

#[cfg(all(windows, feature = "onnx-runtime"))]
fn sampled_working_set(pid: u32) -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ},
        },
    };
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) } != 0;
    unsafe { CloseHandle(handle) };
    ok.then_some(counters.WorkingSetSize as u64)
}

struct InferProtocol;
impl WorkerProtocol for InferProtocol {
    type Error = Error;

    fn write_request(
        &self,
        writer: &mut dyn Write,
        request: &[u8],
        max_wire_bytes: usize,
    ) -> Result<(), Self::Error> {
        if request.len() > protocol::MAX_FRAME_BYTES {
            return Err(Error::InvalidRequest("request payload limit"));
        }
        let frame = protocol::frame(request)?;
        if frame.len() > max_wire_bytes {
            return Err(Error::InvalidRequest("request wire limit"));
        }
        writer.write_all(&frame).map_err(|_| Error::WorkerFailed)
    }

    fn read_response(
        &self,
        reader: &mut dyn Read,
        max_wire_bytes: usize,
    ) -> Result<Vec<u8>, Self::Error> {
        if max_wire_bytes > MAX_WIRE_BYTES {
            return Err(Error::InvalidRequest("response wire limit"));
        }
        protocol::read_frame(reader)
    }

    fn is_disconnect(&self, _error: &Self::Error) -> bool {
        true
    }
}

impl CancellationToken for Cancellation {
    fn is_cancelled(&self) -> bool {
        self.check().is_err()
    }
}

/// One bounded synthetic inference request in a dedicated debug worker.
/// Construction cannot select an executable, environment, handles or capabilities.
pub struct SyntheticInferenceWorker;

/// A validated result whose shared-ledger charge follows its ownership.
pub struct ManagedInferenceResult {
    value: Embeddings,
    _reservation: ResourceReservation,
}

#[cfg(all(windows, feature = "onnx-runtime"))]
pub struct ManagedMiniLmResult {
    value: Vec<f32>,
    _reservation: ResourceReservation,
    #[cfg(feature = "test-hooks")]
    timings: crate::phase_timing::TimingProfile,
}

#[cfg(all(windows, feature = "onnx-runtime", feature = "test-hooks"))]
impl ManagedMiniLmResult {
    /// Untrusted diagnostic timings, validated for framing and request association.
    pub fn timing_profile(&self) -> &crate::phase_timing::TimingProfile {
        &self.timings
    }
}

#[cfg(all(windows, feature = "onnx-runtime"))]
impl std::ops::Deref for ManagedMiniLmResult {
    type Target = [f32];
    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl std::ops::Deref for ManagedInferenceResult {
    type Target = Embeddings;
    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl ManagedInferenceResult {
    fn into_unmanaged(self) -> Embeddings {
        self.value
    }
}

/// Debug-only probe of the pinned native runtime inside the isolated worker.
/// It creates and releases an ORT environment without loading a model.
#[cfg(all(windows, feature = "onnx-runtime"))]
pub struct NativeRuntimeWorker;

/// Keeps the validated native result charged until its caller releases it.
#[cfg(all(windows, feature = "onnx-runtime"))]
pub struct ManagedNativeResult {
    value: [f32; 4],
    _reservation: ResourceReservation,
}

#[cfg(all(windows, feature = "onnx-runtime"))]
impl std::ops::Deref for ManagedNativeResult {
    type Target = [f32; 4];
    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

#[cfg(all(windows, feature = "onnx-runtime"))]
impl NativeRuntimeWorker {
    /// Executes one fixed-shape MiniLM request and returns a normalized 384-float embedding.
    pub fn infer_minilm(
        package: &crate::minilm::VerifiedMiniLm,
        encoding: &crate::tokenizer::MiniLmEncoding,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<ManagedMiniLmResult, Error> {
        Self::infer_minilm_inner(
            package,
            encoding,
            ledger,
            cancellation,
            deadline,
            #[cfg(all(feature = "test-hooks", debug_assertions))]
            None,
        )
    }

    #[cfg(all(feature = "test-hooks", debug_assertions))]
    pub fn infer_minilm_synchronized(
        package: &crate::minilm::VerifiedMiniLm,
        encoding: &crate::tokenizer::MiniLmEncoding,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
        hook: minilm_sync_probe::Hook,
    ) -> Result<ManagedMiniLmResult, Error> {
        // Reject release-derived profiles before staging or launching.
        let _verified = VerifiedWorker::inference_debug().map_err(map_launch_error)?;
        Self::infer_minilm_inner(
            package,
            encoding,
            ledger,
            cancellation,
            deadline,
            Some(hook),
        )
    }

    fn infer_minilm_inner(
        package: &crate::minilm::VerifiedMiniLm,
        encoding: &crate::tokenizer::MiniLmEncoding,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
        #[cfg(all(feature = "test-hooks", debug_assertions))] hook: Option<minilm_sync_probe::Hook>,
    ) -> Result<ManagedMiniLmResult, Error> {
        #[cfg(feature = "test-hooks")]
        let mut parent_timings = Vec::with_capacity(9);
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        crate::minilm_tensor::validate_input(encoding)?;
        if package.manifest() != &crate::minilm::pinned_manifest() {
            return Err(Error::IncompatibleModel);
        }
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentModelVerification));
        cancellation.check()?;
        if deadline.is_zero() || !crate::minilm::current_cpu_supports_avx2() {
            return Err(if deadline.is_zero() {
                Error::WorkerTimedOut
            } else {
                Error::IncompatibleModel
            });
        }
        const MIB: u64 = 1024 * 1024;
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let mut lease = ledger
            .reserve(
                ResourceAmounts::ZERO
                    .with(ResourceCategory::ModelBytes, ResourceBytes(23_766_939))
                    // Leave the tokenizer's verified vocabulary lease inside
                    // the existing 256 MiB runtime-memory ceiling.
                    .with(ResourceCategory::RuntimeMemory, ResourceBytes(252 * MIB))
                    .with(
                        ResourceCategory::WorkerMemory,
                        ResourceBytes(WORKER_MEMORY_LIMIT),
                    )
                    .with(
                        ResourceCategory::TensorBytes,
                        ResourceBytes((128 * 3 * 4 + 128 * 384 * 4) as u64),
                    )
                    .with(
                        ResourceCategory::IpcStaging,
                        ResourceBytes(2 * MAX_WIRE_BYTES as u64),
                    )
                    .with(ResourceCategory::RetainedResults, ResourceBytes(384 * 4)),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentResourceAdmission));
        let started = std::time::Instant::now();
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let _runtime = crate::native_loader::prepare_parent(cancellation)?;
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentRuntimePreparation));
        cancellation.check()?;
        let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        if id == 0 {
            return Err(Error::ResourceExhausted);
        }
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let request = crate::minilm_tensor::encode_request(id, encoding)?;
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentRequestEncode));
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let staged = package.stage_debug_package(id)?;
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentStaging));
        let verified = match VerifiedWorker::inference_debug() {
            Ok(verified) => verified,
            Err(error) => {
                let _ = crate::minilm::VerifiedMiniLm::cleanup_debug_package(&staged);
                return Err(map_launch_error(error));
            }
        };
        let arguments = vec![
            OsString::from("--recalldesk-inference-worker"),
            OsString::from("--minilm-run"),
            OsString::from("--minilm-package"),
            staged
                .file_name()
                .ok_or(Error::ArtifactRejected)?
                .to_os_string(),
        ];
        #[cfg(all(feature = "test-hooks", debug_assertions))]
        let arguments = {
            let mut arguments = arguments;
            if hook.is_some() {
                arguments.push("--test-minilm-sync".into());
            }
            arguments
        };
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let mut process = match OwnedWorker::launch_debug(verified, &arguments, WORKER_MEMORY_LIMIT)
        {
            Ok(process) => process,
            Err(error) => {
                let _ = crate::minilm::VerifiedMiniLm::cleanup_debug_package(&staged);
                if error == WorkerError::CleanupUnconfirmed {
                    std::mem::forget(lease);
                }
                return Err(map_launch_error(error));
            }
        };
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentWorkerLaunch));
        let appcontainer_sid = process.appcontainer_sid().to_owned();
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        if let Err(error) =
            crate::minilm::VerifiedMiniLm::grant_debug_model_read(&staged, &appcontainer_sid)
        {
            let shutdown = process.shutdown().is_confirmed();
            let cleanup = crate::minilm::VerifiedMiniLm::cleanup_debug_package_for_sid(
                &staged,
                &appcontainer_sid,
            )
            .is_ok();
            if !shutdown || !cleanup {
                std::mem::forget(lease);
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(error);
        }
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentAclSetup));
        let Some(remaining) = deadline
            .checked_sub(started.elapsed())
            .filter(|duration| !duration.is_zero())
        else {
            let shutdown = process.shutdown().is_confirmed();
            let cleanup = crate::minilm::VerifiedMiniLm::cleanup_debug_package_for_sid(
                &staged,
                &appcontainer_sid,
            )
            .is_ok();
            if !shutdown || !cleanup {
                std::mem::forget(lease);
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(Error::WorkerTimedOut);
        };
        #[cfg(windows)]
        let sample_stop = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        let sample_peak = Arc::new(AtomicU64::new(0));
        #[cfg(windows)]
        let sampler = {
            let stop = Arc::clone(&sample_stop);
            let peak = Arc::clone(&sample_peak);
            let pid = process.process_id();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    if let Some(bytes) = sampled_working_set(pid) {
                        peak.fetch_max(bytes, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
        };
        #[cfg(all(feature = "test-hooks", debug_assertions))]
        let cleanup_probe = hook.as_ref().map(|hook| hook.cleanup_probe());
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        #[cfg(all(feature = "test-hooks", debug_assertions))]
        let exchange = if let Some(hook) = hook {
            let pid = process.process_id();
            process.exchange(
                request,
                TransportLimits {
                    max_request_bytes: MAX_WIRE_BYTES,
                    max_response_bytes: MAX_WIRE_BYTES,
                },
                cancellation,
                remaining,
                minilm_sync_probe::SyncProtocol::new(
                    hook,
                    pid,
                    id,
                    cancellation.clone(),
                    remaining,
                    appcontainer_sid.clone(),
                ),
            )
        } else {
            process.exchange(
                request,
                TransportLimits {
                    max_request_bytes: MAX_WIRE_BYTES,
                    max_response_bytes: MAX_WIRE_BYTES,
                },
                cancellation,
                remaining,
                InferProtocol,
            )
        };
        #[cfg(not(all(feature = "test-hooks", debug_assertions)))]
        let exchange = process.exchange(
            request,
            TransportLimits {
                max_request_bytes: MAX_WIRE_BYTES,
                max_response_bytes: MAX_WIRE_BYTES,
            },
            cancellation,
            remaining,
            InferProtocol,
        );
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentIpc));
        #[cfg(windows)]
        {
            sample_stop.store(true, Ordering::Release);
            let _ = sampler.join();
            eprintln!(
                "MiniLM contained worker sampled peak working set={} bytes",
                sample_peak.load(Ordering::Relaxed)
            );
        }
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let shutdown = process.shutdown().is_confirmed();
        #[cfg(all(feature = "test-hooks", debug_assertions))]
        let cleanup = if let Some(probe) = cleanup_probe {
            probe.cleanup(
                &staged,
                &appcontainer_sid,
                shutdown,
                matches!(exchange, Err(SupervisionError::WorkerCrashed)),
                process.try_wait().and_then(|status| status.code()),
            )
        } else {
            crate::minilm::VerifiedMiniLm::cleanup_debug_package_for_sid(&staged, &appcontainer_sid)
        }
        .is_ok();
        #[cfg(not(all(feature = "test-hooks", debug_assertions)))]
        let cleanup = crate::minilm::VerifiedMiniLm::cleanup_debug_package_for_sid(
            &staged,
            &appcontainer_sid,
        )
        .is_ok();
        #[cfg(feature = "test-hooks")]
        parent_timings.push(timer.finish(crate::phase_timing::Phase::ParentCleanup));
        if !shutdown || !cleanup {
            std::mem::forget(lease);
            return Err(Error::CleanupUnconfirmed);
        }
        cancellation.check()?;
        let response = exchange.map_err(map_supervision_error)?;
        if response.starts_with(b"minilm-error:") {
            return Err(match response.as_slice() {
                b"minilm-error:incompatible" => Error::IncompatibleModel,
                b"minilm-error:artifact" => Error::ArtifactRejected,
                b"minilm-error:invalid" => Error::InvalidEmbedding("MiniLM worker output"),
                b"minilm-error:init" => Error::WorkerTrustRejected,
                b"minilm-error:package-artifact" => {
                    Error::InvalidRequest("MiniLM staged model verification")
                }
                b"minilm-error:package-read" => Error::InvalidRequest("MiniLM staged model read"),
                b"minilm-error:package-resource" => Error::ResourceExhausted,
                b"minilm-error:package-cancel" => Error::Cancelled,
                b"minilm-error:package" => {
                    Error::InvalidRequest("MiniLM package worker verification")
                }
                b"minilm-error:audit" => Error::WorkerTrustRejected,
                _ => Error::WorkerFailed,
            });
        }
        // Parse untrusted diagnostics only after worker exit, ACL revocation,
        // and staging deletion have all been confirmed above.
        #[cfg(feature = "test-hooks")]
        let (values, worker_timings) =
            crate::minilm_tensor::decode_profiled_response(&response, id)?;
        #[cfg(not(feature = "test-hooks"))]
        let values = crate::minilm_tensor::decode_response(&response, id)?;
        if values.len() != 384 || values.iter().any(|value| !value.is_finite()) {
            return Err(Error::InvalidEmbedding("MiniLM embedding shape"));
        }
        let norm = values
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>();
        if !norm.is_finite() || norm <= f64::EPSILON || (norm.sqrt() - 1.0).abs() > 0.01 {
            return Err(Error::InvalidEmbedding("MiniLM embedding normalization"));
        }
        lease
            .replace(ResourceAmounts::ZERO.with(
                ResourceCategory::RetainedResults,
                ResourceBytes((384 * 4) as u64),
            ))
            .map_err(|_| Error::ResourceExhausted)?;
        Ok(ManagedMiniLmResult {
            value: values,
            _reservation: lease,
            #[cfg(feature = "test-hooks")]
            timings: {
                let profile = crate::phase_timing::TimingProfile {
                    request_id: id,
                    parent: parent_timings,
                    adapter: Vec::new(),
                    worker: worker_timings.records,
                };
                profile
                    .validate(id)
                    .map_err(|_| Error::InvalidEmbedding("MiniLM timing profile"))?;
                profile
            },
        })
    }

    pub fn initialize(cancellation: &Cancellation, deadline: Duration) -> Result<(), Error> {
        Self::probe(cancellation, deadline, false)
    }

    /// Revalidates the embedded model in the contained worker after runtime trust checks.
    /// No ONNX session or execution is performed.
    pub fn validate_synthetic_model(
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<(), Error> {
        Self::probe(cancellation, deadline, true)
    }

    pub fn infer_synthetic(
        input: &[f32],
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<[f32; 4], Error> {
        let ledger = ResourceLedger::new(AggregateResourceLimits::default())
            .map_err(|_| Error::ResourceExhausted)?;
        Self::infer_synthetic_inner(input, cancellation, deadline, None, &ledger)
            .map(|result| result.value)
    }

    /// Synthetic debug inference on an application-owned shared ledger.
    pub fn infer_synthetic_admitted(
        input: &[f32],
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<ManagedNativeResult, Error> {
        Self::infer_synthetic_inner(input, cancellation, deadline, None, ledger)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn infer_synthetic_fixture(
        mode: &str,
        input: &[f32],
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<[f32; 4], Error> {
        if ![
            "forged-output",
            "forged-shape",
            "forged-id",
            "timeout",
            "cleanup-failure",
        ]
        .contains(&mode)
        {
            return Err(Error::InvalidRequest("unknown model fixture"));
        }
        let ledger = ResourceLedger::new(AggregateResourceLimits::default())
            .map_err(|_| Error::ResourceExhausted)?;
        Self::infer_synthetic_inner(input, cancellation, deadline, Some(mode), &ledger)
            .map(|result| result.value)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn infer_synthetic_fixture_admitted(
        mode: &str,
        input: &[f32],
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<ManagedNativeResult, Error> {
        if ![
            "forged-output",
            "forged-shape",
            "forged-id",
            "timeout",
            "cleanup-failure",
        ]
        .contains(&mode)
        {
            return Err(Error::InvalidRequest("unknown model fixture"));
        }
        Self::infer_synthetic_inner(input, cancellation, deadline, Some(mode), ledger)
    }

    fn infer_synthetic_inner(
        input: &[f32],
        cancellation: &Cancellation,
        deadline: Duration,
        fixture: Option<&str>,
        ledger: &ResourceLedger,
    ) -> Result<ManagedNativeResult, Error> {
        let input = crate::native_tensor::validate_input(input)?;
        cancellation.check()?;
        if deadline.is_zero() {
            return Err(Error::WorkerTimedOut);
        }
        const MIB: u64 = 1024 * 1024;
        let amounts = ResourceAmounts::ZERO
            .with(ResourceCategory::ModelBytes, ResourceBytes(512))
            .with(ResourceCategory::RuntimeMemory, ResourceBytes(256 * MIB))
            .with(ResourceCategory::WorkerMemory, ResourceBytes(256 * MIB))
            .with(ResourceCategory::TensorBytes, ResourceBytes(32))
            .with(
                ResourceCategory::IpcStaging,
                ResourceBytes(2 * MAX_WIRE_BYTES as u64),
            )
            .with(ResourceCategory::RetainedResults, ResourceBytes(16));
        let mut lease = ledger
            .reserve(amounts)
            .map_err(|_| Error::ResourceExhausted)?;
        let started = std::time::Instant::now();
        let _runtime = crate::native_loader::prepare_parent(cancellation)?;
        let _model = crate::synthetic_onnx::prepare(cancellation)?;
        cancellation.check()?;
        if deadline <= started.elapsed() {
            return Err(Error::WorkerTimedOut);
        }
        let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        if id == 0 {
            return Err(Error::ResourceExhausted);
        }
        let mut args = vec![
            OsString::from("--recalldesk-inference-worker"),
            OsString::from("--model-run"),
        ];
        if let Some(mode) = fixture {
            args.push(OsString::from(mode));
        }
        let verified = VerifiedWorker::inference_debug().map_err(map_launch_error)?;
        let mut process = match OwnedWorker::launch_debug(verified, &args, WORKER_MEMORY_LIMIT) {
            Ok(process) => process,
            Err(error) => {
                if error == WorkerError::CleanupUnconfirmed {
                    std::mem::forget(lease);
                }
                return Err(map_launch_error(error));
            }
        };
        #[cfg(feature = "test-hooks")]
        if fixture == Some("cleanup-failure") {
            process.force_cleanup_unconfirmed_for_test();
        }
        let remaining = deadline
            .checked_sub(started.elapsed())
            .filter(|duration| !duration.is_zero());
        let Some(remaining) = remaining else {
            if !process.shutdown().is_confirmed() {
                std::mem::forget(lease);
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(Error::WorkerTimedOut);
        };
        let exchange = process.exchange(
            crate::native_tensor::encode_request(id, &input),
            TransportLimits {
                max_request_bytes: MAX_WIRE_BYTES,
                max_response_bytes: MAX_WIRE_BYTES,
            },
            cancellation,
            remaining,
            InferProtocol,
        );
        if !process.shutdown().is_confirmed() {
            std::mem::forget(lease);
            return Err(Error::CleanupUnconfirmed);
        }
        cancellation.check()?;
        let response = exchange.map_err(map_supervision_error)?;
        let value = crate::native_tensor::decode_response(&response, id, &input)?;
        lease
            .replace(
                ResourceAmounts::ZERO.with(ResourceCategory::RetainedResults, ResourceBytes(16)),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        Ok(ManagedNativeResult {
            value,
            _reservation: lease,
        })
    }

    fn probe(cancellation: &Cancellation, deadline: Duration, model: bool) -> Result<(), Error> {
        cancellation.check()?;
        if deadline.is_zero() {
            return Err(Error::WorkerTimedOut);
        }
        let ledger = ResourceLedger::new(AggregateResourceLimits::default())
            .map_err(|_| Error::ResourceExhausted)?;
        let lease = ledger
            .reserve(
                ResourceAmounts::ZERO
                    .with(
                        ResourceCategory::ModelBytes,
                        ResourceBytes(if model { 512 } else { 1 }),
                    )
                    .with(
                        ResourceCategory::RuntimeMemory,
                        ResourceBytes(256 * 1024 * 1024),
                    )
                    .with(
                        ResourceCategory::WorkerMemory,
                        ResourceBytes(WORKER_MEMORY_LIMIT),
                    )
                    .with(
                        ResourceCategory::IpcStaging,
                        ResourceBytes(2 * MAX_WIRE_BYTES as u64),
                    ),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        let started = std::time::Instant::now();
        let _prepared = crate::native_loader::prepare_parent(cancellation)?;
        let _model = if model {
            Some(crate::synthetic_onnx::prepare(cancellation)?)
        } else {
            None
        };
        cancellation.check()?;
        if deadline <= started.elapsed() {
            return Err(Error::WorkerTimedOut);
        }
        let verified = VerifiedWorker::inference_debug().map_err(map_launch_error)?;
        let process = OwnedWorker::launch_debug(
            verified,
            &[
                OsString::from("--recalldesk-inference-worker"),
                OsString::from(if model {
                    "--model-validate"
                } else {
                    "--native-init"
                }),
            ],
            WORKER_MEMORY_LIMIT,
        );
        let process = match process {
            Ok(process) => process,
            Err(error) => {
                if error == WorkerError::CleanupUnconfirmed {
                    std::mem::forget(lease);
                }
                return Err(map_launch_error(error));
            }
        };
        let mut process = process;
        let remaining = deadline
            .checked_sub(started.elapsed())
            .filter(|value| !value.is_zero());
        let Some(remaining) = remaining else {
            if !process.shutdown().is_confirmed() {
                std::mem::forget(lease);
                return Err(Error::CleanupUnconfirmed);
            }
            return Err(Error::WorkerTimedOut);
        };
        let request: &[u8] = if model {
            b"model-validate-v1"
        } else {
            b"native-init-v1"
        };
        let exchange = process.exchange(
            request.to_vec(),
            TransportLimits {
                max_request_bytes: MAX_WIRE_BYTES,
                max_response_bytes: MAX_WIRE_BYTES,
            },
            cancellation,
            remaining,
            InferProtocol,
        );
        if !process.shutdown().is_confirmed() {
            std::mem::forget(lease);
            return Err(Error::CleanupUnconfirmed);
        }
        cancellation.check()?;
        match exchange.map_err(map_supervision_error)?.as_slice() {
            b"native-ready-v1" | b"model-validated-v1" => Ok(()),
            b"native-rejected-v1" => Err(Error::ArtifactRejected),
            b"native-incompatible-v1" => Err(Error::IncompatibleModel),
            b"native-unavailable-v1" => Err(Error::WorkerTrustRejected),
            _ => Err(Error::WorkerFailed),
        }
    }
}

#[cfg(all(windows, feature = "onnx-runtime"))]
pub fn run_native_worker() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let model = args == ["--recalldesk-inference-worker", "--model-validate"];
    let run = args == ["--recalldesk-inference-worker", "--model-run"];
    let minilm_package = args
        .get(3)
        .filter(|name| {
            let value = name.as_str();
            value.starts_with("recalldesk-minilm-package-")
                && !value.chars().any(|ch| matches!(ch, '\\' | '/' | ':' | '.'))
        })
        .cloned();
    #[cfg(all(feature = "test-hooks", debug_assertions))]
    let synchronized = args.len() == 5
        && args[4] == "--test-minilm-sync"
        && env!("RECALLDESK_INFERENCE_BUILD_PROFILE") == "debug";
    #[cfg(not(all(feature = "test-hooks", debug_assertions)))]
    let synchronized = false;
    let minilm_run = (args.len() == 4 || synchronized)
        && args[0] == "--recalldesk-inference-worker"
        && args[1] == "--minilm-run"
        && args[2] == "--minilm-package"
        && minilm_package.is_some();
    #[cfg(feature = "test-hooks")]
    let fixture = if args.len() == 3
        && args[0] == "--recalldesk-inference-worker"
        && args[1] == "--model-run"
        && [
            "forged-output",
            "forged-shape",
            "forged-id",
            "timeout",
            "cleanup-failure",
        ]
        .contains(&args[2].as_str())
    {
        Some(args[2].as_str())
    } else {
        None
    };
    #[cfg(not(feature = "test-hooks"))]
    let fixture: Option<&str> = None;
    if !model
        && !run
        && !minilm_run
        && fixture.is_none()
        && args != ["--recalldesk-inference-worker", "--native-init"]
    {
        return Err(Error::InvalidLifecycle);
    }
    if minilm_run {
        #[cfg(feature = "test-hooks")]
        let mut timing_records = Vec::with_capacity(9);
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let request = protocol::read_frame(&mut io::stdin().lock())?;
        let (id, input_ids, attention_mask, token_type_ids) =
            crate::minilm_tensor::decode_request(&request)?;
        #[cfg(feature = "test-hooks")]
        timing_records.push(timer.finish(crate::phase_timing::Phase::WorkerRequestDecode));
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let initialized = crate::native_loader::initialize();
        #[cfg(feature = "test-hooks")]
        timing_records.push(timer.finish(crate::phase_timing::Phase::RuntimeInitialize));
        if let Err(error) = initialized {
            let marker = match error {
                Error::IncompatibleModel => b"minilm-error:incompatible".as_slice(),
                Error::ArtifactRejected => b"minilm-error:artifact".as_slice(),
                _ => b"minilm-error:init".as_slice(),
            };
            protocol::write_frame(&mut io::stdout().lock(), marker)?;
            return Ok(());
        }
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let root = std::env::current_exe()
            .map_err(|_| Error::ArtifactRejected)?
            .parent()
            .ok_or(Error::ArtifactRejected)?
            .join(minilm_package.ok_or(Error::InvalidLifecycle)?);
        let model_bytes = match std::fs::read(root.join("model.onnx")) {
            Ok(bytes) => bytes,
            Err(_) => {
                protocol::write_frame(&mut io::stdout().lock(), b"minilm-error:package-read")?;
                return Ok(());
            }
        };
        #[cfg(feature = "test-hooks")]
        timing_records.push(timer.finish(crate::phase_timing::Phase::ModelRead));
        #[cfg(feature = "test-hooks")]
        let timer = crate::phase_timing::Timer::start();
        let model_verified = crate::minilm::verify_staged_model(&model_bytes);
        #[cfg(feature = "test-hooks")]
        timing_records.push(timer.finish(crate::phase_timing::Phase::ModelVerify));
        if let Err(error) = model_verified {
            let marker = match error {
                Error::IncompatibleModel => b"minilm-error:incompatible".as_slice(),
                _ => b"minilm-error:package-artifact".as_slice(),
            };
            protocol::write_frame(&mut io::stdout().lock(), marker)?;
            return Ok(());
        }
        #[cfg(all(feature = "test-hooks", debug_assertions))]
        if synchronized {
            minilm_sync_probe::worker_barrier(id)?;
        }
        #[cfg(feature = "test-hooks")]
        let (result, mut execution_timings) = match crate::minilm_tensor::execute_profiled(
            &model_bytes,
            input_ids,
            attention_mask,
            token_type_ids,
        ) {
            Ok((values, records)) => (Ok(values), records),
            Err(error) => (Err(error), Vec::new()),
        };
        #[cfg(feature = "test-hooks")]
        timing_records.append(&mut execution_timings);
        #[cfg(not(feature = "test-hooks"))]
        let result =
            crate::minilm_tensor::execute(&model_bytes, input_ids, attention_mask, token_type_ids);
        if let Err(error) = crate::native_loader::audit_after_execution() {
            protocol::write_frame(&mut io::stdout().lock(), b"minilm-error:audit")?;
            let _ = error;
            return Ok(());
        }
        let values = match result {
            Ok(values) => values,
            Err(error) => {
                let marker = match error {
                    Error::IncompatibleModel => b"minilm-error:incompatible".as_slice(),
                    Error::ArtifactRejected => b"minilm-error:artifact".as_slice(),
                    Error::InvalidEmbedding(_) => b"minilm-error:invalid".as_slice(),
                    _ => b"minilm-error:worker".as_slice(),
                };
                protocol::write_frame(&mut io::stdout().lock(), marker)?;
                let _ = error;
                return Ok(());
            }
        };
        #[cfg(feature = "test-hooks")]
        let response_timer = crate::phase_timing::Timer::start();
        let response = crate::minilm_tensor::encode_response(id, &values)?;
        #[cfg(feature = "test-hooks")]
        {
            let mut response = response;
            timing_records
                .push(response_timer.finish(crate::phase_timing::Phase::ResponseSerialize));
            let diagnostics = crate::phase_timing::TimingRecordSet {
                request_id: id,
                records: timing_records,
            }
            .encode()
            .map_err(|_| Error::WorkerFailed)?;
            response.extend_from_slice(&diagnostics);
            response.extend_from_slice(b"RDPH");
            response.extend_from_slice(&(diagnostics.len() as u32).to_le_bytes());
            return protocol::write_frame(&mut io::stdout().lock(), &response);
        }
        #[cfg(not(feature = "test-hooks"))]
        return protocol::write_frame(&mut io::stdout().lock(), &response);
    }
    if run || fixture.is_some() {
        let request = protocol::read_frame(&mut io::stdin().lock())?;
        let (id, input) = crate::native_tensor::decode_request(&request)?;
        if fixture == Some("timeout") {
            std::thread::sleep(Duration::from_secs(10));
        }
        crate::native_loader::initialize()?;
        let model = crate::synthetic_onnx::prepare(&Cancellation::default())?;
        let result = crate::native_tensor::execute(&model, &input);
        crate::native_loader::audit_after_execution()?;
        let result = result?;
        let mut response = crate::native_tensor::encode_response(id, &result);
        match fixture {
            Some("forged-output") => response[22..26].copy_from_slice(&100f32.to_le_bytes()),
            Some("forged-shape") => response[15] = 5,
            Some("forged-id") => response[4] ^= 1,
            _ => {}
        }
        return protocol::write_frame(&mut io::stdout().lock(), &response);
    }
    let expected: &[u8] = if model {
        b"model-validate-v1"
    } else {
        b"native-init-v1"
    };
    if protocol::read_frame(&mut io::stdin().lock())? != expected {
        return Err(Error::InvalidRequest("native request"));
    }
    if let Err(error) = crate::native_loader::initialize() {
        let response: &[u8] = match error {
            Error::IncompatibleModel => b"native-incompatible-v1",
            Error::WorkerTrustRejected => b"native-unavailable-v1",
            _ => b"native-rejected-v1",
        };
        return protocol::write_frame(&mut io::stdout().lock(), response);
    }
    if model {
        crate::synthetic_onnx::prepare(&Cancellation::default())?;
        protocol::write_frame(&mut io::stdout().lock(), b"model-validated-v1")
    } else {
        protocol::write_frame(&mut io::stdout().lock(), b"native-ready-v1")
    }
}

impl SyntheticInferenceWorker {
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn infer_fixture(
        mode: &str,
        batch: &TokenBatch,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<Embeddings, Error> {
        if ![
            "malformed",
            "forged-id",
            "forged-model",
            "oversized",
            "timeout",
            "crash",
            "cleanup-failure",
        ]
        .contains(&mode)
        {
            return Err(Error::InvalidRequest("unknown synthetic worker fixture"));
        }
        let ledger = ResourceLedger::new(AggregateResourceLimits::default())
            .map_err(|_| Error::ResourceExhausted)?;
        Self::infer_inner(Some(mode), batch, &ledger, cancellation, deadline)
            .map(ManagedInferenceResult::into_unmanaged)
    }

    pub fn infer(
        batch: &TokenBatch,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<Embeddings, Error> {
        let ledger = ResourceLedger::new(AggregateResourceLimits::default())
            .map_err(|_| Error::ResourceExhausted)?;
        Self::infer_inner(None, batch, &ledger, cancellation, deadline)
            .map(ManagedInferenceResult::into_unmanaged)
    }

    pub fn infer_admitted(
        batch: &TokenBatch,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<ManagedInferenceResult, Error> {
        Self::infer_inner(None, batch, ledger, cancellation, deadline)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn infer_fixture_admitted(
        mode: &str,
        batch: &TokenBatch,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<ManagedInferenceResult, Error> {
        if ![
            "malformed",
            "forged-id",
            "forged-model",
            "oversized",
            "timeout",
            "crash",
            "cleanup-failure",
        ]
        .contains(&mode)
        {
            return Err(Error::InvalidRequest("unknown synthetic worker fixture"));
        }
        Self::infer_inner(Some(mode), batch, ledger, cancellation, deadline)
    }

    fn infer_inner(
        fixture: Option<&str>,
        batch: &TokenBatch,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<ManagedInferenceResult, Error> {
        let manifest = crate::synthetic_manifest();
        manifest.validate()?;
        batch.validate(&manifest.tokenizer)?;
        cancellation.check()?;
        if deadline.is_zero() {
            return Err(Error::WorkerTimedOut);
        }
        // Charge the largest framed request and response before encoding or launch.
        let mut lease = ledger
            .reserve(
                ResourceAmounts::ZERO
                    .with(ResourceCategory::ModelBytes, ResourceBytes(1))
                    .with(
                        ResourceCategory::RuntimeMemory,
                        ResourceBytes(64 * 1024 * 1024),
                    )
                    .with(
                        ResourceCategory::WorkerMemory,
                        ResourceBytes(WORKER_MEMORY_LIMIT),
                    )
                    .with(
                        ResourceCategory::TensorBytes,
                        ResourceBytes(2 * MAX_WIRE_BYTES as u64),
                    )
                    .with(
                        ResourceCategory::IpcStaging,
                        ResourceBytes(2 * MAX_WIRE_BYTES as u64),
                    )
                    .with(
                        ResourceCategory::RetainedResults,
                        ResourceBytes(MAX_WIRE_BYTES as u64),
                    ),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        let request_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        if request_id == 0 {
            return Err(Error::ResourceExhausted);
        }
        let deadline_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::WorkerTimedOut)?
            .as_millis()
            .checked_add(deadline.as_millis())
            .and_then(|value| u64::try_from(value).ok())
            .ok_or(Error::WorkerTimedOut)?;
        let mut guard = protocol::ParentGuard::new(manifest.clone())?;
        guard.begin(request_id, deadline_unix_ms, batch.token_ids.len())?;
        let request = protocol::encode_request(&Request::Infer {
            request_id,
            deadline_unix_ms,
            model: manifest.identity.clone(),
            batch: batch.clone(),
        })?;

        let verified = VerifiedWorker::inference_debug().map_err(map_launch_error)?;
        let mut arguments = vec![OsString::from("--recalldesk-inference-worker")];
        if let Some(mode) = fixture {
            arguments.push(OsString::from("--fixture"));
            arguments.push(OsString::from(mode));
        }
        let mut process = match OwnedWorker::launch_debug(verified, &arguments, WORKER_MEMORY_LIMIT)
        {
            Ok(process) => process,
            Err(error) => {
                if error == WorkerError::CleanupUnconfirmed {
                    std::mem::forget(lease);
                }
                return Err(map_launch_error(error));
            }
        };
        #[cfg(feature = "test-hooks")]
        if fixture == Some("cleanup-failure") {
            process.force_cleanup_unconfirmed_for_test();
        }
        let exchange = process.exchange(
            request,
            TransportLimits {
                max_request_bytes: MAX_WIRE_BYTES,
                max_response_bytes: MAX_WIRE_BYTES,
            },
            cancellation,
            deadline,
            InferProtocol,
        );
        let cleanup = process.shutdown();
        if !cleanup.is_confirmed() {
            std::mem::forget(lease);
            return Err(Error::CleanupUnconfirmed);
        }
        cancellation.check()?;
        let response = exchange.map_err(map_supervision_error)?;
        let response = protocol::decode_response(&response)?;
        match guard.validate_response(response, current_unix_ms()?)? {
            Response::Result {
                embeddings,
                request_id: _,
            } => {
                // Parent validation is independent of worker-side validation.
                embeddings.validate(&manifest, batch.token_ids.len())?;
                lease
                    .replace(ResourceAmounts::ZERO.with(
                        ResourceCategory::RetainedResults,
                        ResourceBytes(MAX_WIRE_BYTES as u64),
                    ))
                    .map_err(|_| Error::ResourceExhausted)?;
                Ok(ManagedInferenceResult {
                    value: embeddings,
                    _reservation: lease,
                })
            }
            Response::Cancelled { .. } => Err(Error::Cancelled),
            Response::Error { .. } | Response::Stopped => Err(Error::WorkerFailed),
        }
    }
}

fn current_unix_ms() -> Result<u64, Error> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::WorkerTimedOut)?
            .as_millis(),
    )
    .map_err(|_| Error::WorkerTimedOut)
}

fn map_launch_error(error: WorkerError) -> Error {
    match error {
        WorkerError::TrustRejected => Error::WorkerTrustRejected,
        WorkerError::CleanupUnconfirmed => Error::CleanupUnconfirmed,
        _ => Error::WorkerFailed,
    }
}

fn map_supervision_error(error: SupervisionError<Error>) -> Error {
    match error {
        SupervisionError::Cancelled => Error::Cancelled,
        SupervisionError::TimedOut => Error::WorkerTimedOut,
        SupervisionError::CleanupUnconfirmed => Error::CleanupUnconfirmed,
        _ => Error::WorkerFailed,
    }
}

/// Entry point used only by the dedicated synthetic inference worker binary.
pub fn run_synthetic_worker() -> Result<(), Error> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) != Some("--recalldesk-inference-worker") {
        return Err(Error::InvalidLifecycle);
    }
    let fixture = if args.len() == 3 && args[1] == "--fixture" {
        Some(args[2].as_str())
    } else if args.len() == 1 {
        None
    } else {
        return Err(Error::InvalidRequest("worker arguments"));
    };
    let manifest = crate::synthetic_manifest();
    let cancellation = Cancellation::default();
    let mut runtime = SyntheticRuntime::default();
    runtime.load(manifest.clone(), &cancellation)?;
    let request_bytes = protocol::read_frame(&mut io::stdin().lock())?;
    let request = protocol::decode_request(&request_bytes)?;
    let Request::Infer {
        request_id,
        deadline_unix_ms,
        model,
        batch,
    } = request
    else {
        return Err(Error::InvalidRequest("one inference request expected"));
    };
    if fixture == Some("timeout") {
        std::thread::sleep(Duration::from_secs(10));
    }
    if fixture == Some("crash") {
        std::process::exit(17);
    }
    if current_unix_ms()? > deadline_unix_ms {
        return Err(Error::WorkerTimedOut);
    }
    let mut response = protocol::handle_synthetic(
        &mut runtime,
        Request::Infer {
            request_id,
            deadline_unix_ms,
            model,
            batch,
        },
        &manifest,
        &cancellation,
        current_unix_ms()?,
    )?;
    match fixture {
        Some("malformed") => {
            io::stdout()
                .write_all(&[1, 0, 0, 0, 2, 0, 0, 0, 0xff])
                .map_err(|_| Error::WorkerFailed)?;
            return Ok(());
        }
        Some("oversized") => {
            let mut frame = Vec::with_capacity(protocol::HEADER_BYTES);
            frame.extend_from_slice(&((protocol::MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
            frame.extend_from_slice(&protocol::PROTOCOL_VERSION.to_le_bytes());
            io::stdout()
                .write_all(&frame)
                .map_err(|_| Error::WorkerFailed)?;
            return Ok(());
        }
        Some("forged-id") => {
            if let Response::Result { request_id, .. } = &mut response {
                *request_id = request_id.wrapping_add(1);
            }
        }
        Some("forged-model") => {
            if let Response::Result { embeddings, .. } = &mut response {
                embeddings.model.immutable_revision = "forged-r".into();
            }
        }
        _ => {}
    }
    let response = protocol::encode_response(&response)?;
    protocol::write_frame(&mut io::stdout().lock(), &response)
}
