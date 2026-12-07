//! Isolated developer reference entry point; unsupported targets fail closed.
#[cfg(all(windows, feature = "onnx-runtime"))]
include!("runner.rs");

#[cfg(not(all(windows, feature = "onnx-runtime")))]
fn main() {
    eprintln!("reference requires Windows x64 debug with onnx-runtime");
    std::process::exit(2);
}
