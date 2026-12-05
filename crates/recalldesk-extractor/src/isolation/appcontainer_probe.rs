//! Standalone creation probe. Never called by worker dispatch.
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
fn error(stage: &str) -> String {
    format!("{stage}: Windows error {}", unsafe { GetLastError() })
}

fn transcript(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 8192 {
        return Err("transcript exceeds 8192-byte cap".to_owned());
    }
    Ok(bytes)
}

fn probe(executable: &Path, mode: &str) -> Result<(), String> {
    let verified = crate::worker_trust::VerifiedWorker::development(executable)
        .map_err(|_| "executable trust rejected".to_owned())?;
    let name = wide(std::ffi::OsStr::new(&format!(
        "RecallDesk.Synthetic.G52.{mode}.{}",
        std::process::id()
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
    let _profile = Profile(name);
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
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let raw_event = unsafe { CreateEventW(&security, 1, 0, std::ptr::null()) };
    if raw_event.is_null() {
        return Err(error("event"));
    }
    let event = unsafe { OwnedHandle::from_raw_handle(raw_event) };
    let fixture = tempfile::tempdir().map_err(|e| e.to_string())?;
    std::fs::write(fixture.path().join("secret"), b"synthetic").map_err(|e| e.to_string())?;
    let input_path = fixture.path().join("input");
    let output_path = fixture.path().join("output");
    let frame = crate::ipc::encode_message(
        &crate::IpcMessage::Request(crate::ExtractionRequest {
            job_id: crate::JobId(7),
            source: crate::AuthorizedSourceIdentity {
                root_id: 1,
                file_id: 2,
                observation_id: 3,
            },
            format_hint: crate::DocumentFormat::Synthetic,
            filename_hint: None,
            bytes: b"synthetic roundtrip".to_vec(),
        }),
        1024,
    )
    .map_err(|e| format!("encode {e:?}"))?;
    std::fs::write(&input_path, &frame).map_err(|e| e.to_string())?;
    let input = std::fs::File::open(input_path).map_err(|e| e.to_string())?;
    let output = std::fs::File::create(&output_path).map_err(|e| e.to_string())?;
    let handles = [input.as_raw_handle(), output.as_raw_handle()];
    for handle in handles {
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(error("file inheritance"));
        }
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    if mode == "network" {
        let connection = std::net::TcpStream::connect_timeout(
            &listener.local_addr().map_err(|e| e.to_string())?,
            std::time::Duration::from_millis(300),
        )
        .map_err(|e| format!("positive loopback connect {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let (accepted, _) = listener
            .accept()
            .map_err(|e| format!("positive loopback accept {e}"))?;
        drop((connection, accepted));
    }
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
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = 256 * 1024 * 1024;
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
    startup.StartupInfo.hStdInput = input.as_raw_handle();
    startup.StartupInfo.hStdOutput = output.as_raw_handle();
    startup.StartupInfo.hStdError = output.as_raw_handle();
    let mut command = std::ffi::OsString::from("\"");
    command.push(verified.path.as_os_str());
    command.push("\" --appcontainer-denial-probe \"");
    command.push(fixture.path().as_os_str());
    command.push(format!(
        "\" {} {port} {mode}",
        event.as_raw_handle() as usize
    ));
    let mut command = wide(&command);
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
    let result = (|| {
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
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 5000) } != WAIT_OBJECT_0 {
            let mut process_code = 0;
            let mut thread_code = 0;
            unsafe {
                GetExitCodeProcess(child.as_raw_handle(), &mut process_code);
                GetExitCodeThread(thread.as_raw_handle(), &mut thread_code);
            }
            return Err(format!(
                "probe deadline; resume previous count {previous_suspend_count}; process exit {process_code:#x}; thread exit {thread_code:#x}; stage bytes {:?}",
                transcript(&output_path)?
            ));
        }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) } == 0 || code != 0 {
            return Err(format!(
                "resumed probe exit {code:#x}; output {:?}",
                transcript(&output_path)?
            ));
        }
        let expected = match mode {
            "filesystem" => b"start:0\nread:5\nwrite:5\ncreate:5\ndone:0\n".to_vec(),
            "network" => {
                let output = transcript(&output_path)?;
                let denied = b"start:0\nconnect:10013\ndone:0\n";
                let timed_out = b"start:0\nconnect-timeout-ms:300\ndone:0\n";
                if output != denied && output != timed_out {
                    return Err(format!("network outcome {output:?}"));
                }
                output
            }
            "child" => b"start:0\nspawn:5\ndone:0\n".to_vec(),
            "handle" => b"start:0\nduplicate:6\ndone:0\n".to_vec(),
            "ipc" => [
                b"start:0\n".as_slice(),
                frame.as_slice(),
                b"done:0\n".as_slice(),
            ]
            .concat(),
            _ => return Err("unknown mode".to_owned()),
        };
        let actual = transcript(&output_path)?;
        if actual != expected {
            return Err(format!("{mode}: transcript mismatch {actual:?}"));
        }
        if unsafe { WaitForSingleObject(event.as_raw_handle(), 0) } != WAIT_TIMEOUT {
            return Err("unlisted event signaled".to_owned());
        }
        if fixture.path().join("created").exists() {
            return Err("unauthorized file created".to_owned());
        }
        if mode == "network" {
            match listener.accept() {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                _ => return Err("AppContainer reached listener or listener failed".to_owned()),
            }
            let connection = std::net::TcpStream::connect_timeout(
                &listener.local_addr().map_err(|e| e.to_string())?,
                std::time::Duration::from_millis(300),
            )
            .map_err(|e| format!("postprobe positive loopback connect {e}"))?;
            let (accepted, _) = listener
                .accept()
                .map_err(|e| format!("postprobe positive loopback accept {e}"))?;
            drop((connection, accepted));
        }
        eprintln!("{mode}: exit=0; transcript validated");
        Ok(())
    })();
    unsafe {
        TerminateProcess(child.as_raw_handle(), 1);
    }
    if unsafe { WaitForSingleObject(child.as_raw_handle(), 3000) } != WAIT_OBJECT_0 {
        return Err(error("cleanup unconfirmed"));
    }
    eprintln!("{mode}: cleanup confirmed");
    result
}

fn run(mode: &str) {
    let executable = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/recalldesk-extractor-worker.exe");
    let executable = std::fs::canonicalize(executable).unwrap();
    probe(&executable, mode).unwrap();
}
#[test]
fn appcontainer_ipc() {
    run("ipc");
}
#[test]
fn appcontainer_excluded_handle() {
    run("handle");
}
#[test]
fn appcontainer_network() {
    run("network");
}
#[test]
fn appcontainer_child() {
    run("child");
}
#[test]
fn appcontainer_filesystem() {
    run("filesystem");
}
