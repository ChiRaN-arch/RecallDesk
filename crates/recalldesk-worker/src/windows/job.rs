//! Windows resource containment only; no filesystem or network sandbox.
use crate::WorkerError;
use std::{
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::System::JobObjects::*;

pub struct WorkerJob(OwnedHandle);

impl WorkerJob {
    pub fn new(memory: u64) -> Result<Self, WorkerError> {
        // SAFETY: unnamed non-inheritable job, owned exactly once below.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(WorkerError::LaunchFailed);
        }
        // SAFETY: CreateJobObjectW returned a new handle owned by this value.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        // SAFETY: this Windows POD structure is zero-initializable.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit =
            usize::try_from(memory).map_err(|_| WorkerError::LaunchFailed)?;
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
            return Err(WorkerError::LaunchFailed);
        }
        Ok(job)
    }

    pub fn assign_process(&self, child: &impl AsRawHandle) -> Result<(), WorkerError> {
        // SAFETY: both handles are live and valid for this call. Never bypass a
        // failed assignment, including when Windows rejects existing job membership.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(WorkerError::LaunchFailed);
        }
        Ok(())
    }

    pub fn terminate(&self) {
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
    #[ignore = "synthetic child helper launched only by job lifecycle tests"]
    fn job_child() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn helper_child() -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "windows::job::tests::job_child", "--ignored"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    fn wait_for_exit(child: &mut std::process::Child) {
        let until = Instant::now() + Duration::from_secs(2);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "child did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn policy_preserves_memory_active_process_and_no_breakaway_limits() {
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
        assert_ne!(
            limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            0
        );
        assert_ne!(
            limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            0
        );
        assert_ne!(
            limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY,
            0
        );
        assert_eq!(
            limits.BasicLimitInformation.LimitFlags
                & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK),
            0
        );
    }

    #[test]
    fn dropping_owned_job_terminates_assigned_child() {
        let job = WorkerJob::new(64 * 1024 * 1024).unwrap();
        let mut child = helper_child();
        job.assign_process(&child).unwrap();
        drop(job);
        wait_for_exit(&mut child);
    }

    #[test]
    fn assignment_failure_is_returned_without_fallback() {
        let job = WorkerJob::new(64 * 1024 * 1024).unwrap();
        let mut child = helper_child();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(job.assign_process(&child), Err(WorkerError::LaunchFailed));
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
            let child = helper_child();
            job.assign_process(&child).unwrap();
            children.push(child);
        }
        job.terminate();
        for child in &mut children {
            wait_for_exit(child);
        }
    }
}
