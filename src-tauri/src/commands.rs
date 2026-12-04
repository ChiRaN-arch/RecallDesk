use recalldesk_app::{AppError, Reply, Request, Result, SearchInput, Service, Snapshot};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tauri::State;

pub struct DesktopState {
    pub service: Service,
    pub picker: Arc<AtomicBool>,
}
async fn execute(state: State<'_, DesktopState>, request: Request) -> Result<Reply> {
    state
        .service
        .submit(request)?
        .await
        .map_err(|_| AppError::worker())?
}
#[tauri::command]
pub fn app_status(state: State<'_, DesktopState>) -> Result<Snapshot> {
    state.service.status()
}
#[tauri::command]
pub async fn initialize_prototype(state: State<'_, DesktopState>) -> Result<Reply> {
    execute(state, Request::Initialize).await
}
#[tauri::command]
pub fn list_roots(state: State<'_, DesktopState>) -> Result<Snapshot> {
    state.service.status()
}
#[tauri::command]
pub fn scan_status(state: State<'_, DesktopState>) -> Result<Snapshot> {
    state.service.status()
}
#[tauri::command]
pub async fn select_folder(
    window: tauri::WebviewWindow,
    state: State<'_, DesktopState>,
) -> Result<Reply> {
    if !state.service.status()?.ready {
        return Err(AppError::new(
            "database_unavailable",
            "Initialize the prototype first.",
        ));
    }
    if state.service.status()?.demo_loaded {
        return Err(AppError::new(
            "demo_active",
            "Unload the synthetic demo before selecting personal folders.",
        ));
    }
    if state
        .picker
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(AppError::busy());
    }
    struct PickerGuard(Arc<AtomicBool>);
    impl Drop for PickerGuard {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _guard = PickerGuard(state.picker.clone());
    #[cfg(windows)]
    let selection = tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_directory(std::env::current_dir().unwrap_or_default())
            .set_parent(&window)
            .set_title("Select a RecallDesk folder — scanning is a separate action")
            .set_can_create_directories(false)
            .pick_folder()
    })
    .await
    .map_err(|_| AppError::worker())?;
    #[cfg(not(windows))]
    let selection: Option<std::path::PathBuf> = {
        let _ = window;
        return Err(AppError::new(
            "unsupported",
            "Native folder selection is supported on Windows in this prototype.",
        ));
    };
    match selection {
        Some(path) => execute(state, Request::RegisterSelected(path)).await,
        None => Ok(Reply::Status(state.service.status()?)),
    }
}
#[tauri::command]
pub async fn set_root_enabled(
    state: State<'_, DesktopState>,
    id: i64,
    enabled: bool,
) -> Result<Reply> {
    execute(state, Request::SetEnabled { id, enabled }).await
}
#[tauri::command]
pub async fn remove_root(
    state: State<'_, DesktopState>,
    id: i64,
    confirmed: bool,
) -> Result<Reply> {
    if !confirmed {
        return Err(AppError::new(
            "confirmation_required",
            "Confirm removal of indexed metadata first.",
        ));
    }
    execute(state, Request::Remove { id }).await
}
#[tauri::command]
pub async fn start_scan(state: State<'_, DesktopState>, id: i64) -> Result<Reply> {
    execute(state, Request::Scan { id }).await
}
#[tauri::command]
pub fn cancel_scan(state: State<'_, DesktopState>) -> Result<()> {
    state.service.cancel_scan()
}
#[tauri::command]
pub async fn execute_search(state: State<'_, DesktopState>, input: SearchInput) -> Result<Reply> {
    execute(state, Request::Search(input)).await
}
#[tauri::command]
pub fn cancel_search(state: State<'_, DesktopState>, request_id: u64) -> Result<()> {
    state.service.cancel_search(request_id)
}
#[tauri::command]
pub async fn get_file_metadata(
    state: State<'_, DesktopState>,
    id: String,
    generation: u64,
) -> Result<Reply> {
    execute(state, Request::Metadata { id, generation }).await
}
#[tauri::command]
pub async fn reset_index(state: State<'_, DesktopState>, confirmed: bool) -> Result<Reply> {
    if !confirmed {
        return Err(AppError::new(
            "confirmation_required",
            "Confirm resetting the prototype index first.",
        ));
    }
    execute(state, Request::Reset).await
}
#[tauri::command]
pub async fn load_demo(state: State<'_, DesktopState>) -> Result<Reply> {
    execute(state, Request::LoadDemo).await
}
#[tauri::command]
pub async fn unload_demo(state: State<'_, DesktopState>) -> Result<Reply> {
    execute(state, Request::UnloadDemo).await
}
