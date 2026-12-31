use std::thread;

use aiquad_core::AppConfig;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::AppHandle;

use crate::{open_settings_window, toggle_panel_window};

const TRAY_ID: &str = "aiQuadTray";

fn spawn_toggle(app: &AppHandle) {
    let app = app.clone();
    thread::spawn(move || {
        let _ = toggle_panel_window(&app);
    });
}

fn spawn_settings(app: &AppHandle) {
    let app = app.clone();
    thread::spawn(move || {
        let _ = tauri::async_runtime::block_on(open_settings_window(app));
    });
}

pub fn build_tray(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let toggle = MenuItem::with_id(app, "tray-toggle", "显示 / 隐藏面板", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let settings = MenuItem::with_id(app, "tray-settings", "设置…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let quit = MenuItem::with_id(app, "tray-quit", "退出 AIQuad", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let menu =
        Menu::with_items(app, &[&toggle, &settings, &sep, &quit]).map_err(|e| e.to_string())?;

    let icon = tauri::image::Image::from_bytes(include_bytes!("../../src/renderer/tray.png"))
        .map_err(|e| e.to_string())?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("AIQuad")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let id: &str = event.id().as_ref();
            match id {
                "tray-toggle" => spawn_toggle(app),
                "tray-settings" => spawn_settings(app),
                "tray-quit" => app.exit(0),
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                spawn_toggle(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;

    set_visible(app, !cfg.hide_tray);
    Ok(())
}

pub fn set_visible(app: &AppHandle, visible: bool) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_visible(visible);
    }
}
