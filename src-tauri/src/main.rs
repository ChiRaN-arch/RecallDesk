#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(error) = recalldesk_lib::run() {
        eprintln!("RecallDesk failed to start: {error}");
        std::process::exit(1);
    }
}
