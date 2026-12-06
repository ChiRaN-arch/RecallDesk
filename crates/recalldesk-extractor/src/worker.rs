use crate::registry::Parser;
use crate::{
    ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState, ExtractionStatistics,
    ExtractionWarning, ExtractionWarningKind, IpcError, IpcMessage, SyntheticEchoParser,
};
use recalldesk_database::ResourceBudget;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy)]
pub enum SyntheticWorkerMode {
    Normal,
    Crash,
    Timeout,
    Partial,
}

#[cfg(any(not(windows), test))]
fn kill_failed_spawn(child: &mut std::process::Child) -> bool {
    let _ = child.kill();
    let until = Instant::now() + Duration::from_millis(250);
    while child.try_wait().ok().flatten().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    child.try_wait().ok().flatten().is_some()
}

/// Owns every operating-system resource belonging to one worker process.
///
/// Windows synthetic dispatch owns a native AppContainer process; other
/// platforms retain Child. IPC ownership and supervisor cleanup are shared.
enum ProcessBackend {
    #[cfg(not(windows))]
    Standard(std::process::Child),
    #[cfg(windows)]
    Native(crate::isolation::appcontainer::NativeProcess),
}
struct WorkerProcess {
    child: ProcessBackend,
    stdin: Option<Box<dyn Write + Send>>,
    stdout: Option<Box<dyn Read + Send>>,
}

impl WorkerProcess {
    #[cfg(all(windows, test))]
    fn native(executable: &std::path::Path, arguments: &str) -> Result<Self, IpcError> {
        let mut command = Command::new(executable);
        command.args(arguments.split_whitespace());
        Self::native_command(&command, 256 * 1024 * 1024)
    }
    #[cfg(windows)]
    fn native_command(policy: &Command, memory: u64) -> Result<Self, IpcError> {
        use std::os::windows::{
            ffi::{OsStrExt, OsStringExt},
            io::AsRawHandle,
        };
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        let (input, parent_input) = std::io::pipe().map_err(|_| IpcError::Io)?;
        let (parent_output, output) = std::io::pipe().map_err(|_| IpcError::Io)?;
        let stderr = std::fs::OpenOptions::new()
            .write(true)
            .open("NUL")
            .map_err(|_| IpcError::Io)?;
        let handles = [
            input.as_raw_handle(),
            output.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        for handle in handles {
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                return Err(IpcError::Io);
            }
        }
        // Quote each native argument using the Windows C-runtime argv contract.
        let mut command = Vec::new();
        for arg in std::iter::once(policy.get_program()).chain(policy.get_args()) {
            command.push(34);
            let mut slashes = 0;
            for unit in arg.encode_wide() {
                if unit == 92 {
                    slashes += 1;
                    continue;
                }
                command.extend(std::iter::repeat_n(
                    92,
                    if unit == 34 { slashes * 2 + 1 } else { slashes },
                ));
                slashes = 0;
                command.push(unit);
            }
            command.extend(std::iter::repeat_n(92, slashes * 2));
            command.extend([34, 32]);
        }
        let command = std::ffi::OsString::from_wide(&command);
        let child = crate::isolation::appcontainer::launch(
            std::path::Path::new(policy.get_program()),
            &command,
            &handles,
            memory,
        )
        .map_err(|error| {
            if error.contains("cleanup unconfirmed") {
                IpcError::CleanupUnconfirmed
            } else {
                IpcError::Io
            }
        })?;
        drop((input, output, stderr));
        Ok(Self {
            child: ProcessBackend::Native(child),
            stdin: Some(Box::new(parent_input)),
            stdout: Some(Box::new(parent_output)),
        })
    }
    #[cfg(not(windows))]
    fn new(
        child: std::process::Child,
        stdin: Option<std::process::ChildStdin>,
        stdout: Option<std::process::ChildStdout>,
    ) -> Result<Self, IpcError> {
        if stdin.is_none() || stdout.is_none() {
            return Err(IpcError::Io);
        }
        Ok(Self {
            child: ProcessBackend::Standard(child),
            stdin: stdin.map(|v| Box::new(v) as Box<dyn Write + Send>),
            stdout: stdout.map(|v| Box::new(v) as Box<dyn Read + Send>),
        })
    }

    fn process_id(&self) -> u32 {
        match &self.child {
            #[cfg(not(windows))]
            ProcessBackend::Standard(child) => child.id(),
            #[cfg(windows)]
            ProcessBackend::Native(child) => child.id,
        }
    }

    fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        match &mut self.child {
            #[cfg(not(windows))]
            ProcessBackend::Standard(child) => child.try_wait().ok().flatten(),
            #[cfg(windows)]
            ProcessBackend::Native(child) => child.status().ok().flatten(),
        }
    }

    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.stdin.take()
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stdout.take()
    }

    fn terminate(&mut self) {
        match &mut self.child {
            #[cfg(not(windows))]
            ProcessBackend::Standard(child) => {
                let _ = child.kill();
            }
            #[cfg(windows)]
            ProcessBackend::Native(child) => child.terminate(),
        }
        drop(self.stdin.take());
        drop(self.stdout.take());
    }

    fn reaped(&mut self) -> bool {
        self.try_wait().is_some()
    }

    /// Waits only for the supplied bounded interval and reports whether the
    /// owned process was reaped. Native backends can implement this over their
    /// process handle without exposing that handle to callers.
    fn wait_bounded(&mut self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        loop {
            if self.reaped() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

mod docx_validation;
mod pptx_validation;
mod xlsx_validation;

#[cfg(all(test, windows))]
mod launch_cleanup_tests {
    #[test]
    #[ignore = "synthetic child helper launched only by launch cleanup test"]
    fn job_child() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    fn executable() -> std::path::PathBuf {
        std::fs::canonicalize(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/debug/recalldesk-extractor-worker.exe"),
        )
        .unwrap()
    }
    #[test]
    fn isolated_dispatch_reaps_partially_failed_launch() {
        crate::isolation::appcontainer::FAIL_SETUP.set(true);
        assert!(matches!(
            super::SpawnedWorker::spawn(&executable()),
            Err(crate::IpcError::Io)
        ));
        assert!(!crate::isolation::appcontainer::FAIL_SETUP.get());
    }
    #[test]
    fn native_failed_setup_rejects_untrusted_image() {
        assert!(super::WorkerProcess::native(std::path::Path::new("missing.exe"), "").is_err());
    }
    #[test]
    fn native_ipc_and_confirmed_cleanup() {
        let process =
            super::WorkerProcess::native(&executable(), "--recalldesk-extractor-worker").unwrap();
        let mut worker = super::SpawnedWorker {
            office_probe: false,
            process,
            io_threads: Vec::new(),
        };
        assert_ne!(worker.process_id(), 0);
        let request = crate::ExtractionRequest {
            job_id: crate::JobId(1),
            source: crate::AuthorizedSourceIdentity {
                root_id: 1,
                file_id: 2,
                observation_id: 3,
            },
            format_hint: crate::DocumentFormat::Synthetic,
            filename_hint: None,
            bytes: b"native roundtrip".to_vec(),
        };
        let result = worker
            .send_request(
                &request,
                &crate::ResourceBudget::default(),
                &crate::Cancellation::default(),
                std::time::Duration::from_secs(3),
            )
            .unwrap();
        assert_eq!(result.job_id, request.job_id);
        assert!(worker.try_wait().is_some());
        assert!(worker.shutdown());
    }
    #[test]
    fn native_cancellation_reaps_and_closes_endpoints() {
        let process =
            super::WorkerProcess::native(&executable(), "--recalldesk-extractor-worker").unwrap();
        let mut worker = super::SpawnedWorker {
            office_probe: false,
            process,
            io_threads: Vec::new(),
        };
        assert!(worker.try_wait().is_none());
        worker.cancel();
        assert!(worker.try_wait().is_some());
        assert!(worker.process.stdin.is_none());
        assert!(worker.process.stdout.is_none());
        assert!(worker.shutdown());
    }
    #[test]
    fn failed_launch_reaps_owned_synthetic_child() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "worker::launch_cleanup_tests::job_child",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()
            .unwrap();
        assert!(super::kill_failed_spawn(&mut child));
        assert!(child.try_wait().unwrap().is_some());
    }
}

pub struct SpawnedWorker {
    office_probe: bool,
    process: WorkerProcess,
    io_threads: Vec<JoinHandle<()>>,
}
impl SpawnedWorker {
    pub fn spawn(executable: &std::path::Path) -> Result<Self, IpcError> {
        Self::spawn_with_budget(executable, &ResourceBudget::default())
    }
    pub fn spawn_with_budget(
        executable: &std::path::Path,
        budget: &ResourceBudget,
    ) -> Result<Self, IpcError> {
        Self::spawn_mode(executable, budget, None)
    }
    /// Internal synthetic harness only. No frontend or document controls this mode.
    #[doc(hidden)]
    pub fn spawn_synthetic_fixture(
        executable: &std::path::Path,
        budget: &ResourceBudget,
        mode: &str,
    ) -> Result<Self, IpcError> {
        if ![
            "never-read",
            "incomplete",
            "oversized",
            "wrong-id",
            "bad-stats",
            "bad-state",
            "large-text",
            "hold-open",
            "stderr",
            "truncated",
            "invalid-version",
            "child-attempt",
            "office-package",
            "trust-probe",
        ]
        .contains(&mode)
        {
            return Err(IpcError::UnexpectedMessage);
        }
        Self::spawn_mode(executable, budget, Some(mode))
    }
    fn spawn_mode(
        executable: &std::path::Path,
        budget: &ResourceBudget,
        mode: Option<&str>,
    ) -> Result<Self, IpcError> {
        budget.validate().map_err(|_| IpcError::OversizedMessage)?;
        let verified = crate::worker_trust::resolve_extractor(executable)
            .map_err(crate::worker_trust::map_worker_error)?;
        let mut command = Command::new(verified.path());
        command
            .arg("--recalldesk-extractor-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW; no breakaway flags.
        }
        if let Some(mode) = mode {
            command.arg("--synthetic-fixture").arg(mode);
        }
        crate::worker_trust::apply_controlled_environment(&mut command)
            .map_err(crate::worker_trust::map_worker_error)?;
        command.current_dir(verified.directory());
        command.args([
            "--request-limit",
            &budget.limits.max_ipc_request_bytes.to_string(),
            "--response-limit",
            &budget.limits.max_ipc_response_bytes.to_string(),
            "--input-limit",
            &budget.limits.max_input_bytes.to_string(),
            "--output-limit",
            &budget.limits.max_output_text_bytes.to_string(),
            "--decoded-text-limit",
            &budget.limits.max_decoded_text_bytes.to_string(),
            "--segment-limit",
            &budget.limits.max_segments.to_string(),
            "--pdf-object-limit",
            &budget.limits.max_pdf_objects.to_string(),
            "--pdf-stream-limit",
            &budget.limits.max_pdf_stream_bytes.to_string(),
            "--pdf-decompressed-stream-limit",
            &budget.limits.max_pdf_decompressed_stream_bytes.to_string(),
            "--pdf-page-limit",
            &budget.limits.max_document_pages.to_string(),
            "--pdf-aggregate-limit",
            &budget.limits.max_decompressed_bytes.to_string(),
            "--pdf-compression-ratio-limit",
            &budget.limits.max_compression_ratio.to_string(),
            "--archive-entry-limit",
            &budget.limits.max_archive_entry_bytes.to_string(),
            "--archive-entry-count-limit",
            &budget.limits.max_archive_entries.to_string(),
            "--xml-depth-limit",
            &budget.limits.max_xml_depth.to_string(),
            "--xml-event-limit",
            &budget.limits.max_xml_events.to_string(),
            "--xml-token-limit",
            &budget.limits.max_xml_token_bytes.to_string(),
            "--xml-attribute-limit",
            &budget.limits.max_xml_attributes.to_string(),
            "--relationship-limit",
            &budget.limits.max_relationships.to_string(),
            "--relationship-depth-limit",
            &budget.limits.max_relationship_depth.to_string(),
            "--parsing-duration-ns",
            &budget.limits.parsing_duration.as_nanos().to_string(),
        ]);
        verified
            .identity_unchanged()
            .map_err(crate::worker_trust::map_worker_error)?;
        #[cfg(windows)]
        let process =
            WorkerProcess::native_command(&command, budget.limits.max_worker_memory_bytes)?;
        #[cfg(not(windows))]
        let process = {
            let mut child = command.spawn().map_err(|_| IpcError::Io)?;
            // Trusted worker startup only waits for stdin. No request bytes are sent
            // until assignment succeeds. Never retry without containment or break away.
            if verified.identity_unchanged().is_err() {
                return Err(if kill_failed_spawn(&mut child) {
                    IpcError::Io
                } else {
                    IpcError::CleanupUnconfirmed
                });
            }
            let stdin = child.stdin.take();
            let stdout = child.stdout.take();
            if stdin.is_none() || stdout.is_none() {
                return Err(if kill_failed_spawn(&mut child) {
                    IpcError::Io
                } else {
                    IpcError::CleanupUnconfirmed
                });
            }
            let process = match WorkerProcess::new(child, stdin, stdout) {
                Ok(process) => process,
                Err(error) => return Err(error),
            };
            process
        };
        Ok(Self {
            office_probe: mode == Some("office-package"),
            process,
            io_threads: Vec::new(),
        })
    }
    pub fn send_request(
        &mut self,
        request: &ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &crate::Cancellation,
        deadline: Duration,
    ) -> Result<ExtractionResult, ExtractionFailure> {
        let started = Instant::now();
        let result = self.exchange(
            request,
            budget,
            cancellation,
            deadline.min(budget.limits.parsing_duration),
            started,
        );
        // One worker per request; terminate even after a valid response. Never
        // wait for EOF or a cooperative worker exit.
        if !self.shutdown() {
            return Err(ExtractionFailure::WorkerCleanupFailed);
        }
        result
    }
    fn exchange(
        &mut self,
        request: &ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &crate::Cancellation,
        deadline: Duration,
        started: Instant,
    ) -> Result<ExtractionResult, ExtractionFailure> {
        budget
            .reject_input_size(request.bytes.len() as u64)
            .map_err(|_| ExtractionFailure::ResourceLimitExceeded)?;
        if cancellation.is_cancelled() {
            return Err(ExtractionFailure::Cancelled);
        }
        let frame = crate::ipc::encode_request(request, budget.limits.max_ipc_request_bytes)
            .map_err(|_| ExtractionFailure::ResourceLimitExceeded)?;
        if started.elapsed() >= deadline {
            return Err(ExtractionFailure::TimedOut);
        }
        let mut stdin = self
            .process
            .take_stdin()
            .ok_or(ExtractionFailure::WorkerExited)?;
        let mut stdout = self
            .process
            .take_stdout()
            .ok_or(ExtractionFailure::WorkerExited)?;
        let max_response = budget.limits.max_ipc_response_bytes;
        let max_request = budget.limits.max_ipc_request_bytes;
        let (tx, rx) = mpsc::sync_channel(1);
        // Both operations occur off the supervisor thread. A worker which does
        // not read stdin cannot stall the parent's cancellation/deadline loop.
        let writer = std::thread::Builder::new()
            .name("extractor-stdin".into())
            .spawn(move || {
                let _ = crate::ipc::write_frame(&mut stdin, &frame, max_request);
            })
            .map_err(|_| ExtractionFailure::WorkerExited)?;
        self.io_threads.push(writer);
        let reader = std::thread::Builder::new()
            .name("extractor-stdout".into())
            .spawn(move || {
                let result = crate::ipc::read_frame(&mut stdout, max_response);
                let _ = tx.send(result);
            })
            .map_err(|_| ExtractionFailure::WorkerExited)?;
        self.io_threads.push(reader);
        loop {
            if cancellation.is_cancelled() {
                return Err(ExtractionFailure::Cancelled);
            }
            if started.elapsed() >= deadline {
                return Err(ExtractionFailure::TimedOut);
            }
            match rx.recv_timeout(
                Duration::from_millis(5).min(deadline.saturating_sub(started.elapsed())),
            ) {
                Ok(Ok(frame)) => {
                    let message =
                        crate::ipc::decode_message(&frame, max_response).map_err(|error| {
                            match error {
                                IpcError::OversizedMessage => {
                                    ExtractionFailure::ResourceLimitExceeded
                                }
                                IpcError::MalformedMessage | IpcError::Io => {
                                    ExtractionFailure::IpcMalformed
                                }
                                _ => ExtractionFailure::IpcProtocol,
                            }
                        })?;
                    let IpcMessage::Result(mut result) = message else {
                        return Err(ExtractionFailure::IpcProtocol);
                    };
                    validate_result_inner(request, &result, budget, self.office_probe)?;
                    if matches!(result.failure, Some(ExtractionFailure::ParserFailed(_))) {
                        result.failure = Some(ExtractionFailure::ParserFailed(
                            "worker parser failure".into(),
                        ));
                    }
                    if cancellation.is_cancelled() {
                        return Err(ExtractionFailure::Cancelled);
                    }
                    if started.elapsed() >= deadline {
                        return Err(ExtractionFailure::TimedOut);
                    }
                    return Ok(result);
                }
                Ok(Err(IpcError::OversizedMessage)) => {
                    return Err(ExtractionFailure::ResourceLimitExceeded);
                }
                Ok(Err(IpcError::InvalidProtocolVersion | IpcError::UnexpectedMessage)) => {
                    return Err(ExtractionFailure::IpcProtocol);
                }
                Ok(Err(IpcError::MalformedMessage)) => return Err(ExtractionFailure::IpcMalformed),
                Ok(Err(IpcError::Io | IpcError::CleanupUnconfirmed))
                | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Pipe EOF can race process exit. Give the already-exiting
                    // worker a small bounded interval to publish its exit status.
                    let until = Instant::now() + Duration::from_millis(20);
                    loop {
                        if let Some(status) = self.try_wait() {
                            return Err(if status.success() {
                                ExtractionFailure::WorkerExited
                            } else {
                                ExtractionFailure::WorkerCrashed
                            });
                        }
                        if Instant::now() >= until {
                            return Err(ExtractionFailure::IpcMalformed);
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
    pub fn process_id(&self) -> u32 {
        self.process.process_id()
    }
    pub fn cancel(&mut self) {
        let _ = self.shutdown();
    }
    pub fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        self.process.try_wait()
    }
    pub fn shutdown(&mut self) -> bool {
        self.process.terminate();
        // No unbounded wait/join: ordinary killed workers are reaped, while OS
        // failure to terminate remains a reported operational limitation.
        let until = Instant::now() + Duration::from_millis(250);
        loop {
            #[cfg(windows)]
            {
                use std::os::windows::io::AsRawHandle;
                for handle in &self.io_threads {
                    if !handle.is_finished() {
                        // SAFETY: JoinHandle owns a live thread handle; cancellation
                        // never destroys it. Repeat to cover gaps between I/O calls.
                        unsafe {
                            windows_sys::Win32::System::IO::CancelSynchronousIo(
                                handle.as_raw_handle(),
                            );
                        }
                    }
                }
            }
            let mut index = 0;
            while index < self.io_threads.len() {
                if self.io_threads[index].is_finished() {
                    let _ = self.io_threads.swap_remove(index).join();
                } else {
                    index += 1;
                }
            }
            if self.io_threads.is_empty() {
                if self
                    .process
                    .wait_bounded(until.saturating_duration_since(Instant::now()))
                {
                    return true;
                }
                return false;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for SpawnedWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn is_docx_request(request: &ExtractionRequest) -> bool {
    request.format_hint == crate::DocumentFormat::Office
        || (request.format_hint == crate::DocumentFormat::Unknown
            && request.bytes.starts_with(b"PK\x03\x04"))
}

fn is_xlsx_request(request: &ExtractionRequest) -> bool {
    request.format_hint == crate::DocumentFormat::Spreadsheet
}

pub fn validate_result(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
) -> Result<(), ExtractionFailure> {
    validate_result_inner(request, result, budget, false)
}

fn validate_result_inner(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
    office_probe: bool,
) -> Result<(), ExtractionFailure> {
    budget
        .reject_input_size(request.bytes.len() as u64)
        .map_err(|_| ExtractionFailure::ResourceLimitExceeded)?;
    let has_presentation_semantics = !result.presentation_slides.is_empty()
        || result.segments.iter().any(|s| {
            matches!(
                s.location,
                crate::SourceLocation::PresentationText { .. }
                    | crate::SourceLocation::PresentationTableCell { .. }
            )
        });
    if request.format_hint != crate::DocumentFormat::Presentation && has_presentation_semantics {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if request.format_hint == crate::DocumentFormat::Presentation {
        pptx_validation::validate(request, result, budget)?;
    }
    if is_xlsx_request(request) {
        xlsx_validation::validate(request, result, budget)?;
    } else if !result.worksheets.is_empty()
        || result
            .segments
            .iter()
            .any(|s| matches!(s.location, crate::SourceLocation::SpreadsheetCell { .. }))
    {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if is_docx_request(request) && !office_probe {
        docx_validation::validate(result, budget)?;
    } else if !is_xlsx_request(request)
        && request.format_hint != crate::DocumentFormat::Presentation
        && (result.parser_identity.is_some()
            || !result.document_parts.is_empty()
            || result
                .segments
                .iter()
                .any(|s| matches!(s.location, crate::SourceLocation::DocumentPart { .. })))
    {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.job_id != request.job_id {
        return Err(ExtractionFailure::IpcProtocol);
    }
    let expected_failure = match result.state {
        ExtractionState::Queued | ExtractionState::Running => {
            return Err(ExtractionFailure::IpcProtocol);
        }
        ExtractionState::Completed | ExtractionState::Partial => None,
        ExtractionState::Unsupported => Some(ExtractionFailure::UnsupportedFormat),
        ExtractionState::Encrypted => Some(ExtractionFailure::EncryptedDocument),
        ExtractionState::Cancelled => Some(ExtractionFailure::Cancelled),
        ExtractionState::TimedOut => Some(ExtractionFailure::TimedOut),
        ExtractionState::ResourceLimitExceeded => Some(ExtractionFailure::ResourceLimitExceeded),
        ExtractionState::SourceChanged => Some(ExtractionFailure::SourceChanged),
        ExtractionState::ParserFailed => {
            if !matches!(
                result.failure,
                Some(
                    ExtractionFailure::ParserFailed(_)
                        | ExtractionFailure::IpcProtocol
                        | ExtractionFailure::IpcMalformed
                        | ExtractionFailure::WorkerCrashed
                        | ExtractionFailure::WorkerExited
                        | ExtractionFailure::WorkerCleanupFailed
                )
            ) {
                return Err(ExtractionFailure::IpcProtocol);
            }
            result.failure.clone()
        }
    };
    if result.failure != expected_failure {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.segments.len() > budget.limits.max_segments as usize || result.warnings.len() > 64 {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    let output = result
        .segments
        .iter()
        .try_fold(0u64, |sum, segment| {
            sum.checked_add(segment.text.len() as u64)
        })
        .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
    if output > budget.limits.max_output_text_bytes {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    if output > budget.limits.max_decoded_text_bytes {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    for segment in &result.segments {
        match &segment.location {
            crate::SourceLocation::Line {
                number,
                start_byte,
                end_byte,
            } => {
                if *number == 0 || *start_byte > *end_byte || *end_byte > request.bytes.len() as u64
                {
                    return Err(ExtractionFailure::IpcProtocol);
                }
            }
            crate::SourceLocation::LineRange { start, end } => {
                if *start == 0 || *start > *end {
                    return Err(ExtractionFailure::IpcProtocol);
                }
            }
            crate::SourceLocation::ByteRange { start, end }
                if *start > *end || *end > request.bytes.len() as u64 =>
            {
                return Err(ExtractionFailure::IpcProtocol);
            }
            crate::SourceLocation::ByteRange { .. } => {}
            _ => {}
        }
    }
    if let Some(metadata) = &result.text_metadata {
        if metadata.encoding == crate::DetectedEncoding::Unsupported {
            return Err(ExtractionFailure::IpcProtocol);
        }
        if result.state == ExtractionState::Completed
            && metadata.encoding == crate::DetectedEncoding::Ascii
            && result
                .segments
                .iter()
                .any(|segment| segment.text.as_bytes().iter().any(|b| !b.is_ascii()))
        {
            return Err(ExtractionFailure::IpcProtocol);
        }
    } else if matches!(
        request.format_hint,
        crate::DocumentFormat::PlainText | crate::DocumentFormat::SourceCode
    ) {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if matches!(request.format_hint, crate::DocumentFormat::Pdf) {
        if matches!(
            result.state,
            ExtractionState::Completed
                | ExtractionState::Partial
                | ExtractionState::ResourceLimitExceeded
        ) {
            let Some(pdf) = &result.pdf_metadata else {
                return Err(ExtractionFailure::IpcProtocol);
            };
            if matches!(
                result.state,
                ExtractionState::Completed | ExtractionState::Partial
            ) && result.text_metadata.as_ref().is_none_or(|metadata| {
                matches!(metadata.encoding, crate::DetectedEncoding::Unsupported)
            }) {
                return Err(ExtractionFailure::IpcProtocol);
            }
            if pdf.processed_pages > pdf.total_pages
                || pdf
                    .pages_with_text
                    .checked_add(pdf.pages_without_text)
                    .is_none_or(|sum| sum > pdf.processed_pages)
            {
                return Err(ExtractionFailure::IpcProtocol);
            }
            if matches!(
                result.state,
                ExtractionState::Completed | ExtractionState::Partial
            ) {
                if pdf.total_pages > budget.limits.max_document_pages {
                    return Err(ExtractionFailure::ResourceLimitExceeded);
                }
                if pdf.pages_with_text as usize != result.segments.len()
                    || (result.state == ExtractionState::Completed
                        && (pdf.processed_pages != pdf.total_pages
                            || pdf.pages_with_text.checked_add(pdf.pages_without_text)
                                != Some(pdf.processed_pages)))
                {
                    return Err(ExtractionFailure::IpcProtocol);
                }
            }
            let mut previous_page = 0u32;
            for segment in &result.segments {
                if segment.kind != crate::SegmentKind::Page {
                    return Err(ExtractionFailure::IpcProtocol);
                }
                match segment.location {
                    crate::SourceLocation::Page { number }
                        if number == 0 || number > pdf.processed_pages =>
                    {
                        return Err(ExtractionFailure::IpcProtocol);
                    }
                    crate::SourceLocation::Page { number } => {
                        if number <= previous_page {
                            return Err(ExtractionFailure::IpcProtocol);
                        }
                        previous_page = number;
                    }
                    _ => return Err(ExtractionFailure::IpcProtocol),
                }
            }
        }
        if result.state == ExtractionState::Encrypted {
            match &result.pdf_metadata {
                Some(pdf) if pdf.encrypted => {}
                _ => return Err(ExtractionFailure::IpcProtocol),
            }
        }
    } else if result.pdf_metadata.is_some() {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.statistics.output_text_bytes != output
        || result.statistics.segment_count as usize != result.segments.len()
        || (result.statistics.input_bytes != request.bytes.len() as u64
            && !(result.failure.is_some() && result.statistics.input_bytes == 0))
    {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.failure.is_some() && !result.segments.is_empty() {
        return Err(ExtractionFailure::IpcProtocol);
    }
    crate::ipc::encode_result(result, budget.limits.max_ipc_response_bytes)
        .map_err(|_| ExtractionFailure::ResourceLimitExceeded)?;
    Ok(())
}

pub fn run_synthetic_worker<R: Read, W: Write>(
    mut input: R,
    mut output: W,
    budget: &ResourceBudget,
) -> Result<(), IpcError> {
    loop {
        let mut first = [0u8; 1];
        match input.read(&mut first) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(_) => return Err(IpcError::Io),
        }
        let mut framed_input = std::io::Cursor::new(first).chain(&mut input);
        let frame =
            match crate::ipc::read_frame(&mut framed_input, budget.limits.max_ipc_request_bytes) {
                Ok(frame) => frame,
                Err(IpcError::Io) => return Err(IpcError::MalformedMessage),
                Err(error) => return Err(error),
            };
        let message = crate::ipc::decode_message(&frame, budget.limits.max_ipc_request_bytes)?;
        let request = match message {
            IpcMessage::Request(request) => request,
            IpcMessage::Result(_) => return Err(IpcError::UnexpectedMessage),
        };
        let data = String::from_utf8_lossy(&request.bytes).into_owned();
        let result = if is_docx_request(&request) {
            crate::office::docx::extract(&request, budget, &crate::Cancellation::default())
        } else if is_xlsx_request(&request) {
            crate::office::xlsx::extract(&request, budget, &crate::Cancellation::default())
        } else if request.format_hint == crate::DocumentFormat::Presentation {
            crate::office::pptx::content::extract_public(
                &request,
                budget,
                &crate::Cancellation::default(),
            )
        } else if data.contains("crash") {
            std::process::exit(9);
        } else if data.contains("timeout") {
            std::thread::sleep(Duration::from_secs(5));
            synthetic_result(request, budget)
        } else if data.contains("encrypted") {
            ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::Encrypted,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(ExtractionFailure::EncryptedDocument),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            }
        } else if data.contains("unsupported") {
            ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::Unsupported,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(ExtractionFailure::UnsupportedFormat),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            }
        } else if data.contains("partial") {
            let mut result = synthetic_result(request, budget);
            result.state = ExtractionState::Partial;
            result.warnings.push(ExtractionWarning {
                kind: ExtractionWarningKind::Truncated,
                message: "synthetic partial result".into(),
            });
            result
        } else {
            let mut request = request;
            if request.format_hint == crate::DocumentFormat::Unknown
                || request.format_hint == crate::DocumentFormat::Synthetic
            {
                let inferred = crate::text::identify_format(request.filename_hint.as_deref());
                if inferred != crate::DocumentFormat::Unknown {
                    request.format_hint = inferred;
                }
            }
            if matches!(
                request.format_hint,
                crate::DocumentFormat::PlainText
                    | crate::DocumentFormat::SourceCode
                    | crate::DocumentFormat::Pdf
            ) {
                let registry = crate::ParserRegistry::with_document_parsers();
                registry.extract(&request, budget, &crate::Cancellation::default())
            } else {
                synthetic_result(request, budget)
            }
        };
        let frame = crate::ipc::encode_message(
            &IpcMessage::Result(result),
            budget.limits.max_ipc_response_bytes,
        )?;
        crate::ipc::write_frame(&mut output, &frame, budget.limits.max_ipc_response_bytes)?;
    }
}

/// Controlled native fixture only; never registered for Office extraction.
#[doc(hidden)]
pub fn probe_synthetic_office_package(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
) -> ExtractionResult {
    crate::office::probe(request, budget, &crate::Cancellation::default())
}

/// Debug-only native regression harness; never used by registry dispatch.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn probe_synthetic_docx_core(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    cancellation: &crate::Cancellation,
) -> ExtractionResult {
    crate::office::docx::extract(request, budget, cancellation)
}

fn synthetic_result(request: ExtractionRequest, budget: &ResourceBudget) -> ExtractionResult {
    let cancellation = crate::Cancellation::default();
    SyntheticEchoParser.extract(&request, budget, &cancellation)
}
