//! Workload-independent worker process ownership and bounded supervision.
use crate::{CleanupOutcome, WorkerError, trust::VerifiedWorker};
#[cfg(not(windows))]
use std::process::{Child, Command, Stdio};
use std::{
    ffi::OsString,
    io::{Read, Write},
    process::ExitStatus,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const CLEANUP_BOUND: Duration = Duration::from_millis(250);
const EXIT_GRACE: Duration = Duration::from_millis(20);
const POLL_INTERVAL: Duration = Duration::from_millis(5);

pub trait CancellationToken {
    fn is_cancelled(&self) -> bool;
}

/// A protocol adapter keeps framing and domain validation outside the shared
/// supervisor. Both callbacks must enforce the supplied wire-size bound while
/// reading or writing, not only after buffering a complete response.
pub trait WorkerProtocol: Send + Sync + 'static {
    type Error: Send + 'static;

    fn write_request(
        &self,
        writer: &mut dyn Write,
        request: &[u8],
        max_wire_bytes: usize,
    ) -> Result<(), Self::Error>;

    fn read_response(
        &self,
        reader: &mut dyn Read,
        max_wire_bytes: usize,
    ) -> Result<Vec<u8>, Self::Error>;

    fn is_disconnect(&self, error: &Self::Error) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransportLimits {
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub enum SupervisionError<E> {
    Cancelled,
    TimedOut,
    WorkerExited,
    WorkerCrashed,
    RequestTooLarge,
    ResponseTooLarge,
    EndpointsUnavailable,
    IoThreadUnavailable,
    Transport(E),
    CleanupUnconfirmed,
}

enum ProcessBackend {
    #[cfg(not(windows))]
    Standard(Child),
    #[cfg(windows)]
    Native(crate::windows::appcontainer::NativeProcess),
}

type WorkerEndpoints = (ProcessBackend, Box<dyn Write + Send>, Box<dyn Read + Send>);

impl ProcessBackend {
    fn id(&self) -> u32 {
        match self {
            #[cfg(not(windows))]
            Self::Standard(child) => child.id(),
            #[cfg(windows)]
            Self::Native(child) => child.id,
        }
    }

    fn try_wait(&mut self) -> Option<ExitStatus> {
        match self {
            #[cfg(not(windows))]
            Self::Standard(child) => child.try_wait().ok().flatten(),
            #[cfg(windows)]
            Self::Native(child) => child.status().ok().flatten(),
        }
    }

    fn terminate(&mut self) {
        match self {
            #[cfg(not(windows))]
            Self::Standard(child) => {
                let _ = child.kill();
            }
            #[cfg(windows)]
            Self::Native(child) => child.terminate(),
        }
    }

    fn wait_bounded(&mut self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        loop {
            if self.try_wait().is_some() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Sole owner of a worker process, its parent pipe ends, and supervision I/O.
/// The process executable can only come from the shared verified-worker type;
/// launch policy fixes the environment, stdio and platform containment.
pub struct OwnedWorker {
    process: ProcessBackend,
    stdin: Option<Box<dyn Write + Send>>,
    stdout: Option<Box<dyn Read + Send>>,
    io_threads: Vec<JoinHandle<()>>,
    #[cfg(feature = "test-hooks")]
    force_cleanup_unconfirmed: bool,
}

impl OwnedWorker {
    /// Launches the already verified debug worker with only caller-supplied
    /// arguments. No caller-provided executable, environment or handle list is
    /// accepted. Windows always uses the shared AppContainer launcher.
    pub fn launch_debug(
        verified: VerifiedWorker,
        arguments: &[OsString],
        memory_limit_bytes: u64,
    ) -> Result<Self, WorkerError> {
        verified.identity_unchanged()?;
        #[cfg(windows)]
        let (process, stdin, stdout) =
            Self::launch_native(&verified, arguments, memory_limit_bytes)?;
        #[cfg(not(windows))]
        let (process, stdin, stdout) = Self::launch_standard(verified, arguments)?;
        Ok(Self {
            process,
            stdin: Some(stdin),
            stdout: Some(stdout),
            io_threads: Vec::new(),
            #[cfg(feature = "test-hooks")]
            force_cleanup_unconfirmed: false,
        })
    }

    #[cfg(windows)]
    fn launch_native(
        verified: &VerifiedWorker,
        arguments: &[OsString],
        memory_limit_bytes: u64,
    ) -> Result<WorkerEndpoints, WorkerError> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

        let (child_stdin, parent_stdin) = std::io::pipe().map_err(|_| WorkerError::LaunchFailed)?;
        let (parent_stdout, child_stdout) =
            std::io::pipe().map_err(|_| WorkerError::LaunchFailed)?;
        let stderr = std::fs::OpenOptions::new()
            .write(true)
            .open("NUL")
            .map_err(|_| WorkerError::LaunchFailed)?;
        let handles = [
            child_stdin.as_raw_handle(),
            child_stdout.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        for handle in handles {
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                return Err(WorkerError::LaunchFailed);
            }
        }
        let command = windows_command_line(verified.path().as_os_str(), arguments);
        let native =
            crate::windows::appcontainer::launch(verified, &command, &handles, memory_limit_bytes)?;
        drop((child_stdin, child_stdout, stderr));
        Ok((
            ProcessBackend::Native(native),
            Box::new(parent_stdin),
            Box::new(parent_stdout),
        ))
    }

    #[cfg(not(windows))]
    fn launch_standard(
        verified: VerifiedWorker,
        arguments: &[OsString],
    ) -> Result<WorkerEndpoints, WorkerError> {
        let mut command = Command::new(verified.path());
        command
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .current_dir(verified.directory())
            .env_clear();
        for (key, value) in crate::trust::controlled_environment()? {
            command.env(key, value);
        }
        let mut child = command.spawn().map_err(|_| WorkerError::LaunchFailed)?;
        if verified.identity_unchanged().is_err() {
            return Err(if terminate_child_bounded(&mut child) {
                WorkerError::TrustRejected
            } else {
                WorkerError::CleanupUnconfirmed
            });
        }
        let Some(stdin) = child.stdin.take() else {
            return Err(if terminate_child_bounded(&mut child) {
                WorkerError::LaunchFailed
            } else {
                WorkerError::CleanupUnconfirmed
            });
        };
        let Some(stdout) = child.stdout.take() else {
            return Err(if terminate_child_bounded(&mut child) {
                WorkerError::LaunchFailed
            } else {
                WorkerError::CleanupUnconfirmed
            });
        };
        Ok((
            ProcessBackend::Standard(child),
            Box::new(stdin),
            Box::new(stdout),
        ))
    }

    pub fn process_id(&self) -> u32 {
        self.process.id()
    }

    #[cfg(windows)]
    pub fn appcontainer_sid(&self) -> &str {
        match &self.process {
            ProcessBackend::Native(process) => process.appcontainer_sid(),
        }
    }

    #[cfg(windows)]
    pub fn appcontainer_profile_name(&self) -> &str {
        match &self.process {
            ProcessBackend::Native(process) => process.profile_name(),
        }
    }

    #[cfg(windows)]
    pub fn remove_appcontainer_profile(&mut self) -> Result<(), WorkerError> {
        match &mut self.process {
            ProcessBackend::Native(process) => process.remove_profile(),
        }
    }

    pub fn try_wait(&mut self) -> Option<ExitStatus> {
        self.process.try_wait()
    }

    /// Reports an unconfirmed cleanup after performing real shutdown work.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn force_cleanup_unconfirmed_for_test(&mut self) {
        self.force_cleanup_unconfirmed = true;
    }

    /// Writes one bounded request and reads one bounded response. Workload
    /// framing stays in `protocol`; all pipe threads, deadlines, cancellation,
    /// process-exit checks and cleanup remain owned here.
    pub fn exchange<P: WorkerProtocol, C: CancellationToken>(
        &mut self,
        request: Vec<u8>,
        limits: TransportLimits,
        cancellation: &C,
        deadline: Duration,
        protocol: P,
    ) -> Result<Vec<u8>, SupervisionError<P::Error>> {
        let started = Instant::now();
        let Some(deadline_at) = started.checked_add(deadline) else {
            return Err(SupervisionError::TimedOut);
        };
        if request.len() > limits.max_request_bytes {
            return Err(SupervisionError::RequestTooLarge);
        }
        if cancellation.is_cancelled() {
            return Err(SupervisionError::Cancelled);
        }
        let Some(mut stdin) = self.stdin.take() else {
            return Err(SupervisionError::EndpointsUnavailable);
        };
        let Some(mut stdout) = self.stdout.take() else {
            return Err(SupervisionError::EndpointsUnavailable);
        };
        let protocol = Arc::new(protocol);
        let (write_tx, write_rx) = mpsc::sync_channel(1);
        let writer_protocol = Arc::clone(&protocol);
        let max_request_bytes = limits.max_request_bytes;
        let writer = thread::Builder::new()
            .name("worker-stdin".into())
            .spawn(move || {
                let result =
                    writer_protocol.write_request(&mut *stdin, &request, max_request_bytes);
                let _ = write_tx.send(result);
            });
        let writer = match writer {
            Ok(writer) => writer,
            Err(_) => return Err(SupervisionError::IoThreadUnavailable),
        };
        self.io_threads.push(writer);

        let (read_tx, read_rx) = mpsc::sync_channel(1);
        let reader_protocol = Arc::clone(&protocol);
        let max_response_bytes = limits.max_response_bytes;
        let reader = thread::Builder::new()
            .name("worker-stdout".into())
            .spawn(move || {
                let result = reader_protocol.read_response(&mut *stdout, max_response_bytes);
                let _ = read_tx.send(result);
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(_) => return Err(SupervisionError::IoThreadUnavailable),
        };
        self.io_threads.push(reader);

        let mut writer_done = false;
        loop {
            if cancellation.is_cancelled() {
                return Err(SupervisionError::Cancelled);
            }
            if started.elapsed() >= deadline {
                return Err(SupervisionError::TimedOut);
            }
            match read_rx.try_recv() {
                Ok(Ok(response)) => {
                    if response.len() > limits.max_response_bytes {
                        return Err(SupervisionError::ResponseTooLarge);
                    }
                    return Ok(response);
                }
                Ok(Err(error)) => {
                    if protocol.is_disconnect(&error) {
                        match self.wait_for_exit_after_disconnect(cancellation, deadline_at) {
                            Ok(Some(exit)) => return Err(exit),
                            Err(error) => return Err(error),
                            Ok(None) => {}
                        }
                    }
                    return Err(SupervisionError::Transport(error));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    match self.wait_for_exit_after_disconnect(cancellation, deadline_at) {
                        Ok(Some(exit)) => return Err(exit),
                        Err(error) => return Err(error),
                        Ok(None) => {}
                    }
                    return Err(SupervisionError::IoThreadUnavailable);
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if !writer_done {
                match write_rx.try_recv() {
                    Ok(Ok(())) => writer_done = true,
                    Ok(Err(error)) => {
                        if protocol.is_disconnect(&error) {
                            match self.wait_for_exit_after_disconnect(cancellation, deadline_at) {
                                Ok(Some(exit)) => return Err(exit),
                                Err(error) => return Err(error),
                                Ok(None) => {}
                            }
                        }
                        return Err(SupervisionError::Transport(error));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(SupervisionError::IoThreadUnavailable);
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            thread::sleep(POLL_INTERVAL.min(deadline.saturating_sub(started.elapsed())));
        }
    }

    /// Test-hook transport for a serial, reusable worker. Unlike `exchange`,
    /// both pipe ends return to this owner after a completed exchange. An
    /// incomplete exchange leaves them in supervised I/O threads for shutdown.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn exchange_reusable<P: WorkerProtocol, C: CancellationToken>(
        &mut self,
        request: Vec<u8>,
        limits: TransportLimits,
        cancellation: &C,
        deadline: Duration,
        protocol: P,
    ) -> Result<Vec<u8>, SupervisionError<P::Error>> {
        if request.len() > limits.max_request_bytes {
            return Err(SupervisionError::RequestTooLarge);
        }
        if cancellation.is_cancelled() {
            return Err(SupervisionError::Cancelled);
        }
        let started = Instant::now();
        if deadline.is_zero() {
            return Err(SupervisionError::TimedOut);
        }
        let stdin = self
            .stdin
            .take()
            .ok_or(SupervisionError::EndpointsUnavailable)?;
        let stdout = self
            .stdout
            .take()
            .ok_or(SupervisionError::EndpointsUnavailable)?;
        let protocol = Arc::new(protocol);
        let (write_tx, write_rx) = mpsc::sync_channel(1);
        let write_protocol = Arc::clone(&protocol);
        let writer = thread::Builder::new()
            .name("reusable-worker-stdin".into())
            .spawn(move || {
                let mut stdin = stdin;
                let result =
                    write_protocol.write_request(&mut *stdin, &request, limits.max_request_bytes);
                let _ = write_tx.send((result, stdin));
            })
            .map_err(|_| SupervisionError::IoThreadUnavailable)?;
        self.io_threads.push(writer);
        let (read_tx, read_rx) = mpsc::sync_channel(1);
        let read_protocol = Arc::clone(&protocol);
        let reader = thread::Builder::new()
            .name("reusable-worker-stdout".into())
            .spawn(move || {
                let mut stdout = stdout;
                let result = read_protocol.read_response(&mut *stdout, limits.max_response_bytes);
                let _ = read_tx.send((result, stdout));
            })
            .map_err(|_| SupervisionError::IoThreadUnavailable)?;
        self.io_threads.push(reader);

        let mut written = None;
        let mut received = None;
        loop {
            if cancellation.is_cancelled() {
                return Err(SupervisionError::Cancelled);
            }
            if started.elapsed() >= deadline {
                return Err(SupervisionError::TimedOut);
            }
            if written.is_none() {
                match write_rx.try_recv() {
                    Ok((Ok(()), pipe)) => written = Some(pipe),
                    Ok((Err(error), _)) => return Err(SupervisionError::Transport(error)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(SupervisionError::IoThreadUnavailable);
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if received.is_none() {
                match read_rx.try_recv() {
                    Ok((Ok(response), pipe)) => {
                        if response.len() > limits.max_response_bytes {
                            return Err(SupervisionError::ResponseTooLarge);
                        }
                        received = Some((response, pipe));
                    }
                    Ok((Err(error), _)) => return Err(SupervisionError::Transport(error)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(SupervisionError::IoThreadUnavailable);
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if written.is_some() && received.is_some() {
                let Some(stdin) = written.take() else {
                    return Err(SupervisionError::IoThreadUnavailable);
                };
                let Some((response, stdout)) = received.take() else {
                    return Err(SupervisionError::IoThreadUnavailable);
                };
                // Both I/O operations are finished. Join their handles before
                // returning the endpoints for another request.
                for handle in self.io_threads.drain(..) {
                    let _ = handle.join();
                }
                self.stdin = Some(stdin);
                self.stdout = Some(stdout);
                return Ok(response);
            }
            thread::sleep(POLL_INTERVAL.min(deadline.saturating_sub(started.elapsed())));
        }
    }

    fn wait_for_exit_after_disconnect<E, C: CancellationToken>(
        &mut self,
        cancellation: &C,
        deadline_at: Instant,
    ) -> Result<Option<SupervisionError<E>>, SupervisionError<E>> {
        let until = (Instant::now() + EXIT_GRACE).min(deadline_at);
        loop {
            if let Some(status) = self.try_wait() {
                return Ok(Some(if status.success() {
                    SupervisionError::WorkerExited
                } else {
                    SupervisionError::WorkerCrashed
                }));
            }
            if cancellation.is_cancelled() {
                return Err(SupervisionError::Cancelled);
            }
            if Instant::now() >= deadline_at {
                return Err(SupervisionError::TimedOut);
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Terminates the owned worker, closes pipe ends, cancels blocking I/O and
    /// confirms process/thread cleanup within the existing 250 ms bound.
    pub fn shutdown(&mut self) -> CleanupOutcome {
        self.process.terminate();
        self.stdin.take();
        self.stdout.take();
        let until = Instant::now() + CLEANUP_BOUND;
        loop {
            #[cfg(windows)]
            {
                use std::os::windows::io::AsRawHandle;
                for handle in &self.io_threads {
                    if !handle.is_finished() {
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
                let reaped = self
                    .process
                    .wait_bounded(until.saturating_duration_since(Instant::now()));
                #[cfg(feature = "test-hooks")]
                if self.force_cleanup_unconfirmed {
                    return CleanupOutcome::CleanupUnconfirmed;
                }
                return if reaped {
                    CleanupOutcome::Reaped
                } else {
                    CleanupOutcome::CleanupUnconfirmed
                };
            }
            if Instant::now() >= until {
                return CleanupOutcome::CleanupUnconfirmed;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for OwnedWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(not(windows))]
fn terminate_child_bounded(child: &mut Child) -> bool {
    let _ = child.kill();
    let until = Instant::now() + CLEANUP_BOUND;
    while child.try_wait().ok().flatten().is_none() && Instant::now() < until {
        thread::sleep(Duration::from_millis(2));
    }
    child.try_wait().ok().flatten().is_some()
}

#[cfg(windows)]
fn windows_command_line(executable: &std::ffi::OsStr, arguments: &[OsString]) -> OsString {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let mut command = Vec::new();
    for arg in std::iter::once(executable).chain(arguments.iter().map(OsString::as_os_str)) {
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
    OsString::from_wide(&command)
}
