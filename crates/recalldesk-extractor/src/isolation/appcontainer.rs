//! Shared native AppContainer creation and process ownership.
use std::{
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Isolation::*, *},
    System::{JobObjects::*, Threading::*},
};

fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

struct Sid(PSID);
impl Drop for Sid {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.0);
        }
    }
}
struct Profile(Vec<u16>);
impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            DeleteAppContainerProfile(self.0.as_ptr());
        }
    }
}
struct Attributes {
    _storage: Vec<usize>,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.list);
        }
    }
}
pub(super) fn error(stage: &str) -> String {
    format!("{stage}: Windows error {}", unsafe { GetLastError() })
}

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) struct NativeProcess {
    pub(crate) child: OwnedHandle,
    _thread: OwnedHandle,
    job: OwnedHandle,
    _profile: Profile,
    pub(crate) id: u32,
}
impl NativeProcess {
    pub(crate) fn status(&self) -> Result<Option<std::process::ExitStatus>, String> {
        use std::os::windows::process::ExitStatusExt;
        match unsafe { WaitForSingleObject(self.child.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(self.child.as_raw_handle(), &mut code) } == 0 {
                    return Err(error("exit status"));
                }
                Ok(Some(std::process::ExitStatus::from_raw(code)))
            }
            _ => Err(error("process wait")),
        }
    }
    pub(crate) fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 1);
            TerminateProcess(self.child.as_raw_handle(), 1);
        }
    }
    pub(crate) fn cleanup(&self) -> Result<(), String> {
        self.terminate();
        if unsafe { WaitForSingleObject(self.child.as_raw_handle(), 3000) } != WAIT_OBJECT_0 {
            return Err(error("cleanup unconfirmed"));
        }
        Ok(())
    }
}
impl Drop for NativeProcess {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}
/// Handles must be live, inheritable and retained through this call.
/// Only the two explicitly supplied handles are inherited.
pub(crate) fn launch(
    executable: &Path,
    command: &std::ffi::OsStr,
    handles: [HANDLE; 2],
    memory: u64,
) -> Result<NativeProcess, String> {
    let verified = crate::worker_trust::VerifiedWorker::development(executable)
        .map_err(|_| "executable trust rejected")?;
    let name = wide(std::ffi::OsStr::new(&format!(
        "RecallDesk.Synthetic.Native.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )));
    let mut raw_sid = std::ptr::null_mut();
    let hr = unsafe {
        CreateAppContainerProfile(
            name.as_ptr(),
            name.as_ptr(),
            name.as_ptr(),
            std::ptr::null(),
            0,
            &mut raw_sid,
        )
    };
    if hr < 0 {
        return Err(format!("CreateAppContainerProfile: HRESULT {hr:#x}"));
    }
    let profile = Profile(name);
    let sid = Sid(raw_sid);
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let mut bytes = 0;
    unsafe {
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 2, 0, &mut bytes);
    }
    if bytes == 0 {
        return Err(error("attribute size"));
    }
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) } == 0 {
        return Err(error("attribute initialize"));
    }
    let attributes = Attributes {
        _storage: storage,
        list,
    };
    for (key, pointer, length) in [
        (
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            (&mut capabilities as *mut SECURITY_CAPABILITIES).cast(),
            size_of::<SECURITY_CAPABILITIES>(),
        ),
        (
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            handles.as_ptr().cast_mut().cast(),
            size_of_val(&handles),
        ),
    ] {
        if unsafe {
            UpdateProcThreadAttribute(
                attributes.list,
                0,
                key as usize,
                pointer,
                length,
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        } == 0
        {
            return Err(error("attribute update"));
        }
    }
    let raw_job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw_job.is_null() {
        return Err(error("job create"));
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw_job) };
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_JOB_MEMORY;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = usize::try_from(memory).map_err(|_| "memory overflow")?;
    limits.JobMemoryLimit = limits.ProcessMemoryLimit;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(error("job limits"));
    }
    let application = wide(verified.path.as_os_str());
    let directory = wide(verified.directory.as_os_str());
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attributes.list;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = handles[1];
    let mut command = wide(command);
    let mut process: PROCESS_INFORMATION = unsafe { zeroed() };
    let mut policy = std::process::Command::new(&verified.path);
    crate::worker_trust::controlled_environment(&mut policy)
        .map_err(|_| "controlled environment".to_owned())?;
    // Obtain profile variables from Userenv without inheriting caller variables.
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    let mut raw_token = std::ptr::null_mut();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut raw_token,
        )
    } == 0
    {
        return Err(error("parent token query"));
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw_token) };
    let mut block = std::ptr::null_mut();
    if unsafe { CreateEnvironmentBlock(&mut block, token.as_raw_handle(), 0) } == 0 {
        return Err(error("CreateEnvironmentBlock"));
    }
    let mut offset = 0usize;
    while offset < 32768 {
        let start = offset;
        while offset < 32768 && unsafe { *block.cast::<u16>().add(offset) } != 0 {
            offset += 1;
        }
        if start == offset {
            break;
        }
        let entry =
            unsafe { std::slice::from_raw_parts(block.cast::<u16>().add(start), offset - start) };
        if let Some(split) = entry.iter().position(|v| *v == b'=' as u16) {
            let key = String::from_utf16_lossy(&entry[..split]);
            if ["SystemDrive", "USERPROFILE", "LOCALAPPDATA"]
                .iter()
                .any(|allowed| key.eq_ignore_ascii_case(allowed))
            {
                use std::os::windows::ffi::OsStringExt;
                policy.env(key, std::ffi::OsString::from_wide(&entry[split + 1..]));
            }
        }
        offset += 1;
    }
    unsafe {
        DestroyEnvironmentBlock(block);
    }
    let mut environment = Vec::new();
    for (key, value) in policy.get_envs() {
        environment.extend(key.encode_wide());
        environment.push(b'=' as u16);
        environment.extend(value.ok_or("environment missing")?.encode_wide());
        environment.push(0);
    }
    environment.push(0);
    verified
        .identity_unchanged()
        .map_err(|_| "prelaunch identity".to_owned())?;
    if unsafe {
        CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_SUSPENDED
                | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_NO_WINDOW,
            environment.as_ptr().cast(),
            directory.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        )
    } == 0
    {
        return Err(error("CreateProcessW AppContainer"));
    }
    let child = unsafe { OwnedHandle::from_raw_handle(process.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(process.hThread) };
    // Every path after creation terminates and waits, including setup failure.
    let result: Result<(), String> = (|| {
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(error("job assignment"));
        }
        verified
            .identity_unchanged()
            .map_err(|_| "postassignment identity".to_owned())?;
        let mut raw_token = std::ptr::null_mut();
        if unsafe { OpenProcessToken(child.as_raw_handle(), TOKEN_QUERY, &mut raw_token) } == 0 {
            return Err(error("token open"));
        }
        let token = unsafe { OwnedHandle::from_raw_handle(raw_token) };
        let mut is_container = 0u32;
        let mut returned = 0;
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenIsAppContainer,
                (&mut is_container as *mut u32).cast(),
                4,
                &mut returned,
            )
        } == 0
            || is_container != 1
        {
            return Err(error("TokenIsAppContainer"));
        }
        let previous_suspend_count = unsafe { ResumeThread(thread.as_raw_handle()) };
        if previous_suspend_count == u32::MAX {
            return Err(error("resume"));
        }
        if previous_suspend_count != 1 {
            return Err("unexpected suspend count".to_owned());
        }
        Ok(())
    })();
    if let Err(error) = result {
        unsafe {
            TerminateProcess(child.as_raw_handle(), 1);
        }
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 3000) } != WAIT_OBJECT_0 {
            return Err("cleanup unconfirmed".to_owned());
        }
        return Err(error);
    }
    Ok(NativeProcess {
        child,
        _thread: thread,
        job,
        _profile: profile,
        id: process.dwProcessId,
    })
}
