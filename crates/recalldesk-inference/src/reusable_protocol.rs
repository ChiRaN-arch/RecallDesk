//! Test-hook-only reusable inference contract. No production worker calls this module.
//! V2 wraps the existing bounded typed payload in a distinct frame version; v1 is untouched.

use crate::{Error, ModelManifest, TokenBatch, protocol};
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};

pub const VERSION: u32 = 2;
pub const MAX_REQUESTS: usize = 32;
pub const MAX_QUEUE: usize = 1;
pub const MAX_TOKENS: usize = 128;
pub const STARTUP_MS: u64 = 5_000;
pub const REQUEST_MS: u64 = 1_000;
pub const LIFETIME_MS: u64 = 600_000;
pub const IDLE_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Created,
    Starting,
    Ready,
    Busy,
    Invalidating,
    Closed,
    Quarantined,
}

/// Caller-supplied evidence, obtained only after supervised shutdown. The
/// cleanup order is process/I/O exit, ACE/profile removal, then stage deletion.
#[derive(Debug, Clone, Copy, Default)]
pub struct CleanupConfirmation {
    pub process_and_io_exited: bool,
    pub model_ace_revoked: bool,
    pub appcontainer_profile_removed: bool,
    pub owned_stage_removed: bool,
}

impl CleanupConfirmation {
    fn complete(self) -> bool {
        self.process_and_io_exited
            && self.model_ace_revoked
            && self.appcontainer_profile_removed
            && self.owned_stage_removed
    }
}

/// Owns standing ledger reservations, open artifact locks and authorization.
/// Accidental drop leaks the owners conservatively; only confirmed cleanup
/// releases them. The caller must never put user-selected paths in this owner.
pub struct RetainedOwnership<R, A> {
    reservations_and_artifact_locks: Option<R>,
    staged_model_authorization: Option<A>,
}

impl<R, A> RetainedOwnership<R, A> {
    pub fn new(reservations_and_artifact_locks: R, staged_model_authorization: A) -> Self {
        Self {
            reservations_and_artifact_locks: Some(reservations_and_artifact_locks),
            staged_model_authorization: Some(staged_model_authorization),
        }
    }

    fn release(mut self) {
        // The authorization/locks are released only after the caller proves all
        // three cleanup steps. Neither a timeout nor cancellation is proof.
        self.staged_model_authorization.take();
        self.reservations_and_artifact_locks.take();
    }
}

impl<R, A> Drop for RetainedOwnership<R, A> {
    fn drop(&mut self) {
        if let Some(owner) = self.reservations_and_artifact_locks.take() {
            std::mem::forget(owner);
        }
        if let Some(owner) = self.staged_model_authorization.take() {
            std::mem::forget(owner);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submission {
    Sent,
    Queued,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub response: protocol::Response,
    pub next_frame: Option<Vec<u8>>,
}

struct Pending {
    id: u64,
    deadline_ms: u64,
    batch_size: usize,
}

struct Queued {
    pending: Pending,
    frame: Vec<u8>,
}

/// Deterministic clock is supplied by the caller on every operation. A real
/// adapter must use one monotonic clock and translate to the wire deadline.
pub struct ReusableSession<R, A> {
    manifest: ModelManifest,
    state: State,
    started_ms: Option<u64>,
    startup_deadline_ms: Option<u64>,
    idle_since_ms: Option<u64>,
    last_ms: u64,
    dispatched: usize,
    seen_ids: HashSet<u64>,
    active: Option<Pending>,
    queue: VecDeque<Queued>,
    ownership: Option<RetainedOwnership<R, A>>,
}

impl<R, A> ReusableSession<R, A> {
    pub fn new(manifest: ModelManifest, ownership: RetainedOwnership<R, A>) -> Result<Self, Error> {
        manifest.validate()?;
        Ok(Self {
            manifest,
            state: State::Created,
            started_ms: None,
            startup_deadline_ms: None,
            idle_since_ms: None,
            last_ms: 0,
            dispatched: 0,
            seen_ids: HashSet::new(),
            active: None,
            queue: VecDeque::new(),
            ownership: Some(ownership),
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn dispatched(&self) -> usize {
        self.dispatched
    }

    fn clock(&mut self, now_ms: u64) -> Result<(), Error> {
        if now_ms < self.last_ms {
            self.invalidate();
            return Err(Error::InvalidLifecycle);
        }
        self.last_ms = now_ms;
        Ok(())
    }

    fn invalidate(&mut self) {
        if !matches!(self.state, State::Closed | State::Quarantined) {
            self.state = State::Invalidating;
            self.active = None;
            self.queue.clear();
        }
    }

    pub fn start(&mut self, now_ms: u64) -> Result<(), Error> {
        self.clock(now_ms)?;
        if self.state != State::Created {
            return Err(Error::InvalidLifecycle);
        }
        self.started_ms = Some(now_ms);
        self.startup_deadline_ms = now_ms.checked_add(STARTUP_MS);
        if self.startup_deadline_ms.is_none() {
            self.invalidate();
            return Err(Error::InvalidRequest("clock overflow"));
        }
        self.state = State::Starting;
        Ok(())
    }

    pub fn ready(&mut self, now_ms: u64) -> Result<(), Error> {
        self.clock(now_ms)?;
        if self.state != State::Starting {
            return Err(Error::InvalidLifecycle);
        }
        if Some(now_ms) > self.startup_deadline_ms {
            self.invalidate();
            return Err(Error::WorkerTimedOut);
        }
        self.state = State::Ready;
        self.idle_since_ms = Some(now_ms);
        Ok(())
    }

    fn expired(&self, now_ms: u64) -> bool {
        self.started_ms
            .is_some_and(|start| now_ms.saturating_sub(start) >= LIFETIME_MS)
            || (self.state == State::Ready
                && self
                    .idle_since_ms
                    .is_some_and(|idle| now_ms.saturating_sub(idle) >= IDLE_MS))
    }

    /// Returns a v2 frame when sent. A queued request remains owned by this
    /// session and is dispatched only after the active response is validated.
    pub fn submit(
        &mut self,
        id: u64,
        deadline_ms: u64,
        batch: TokenBatch,
        now_ms: u64,
    ) -> Result<(Submission, Option<Vec<u8>>), Error> {
        self.clock(now_ms)?;
        if !matches!(self.state, State::Ready | State::Busy) {
            return Err(Error::InvalidLifecycle);
        }
        if self.expired(now_ms) {
            self.invalidate();
            return Err(Error::WorkerTimedOut);
        }
        if id == 0 || self.seen_ids.contains(&id) {
            self.invalidate();
            return Err(Error::InvalidRequest("duplicate request ID"));
        }
        if deadline_ms <= now_ms || deadline_ms - now_ms > REQUEST_MS {
            return Err(Error::InvalidRequest("request deadline"));
        }
        if self.dispatched + self.queue.len() >= MAX_REQUESTS {
            return Err(Error::ResourceExhausted);
        }
        if self.state == State::Busy && self.queue.len() >= MAX_QUEUE {
            return Err(Error::ResourceExhausted);
        }
        if batch.token_ids.iter().any(|ids| ids.len() > MAX_TOKENS) {
            return Err(Error::InvalidRequest("tensor token limit"));
        }
        batch.validate(&self.manifest.tokenizer)?;
        let batch_size = batch.token_ids.len();
        let request = protocol::Request::Infer {
            request_id: id,
            deadline_unix_ms: deadline_ms,
            model: self.manifest.identity.clone(),
            batch,
        };
        let payload = protocol::encode_request(&request)?;
        let frame = frame(&payload)?;
        let pending = Pending {
            id,
            deadline_ms,
            batch_size,
        };
        self.seen_ids.insert(id);
        if self.state == State::Busy {
            self.queue.push_back(Queued { pending, frame });
            Ok((Submission::Queued, None))
        } else {
            self.active = Some(pending);
            self.state = State::Busy;
            self.idle_since_ms = None;
            self.dispatched += 1;
            Ok((Submission::Sent, Some(frame)))
        }
    }

    pub fn accept(&mut self, bytes: &[u8], now_ms: u64) -> Result<Completion, Error> {
        self.clock(now_ms)?;
        if self.state != State::Busy {
            self.invalidate();
            return Err(Error::InvalidLifecycle);
        }
        let Some(active) = self.active.take() else {
            self.invalidate();
            return Err(Error::InvalidLifecycle);
        };
        if now_ms >= active.deadline_ms || self.expired(now_ms) {
            self.invalidate();
            return Err(Error::WorkerTimedOut);
        }
        let response = unframe(bytes)
            .and_then(protocol::decode_response)
            .and_then(|response| match &response {
                protocol::Response::Result {
                    request_id,
                    embeddings,
                } if *request_id == active.id => {
                    embeddings.validate(&self.manifest, active.batch_size)?;
                    Ok(response)
                }
                _ => Err(Error::InvalidRequest("unexpected response")),
            });
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                self.invalidate();
                return Err(error);
            }
        };
        if self.dispatched >= MAX_REQUESTS {
            self.invalidate();
            return Ok(Completion {
                response,
                next_frame: None,
            });
        }
        if let Some(queued) = self.queue.pop_front() {
            if now_ms >= queued.pending.deadline_ms {
                self.invalidate();
                return Err(Error::WorkerTimedOut);
            }
            self.active = Some(queued.pending);
            self.dispatched += 1;
            Ok(Completion {
                response,
                next_frame: Some(queued.frame),
            })
        } else {
            self.state = State::Ready;
            self.idle_since_ms = Some(now_ms);
            Ok(Completion {
                response,
                next_frame: None,
            })
        }
    }

    pub fn tick(&mut self, now_ms: u64) -> Result<(), Error> {
        self.clock(now_ms)?;
        let timed_out = match self.state {
            State::Starting => Some(now_ms) > self.startup_deadline_ms,
            State::Busy => {
                self.active
                    .as_ref()
                    .is_some_and(|request| now_ms >= request.deadline_ms)
                    || self
                        .queue
                        .iter()
                        .any(|request| now_ms >= request.pending.deadline_ms)
            }
            State::Ready => self.expired(now_ms),
            _ => false,
        } || self.expired(now_ms);
        if timed_out {
            self.invalidate();
            return Err(Error::WorkerTimedOut);
        }
        Ok(())
    }

    pub fn cancel(&mut self, id: u64) -> Result<(), Error> {
        if self.active.as_ref().is_some_and(|active| active.id == id)
            || self.queue.iter().any(|queued| queued.pending.id == id)
        {
            self.invalidate();
            Ok(())
        } else {
            Err(Error::InvalidRequest("unknown cancellation ID"))
        }
    }

    pub fn worker_crashed(&mut self) {
        self.invalidate();
    }

    pub fn health_failed(&mut self) {
        self.invalidate();
    }

    pub fn recycle(&mut self) -> Result<(), Error> {
        if self.state != State::Ready {
            return Err(Error::InvalidLifecycle);
        }
        self.invalidate();
        Ok(())
    }

    /// The supervisor must prove cleanup before ownership can be released.
    /// Unconfirmed cleanup remains quarantined and cannot be dispatched again.
    pub fn confirm_cleanup(&mut self, proof: CleanupConfirmation) -> Result<(), Error> {
        if !matches!(self.state, State::Invalidating | State::Quarantined) {
            return Err(Error::InvalidLifecycle);
        }
        if !proof.complete() {
            self.state = State::Quarantined;
            return Err(Error::CleanupUnconfirmed);
        }
        if let Some(owner) = self.ownership.take() {
            owner.release();
        }
        self.state = State::Closed;
        Ok(())
    }
}

/// V2 framing deliberately differs from v1 only in the version word. The
/// payload remains the strict v1 typed codec, with tighter session tensor caps.
pub fn frame(payload: &[u8]) -> Result<Vec<u8>, Error> {
    if payload.is_empty() || payload.len() > protocol::MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("v2 frame bound"));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(protocol::HEADER_BYTES + payload.len())
        .map_err(|_| Error::ResourceExhausted)?;
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(payload);
    Ok(bytes)
}

pub fn unframe(bytes: &[u8]) -> Result<&[u8], Error> {
    if bytes.len() < protocol::HEADER_BYTES {
        return Err(Error::InvalidRequest("v2 short frame"));
    }
    let length =
        u32::from_le_bytes(bytes[..4].try_into().map_err(|_| Error::InvalidLifecycle)?) as usize;
    let version = u32::from_le_bytes(
        bytes[4..8]
            .try_into()
            .map_err(|_| Error::InvalidLifecycle)?,
    );
    if version != VERSION
        || length == 0
        || length > protocol::MAX_FRAME_BYTES
        || bytes.len() != protocol::HEADER_BYTES + length
    {
        return Err(Error::InvalidRequest("v2 invalid frame"));
    }
    Ok(&bytes[protocol::HEADER_BYTES..])
}

pub fn write_frame(writer: &mut impl Write, payload: &[u8]) -> Result<(), Error> {
    writer
        .write_all(&frame(payload)?)
        .map_err(|_| Error::InvalidRequest("v2 pipe write"))
}

pub fn read_frame(reader: &mut (impl Read + ?Sized)) -> Result<Vec<u8>, Error> {
    let mut header = [0u8; protocol::HEADER_BYTES];
    reader
        .read_exact(&mut header)
        .map_err(|_| Error::InvalidRequest("v2 pipe header"))?;
    let length = u32::from_le_bytes(
        header[..4]
            .try_into()
            .map_err(|_| Error::InvalidLifecycle)?,
    ) as usize;
    let version = u32::from_le_bytes(
        header[4..]
            .try_into()
            .map_err(|_| Error::InvalidLifecycle)?,
    );
    if version != VERSION || length == 0 || length > protocol::MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("v2 pipe frame bound"));
    }
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(length)
        .map_err(|_| Error::ResourceExhausted)?;
    payload.resize(length, 0);
    reader
        .read_exact(&mut payload)
        .map_err(|_| Error::InvalidRequest("v2 pipe truncated"))?;
    Ok(payload)
}

/// Worker-side entry point for one v2 request. This checks the same tensor
/// contract as parent submission before any backend sees the bytes.
pub fn decode_request_frame(
    bytes: &[u8],
    manifest: &ModelManifest,
) -> Result<protocol::Request, Error> {
    let request = protocol::decode_request(unframe(bytes)?)?;
    match &request {
        protocol::Request::Infer {
            request_id,
            deadline_unix_ms,
            model,
            batch,
        } => {
            if *request_id == 0 || *deadline_unix_ms == 0 || model != &manifest.identity {
                return Err(Error::InvalidRequest("v2 request identity"));
            }
            if batch.token_ids.iter().any(|ids| ids.len() > MAX_TOKENS) {
                return Err(Error::InvalidRequest("v2 tensor token limit"));
            }
            batch.validate(&manifest.tokenizer)?;
        }
        protocol::Request::Cancel { request_id } if *request_id != 0 => {}
        protocol::Request::Shutdown => {}
        _ => return Err(Error::InvalidRequest("v2 request identity")),
    }
    Ok(request)
}

pub fn encode_response_frame(response: &protocol::Response) -> Result<Vec<u8>, Error> {
    frame(&protocol::encode_response(response)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Embeddings, ResourceAmounts, ResourceBytes, ResourceCategory, ResourceLedger,
        ResourceLedgerLimits, synthetic_manifest,
    };
    use std::io::Cursor;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Owner(Arc<AtomicUsize>);
    impl Drop for Owner {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn session() -> (ReusableSession<Owner, Owner>, Arc<AtomicUsize>) {
        let drops = Arc::new(AtomicUsize::new(0));
        let ownership = RetainedOwnership::new(Owner(drops.clone()), Owner(drops.clone()));
        (
            ReusableSession::new(synthetic_manifest(), ownership).unwrap(),
            drops,
        )
    }

    fn ready_session() -> (ReusableSession<Owner, Owner>, Arc<AtomicUsize>) {
        let (mut session, drops) = session();
        session.start(10).unwrap();
        session.ready(20).unwrap();
        (session, drops)
    }

    fn batch(n: usize) -> TokenBatch {
        TokenBatch {
            token_ids: vec![vec![1; n]],
        }
    }

    fn response(id: u64) -> Vec<u8> {
        let response = protocol::Response::Result {
            request_id: id,
            embeddings: Embeddings {
                model: synthetic_manifest().identity,
                vectors: vec![vec![1.0, 0.0, 0.0, 0.0]],
            },
        };
        frame(&protocol::encode_response(&response).unwrap()).unwrap()
    }

    fn confirmed() -> CleanupConfirmation {
        CleanupConfirmation {
            process_and_io_exited: true,
            model_ace_revoked: true,
            appcontainer_profile_removed: true,
            owned_stage_removed: true,
        }
    }

    #[test]
    fn state_transitions_and_cleanup_ownership() {
        let (mut session, drops) = session();
        assert_eq!(session.state(), State::Created);
        assert_eq!(session.ready(0), Err(Error::InvalidLifecycle));
        session.start(10).unwrap();
        assert_eq!(session.start(11), Err(Error::InvalidLifecycle));
        session.ready(12).unwrap();
        assert_eq!(session.state(), State::Ready);
        session.submit(1, 100, batch(8), 20).unwrap();
        assert_eq!(session.state(), State::Busy);
        assert_eq!(session.recycle(), Err(Error::InvalidLifecycle));
        session.accept(&response(1), 30).unwrap();
        assert_eq!(session.state(), State::Ready);
        session.recycle().unwrap();
        assert_eq!(session.state(), State::Invalidating);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        session.confirm_cleanup(confirmed()).unwrap();
        assert_eq!(session.state(), State::Closed);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
        assert_eq!(session.start(31), Err(Error::InvalidLifecycle));
    }

    #[test]
    fn strict_v2_frames_and_tensors() {
        let payload =
            protocol::encode_response(&protocol::Response::Cancelled { request_id: 7 }).unwrap();
        let mut stream = Cursor::new(Vec::new());
        write_frame(&mut stream, &payload).unwrap();
        stream.set_position(0);
        assert_eq!(read_frame(&mut stream).unwrap(), payload);
        let mut bytes = frame(&payload).unwrap();
        assert!(protocol::unframe(&bytes).is_err());
        bytes[4] = 1;
        assert!(unframe(&bytes).is_err());
        let mut bytes = frame(&payload).unwrap();
        bytes[0] = 0xff;
        bytes[1] = 0xff;
        assert!(read_frame(&mut Cursor::new(bytes)).is_err());
        let bytes = frame(&payload).unwrap();
        assert!(read_frame(&mut Cursor::new(bytes[..bytes.len() - 1].to_vec())).is_err());
        assert!(frame(&vec![0; protocol::MAX_FRAME_BYTES + 1]).is_err());
        let (mut session, _) = ready_session();
        assert!(session.submit(1, 100, batch(129), 20).is_err());
        assert!(session.submit(1, 100, batch(128), 20).is_ok());
        let hostile = protocol::Request::Infer {
            request_id: 9,
            deadline_unix_ms: 100,
            model: synthetic_manifest().identity,
            batch: batch(129),
        };
        let hostile = frame(&protocol::encode_request(&hostile).unwrap()).unwrap();
        assert!(decode_request_frame(&hostile, &synthetic_manifest()).is_err());
        let mut bad = response(1);
        bad.push(0);
        assert!(session.accept(&bad, 30).is_err());
        assert_eq!(session.state(), State::Invalidating);
    }

    #[test]
    fn association_duplicate_stale_and_unsolicited_fail_closed() {
        let (mut session, _) = ready_session();
        assert!(session.accept(&response(1), 21).is_err());
        assert_eq!(session.state(), State::Invalidating);
        let (mut session, _) = ready_session();
        session.submit(1, 100, batch(8), 20).unwrap();
        assert!(session.accept(&response(2), 21).is_err());
        assert_eq!(session.state(), State::Invalidating);
        let (mut session, _) = ready_session();
        session.submit(1, 100, batch(8), 20).unwrap();
        session.accept(&response(1), 21).unwrap();
        assert!(session.submit(1, 120, batch(8), 22).is_err());
        assert_eq!(session.state(), State::Invalidating);
        let (mut session, _) = ready_session();
        session.submit(1, 100, batch(8), 20).unwrap();
        session.accept(&response(1), 21).unwrap();
        assert!(session.accept(&response(1), 22).is_err());
        assert_eq!(session.state(), State::Invalidating);
    }

    #[test]
    fn queue_saturation_and_max_requests() {
        let (mut session, _) = ready_session();
        let (sent, bytes) = session.submit(1, 100, batch(8), 20).unwrap();
        assert_eq!(sent, Submission::Sent);
        let request = decode_request_frame(&bytes.unwrap(), &synthetic_manifest()).unwrap();
        assert!(matches!(
            request,
            protocol::Request::Infer { request_id: 1, .. }
        ));
        assert_eq!(
            session.submit(2, 100, batch(8), 20).unwrap().0,
            Submission::Queued
        );
        assert_eq!(session.queued(), 1);
        assert_eq!(
            session.submit(3, 100, batch(8), 20),
            Err(Error::ResourceExhausted)
        );
        let next = session
            .accept(&response(1), 21)
            .unwrap()
            .next_frame
            .unwrap();
        assert!(matches!(
            decode_request_frame(&next, &synthetic_manifest()).unwrap(),
            protocol::Request::Infer { request_id: 2, .. }
        ));
        session.accept(&response(2), 22).unwrap();
        for id in 3..=MAX_REQUESTS as u64 {
            let now = 20 + id * 2;
            session.submit(id, 100, batch(8), now).unwrap();
            session.accept(&response(id), now + 1).unwrap();
        }
        assert_eq!(session.dispatched(), MAX_REQUESTS);
        assert_eq!(session.state(), State::Invalidating);
        assert_eq!(
            session.submit(33, 100, batch(8), 85),
            Err(Error::InvalidLifecycle)
        );
    }

    #[test]
    fn deterministic_startup_idle_lifetime_and_request_expiry() {
        let (mut session, _) = session();
        session.start(0).unwrap();
        assert_eq!(session.tick(5_001), Err(Error::WorkerTimedOut));
        assert_eq!(session.state(), State::Invalidating);
        let (mut session, _) = ready_session();
        assert_eq!(session.tick(20 + IDLE_MS), Err(Error::WorkerTimedOut));
        let (mut session, _) = ready_session();
        session.submit(1, 30, batch(8), 20).unwrap();
        assert_eq!(session.tick(30), Err(Error::WorkerTimedOut));
        let (mut session, _) = ready_session();
        session.submit(1, 100, batch(8), 20).unwrap();
        assert_eq!(
            session.accept(&response(1), 100),
            Err(Error::WorkerTimedOut)
        );
        let (mut session, _) = ready_session();
        session.submit(1, 100, batch(8), 20).unwrap();
        session.submit(2, 30, batch(8), 20).unwrap();
        assert_eq!(session.tick(30), Err(Error::WorkerTimedOut));
        let (mut session, _) = ready_session();
        assert_eq!(session.tick(10 + LIFETIME_MS), Err(Error::WorkerTimedOut));
    }

    #[test]
    fn cancellation_crash_and_quarantine() {
        let (mut session, drops) = ready_session();
        session.submit(1, 100, batch(8), 20).unwrap();
        session.submit(2, 100, batch(8), 20).unwrap();
        session.cancel(2).unwrap();
        assert_eq!(session.state(), State::Invalidating);
        assert_eq!(session.queued(), 0);
        assert_eq!(
            session.confirm_cleanup(CleanupConfirmation::default()),
            Err(Error::CleanupUnconfirmed)
        );
        assert_eq!(session.state(), State::Quarantined);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        session.confirm_cleanup(confirmed()).unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 2);
        let (mut session, drops) = ready_session();
        session.worker_crashed();
        assert_eq!(
            session.confirm_cleanup(CleanupConfirmation::default()),
            Err(Error::CleanupUnconfirmed)
        );
        drop(session);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        let (mut session, _) = ready_session();
        session.worker_crashed();
        assert_eq!(session.state(), State::Invalidating);
        assert!(session.submit(1, 100, batch(8), 20).is_err());
    }

    #[test]
    fn standing_ledger_reservation_survives_failed_cleanup() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let charge = ResourceAmounts::ZERO
            .with(ResourceCategory::WorkerMemory, ResourceBytes(256))
            .with(ResourceCategory::RuntimeMemory, ResourceBytes(252))
            .with(ResourceCategory::ModelBytes, ResourceBytes(128));
        let reservation = ledger.reserve(charge).unwrap();
        let authorization_drops = Arc::new(AtomicUsize::new(0));
        let ownership = RetainedOwnership::new(reservation, Owner(authorization_drops.clone()));
        let mut session = ReusableSession::new(synthetic_manifest(), ownership).unwrap();
        session.start(0).unwrap();
        session.ready(1).unwrap();
        session.worker_crashed();
        assert_eq!(
            session.confirm_cleanup(CleanupConfirmation {
                process_and_io_exited: true,
                model_ace_revoked: true,
                appcontainer_profile_removed: false,
                owned_stage_removed: true,
            }),
            Err(Error::CleanupUnconfirmed)
        );
        assert_eq!(ledger.snapshot().unwrap().current, charge);
        assert_eq!(authorization_drops.load(Ordering::SeqCst), 0);
        session.confirm_cleanup(confirmed()).unwrap();
        assert_eq!(ledger.snapshot().unwrap().current, ResourceAmounts::ZERO);
        assert_eq!(authorization_drops.load(Ordering::SeqCst), 1);
    }
}
