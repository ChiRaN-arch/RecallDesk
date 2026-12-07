fn main() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
        };
        if SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) == 0 {
            std::process::exit(2);
        }
    }
    #[cfg(all(
        windows,
        feature = "onnx-runtime",
        feature = "test-hooks",
        debug_assertions
    ))]
    if std::env::args().nth(2).as_deref() == Some("--minilm-read-probe") {
        if recalldesk_inference::worker::minilm_read_probe::run_worker().is_err() {
            std::process::exit(2);
        }
        return;
    }
    #[cfg(all(
        windows,
        feature = "onnx-runtime",
        feature = "test-hooks",
        debug_assertions
    ))]
    if std::env::args().nth(2).as_deref() == Some("--minilm-reuse") {
        if recalldesk_inference::reusable_worker::run_worker().is_err() {
            std::process::exit(2);
        }
        return;
    }
    #[cfg(all(
        windows,
        feature = "onnx-runtime",
        feature = "test-hooks",
        debug_assertions
    ))]
    if std::env::args().nth(2).as_deref() == Some("--synthetic-reuse") {
        if recalldesk_inference::reusable_worker::run_synthetic_fixture_worker().is_err() {
            std::process::exit(2);
        }
        return;
    }
    #[cfg(all(windows, feature = "onnx-runtime"))]
    if matches!(
        std::env::args().nth(2).as_deref(),
        Some("--native-init" | "--model-validate" | "--model-run" | "--minilm-run")
    ) {
        if recalldesk_inference::worker::run_native_worker().is_err() {
            std::process::exit(2);
        }
        return;
    }
    if recalldesk_inference::worker::run_synthetic_worker().is_err() {
        std::process::exit(2);
    }
}
