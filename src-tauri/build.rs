fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "app_status",
            "initialize_prototype",
            "select_folder",
            "list_roots",
            "set_root_enabled",
            "remove_root",
            "start_scan",
            "cancel_scan",
            "scan_status",
            "execute_search",
            "cancel_search",
            "get_file_metadata",
            "reset_index",
            "load_demo",
            "unload_demo",
        ]),
    ))
    .expect("could not build RecallDesk application permissions");
}
