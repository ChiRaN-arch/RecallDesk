use super::*;
use recalldesk_database::ResourceBudget;
use recalldesk_worker::supervisor::{
    CancellationToken, OwnedWorker, SupervisionError, TransportLimits, WorkerProtocol,
};
use std::{ffi::OsString, io, time::Instant};

impl CancellationToken for crate::Cancellation {
    fn is_cancelled(&self) -> bool {
        crate::Cancellation::is_cancelled(self)
    }
}

struct ExtractionFrameProtocol;

impl WorkerProtocol for ExtractionFrameProtocol {
    type Error = IpcError;

    fn write_request(
        &self,
        writer: &mut dyn io::Write,
        request: &[u8],
        max_wire_bytes: usize,
    ) -> Result<(), Self::Error> {
        let payload_limit = max_wire_bytes
            .saturating_sub(crate::ipc::FRAME_HEADER_BYTES)
            .min(u32::MAX as usize) as u32;
        let mut writer = writer;
        crate::ipc::write_frame(&mut writer, request, payload_limit)
    }

    fn read_response(
        &self,
        reader: &mut dyn io::Read,
        max_wire_bytes: usize,
    ) -> Result<Vec<u8>, Self::Error> {
        let payload_limit = max_wire_bytes
            .saturating_sub(crate::ipc::FRAME_HEADER_BYTES)
            .min(u32::MAX as usize) as u32;
        let mut reader = reader;
        crate::ipc::read_frame(&mut reader, payload_limit)
    }

    fn is_disconnect(&self, error: &Self::Error) -> bool {
        matches!(error, IpcError::Io | IpcError::CleanupUnconfirmed)
    }
}

pub struct SpawnedWorker {
    office_probe: bool,
    process: OwnedWorker,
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
        let mut arguments = vec![OsString::from("--recalldesk-extractor-worker")];
        if let Some(mode) = mode {
            arguments.push(OsString::from("--synthetic-fixture"));
            arguments.push(OsString::from(mode));
        }
        macro_rules! arg {
            ($key:literal, $value:expr) => {{
                arguments.push(OsString::from($key));
                arguments.push(OsString::from($value.to_string()));
            }};
        }
        arg!("--request-limit", budget.limits.max_ipc_request_bytes);
        arg!("--response-limit", budget.limits.max_ipc_response_bytes);
        arg!("--input-limit", budget.limits.max_input_bytes);
        arg!("--output-limit", budget.limits.max_output_text_bytes);
        arg!("--decoded-text-limit", budget.limits.max_decoded_text_bytes);
        arg!("--segment-limit", budget.limits.max_segments);
        arg!("--pdf-object-limit", budget.limits.max_pdf_objects);
        arg!("--pdf-stream-limit", budget.limits.max_pdf_stream_bytes);
        arg!(
            "--pdf-decompressed-stream-limit",
            budget.limits.max_pdf_decompressed_stream_bytes
        );
        arg!("--pdf-page-limit", budget.limits.max_document_pages);
        arg!(
            "--pdf-aggregate-limit",
            budget.limits.max_decompressed_bytes
        );
        arg!(
            "--pdf-compression-ratio-limit",
            budget.limits.max_compression_ratio
        );
        arg!(
            "--archive-entry-limit",
            budget.limits.max_archive_entry_bytes
        );
        arg!(
            "--archive-entry-count-limit",
            budget.limits.max_archive_entries
        );
        arg!("--xml-depth-limit", budget.limits.max_xml_depth);
        arg!("--xml-event-limit", budget.limits.max_xml_events);
        arg!("--xml-token-limit", budget.limits.max_xml_token_bytes);
        arg!("--xml-attribute-limit", budget.limits.max_xml_attributes);
        arg!("--relationship-limit", budget.limits.max_relationships);
        arg!(
            "--relationship-depth-limit",
            budget.limits.max_relationship_depth
        );
        arg!(
            "--parsing-duration-ns",
            budget.limits.parsing_duration.as_nanos()
        );
        let process =
            OwnedWorker::launch_debug(verified, &arguments, budget.limits.max_worker_memory_bytes)
                .map_err(crate::worker_trust::map_worker_error)?;
        Ok(Self {
            office_probe: mode == Some("office-package"),
            process,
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
        if !self.process.shutdown().is_confirmed() {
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
        let max_request =
            budget.limits.max_ipc_request_bytes as usize + crate::ipc::FRAME_HEADER_BYTES;
        let max_response =
            budget.limits.max_ipc_response_bytes as usize + crate::ipc::FRAME_HEADER_BYTES;
        let response = self
            .process
            .exchange(
                frame,
                TransportLimits {
                    max_request_bytes: max_request,
                    max_response_bytes: max_response,
                },
                cancellation,
                deadline.saturating_sub(started.elapsed()),
                ExtractionFrameProtocol,
            )
            .map_err(map_supervision_error)?;
        if cancellation.is_cancelled() {
            return Err(ExtractionFailure::Cancelled);
        }
        if started.elapsed() >= deadline {
            return Err(ExtractionFailure::TimedOut);
        }
        let message = crate::ipc::decode_message(&response, budget.limits.max_ipc_response_bytes)
            .map_err(map_ipc_error)?;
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
        Ok(result)
    }

    pub fn process_id(&self) -> u32 {
        self.process.process_id()
    }

    pub fn cancel(&mut self) {
        let _ = self.process.shutdown();
    }

    pub fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        self.process.try_wait()
    }

    pub fn shutdown(&mut self) -> bool {
        self.process.shutdown().is_confirmed()
    }
}

fn map_supervision_error(error: SupervisionError<IpcError>) -> ExtractionFailure {
    match error {
        SupervisionError::Cancelled => ExtractionFailure::Cancelled,
        SupervisionError::TimedOut => ExtractionFailure::TimedOut,
        SupervisionError::WorkerExited => ExtractionFailure::WorkerExited,
        SupervisionError::WorkerCrashed => ExtractionFailure::WorkerCrashed,
        SupervisionError::RequestTooLarge | SupervisionError::ResponseTooLarge => {
            ExtractionFailure::ResourceLimitExceeded
        }
        SupervisionError::EndpointsUnavailable | SupervisionError::IoThreadUnavailable => {
            ExtractionFailure::WorkerExited
        }
        SupervisionError::Transport(error) => map_ipc_error(error),
        SupervisionError::CleanupUnconfirmed => ExtractionFailure::WorkerCleanupFailed,
    }
}

fn map_ipc_error(error: IpcError) -> ExtractionFailure {
    match error {
        IpcError::OversizedMessage => ExtractionFailure::ResourceLimitExceeded,
        IpcError::MalformedMessage | IpcError::Io | IpcError::CleanupUnconfirmed => {
            ExtractionFailure::IpcMalformed
        }
        IpcError::InvalidProtocolVersion | IpcError::UnexpectedMessage => {
            ExtractionFailure::IpcProtocol
        }
    }
}

#[cfg(all(test, windows, debug_assertions))]
mod launch_cleanup_tests {
    use super::*;
    use std::path::Path;

    struct BlockingProtocol;

    impl WorkerProtocol for BlockingProtocol {
        type Error = io::Error;

        fn write_request(
            &self,
            writer: &mut dyn io::Write,
            request: &[u8],
            _max_wire_bytes: usize,
        ) -> Result<(), Self::Error> {
            writer.write_all(request)
        }

        fn read_response(
            &self,
            reader: &mut dyn io::Read,
            _max_wire_bytes: usize,
        ) -> Result<Vec<u8>, Self::Error> {
            let mut byte = [0];
            reader.read_exact(&mut byte)?;
            Ok(byte.to_vec())
        }

        fn is_disconnect(&self, error: &Self::Error) -> bool {
            matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
            )
        }
    }

    #[test]
    #[ignore = "synthetic child helper launched only by launch cleanup test"]
    fn job_child() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn executable() -> std::path::PathBuf {
        std::fs::canonicalize(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/debug/recalldesk-extractor-worker.exe"),
        )
        .unwrap()
    }

    fn native_process() -> OwnedWorker {
        let verified = crate::worker_trust::resolve_extractor(&executable()).unwrap();
        OwnedWorker::launch_debug(
            verified,
            &[OsString::from("--recalldesk-extractor-worker")],
            256 * 1024 * 1024,
        )
        .unwrap()
    }

    #[test]
    fn isolated_dispatch_reaps_partially_failed_launch() {
        recalldesk_worker::windows::appcontainer::FAIL_SETUP.set(true);
        assert!(matches!(
            SpawnedWorker::spawn(&executable()),
            Err(IpcError::Io)
        ));
        assert!(!recalldesk_worker::windows::appcontainer::FAIL_SETUP.get());
    }

    #[test]
    fn native_failed_setup_rejects_untrusted_image() {
        assert!(crate::worker_trust::resolve_extractor(Path::new("missing.exe")).is_err());
    }

    #[test]
    fn native_ipc_and_confirmed_cleanup() {
        let process = native_process();
        let mut worker = SpawnedWorker {
            office_probe: false,
            process,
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
                &ResourceBudget::default(),
                &crate::Cancellation::default(),
                Duration::from_secs(3),
            )
            .unwrap();
        assert_eq!(result.job_id, request.job_id);
        assert!(worker.try_wait().is_some());
        assert!(worker.shutdown());
    }

    #[test]
    fn native_cancellation_reaps_process_and_closes_pipes() {
        let process = native_process();
        let mut worker = SpawnedWorker {
            office_probe: false,
            process,
        };
        assert!(worker.try_wait().is_none());
        worker.cancel();
        assert!(worker.try_wait().is_some());
        assert!(worker.shutdown());
    }

    #[test]
    fn shared_deadline_cancels_blocked_pipe_io_and_confirms_cleanup() {
        let mut worker = SpawnedWorker::spawn_synthetic_fixture(
            &executable(),
            &ResourceBudget::default(),
            "never-read",
        )
        .unwrap();
        let error = worker
            .process
            .exchange(
                vec![b'x'; 1024 * 1024],
                TransportLimits {
                    max_request_bytes: 2 * 1024 * 1024,
                    max_response_bytes: 2 * 1024 * 1024,
                },
                &crate::Cancellation::default(),
                Duration::from_millis(200),
                BlockingProtocol,
            )
            .unwrap_err();
        assert!(matches!(error, SupervisionError::TimedOut), "{error:?}");
        assert!(worker.shutdown());
        assert!(worker.try_wait().is_some());
    }
}
