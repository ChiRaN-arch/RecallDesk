//! Independently supervised denial regressions using the shared native launcher.
use recalldesk_worker::windows::appcontainer::error;
use std::{
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
};
use windows_sys::Win32::{Foundation::*, Security::SECURITY_ATTRIBUTES, System::Threading::*};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExcludedHandleEvidence {
    CandidateUnavailable,
    CandidateRejectedByKernel(u32),
    NumericCollisionNonEvent,
    NumericCollisionOtherEvent,
}

fn require_definitive_excluded_handle_result(evidence: ExcludedHandleEvidence) -> Result<(), u32> {
    match evidence {
        ExcludedHandleEvidence::CandidateRejectedByKernel(code) => Err(code),
        _ => Ok(()),
    }
}

fn classify_excluded_handle(
    duplicate_error: Option<u32>,
    signal_error: Option<u32>,
    parent_event_signaled: bool,
) -> Result<ExcludedHandleEvidence, String> {
    if parent_event_signaled {
        return Err("excluded parent event was signaled: unauthorized inheritance".to_owned());
    }
    match (duplicate_error, signal_error) {
        (Some(ERROR_INVALID_HANDLE), None) => Ok(ExcludedHandleEvidence::CandidateUnavailable),
        (Some(ERROR_NOT_SUPPORTED), None) => Ok(ExcludedHandleEvidence::CandidateRejectedByKernel(
            ERROR_NOT_SUPPORTED,
        )),
        (None, Some(ERROR_INVALID_HANDLE)) => Ok(ExcludedHandleEvidence::NumericCollisionNonEvent),
        (None, None) => Ok(ExcludedHandleEvidence::NumericCollisionOtherEvent),
        (Some(code), _) => Err(format!("DuplicateHandle failed unexpectedly: {code}")),
        (_, Some(code)) => Err(format!("SetEvent failed unexpectedly: {code}")),
    }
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
    let handles = if mode == "handle-positive" {
        vec![
            input.as_raw_handle(),
            output.as_raw_handle(),
            event.as_raw_handle(),
        ]
    } else {
        vec![input.as_raw_handle(), output.as_raw_handle()]
    };
    for &handle in &handles {
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(error("file inheritance"));
        }
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let tcp_address = listener.local_addr().map_err(|e| e.to_string())?;
    let udp_listener = std::net::UdpSocket::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let udp_address = udp_listener.local_addr().map_err(|e| e.to_string())?;
    if mode == "network" {
        let connection = std::net::TcpStream::connect_timeout(
            &tcp_address,
            std::time::Duration::from_millis(300),
        )
        .map_err(|e| format!("positive loopback connect {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let (accepted, _) = listener
            .accept()
            .map_err(|e| format!("positive loopback accept {e}"))?;
        drop((connection, accepted));
        udp_listener
            .set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .map_err(|e| e.to_string())?;
        let positive_payload = b"parent-positive";
        udp_listener
            .send_to(positive_payload, udp_address)
            .map_err(|e| format!("positive loopback UDP send {e}"))?;
        let mut received = [0; 64];
        let (size, _) = udp_listener
            .recv_from(&mut received)
            .map_err(|e| format!("positive loopback UDP receive {e}"))?;
        if &received[..size] != positive_payload {
            return Err("positive loopback UDP payload mismatch".to_owned());
        }
    }
    let mut command = std::ffi::OsString::from("\"");
    command.push(executable.as_os_str());
    command.push("\" --appcontainer-denial-probe \"");
    command.push(fixture.path().as_os_str());
    command.push(format!(
        "\" {} {}:{} {mode}",
        event.as_raw_handle() as usize,
        tcp_address.port(),
        udp_address.port()
    ));

    let native = recalldesk_worker::windows::appcontainer::launch_for_probe(
        executable,
        &command,
        &handles,
        256 * 1024 * 1024,
    )
    .map_err(|error| format!("shared AppContainer launch: {error:?}"))?;
    let child = &native.child;
    let result = (|| {
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 5000) } != WAIT_OBJECT_0 {
            let mut process_code = 0;
            unsafe {
                GetExitCodeProcess(child.as_raw_handle(), &mut process_code);
            }
            return Err(format!(
                "probe deadline; process exit {process_code:#x}; stage bytes {:?}",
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
                let outcomes = [
                    b"start:0\nconnect:10013\nudp-send:10013\ndone:0\n".to_vec(),
                    b"start:0\nconnect:10013\nudp-sent:14\ndone:0\n".to_vec(),
                    b"start:0\nconnect-timeout-ms:300\nudp-send:10013\ndone:0\n".to_vec(),
                    b"start:0\nconnect-timeout-ms:300\nudp-sent:14\ndone:0\n".to_vec(),
                ];
                if !outcomes.contains(&output) {
                    return Err(format!("network outcome {output:?}"));
                }
                eprintln!("network transcript: {}", String::from_utf8_lossy(&output));
                output
            }
            "child" => b"start:0\nspawn:5\ndone:0\n".to_vec(),
            "handle" => {
                let output = transcript(&output_path)?;
                let (duplicate_error, signal_error) = match output.as_slice() {
                    b"start:0\nduplicate:6\ndone:0\n" => (Some(ERROR_INVALID_HANDLE), None),
                    b"start:0\nduplicate:50\ndone:0\n" => (Some(ERROR_NOT_SUPPORTED), None),
                    b"start:0\nduplicate-non-event:6\ndone:0\n" => {
                        (None, Some(ERROR_INVALID_HANDLE))
                    }
                    b"start:0\nduplicate-alias-event:0\ndone:0\n" => (None, None),
                    _ => {
                        return Err(format!("excluded-handle outcome {output:?}"));
                    }
                };
                let parent_signaled = match unsafe { WaitForSingleObject(event.as_raw_handle(), 0) }
                {
                    WAIT_OBJECT_0 => true,
                    WAIT_TIMEOUT => false,
                    result => return Err(format!("parent event wait returned {result:#x}")),
                };
                let evidence =
                    classify_excluded_handle(duplicate_error, signal_error, parent_signaled)?;
                if let Err(code) = require_definitive_excluded_handle_result(evidence) {
                    return Err(format!(
                        "inconclusive excluded-handle candidate: DuplicateHandle error {code}; no object-specific signal evidence"
                    ));
                }
                eprintln!(
                    "excluded-handle evidence: {evidence:?}; transcript: {}",
                    String::from_utf8_lossy(&output),
                );
                output
            }
            "handle-positive" => {
                let output = transcript(&output_path)?;
                if output != b"start:0\nduplicate-alias-event:0\ndone:0\n" {
                    return Err(format!("positive excluded-handle control {output:?}"));
                }
                output
            }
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
        let event_signaled = match unsafe { WaitForSingleObject(event.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => true,
            WAIT_TIMEOUT => false,
            result => return Err(format!("parent event wait returned {result:#x}")),
        };
        if mode == "handle-positive" {
            if !event_signaled {
                return Err("positive control failed to signal the inherited event".to_owned());
            }
        } else if event_signaled {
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
            let mut datagram = [0; 64];
            match udp_listener.recv_from(&mut datagram) {
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Ok((size, _)) => {
                    return Err(format!(
                        "AppContainer reached UDP listener with {size} bytes"
                    ));
                }
                Err(e) => return Err(format!("UDP listener failed: {e}")),
            }
            let connection = std::net::TcpStream::connect_timeout(
                &tcp_address,
                std::time::Duration::from_millis(300),
            )
            .map_err(|e| format!("postprobe positive loopback connect {e}"))?;
            let (accepted, _) = listener
                .accept()
                .map_err(|e| format!("postprobe positive loopback accept {e}"))?;
            drop((connection, accepted));
            let positive_payload = b"parent-positive";
            udp_listener
                .send_to(positive_payload, udp_address)
                .map_err(|e| format!("postprobe positive loopback UDP send {e}"))?;
            let (size, _) = udp_listener
                .recv_from(&mut datagram)
                .map_err(|e| format!("postprobe positive loopback UDP receive {e}"))?;
            if &datagram[..size] != positive_payload {
                return Err("postprobe positive loopback UDP payload mismatch".to_owned());
            }
        }
        eprintln!("{mode}: exit=0; transcript validated");
        Ok(())
    })();
    native
        .cleanup()
        .map_err(|error| format!("shared AppContainer cleanup: {error:?}"))?;
    eprintln!("{mode}: cleanup confirmed");
    result
}

#[cfg(test)]
mod handle_evidence_tests {
    use super::*;

    #[test]
    fn excluded_handle_evidence_distinguishes_numeric_aliases_from_inheritance() {
        assert_eq!(
            classify_excluded_handle(Some(ERROR_INVALID_HANDLE), None, false),
            Ok(ExcludedHandleEvidence::CandidateUnavailable)
        );
        assert_eq!(
            classify_excluded_handle(Some(ERROR_NOT_SUPPORTED), None, false),
            Ok(ExcludedHandleEvidence::CandidateRejectedByKernel(
                ERROR_NOT_SUPPORTED
            ))
        );
        assert_eq!(
            require_definitive_excluded_handle_result(
                ExcludedHandleEvidence::CandidateRejectedByKernel(ERROR_NOT_SUPPORTED)
            ),
            Err(ERROR_NOT_SUPPORTED)
        );
        assert_eq!(
            require_definitive_excluded_handle_result(ExcludedHandleEvidence::CandidateUnavailable),
            Ok(())
        );
        assert_eq!(
            classify_excluded_handle(None, Some(ERROR_INVALID_HANDLE), false),
            Ok(ExcludedHandleEvidence::NumericCollisionNonEvent)
        );
        assert_eq!(
            classify_excluded_handle(None, None, false),
            Ok(ExcludedHandleEvidence::NumericCollisionOtherEvent)
        );
        assert!(
            classify_excluded_handle(None, None, true)
                .unwrap_err()
                .contains("unauthorized inheritance")
        );
    }

    #[test]
    fn unexpected_handle_probe_errors_fail_closed() {
        assert!(classify_excluded_handle(Some(5), None, false).is_err());
        assert!(classify_excluded_handle(None, Some(5), false).is_err());
    }
}

#[cfg(all(debug_assertions, windows))]
fn run(mode: &str) {
    let executable = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/recalldesk-extractor-worker.exe");
    let executable = std::fs::canonicalize(executable).unwrap();
    probe(&executable, mode).unwrap();
}
#[test]
#[cfg(all(debug_assertions, windows))]
fn appcontainer_ipc() {
    run("ipc");
}
#[test]
#[cfg(all(debug_assertions, windows))]
fn appcontainer_excluded_handle() {
    let executable = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/recalldesk-extractor-worker.exe");
    let executable = std::fs::canonicalize(executable).unwrap();
    probe(&executable, "handle-positive").unwrap();
    const MAX_DEFINITIVE_ATTEMPTS: usize = 20;
    for attempt in 1..=MAX_DEFINITIVE_ATTEMPTS {
        match probe(&executable, "handle") {
            Ok(()) => return,
            Err(error) if error.starts_with("inconclusive excluded-handle candidate:") => {
                eprintln!("excluded-handle attempt {attempt}: {error}");
            }
            Err(error) => panic!("excluded-handle attempt {attempt} failed: {error}"),
        }
    }
    panic!("no definitive excluded-handle result in {MAX_DEFINITIVE_ATTEMPTS} bounded attempts");
}
#[test]
#[cfg(all(debug_assertions, windows))]
fn appcontainer_network() {
    run("network");
}
#[test]
#[cfg(all(debug_assertions, windows))]
fn appcontainer_child() {
    run("child");
}
#[test]
#[cfg(all(debug_assertions, windows))]
fn appcontainer_filesystem() {
    run("filesystem");
}
