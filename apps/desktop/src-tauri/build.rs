//! Generates per-command permissions for the QueryOne desktop window.
fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&[
        "open_terminal_with_command",
        "choose_agent_folder",
        "workspace_terminal",
        "workspace_browser",
        "check_portable_update",
        "install_portable_update",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to build Tauri application")
}
