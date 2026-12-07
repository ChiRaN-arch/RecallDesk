//! Fixed debug-only handshake over the existing supervised stdin/stdout pipes.
use super::*;
use std::sync::{Mutex, mpsc};

const READY: &[u8] = b"minilm-model-verified-v1";
const RESUME: &[u8] = b"minilm-resume-v1";

#[derive(Debug)]
pub struct Ready {
    pub process_id: u32,
    pub request_id: u64,
}

pub struct Hook {
    ready: mpsc::SyncSender<Ready>,
    resume: Mutex<mpsc::Receiver<()>>,
}

pub struct Control {
    pub ready: mpsc::Receiver<Ready>,
    pub resume: mpsc::SyncSender<()>,
}

pub fn channel() -> (Hook, Control) {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (resume_tx, resume_rx) = mpsc::sync_channel(1);
    (
        Hook {
            ready: ready_tx,
            resume: Mutex::new(resume_rx),
        },
        Control {
            ready: ready_rx,
            resume: resume_tx,
        },
    )
}

fn marker(prefix: &[u8], id: u64) -> Vec<u8> {
    let mut value = prefix.to_vec();
    value.extend_from_slice(&id.to_le_bytes());
    value
}

pub(super) struct SyncProtocol {
    hook: Hook,
    pid: u32,
    id: u64,
    cancellation: Cancellation,
    bound: Duration,
}

impl SyncProtocol {
    pub(super) fn new(
        hook: Hook,
        pid: u32,
        id: u64,
        cancellation: Cancellation,
        bound: Duration,
    ) -> Self {
        Self {
            hook,
            pid,
            id,
            cancellation,
            bound,
        }
    }
}

impl WorkerProtocol for SyncProtocol {
    type Error = Error;
    fn write_request(
        &self,
        writer: &mut dyn Write,
        request: &[u8],
        max: usize,
    ) -> Result<(), Error> {
        InferProtocol.write_request(writer, request, max)?;
        let started = std::time::Instant::now();
        let resume = self.hook.resume.lock().map_err(|_| Error::WorkerFailed)?;
        loop {
            self.cancellation.check()?;
            if started.elapsed() >= self.bound {
                return Err(Error::WorkerTimedOut);
            }
            match resume.recv_timeout(Duration::from_millis(5)) {
                Ok(()) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::WorkerFailed),
            }
        }
        InferProtocol.write_request(writer, &marker(RESUME, self.id), max)
    }
    fn read_response(&self, reader: &mut dyn Read, max: usize) -> Result<Vec<u8>, Error> {
        let ready = InferProtocol.read_response(reader, max)?;
        if ready != marker(READY, self.id) {
            return Err(Error::InvalidRequest("MiniLM readiness"));
        }
        self.hook
            .ready
            .try_send(Ready {
                process_id: self.pid,
                request_id: self.id,
            })
            .map_err(|_| Error::WorkerFailed)?;
        InferProtocol.read_response(reader, max)
    }
    fn is_disconnect(&self, _: &Error) -> bool {
        true
    }
}

// The parent exchange deadline/cancellation terminates the Job and cancels pipe
// I/O if no continuation arrives. No new handles, paths, or detached threads.
pub(super) fn worker_barrier(id: u64) -> Result<(), Error> {
    {
        let mut stdout = io::stdout().lock();
        protocol::write_frame(&mut stdout, &marker(READY, id))?;
        stdout.flush().map_err(|_| Error::WorkerFailed)?;
    }
    if protocol::read_frame(&mut io::stdin().lock())? != marker(RESUME, id) {
        return Err(Error::InvalidRequest("MiniLM continuation"));
    }
    Ok(())
}
