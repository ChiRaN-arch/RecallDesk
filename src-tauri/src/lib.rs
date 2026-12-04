mod commands;
use commands::*;
use std::sync::{Arc, atomic::AtomicBool};
use tauri::Manager;
pub fn run() -> tauri::Result<()> {
    let app = tauri::Builder::default()
        .setup(|app| {
            app.manage(DesktopState {
                service: recalldesk_app::Service::new()?,
                picker: Arc::new(AtomicBool::new(false)),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_status,
            initialize_prototype,
            select_folder,
            list_roots,
            set_root_enabled,
            remove_root,
            start_scan,
            cancel_scan,
            scan_status,
            execute_search,
            cancel_search,
            get_file_metadata,
            reset_index,
            load_demo,
            unload_demo
        ])
        .build(tauri::generate_context!())?;
    app.run(|app, event| {
        if let tauri::RunEvent::Exit = event
            && let Err(error) = app.state::<DesktopState>().service.shutdown()
        {
            eprintln!("RecallDesk shutdown status: {}", error.code);
        }
    });
    Ok(())
}
