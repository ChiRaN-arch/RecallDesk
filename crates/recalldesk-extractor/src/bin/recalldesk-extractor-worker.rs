use recalldesk_extractor::{
    Cancellation, ExtractionState, IpcMessage, Parser, ResourceBudget, SyntheticEchoParser, ipc,
    worker::run_synthetic_worker,
};
use std::{
    io::{self, Write},
    time::Duration,
};
#[cfg(all(windows, debug_assertions))]
mod isolation_probe;
fn main() {
    #[cfg(windows)]
    if unsafe {
        windows_sys::Win32::System::LibraryLoader::SetDefaultDllDirectories(
            windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_APPLICATION_DIR
                | windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    } == 0
    {
        std::process::exit(2);
    }
    #[cfg(all(windows, debug_assertions))]
    if std::env::args().nth(1).as_deref() == Some("--appcontainer-denial-probe") {
        isolation_probe::run();
        return;
    }
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("--recalldesk-extractor-worker") {
        std::process::exit(2);
    }
    let mut budget = ResourceBudget::default();
    for pair in args.windows(2) {
        match pair[0].as_str() {
            "--request-limit" => budget.limits.max_ipc_request_bytes = pair[1].parse().unwrap_or(0),
            "--response-limit" => {
                budget.limits.max_ipc_response_bytes = pair[1].parse().unwrap_or(0)
            }
            "--input-limit" => budget.limits.max_input_bytes = pair[1].parse().unwrap_or(0),
            "--output-limit" => budget.limits.max_output_text_bytes = pair[1].parse().unwrap_or(0),
            "--decoded-text-limit" => {
                budget.limits.max_decoded_text_bytes = pair[1].parse().unwrap_or(0)
            }
            "--segment-limit" => budget.limits.max_segments = pair[1].parse().unwrap_or(0),
            "--archive-entry-limit" => {
                budget.limits.max_archive_entry_bytes = pair[1].parse().unwrap_or(0)
            }
            "--archive-entry-count-limit" => {
                budget.limits.max_archive_entries = pair[1].parse().unwrap_or(0)
            }
            "--xml-depth-limit" => budget.limits.max_xml_depth = pair[1].parse().unwrap_or(0),
            "--xml-event-limit" => budget.limits.max_xml_events = pair[1].parse().unwrap_or(0),
            "--xml-token-limit" => budget.limits.max_xml_token_bytes = pair[1].parse().unwrap_or(0),
            "--xml-attribute-limit" => {
                budget.limits.max_xml_attributes = pair[1].parse().unwrap_or(0)
            }
            "--relationship-limit" => {
                budget.limits.max_relationships = pair[1].parse().unwrap_or(0)
            }
            "--relationship-depth-limit" => {
                budget.limits.max_relationship_depth = pair[1].parse().unwrap_or(0)
            }
            "--parsing-duration-ns" => {
                budget.limits.parsing_duration = Duration::from_nanos(pair[1].parse().unwrap_or(0))
            }
            "--pdf-object-limit" => budget.limits.max_pdf_objects = pair[1].parse().unwrap_or(0),
            "--pdf-stream-limit" => {
                budget.limits.max_pdf_stream_bytes = pair[1].parse().unwrap_or(0)
            }
            "--pdf-decompressed-stream-limit" => {
                budget.limits.max_pdf_decompressed_stream_bytes = pair[1].parse().unwrap_or(0)
            }
            "--pdf-page-limit" => budget.limits.max_document_pages = pair[1].parse().unwrap_or(0),
            "--pdf-aggregate-limit" => {
                budget.limits.max_decompressed_bytes = pair[1].parse().unwrap_or(0)
            }
            "--pdf-compression-ratio-limit" => {
                budget.limits.max_compression_ratio = pair[1].parse().unwrap_or(0)
            }
            _ => {}
        }
    }
    if budget.validate().is_err() {
        std::process::exit(2);
    }
    if args.get(2).map(String::as_str) == Some("--synthetic-fixture") {
        if fixture(args.get(3).map(String::as_str).unwrap_or(""), &budget).is_err() {
            std::process::exit(3);
        }
        return;
    }
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    if run_synthetic_worker(stdin, stdout, &budget).is_err() {
        std::process::exit(3);
    }
}
// Explicit fault injection for native synthetic subprocess regressions only.
fn fixture(mode: &str, budget: &ResourceBudget) -> Result<(), ()> {
    if mode == "never-read" {
        std::thread::sleep(Duration::from_secs(60));
        return Ok(());
    }
    let frame = ipc::read_frame(&mut io::stdin().lock(), budget.limits.max_ipc_request_bytes)
        .map_err(|_| ())?;
    let IpcMessage::Request(request) =
        ipc::decode_message(&frame, budget.limits.max_ipc_request_bytes).map_err(|_| ())?
    else {
        return Err(());
    };
    let mut result = if mode == "office-package" {
        recalldesk_extractor::worker::probe_synthetic_office_package(&request, budget)
    } else {
        SyntheticEchoParser.extract(&request, budget, &Cancellation::default())
    };
    let mut stdout = io::stdout().lock();
    match mode {
        "incomplete" | "truncated" => {
            stdout.write_all(&100u32.to_le_bytes()).map_err(|_| ())?;
            stdout
                .write_all(&ipc::PROTOCOL_VERSION.to_le_bytes())
                .map_err(|_| ())?;
            stdout.write_all(b"{").map_err(|_| ())?;
            stdout.flush().map_err(|_| ())?;
            if mode == "incomplete" {
                std::thread::sleep(Duration::from_secs(60));
            }
            return Ok(());
        }
        "oversized" | "invalid-version" => {
            let length = if mode == "oversized" { u32::MAX } else { 1 };
            let version = if mode == "invalid-version" {
                99u32
            } else {
                ipc::PROTOCOL_VERSION
            };
            stdout.write_all(&length.to_le_bytes()).map_err(|_| ())?;
            stdout.write_all(&version.to_le_bytes()).map_err(|_| ())?;
            stdout.flush().map_err(|_| ())?;
            std::thread::sleep(Duration::from_secs(60));
            return Ok(());
        }
        "wrong-id" => result.job_id.0 += 1,
        "bad-stats" => result.statistics.output_text_bytes += 1,
        "bad-state" => result.state = ExtractionState::Running,
        "large-text" => {
            result.segments[0].text = "x".repeat(2048);
            result.statistics.output_text_bytes = 2048;
        }
        "stderr" => {
            io::stderr()
                .write_all(&vec![b'x'; 128 * 1024])
                .map_err(|_| ())?;
        }
        "child-attempt" => {
            // Job active-process limit must reject this second synthetic process.
            let child = std::process::Command::new(std::env::current_exe().map_err(|_| ())?)
                .arg("--recalldesk-extractor-worker")
                .arg("--synthetic-fixture")
                .arg("never-read")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            match child {
                Err(_) => {}
                Ok(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(());
                }
            }
        }
        "hold-open" => {}
        "office-package" => {}
        "trust-probe" => {
            if std::env::var_os("PATH").is_some() {
                std::process::exit(31);
            }
            if std::env::current_dir().map_err(|_| ())?
                != std::env::current_exe()
                    .map_err(|_| ())?
                    .parent()
                    .ok_or(())?
            {
                std::process::exit(32);
            }
        }
        _ => return Err(()),
    }
    let frame = ipc::encode_message(
        &IpcMessage::Result(result),
        budget.limits.max_ipc_response_bytes,
    )
    .map_err(|_| ())?;
    stdout.write_all(&frame).map_err(|_| ())?;
    stdout.flush().map_err(|_| ())?;
    if mode == "hold-open" {
        std::thread::sleep(Duration::from_secs(60));
    }
    Ok(())
}
