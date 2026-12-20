use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    App,
};

#[cfg(target_os = "windows")]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};

use crate::desktop::{open_main_window, recreate_main_window};

const OPEN_MENU_ID: &str = "tray-open";
const RELOAD_MENU_ID: &str = "tray-reload";
const QUIT_MENU_ID: &str = "tray-quit";

pub fn create(app: &mut App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, OPEN_MENU_ID, "打开 QueryOne-Byok", true, None::<&str>)?;
    let reload = MenuItem::with_id(app, RELOAD_MENU_ID, "重建窗口", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, QUIT_MENU_ID, "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &reload, &separator, &quit])?;

    // macOS draws template images in the menu bar's own ink (white on a dark
    // bar, black on a light one); Windows and Linux trays have no such mode and
    // keep the colored app icon.
    #[cfg(target_os = "macos")]
    let builder = TrayIconBuilder::with_id("main")
        .icon(tauri::include_image!("./icons/tray-template.png"))
        .icon_as_template(true);
    #[cfg(not(target_os = "macos"))]
    let builder = TrayIconBuilder::with_id("main").icon(tauri::include_image!("./icons/32x32.png"));

    builder
        .tooltip("QueryOne-Byok")
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN_MENU_ID => {
                if let Err(error) = open_main_window(app) {
                    tracing::error!(%error, "failed to open main window from tray menu");
                }
            }
            RELOAD_MENU_ID => {
                if let Err(error) = recreate_main_window(app) {
                    tracing::error!(%error, "failed to recreate main window from tray menu");
                }
            }
            QUIT_MENU_ID => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            #[cfg(target_os = "windows")]
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if let Err(error) = open_main_window(tray.app_handle()) {
                    tracing::error!(%error, "failed to open main window from tray click");
                }
            }

            #[cfg(not(target_os = "windows"))]
            let _ = (tray, event);
        })
        .build(app)?;
    Ok(())
}
