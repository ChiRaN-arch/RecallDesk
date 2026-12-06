//! Debug-only, native synthetic probe. Each launch performs exactly one check.
use std::{
    io::{self, Write},
    time::Duration,
};
use windows_sys::Win32::{Foundation::*, System::Threading::*};

fn report(stage: &str, code: u32) {
    println!("{stage}:{code}");
    io::stdout().flush().unwrap();
}
pub(super) fn run() {
    let args: Vec<_> = std::env::args().collect();
    let mode = &args[5];
    report("start", 0);
    match mode.as_str() {
        "filesystem" => {
            let root = std::path::Path::new(&args[2]);
            for (stage, result) in [
                ("read", std::fs::File::open(root.join("secret"))),
                (
                    "write",
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(root.join("secret")),
                ),
                ("create", std::fs::File::create(root.join("created"))),
            ] {
                match result {
                    Err(e) if e.raw_os_error() == Some(5) => report(stage, 5),
                    Err(e) => {
                        report(stage, e.raw_os_error().unwrap_or(-1) as u32);
                        std::process::exit(20);
                    }
                    Ok(_) => std::process::exit(21),
                }
            }
        }
        "network" => {
            let (tcp_port, udp_port) = args[4].split_once(':').unwrap();
            let tcp_port: u16 = tcp_port.parse().unwrap();
            let udp_port: u16 = udp_port.parse().unwrap();
            match std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], tcp_port)),
                Duration::from_millis(300),
            ) {
                Err(e) if e.raw_os_error() == Some(10013) => report("connect", 10013),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => report("connect-timeout-ms", 300),
                Err(e) => {
                    println!("network-error:{:?}:{e}", e.kind());
                    io::stdout().flush().unwrap();
                    std::process::exit(23);
                }
                Ok(_) => std::process::exit(24),
            }
            match std::net::UdpSocket::bind(("127.0.0.1", 0))
                .and_then(|socket| socket.send_to(b"isolated-probe", ("127.0.0.1", udp_port)))
            {
                Err(e) if e.raw_os_error() == Some(10013) => report("udp-send", 10013),
                Ok(bytes) => report("udp-sent", bytes as u32),
                Err(e) => {
                    println!("udp-error:{:?}:{e}", e.kind());
                    io::stdout().flush().unwrap();
                    std::process::exit(31);
                }
            }
        }
        "child" => {
            match std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--synthetic-child-noop")
                .spawn()
            {
                Err(e) if e.raw_os_error() == Some(5) => report("spawn", 5),
                Err(e) => {
                    report("spawn", e.raw_os_error().unwrap_or(-1) as u32);
                    std::process::exit(25);
                }
                Ok(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    std::process::exit(26);
                }
            }
        }
        "handle" | "handle-positive" => {
            let handle = args[3].parse::<usize>().unwrap() as HANDLE;
            // DuplicateHandle returns an ordinary error for an absent source
            // handle; avoid APIs that raise STATUS_INVALID_HANDLE under strict
            // handle checking. No abnormal process exit is accepted as proof.
            let mut duplicate = std::ptr::null_mut();
            let ok = unsafe {
                DuplicateHandle(
                    GetCurrentProcess(),
                    handle,
                    GetCurrentProcess(),
                    &mut duplicate,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            let code = unsafe { GetLastError() };
            if ok != 0 {
                // The numeric value may alias another child handle; the parent checks its event itself.
                let signaled = unsafe { SetEvent(duplicate) };
                let signal_error = unsafe { GetLastError() };
                unsafe {
                    CloseHandle(duplicate);
                }
                if signaled != 0 {
                    report("duplicate-alias-event", 0);
                } else {
                    report("duplicate-non-event", signal_error);
                    if signal_error != ERROR_INVALID_HANDLE {
                        std::process::exit(28);
                    }
                }
            } else {
                report("duplicate", code);
                if code != ERROR_INVALID_HANDLE && code != ERROR_NOT_SUPPORTED {
                    std::process::exit(28);
                }
            }
        }
        "ipc" => {
            let frame = recalldesk_extractor::ipc::read_frame(&mut io::stdin(), 1024).unwrap();
            let message = recalldesk_extractor::ipc::decode_message(&frame, 1024).unwrap();
            let recalldesk_extractor::IpcMessage::Request(_) = message else {
                std::process::exit(29);
            };
            recalldesk_extractor::ipc::write_frame(&mut io::stdout(), &frame, 1024).unwrap();
        }
        _ => std::process::exit(30),
    }
    report("done", 0);
}
