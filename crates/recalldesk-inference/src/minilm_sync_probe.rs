//! Fixed debug-only handshake over the existing supervised stdin/stdout pipes.
use super::*;
use std::sync::{Mutex, mpsc};

const READY: &[u8] = b"minilm-model-verified-v1";
const RESUME: &[u8] = b"minilm-resume-v1";

#[derive(Debug)]
pub struct Lifecycle {
    pub worker_crashed: bool,
    pub shutdown_confirmed: bool,
    pub exit_code: Option<i32>,
    pub acl_revoked_before_delete: bool,
    pub model_present_after_revoke: bool,
    pub staging_removed: bool,
    pub simulated_delete_failure: bool,
}

#[derive(Clone)]
pub(super) struct CleanupProbe {
    evidence: mpsc::SyncSender<Lifecycle>,
    simulate_delete_failure: bool,
}

impl Hook {
    /// Simulates an unconfirmed deletion, after real shutdown and ACL revocation.
    /// The retained owned staging fixture is removed explicitly by the test.
    pub fn simulate_delete_failure(&mut self) {
        self.cleanup.simulate_delete_failure = true;
    }
    pub(super) fn cleanup_probe(&self) -> CleanupProbe {
        self.cleanup.clone()
    }
}

impl CleanupProbe {
    pub(super) fn cleanup(
        &self,
        root: &std::path::Path,
        sid: &str,
        shutdown_confirmed: bool,
        worker_crashed: bool,
        exit_code: Option<i32>,
    ) -> Result<(), Error> {
        crate::minilm::VerifiedMiniLm::revoke_debug_model_read(root, sid)?;
        let model = root.join("model.onnx");
        // Inspect the actual Windows DACL while the model is still present.
        let acl_revoked = model_sid_read_mask(&model, sid)?.is_none();
        let present = model.is_file();
        if !acl_revoked || !present {
            return Err(Error::CleanupUnconfirmed);
        }
        let removed = if self.simulate_delete_failure {
            false
        } else {
            crate::minilm::VerifiedMiniLm::cleanup_debug_package(root).is_ok() && !root.exists()
        };
        self.evidence
            .try_send(Lifecycle {
                worker_crashed,
                shutdown_confirmed,
                exit_code,
                acl_revoked_before_delete: acl_revoked,
                model_present_after_revoke: present,
                staging_removed: removed,
                simulated_delete_failure: self.simulate_delete_failure,
            })
            .map_err(|_| Error::CleanupUnconfirmed)?;
        if removed {
            Ok(())
        } else {
            Err(Error::CleanupUnconfirmed)
        }
    }
}

/// Reads the actual exact-file allowed ACE for this SID, without interpreting
/// localized icacls output. None means the SID's allowed ACE is absent.
pub fn model_sid_read_mask(model: &std::path::Path, sid: &str) -> Result<Option<u32>, Error> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Authorization::*, *},
    };
    let path: Vec<u16> = model.as_os_str().encode_wide().chain(Some(0)).collect();
    let sid_text: Vec<u16> = sid.encode_utf16().chain(Some(0)).collect();
    let mut wanted = std::ptr::null_mut();
    if unsafe { ConvertStringSidToSidW(sid_text.as_ptr(), &mut wanted) } == 0 {
        return Err(Error::CleanupUnconfirmed);
    }
    let mut dacl = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    let result = (|| {
        if status != 0 || dacl.is_null() {
            return Err(Error::CleanupUnconfirmed);
        }
        let mut info = ACL_SIZE_INFORMATION::default();
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(Error::CleanupUnconfirmed);
        }
        let mut mask = None;
        for index in 0..info.AceCount {
            let mut ace = std::ptr::null_mut();
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err(Error::CleanupUnconfirmed);
            }
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            // ACCESS_ALLOWED_ACE_TYPE == 0 in the Windows ABI.
            if header.AceType == 0 {
                let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
                if unsafe { EqualSid((&allowed.SidStart as *const u32).cast_mut().cast(), wanted) }
                    != 0
                {
                    mask = Some(mask.unwrap_or(0) | allowed.Mask);
                }
            }
        }
        Ok(mask)
    })();
    unsafe {
        LocalFree(wanted);
        LocalFree(descriptor);
    }
    result
}

pub fn has_appcontainer_allow_ace(model: &std::path::Path) -> Result<bool, Error> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Authorization::*, *},
    };
    let path: Vec<u16> = model.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut dacl = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    let result = (|| {
        if status != 0 || dacl.is_null() {
            return Err(Error::CleanupUnconfirmed);
        }
        let mut info = ACL_SIZE_INFORMATION::default();
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(Error::CleanupUnconfirmed);
        }
        for index in 0..info.AceCount {
            let mut ace = std::ptr::null_mut();
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err(Error::CleanupUnconfirmed);
            }
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            let sid_offset = match header.AceType {
                0 | 9 => std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart),
                5 | 11 => std::mem::offset_of!(ACCESS_ALLOWED_OBJECT_ACE, SidStart),
                _ => continue,
            };
            if usize::from(header.AceSize) < sid_offset + 8 + std::mem::size_of::<u32>() {
                return Err(Error::CleanupUnconfirmed);
            }
            let sid = unsafe { ace.cast::<u8>().add(sid_offset) };
            let revision = unsafe { *sid };
            let sub_authorities = unsafe { *sid.add(1) };
            let authority = unsafe { std::slice::from_raw_parts(sid.add(2), 6) };
            let first_sub_authority = unsafe {
                u32::from_le_bytes([*sid.add(8), *sid.add(9), *sid.add(10), *sid.add(11)])
            };
            if revision == 1
                && sub_authorities > 0
                && authority == [0, 0, 0, 0, 0, 15]
                && first_sub_authority == 2
            {
                return Ok(true);
            }
        }
        Ok(false)
    })();
    unsafe {
        LocalFree(descriptor);
    }
    result
}

#[derive(Debug)]
pub struct Ready {
    pub process_id: u32,
    pub request_id: u64,
    pub appcontainer_sid: String,
}

pub struct Hook {
    ready: mpsc::SyncSender<Ready>,
    resume: Mutex<mpsc::Receiver<()>>,
    cleanup: CleanupProbe,
}

pub struct Control {
    pub ready: mpsc::Receiver<Ready>,
    pub resume: mpsc::SyncSender<()>,
    pub lifecycle: mpsc::Receiver<Lifecycle>,
}

pub fn channel() -> (Hook, Control) {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (resume_tx, resume_rx) = mpsc::sync_channel(1);
    let (cleanup_tx, cleanup_rx) = mpsc::sync_channel(1);
    (
        Hook {
            ready: ready_tx,
            resume: Mutex::new(resume_rx),
            cleanup: CleanupProbe {
                evidence: cleanup_tx,
                simulate_delete_failure: false,
            },
        },
        Control {
            ready: ready_rx,
            resume: resume_tx,
            lifecycle: cleanup_rx,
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
    sid: String,
    finished: AtomicBool,
}

impl SyncProtocol {
    pub(super) fn new(
        hook: Hook,
        pid: u32,
        id: u64,
        cancellation: Cancellation,
        bound: Duration,
        sid: String,
    ) -> Self {
        Self {
            hook,
            pid,
            id,
            cancellation,
            bound,
            sid,
            finished: AtomicBool::new(false),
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
            // A dead worker must not leave this non-I/O channel wait running
            // beyond the supervisor's confirmed-cleanup bound.
            if self.finished.load(Ordering::Acquire) {
                return Err(Error::WorkerFailed);
            }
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
        let result = (|| {
            let ready = InferProtocol.read_response(reader, max)?;
            if ready != marker(READY, self.id) {
                return Err(Error::InvalidRequest("MiniLM readiness"));
            }
            self.hook
                .ready
                .try_send(Ready {
                    process_id: self.pid,
                    request_id: self.id,
                    appcontainer_sid: self.sid.clone(),
                })
                .map_err(|_| Error::WorkerFailed)?;
            InferProtocol.read_response(reader, max)
        })();
        self.finished.store(true, Ordering::Release);
        result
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
