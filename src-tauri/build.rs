fn main() {
    // Register the app's own commands in the ACL manifest so capabilities
    // can allow them (required for the remote us.i.mi.com webview to invoke
    // `overlay_action`; local windows are checked too once a manifest exists).
    let manifest = tauri_build::AppManifest::new().commands(&[
        "get_settings",
        "save_settings",
        "overlay_action",
        "window_action",
        "clear_browsing_data",
        "clear_app_data",
        "get_update_status",
        "check_updates_now",
        "install_update",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to run tauri-build");
}
