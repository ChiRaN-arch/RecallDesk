//! Windows resource containment only; no filesystem or network sandbox.
use crate::IpcError;
use std::{
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::System::JobObjects::*;

pub(crate) struct WorkerJob(OwnedHandle);
impl WorkerJob {
    pub(crate) fn new(memory: u64) -> Result<Self, IpcError> {
        // SAFETY: unnamed non-inheritable job, owned exactly once below.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(IpcError::Io);
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        // SAFETY: this Windows POD structure is zero-initializable.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = usize::try_from(memory).map_err(|_| IpcError::Io)?;
        limits.JobMemoryLimit = limits.ProcessMemoryLimit;
        // SAFETY: correctly sized structure remains alive for the call.
        if unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(IpcError::Io);
        }
        Ok(job)
    }
    #[cfg(test)]
    pub(crate) fn assign(&self, child: &std::process::Child) -> Result<(), IpcError> {
        self.assign_handle(child.as_raw_handle())
    }
    pub(crate) fn assign_handle(
        &self,
        child: std::os::windows::io::RawHandle,
    ) -> Result<(), IpcError> {
        // SAFETY: both handles are owned and valid. Existing job membership is
        // allowed only if Windows accepts nesting; never bypass a failed assignment.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child) } == 0 {
            return Err(IpcError::Io);
        }
        Ok(())
    }
    pub(crate) fn terminate(&self) {
        // SAFETY: only this application's owned synthetic worker job is affected.
        unsafe {
            TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    #[ignore = "synthetic child helper launched only by job lifecycle test"]
    fn job_child() {
        std::thread::sleep(Duration::from_secs(60));
    }
    #[test]
    fn configured_policy_kill_on_close_and_assignment_failure() {
        let job = WorkerJob::new(64 * 1024 * 1024).unwrap();
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        assert_ne!(
            unsafe {
                QueryInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            },
            0
        );
        assert_eq!(limits.ProcessMemoryLimit, 64 * 1024 * 1024);
        assert_eq!(limits.JobMemoryLimit, 64 * 1024 * 1024);
        assert_eq!(limits.BasicLimitInformation.ActiveProcessLimit, 1);
        assert_ne!(
            limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            0
        );
        assert_eq!(
            limits.BasicLimitInformation.LimitFlags
                & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK),
            0
        );
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "windows_job::tests::job_child", "--ignored"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        job.assign(&child).unwrap();
        drop(job); // closing the sole non-inherited handle must kill the worker.
        let until = Instant::now() + Duration::from_secs(2);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        let other = WorkerJob::new(64 * 1024 * 1024).unwrap();
        assert!(other.assign(&child).is_err());
    }

    #[test]
    fn termination_covers_all_members_of_an_owned_job() {
        let job = WorkerJob::new(64 * 1024 * 1024).unwrap();
        // Test-only two-member policy exercises job-wide termination. Production
        // keeps ActiveProcessLimit=1 and rejects descendant creation altogether.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        assert_ne!(
            unsafe {
                QueryInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            },
            0
        );
        limits.BasicLimitInformation.ActiveProcessLimit = 2;
        assert_ne!(
            unsafe {
                SetInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            },
            0
        );
        let mut children = Vec::new();
        for _ in 0..2 {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "windows_job::tests::job_child", "--ignored"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            job.assign(&child).unwrap();
            children.push(child);
        }
        job.terminate();
        let until = Instant::now() + Duration::from_secs(2);
        for child in &mut children {
            while child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}
