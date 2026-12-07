//! Shared native AppContainer creation and process ownership.
#[cfg(feature = "test-hooks")]
use std::path::Path;
use std::{
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::ConvertSidToStringSidW, Isolation::*, *},
    System::Threading::*,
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
struct Profile {
    name: String,
    wide_name: Vec<u16>,
    active: bool,
}
impl Drop for Profile {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                DeleteAppContainerProfile(self.wide_name.as_ptr());
            }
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
pub fn error(stage: &str) -> String {
    format!("{stage}: Windows error {}", unsafe { GetLastError() })
}

pub fn remove_orphaned_profile(name: &str) -> Result<(), crate::WorkerError> {
    let Some(suffix) = name.strip_prefix("RecallDesk.Synthetic.Native.") else {
        return Err(crate::WorkerError::CleanupUnconfirmed);
    };
    let mut components = suffix.split('.');
    if !components
        .next()
        .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        || !components
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        || components.next().is_some()
    {
        return Err(crate::WorkerError::CleanupUnconfirmed);
    }
    let name = wide(std::ffi::OsStr::new(name));
    if unsafe { DeleteAppContainerProfile(name.as_ptr()) } < 0 {
        return Err(crate::WorkerError::CleanupUnconfirmed);
    }
    Ok(())
}

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "test-hooks")]
thread_local! { pub static FAIL_SETUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
pub struct NativeProcess {
    pub child: OwnedHandle,
    _thread: OwnedHandle,
    job: crate::windows::job::WorkerJob,
    profile: Profile,
    pub id: u32,
    appcontainer_sid: String,
}
impl NativeProcess {
    pub fn status(&self) -> Result<Option<std::process::ExitStatus>, String> {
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
    pub fn appcontainer_sid(&self) -> &str {
        &self.appcontainer_sid
    }
    pub fn profile_name(&self) -> &str {
        &self.profile.name
    }
    pub fn remove_profile(&mut self) -> Result<(), crate::WorkerError> {
        if !self.profile.active {
            return Ok(());
        }
        if unsafe { DeleteAppContainerProfile(self.profile.wide_name.as_ptr()) } < 0 {
            return Err(crate::WorkerError::CleanupUnconfirmed);
        }
        self.profile.active = false;
        Ok(())
    }
    pub fn terminate(&self) {
        unsafe {
            self.job.terminate();
            TerminateProcess(self.child.as_raw_handle(), 1);
        }
    }
    pub fn cleanup(&self) -> Result<(), crate::WorkerError> {
        self.terminate();
        if unsafe { WaitForSingleObject(self.child.as_raw_handle(), 3000) } != WAIT_OBJECT_0 {
            return Err(crate::WorkerError::CleanupUnconfirmed);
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
/// Only the supplied input, output and optional error handles are inherited.
pub(crate) fn launch(
    verified: &crate::trust::VerifiedWorker,
    command: &std::ffi::OsStr,
    handles: &[HANDLE],
    memory: u64,
) -> Result<NativeProcess, crate::WorkerError> {
    if !(2..=3).contains(&handles.len()) {
        return Err(crate::WorkerError::LaunchFailed);
    }
    let profile_name = format!(
        "RecallDesk.Synthetic.Native.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let name = wide(std::ffi::OsStr::new(&profile_name));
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
        return Err(crate::WorkerError::LaunchFailed);
    }
    let profile = Profile {
        name: profile_name,
        wide_name: name,
        active: true,
    };
    let sid = Sid(raw_sid);
    let mut sid_text = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid.0, &mut sid_text) } == 0 || sid_text.is_null() {
        return Err(crate::WorkerError::LaunchFailed);
    }
    let mut sid_len = 0usize;
    unsafe {
        while *sid_text.add(sid_len) != 0 {
            sid_len += 1;
        }
    }
    let appcontainer_sid =
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid_text, sid_len) });
    unsafe { LocalFree(sid_text.cast()) };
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
        return Err(crate::WorkerError::LaunchFailed);
    }
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) } == 0 {
        return Err(crate::WorkerError::LaunchFailed);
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
            size_of_val(handles),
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
            return Err(crate::WorkerError::LaunchFailed);
        }
    }
    let job = crate::windows::job::WorkerJob::new(memory)?;
    // Use the same canonical path form as the controlled working directory.
    let application = wide(
        verified
            .directory()
            .join(
                verified
                    .path()
                    .file_name()
                    .ok_or(crate::WorkerError::TrustRejected)?,
            )
            .as_os_str(),
    );
    let directory = wide(verified.directory().as_os_str());
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attributes.list;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = *handles.get(2).unwrap_or(&handles[1]);
    let mut command = wide(command);
    let mut process: PROCESS_INFORMATION = unsafe { zeroed() };
    let mut policy = std::process::Command::new(verified.path());
    policy.env_clear();
    for (key, value) in
        crate::trust::controlled_environment().map_err(|_| crate::WorkerError::LaunchFailed)?
    {
        policy.env(key, value);
    }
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
        return Err(crate::WorkerError::LaunchFailed);
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw_token) };
    let mut block = std::ptr::null_mut();
    if unsafe { CreateEnvironmentBlock(&mut block, token.as_raw_handle(), 0) } == 0 {
        return Err(crate::WorkerError::LaunchFailed);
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
        environment.extend(value.ok_or(crate::WorkerError::LaunchFailed)?.encode_wide());
        environment.push(0);
    }
    environment.push(0);
    verified.identity_unchanged()?;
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
        return Err(crate::WorkerError::LaunchFailed);
    }
    let child = unsafe { OwnedHandle::from_raw_handle(process.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(process.hThread) };
    // Every path after creation terminates and waits, including setup failure.
    let result: Result<(), crate::WorkerError> = (|| {
        #[cfg(feature = "test-hooks")]
        if FAIL_SETUP.replace(false) {
            return Err(crate::WorkerError::LaunchFailed);
        }
        job.assign_process(&child)?;
        verified.identity_unchanged()?;
        let mut raw_token = std::ptr::null_mut();
        if unsafe { OpenProcessToken(child.as_raw_handle(), TOKEN_QUERY, &mut raw_token) } == 0 {
            return Err(crate::WorkerError::LaunchFailed);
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
            return Err(crate::WorkerError::LaunchFailed);
        }
        let previous_suspend_count = unsafe { ResumeThread(thread.as_raw_handle()) };
        if previous_suspend_count == u32::MAX {
            return Err(crate::WorkerError::LaunchFailed);
        }
        if previous_suspend_count != 1 {
            return Err(crate::WorkerError::LaunchFailed);
        }
        Ok(())
    })();
    if let Err(error) = result {
        unsafe {
            TerminateProcess(child.as_raw_handle(), 1);
        }
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 3000) } != WAIT_OBJECT_0 {
            return Err(crate::WorkerError::CleanupUnconfirmed);
        }
        return Err(error);
    }
    Ok(NativeProcess {
        child,
        _thread: thread,
        job,
        profile,
        id: process.dwProcessId,
        appcontainer_sid,
    })
}

/// Test harness entry point for independent AppContainer denial probes.
/// Production callers must use `OwnedWorker`, which fixes the stdio handle set.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn launch_for_probe(
    executable: &Path,
    command: &std::ffi::OsStr,
    handles: &[HANDLE],
    memory: u64,
) -> Result<NativeProcess, crate::WorkerError> {
    let verified = crate::trust::VerifiedWorker::extractor_debug()?;
    if executable != verified.path() && executable != verified.canonical_path() {
        return Err(crate::WorkerError::TrustRejected);
    }
    launch(&verified, command, handles, memory)
}
