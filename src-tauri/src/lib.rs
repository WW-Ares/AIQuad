mod monitor;
mod shortcuts;
mod startup;
mod tray;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiquad_browser::profile::command_line_user_data_dir;
use aiquad_browser::{detect_browsers, pick_browser, BrowserInfo, BrowserManager, PanelGeometry};
use aiquad_core::{default_user_data_dir, profiles_root, AppConfig, ConfigStore, PaneRect, Rect};
use aiquad_diagnostics::{
    build_diagnostics_value, clear_profile_cache, collect_profile_health, install_file_log,
    log_error, log_info, log_path, log_warn, read_tail, scan_profile_cache, startup_state_summary,
    DiagnosticsExtras,
};
use aiquad_win32 as w32;
use serde_json::{json, Value};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindowBuilder,
};
use tauri_plugin_updater::UpdaterExt;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct AppState {
    pub(crate) config: Mutex<ConfigStore>,
    pub(crate) manager: Mutex<BrowserManager>,
    browsers: Mutex<Vec<BrowserInfo>>,
    pub(crate) browser: Mutex<Option<BrowserInfo>>,
    pub(crate) shortcut_issues: Mutex<Vec<Value>>,
    pub(crate) registered_shortcuts: Mutex<HashMap<u32, String>>,
    pub(crate) shutdown_once: AtomicBool,
    _instance_guard: Option<Arc<w32::SingleInstanceGuard>>,
    drag_base: Mutex<Option<(i32, i32, f64)>>,
    warnings: Mutex<Vec<String>>,
    auto_sync_started: AtomicBool,
    sync_running: AtomicBool,
    sync_pending: AtomicBool,
    update_status: Mutex<Value>,
    user_data_dir: PathBuf,
    pub(crate) profiles_root: PathBuf,
}

pub(crate) fn lock_err() -> String {
    "内部状态锁已损坏".into()
}

pub(crate) fn window_hwnd(window: &tauri::WebviewWindow) -> isize {
    #[cfg(windows)]
    {
        window.hwnd().map(|h| h.0 as isize).unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

fn select_monitor(app: &AppHandle) -> Result<tauri::Monitor, String> {
    let primary = app.primary_monitor().map_err(|e| e.to_string())?;
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    let want_secondary = std::env::var("AIQUAD_POC_MONITOR")
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "secondary" | "2"))
        .unwrap_or(false);
    if want_secondary {
        if let Some(p) = primary.as_ref() {
            if let Some(sec) = monitors
                .iter()
                .find(|m| m.position() != p.position() || m.size() != p.size())
            {
                return Ok(sec.clone());
            }
        }
    }
    primary
        .or_else(|| monitors.into_iter().next())
        .ok_or_else(|| "没有可用显示器".to_string())
}

fn apply_panel_bounds(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    let monitor = select_monitor(app)?;
    let area = monitor.work_area();
    let ratio = cfg.window_width_ratio.clamp(0.15, 0.9);
    let min_width = (320.0 * monitor.scale_factor()).round() as u32;
    let width = ((area.size.width as f64 * ratio).round() as u32)
        .max(min_width)
        .min(area.size.width);
    let height = area.size.height;
    let x = if cfg.position == "left" {
        area.position.x
    } else {
        area.position.x + area.size.width.saturating_sub(width) as i32
    };
    win.set_size(PhysicalSize::new(width, height))
        .map_err(|e| e.to_string())?;
    win.set_position(PhysicalPosition::new(x, area.position.y))
        .map_err(|e| e.to_string())?;
    win.set_always_on_top(cfg.always_on_top)
        .map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let hwnd = window_hwnd(&win);
        if hwnd != 0 {
            w32::make_tool_window(hwnd, false);
        }
    }
    Ok(())
}

fn sync_panel_geometry(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    let pos = win.inner_position().map_err(|e| e.to_string())?;
    let size = win.inner_size().map_err(|e| e.to_string())?;
    let scale = win.scale_factor().map_err(|e| e.to_string())?;
    let topmost = state
        .config
        .lock()
        .map_err(|_| lock_err())?
        .typed()
        .always_on_top;
    let mut manager = state.manager.lock().map_err(|_| lock_err())?;
    manager.set_panel(PanelGeometry {
        x: pos.x,
        y: pos.y,
        width: size.width as i32,
        height: size.height as i32,
        scale,
        hwnd: window_hwnd(&win),
        topmost,
    });
    Ok(())
}

fn refresh_browser_selection(state: &AppState) -> Result<(), String> {
    let cfg = state.config.lock().map_err(|_| lock_err())?.typed();
    let detected = detect_browsers();
    let picked = pick_browser(&cfg.browser_preference, &cfg.custom_browser_path);
    *state.browsers.lock().map_err(|_| lock_err())? = detected;
    *state.browser.lock().map_err(|_| lock_err())? = picked;
    Ok(())
}

pub(crate) fn spawn_sync_instances(app: AppHandle) {
    let state = app.state::<AppState>();
    state.sync_pending.store(true, Ordering::SeqCst);
    if state.sync_running.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        loop {
            state.sync_pending.store(false, Ordering::SeqCst);
            let cfg = match state.config.lock() {
                Ok(c) => Some(c.typed()),
                Err(_) => None,
            };
            let browser = match state.browser.lock() {
                Ok(b) => Some(b.clone()),
                Err(_) => None,
            };
            if let (Some(cfg), Some(browser)) = (cfg, browser) {
                let list = match state.manager.lock() {
                    Ok(mut mgr) => match mgr.sync_instances(browser.as_ref(), &cfg) {
                        Ok(list) => Some(list),
                        Err(_) => Some(mgr.list()),
                    },
                    Err(_) => None,
                };
                if let Some(list) = list {
                    let _ = app.emit("instances-updated", list);
                }
            }
            if state.sync_pending.swap(false, Ordering::SeqCst) {
                continue;
            }
            state.sync_running.store(false, Ordering::SeqCst);
            if state.sync_pending.load(Ordering::SeqCst)
                && !state.sync_running.swap(true, Ordering::SeqCst)
            {
                continue;
            }
            break;
        }
    });
}

pub(crate) fn show_panel(app: &AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    let state = app.state::<AppState>();
    win.show().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let hwnd = window_hwnd(&win);
        if hwnd != 0 {
            w32::make_tool_window(hwnd, false);
        }
    }
    sync_panel_geometry(app, &state)?;
    state
        .manager
        .lock()
        .map_err(|_| lock_err())?
        .set_suppressed(false);
    let _ = app.emit("panel-shown", ());
    spawn_sync_instances(app.clone());
    let app_for_focus = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        let state = app_for_focus.state::<AppState>();
        if state.shutdown_once.load(Ordering::SeqCst) {
            return;
        }
        let allow = state
            .manager
            .lock()
            .map(|manager| {
                manager.fullscreen_mode() == aiquad_browser::launch::FullscreenMode::None
            })
            .unwrap_or(false);
        if allow {
            if let Ok(manager) = state.manager.lock() {
                let _ = manager.focus_first_input();
            }
        }
    });
    Ok(())
}

fn hide_panel(app: &AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    let state = app.state::<AppState>();
    win.hide().map_err(|e| e.to_string())?;
    state
        .manager
        .lock()
        .map_err(|_| lock_err())?
        .set_suppressed(true);
    Ok(())
}

#[tauri::command]
fn get_config(state: State<AppState>) -> Result<Value, String> {
    Ok(state.config.lock().map_err(|_| lock_err())?.data().clone())
}

#[tauri::command]
fn get_app_info(app: AppHandle, state: State<AppState>) -> Result<Value, String> {
    let browser = state.browser.lock().map_err(|_| lock_err())?.clone();
    let browsers = state.browsers.lock().map_err(|_| lock_err())?.clone();
    let screen_width = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| (m.work_area().size.width as f64 / m.scale_factor()).round() as u32)
        .unwrap_or(0);
    Ok(json!({
        "version": APP_VERSION,
        "shell": "tauri-2",
        "userData": state.user_data_dir.to_string_lossy(),
        "profiles": state.profiles_root.to_string_lossy(),
        "browser": browser,
        "browsers": browsers,
        "screenWidth": screen_width,
        "electron": "-",
        "node": "-",
        "chrome": "WebView2",
        "rust": "1.98+"
    }))
}

#[tauri::command]
async fn save_config(
    patch: Value,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let shortcuts_changed = patch.get("shortcuts").is_some();
    let auto_start_changed = patch.get("autoStart").is_some();
    let (before, next_value, after) = {
        let mut store = state.config.lock().map_err(|_| lock_err())?;
        let before = store.typed();
        let next_value = store.update(patch).map_err(|e| e.to_string())?;
        let after = store.typed();
        (before, next_value, after)
    };

    let browser_changed = before.browser_preference != after.browser_preference
        || before.custom_browser_path != after.custom_browser_path;
    if browser_changed {
        refresh_browser_selection(&state)?;
    }

    if before.always_on_top != after.always_on_top {
        if let Some(win) = app.get_webview_window("panel") {
            let _ = win.set_always_on_top(after.always_on_top);
        }
        if let Some(win) = app.get_webview_window("settings") {
            let _ = win.set_always_on_top(after.always_on_top);
        }
        sync_panel_geometry(&app, &state)?;
    }

    if before.position != after.position
        || (before.window_width_ratio - after.window_width_ratio).abs() > f64::EPSILON
    {
        apply_panel_bounds(&app, &after)?;
        sync_panel_geometry(&app, &state)?;
    }

    let needs_restart = before.proxy.mode != after.proxy.mode
        || before.proxy.host != after.proxy.host
        || before.proxy.port != after.proxy.port
        || before.window_mode != after.window_mode
        || before.shared_session != after.shared_session
        || before.keep_background_active != after.keep_background_active
        || browser_changed;
    let hibernate_changed = before.hibernate_background != after.hibernate_background;
    if needs_restart {
        if let Ok(mut manager) = state.manager.lock() {
            manager.shutdown_all_blocking(4000);
        }
    }

    if before.hide_tray != after.hide_tray {
        tray::set_visible(&app, !after.hide_tray);
    }
    if auto_start_changed || before.auto_start != after.auto_start {
        startup::apply_autostart(after.auto_start);
    }

    let issues = if shortcuts_changed {
        shortcuts::register_shortcuts(&app, &state)
    } else {
        state
            .shortcut_issues
            .lock()
            .map_err(|_| lock_err())?
            .clone()
    };

    let _ = app.emit("config-updated", next_value.clone());
    if needs_restart || hibernate_changed {
        spawn_sync_instances(app.clone());
    }
    Ok(json!({ "config": next_value, "shortcutIssues": issues }))
}

#[tauri::command]
fn probe_shortcut(acc: String, app: AppHandle, state: State<AppState>) -> Value {
    shortcuts::probe_shortcut(&acc, &app, &state)
}

#[tauri::command]
fn shortcut_issues(state: State<AppState>) -> Result<Vec<Value>, String> {
    Ok(state
        .shortcut_issues
        .lock()
        .map_err(|_| lock_err())?
        .clone())
}

#[tauri::command]
async fn set_pane_ai(
    pane_id: String,
    ai_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let value = {
        let mut store = state.config.lock().map_err(|_| lock_err())?;
        let mut panes = store
            .data()
            .get("panes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for pane in &mut panes {
            if pane.get("id").and_then(Value::as_str) == Some(pane_id.as_str()) {
                if let Some(obj) = pane.as_object_mut() {
                    obj.insert("aiId".into(), Value::String(ai_id.clone()));
                }
            }
        }
        store
            .update(json!({ "panes": panes }))
            .map_err(|e| e.to_string())?
    };
    let _ = app.emit("config-updated", value.clone());
    spawn_sync_instances(app);
    Ok(value)
}

pub(crate) fn apply_layout(layout: String, app: &AppHandle) -> Result<Value, String> {
    if !matches!(layout.as_str(), "1" | "2" | "4") {
        return Err(format!("非法布局：{layout}"));
    }
    let state = app.state::<AppState>();
    let value = {
        let mut store = state.config.lock().map_err(|_| lock_err())?;
        store
            .update(json!({ "layout": layout }))
            .map_err(|e| e.to_string())?
    };
    let _ = app.emit("config-updated", value.clone());
    let _ = app.emit("layout-changed", ());
    spawn_sync_instances(app.clone());
    Ok(value)
}

#[tauri::command]
async fn set_layout(layout: String, app: AppHandle) -> Result<Value, String> {
    apply_layout(layout, &app)
}

#[tauri::command]
async fn pane_rects(
    rects: Vec<PaneRect>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    sync_panel_geometry(&app, &state)?;
    state
        .manager
        .lock()
        .map_err(|_| lock_err())?
        .set_rects(rects);
    if !state.auto_sync_started.swap(true, Ordering::SeqCst) {
        spawn_sync_instances(app);
    }
    Ok(())
}

#[tauri::command]
async fn pane_occlude(
    pane_id: String,
    on: bool,
    hole: Option<Rect>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .manager
        .lock()
        .map_err(|_| lock_err())?
        .set_occluded(&pane_id, on, hole);
    Ok(())
}

#[tauri::command]
async fn instance_action(
    pane_id: String,
    action: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    match action.as_str() {
        "focus" => {
            state
                .manager
                .lock()
                .map_err(|_| lock_err())?
                .focus(&pane_id);
        }
        "open-profile" => {
            let dir = state
                .manager
                .lock()
                .map_err(|_| lock_err())?
                .get(&pane_id)
                .map(|i| i.profile_dir.clone());
            if let Some(dir) = dir {
                w32::shell_open(&dir.to_string_lossy())?;
            }
        }
        "open-external" => {
            let cfg = state.config.lock().map_err(|_| lock_err())?.typed();
            let url = cfg
                .panes
                .iter()
                .find(|p| p.id == pane_id)
                .and_then(|p| cfg.ai_list.iter().find(|a| a.id == p.ai_id))
                .map(|a| a.url.clone());
            if let Some(url) = url {
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("只允许打开 http/https 链接".into());
                }
                w32::shell_open(&url)?;
            }
        }
        "reload" => {
            let app_for = app.clone();
            std::thread::spawn(move || {
                let state = app_for.state::<AppState>();
                let ok = state
                    .manager
                    .lock()
                    .ok()
                    .and_then(|manager| manager.reload(&pane_id).ok())
                    .is_some();
                if !ok {
                    if let Ok(mut manager) = state.manager.lock() {
                        manager.close_pane(&pane_id);
                    }
                    spawn_sync_instances(app_for);
                }
            });
        }
        "restart" => {
            let app_for = app.clone();
            std::thread::spawn(move || {
                {
                    let state = app_for.state::<AppState>();
                    if let Ok(mut manager) = state.manager.lock() {
                        manager.close_pane(&pane_id);
                    };
                }
                spawn_sync_instances(app_for);
            });
        }
        _ => return Err(format!("未知实例操作：{action}")),
    }
    Ok(())
}

pub(crate) async fn open_settings_window(app: AppHandle) -> Result<(), String> {
    let topmost = {
        let state = app.state::<AppState>();
        state
            .config
            .lock()
            .map(|store| store.typed().always_on_top)
            .unwrap_or(true)
    };
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.set_always_on_top(topmost);
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }

    // 必须走 async 命令：同步命令在 Tauri 主线程执行，Windows 上再创建 WebView2
    // 窗口会和事件循环互相等待，表现为设置窗口停在 about:blank、主线程卡住。
    let monitor = app
        .get_webview_window("panel")
        .and_then(|p| p.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());

    let win = WebviewWindowBuilder::new(&app, "settings", WebviewUrl::App("settings.html".into()))
        .title("AIQuad 设置")
        .inner_size(800.0, 720.0)
        .min_inner_size(660.0, 520.0)
        .resizable(true)
        .decorations(false)
        .shadow(false)
        .background_color(tauri::utils::config::Color(0x15, 0x18, 0x1f, 0xff))
        .always_on_top(topmost)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;

    if let Some(m) = monitor {
        let scale = m.scale_factor().max(0.1);
        let area = m.work_area();
        let w = ((800.0 * scale).round() as u32)
            .max(((660.0 * scale).round() as u32).min(area.size.width))
            .min(area.size.width);
        let h = ((720.0 * scale).round() as u32)
            .max(((520.0 * scale).round() as u32).min(area.size.height))
            .min(area.size.height);
        let x = area.position.x + area.size.width.saturating_sub(w) as i32 / 2;
        let y = area.position.y + area.size.height.saturating_sub(h) as i32 / 2;
        let _ = win.set_size(PhysicalSize::new(w, h));
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }

    win.show().map_err(|e| e.to_string())?;
    let _ = win.set_focus();
    Ok(())
}

#[tauri::command]
fn settings_window_action(action: String, app: AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("settings")
        .ok_or_else(|| "找不到设置窗口".to_string())?;
    match action.as_str() {
        "drag" => win.start_dragging().map_err(|e| e.to_string()),
        "minimize" => win.minimize().map_err(|e| e.to_string()),
        "toggle-maximize" => {
            if win.is_maximized().unwrap_or(false) {
                win.unmaximize().map_err(|e| e.to_string())
            } else {
                win.maximize().map_err(|e| e.to_string())
            }
        }
        "close" => win.close().map_err(|e| e.to_string()),
        _ => Err(format!("未知窗口操作：{action}")),
    }
}

#[tauri::command]
async fn open_settings(app: AppHandle) -> Result<(), String> {
    open_settings_window(app).await
}

fn set_update_status(app: &AppHandle, state: &AppState, value: Value) -> Value {
    if let Ok(mut slot) = state.update_status.lock() {
        *slot = value.clone();
    }
    let _ = app.emit("update-status", value.clone());
    value
}

#[tauri::command]
async fn check_update(app: AppHandle, state: State<'_, AppState>) -> Result<Value, String> {
    set_update_status(
        &app,
        &state,
        json!({ "status": "checking", "current": APP_VERSION }),
    );
    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(err) => {
            return Ok(set_update_status(
                &app,
                &state,
                json!({ "status": "error", "current": APP_VERSION, "message": err.to_string() }),
            ));
        }
    };
    let update = match updater.check().await {
        Ok(Some(update)) => update,
        Ok(None) => {
            return Ok(set_update_status(
                &app,
                &state,
                json!({ "status": "not-available", "current": APP_VERSION }),
            ));
        }
        Err(err) => {
            return Ok(set_update_status(
                &app,
                &state,
                json!({ "status": "error", "current": APP_VERSION, "message": err.to_string() }),
            ));
        }
    };

    let version = update.version.clone();
    set_update_status(
        &app,
        &state,
        json!({
            "status": "available",
            "current": APP_VERSION,
            "version": version,
        }),
    );

    let app_chunk = app.clone();
    let app_done = app.clone();
    let version_chunk = version.clone();
    let version_done = version.clone();
    let mut transferred = 0u64;
    let result = update
        .download_and_install(
            move |chunk: usize, total: Option<u64>| {
                transferred = transferred.saturating_add(chunk as u64);
                let percent = total
                    .filter(|total| *total > 0)
                    .map(|total| {
                        ((transferred as f64 / total as f64) * 100.0)
                            .floor()
                            .clamp(0.0, 100.0) as u64
                    })
                    .unwrap_or(0);
                let progress = json!({
                    "status": "downloading",
                    "current": APP_VERSION,
                    "version": version_chunk,
                    "percent": percent,
                    "transferred": transferred,
                    "total": total,
                });
                {
                    let state_ref = app_chunk.state::<AppState>();
                    if let Ok(mut slot) = state_ref.update_status.lock() {
                        *slot = progress.clone();
                    };
                }
                let _ = app_chunk.emit("update-status", progress);
            },
            move || {
                let done = json!({
                    "status": "downloaded",
                    "current": APP_VERSION,
                    "version": version_done,
                });
                {
                    let state_ref = app_done.state::<AppState>();
                    if let Ok(mut slot) = state_ref.update_status.lock() {
                        *slot = done.clone();
                    };
                }
                let _ = app_done.emit("update-status", done);
            },
        )
        .await;

    match result {
        Ok(()) => Ok(set_update_status(
            &app,
            &state,
            json!({
                "status": "downloaded",
                "current": APP_VERSION,
                "version": version,
            }),
        )),
        Err(err) => Ok(set_update_status(
            &app,
            &state,
            json!({
                "status": "error",
                "current": APP_VERSION,
                "version": version,
                "message": err.to_string(),
            }),
        )),
    }
}

#[tauri::command]
fn get_update_state(state: State<AppState>) -> Value {
    state
        .update_status
        .lock()
        .map(|value| value.clone())
        .unwrap_or_else(|_| json!({ "status": "idle", "current": APP_VERSION }))
}

pub(crate) fn toggle_panel_window(app: &AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    if win.is_visible().unwrap_or(false) {
        hide_panel(app)
    } else {
        show_panel(app)
    }
}

#[tauri::command]
async fn panel_toggle(app: AppHandle) -> Result<(), String> {
    toggle_panel_window(&app)
}

#[tauri::command]
async fn panel_hide(app: AppHandle) -> Result<(), String> {
    hide_panel(&app)
}

#[tauri::command]
fn panel_drag_start(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    let pos = win.outer_position().map_err(|e| e.to_string())?;
    let scale = win.scale_factor().map_err(|e| e.to_string())?;
    *state.drag_base.lock().map_err(|_| lock_err())? = Some((pos.x, pos.y, scale));
    Ok(())
}

#[tauri::command]
fn panel_drag_move(dx: f64, dy: f64, app: AppHandle, state: State<AppState>) -> Result<(), String> {
    let Some((bx, by, scale)) = *state.drag_base.lock().map_err(|_| lock_err())? else {
        return Ok(());
    };
    let win = app
        .get_webview_window("panel")
        .ok_or_else(|| "找不到面板窗口".to_string())?;
    let nx = bx + (dx * scale).round() as i32;
    let ny = by + (dy * scale).round() as i32;
    win.set_position(PhysicalPosition::new(nx, ny))
        .map_err(|e| e.to_string())?;
    let pos = win.inner_position().map_err(|e| e.to_string())?;
    if let Ok(mut manager) = state.manager.try_lock() {
        manager.set_panel_position(pos.x, pos.y);
    }
    let _ = &app;
    Ok(())
}

#[tauri::command]
fn panel_drag_end(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    *state.drag_base.lock().map_err(|_| lock_err())? = None;
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let _ = sync_panel_geometry(&app, &state);
    });
    Ok(())
}

#[tauri::command]
async fn mouse_passthrough(through: bool, state: State<'_, AppState>) -> Result<(), String> {
    state
        .manager
        .lock()
        .map_err(|_| lock_err())?
        .set_passthrough(through);
    Ok(())
}

#[tauri::command]
async fn sync_instances(app: AppHandle, state: State<'_, AppState>) -> Result<Value, String> {
    let list = state.manager.lock().map_err(|_| lock_err())?.list();
    spawn_sync_instances(app);
    Ok(json!(list))
}

#[tauri::command]
async fn open_path(path: String) -> Result<(), String> {
    w32::shell_open(&path)
}

#[tauri::command]
async fn open_external(url: String) -> Result<(), String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只允许打开 http/https 链接".into());
    }
    w32::shell_open(&url)
}

#[tauri::command]
async fn get_cache_stats(state: State<'_, AppState>) -> Result<Value, String> {
    let stat = scan_profile_cache(&state.profiles_root);
    Ok(serde_json::to_value(stat).unwrap_or(Value::Null))
}

#[tauri::command]
async fn clear_cache(state: State<'_, AppState>) -> Result<Value, String> {
    let result = clear_profile_cache(&state.profiles_root);
    Ok(serde_json::to_value(result).unwrap_or(Value::Null))
}

#[tauri::command]
async fn set_always_on_top(
    value: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let next = {
        let mut store = state.config.lock().map_err(|_| lock_err())?;
        store
            .update(json!({ "alwaysOnTop": value }))
            .map_err(|e| e.to_string())?
    };
    if let Some(win) = app.get_webview_window("panel") {
        let _ = win.set_always_on_top(value);
    }
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.set_always_on_top(value);
    }
    sync_panel_geometry(&app, &state)?;
    let _ = app.emit("config-updated", next);
    Ok(())
}

#[tauri::command]
async fn get_diagnostics(_app: AppHandle, state: State<'_, AppState>) -> Result<Value, String> {
    let cfg = state.config.lock().map_err(|_| lock_err())?.typed();
    let selected_browser = state.browser.lock().map_err(|_| lock_err())?.clone();
    let browser = serde_json::to_value(selected_browser.clone()).unwrap_or(Value::Null);
    let browsers = serde_json::to_value(state.browsers.lock().map_err(|_| lock_err())?.clone())
        .unwrap_or(Value::Null);
    let (instances, fullscreen_mode) = {
        let manager = state.manager.lock().map_err(|_| lock_err())?;
        (
            serde_json::to_value(manager.list()).unwrap_or(Value::Null),
            manager.fullscreen_mode().as_str().to_string(),
        )
    };
    let warnings = state.warnings.lock().map_err(|_| lock_err())?.clone();

    let selected_exe = selected_browser
        .as_ref()
        .map(|b| normalize_path(&b.exe_path));
    let browser_processes: Vec<(u32, Option<String>)> = w32::list_processes()
        .into_iter()
        .filter(|p| {
            let exe = normalize_path(&p.image_path);
            matches!(
                exe.rsplit('/').next().unwrap_or(""),
                "chrome.exe" | "msedge.exe"
            ) || selected_exe.as_deref() == Some(exe.as_str())
        })
        .map(|p| {
            let dir = w32::process_command_line(p.pid)
                .as_deref()
                .and_then(command_line_user_data_dir);
            (p.pid, dir)
        })
        .collect();
    let (profile_health, profile_notes) = collect_profile_health(&state.profiles_root, |_, dir| {
        let expected = normalize_path(&dir.to_string_lossy());
        browser_processes
            .iter()
            .filter(|(_, cmd_dir)| {
                cmd_dir
                    .as_deref()
                    .map(|raw| normalize_path(raw) == expected)
                    .unwrap_or(false)
            })
            .map(|(pid, _)| *pid)
            .collect()
    });

    let log_file = log_path().unwrap_or_else(|| state.user_data_dir.join("logs").join("main.log"));
    let log_tail = read_tail(&log_file, 64 * 1024, 200);
    let logs = json!({
        "path": log_file.to_string_lossy(),
        "tail": log_tail,
        "maxBytes": 2 * 1024 * 1024,
    });
    let startup_state = startup_state_summary(&state.user_data_dir);
    let config_summary = json!({
        "sharedSession": cfg.shared_session,
        "layout": cfg.layout,
        "hibernateBackground": cfg.hibernate_background,
        "keepBackgroundActive": cfg.keep_background_active,
        "paneCleanup": cfg.pane_cleanup,
        "paneCleanupDelayMin": cfg.pane_cleanup_delay_min,
        "cacheCleanup": cfg.cache_cleanup,
        "windowMode": cfg.window_mode,
        "startupWaitNetwork": cfg.startup_wait_network,
        "startupWaitMaxSec": cfg.startup_wait_max_sec,
        "startupDelaySec": cfg.startup_delay_sec,
    });
    let extras = DiagnosticsExtras {
        generated_at: aiquad_diagnostics::logging::iso_now(),
        profile_health,
        startup_state,
        logs,
        fullscreen_mode,
        notes: profile_notes,
    };
    Ok(build_diagnostics_value(
        APP_VERSION,
        &state.user_data_dir.to_string_lossy(),
        &state.profiles_root.to_string_lossy(),
        browser,
        browsers,
        config_summary,
        instances,
        extras,
        &warnings,
    ))
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let encoded = base64_encode(text.as_bytes());
        let script = format!(
            "[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}')) | Set-Clipboard"
        );
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            return Ok(());
        }
        return Err(format!(
            "Set-Clipboard 退出码 {}",
            status.code().unwrap_or(-1)
        ));
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Err("仅支持 Windows".into())
    }
}

#[tauri::command]
async fn copy_text(text: String) -> Result<(), String> {
    copy_to_clipboard(&text)
}

#[tauri::command]
async fn test_proxy(proxy: Value, url: String) -> Value {
    let parsed = serde_json::from_value::<aiquad_core::ProxyConfig>(proxy).ok();
    let result = aiquad_browser::proxy::test_proxy(parsed.as_ref(), &url);
    serde_json::to_value(result)
        .unwrap_or_else(|_| json!({ "ok": false, "ms": 0, "error": "代理探测结果序列化失败" }))
}
#[tauri::command]
fn get_version() -> &'static str {
    APP_VERSION
}

/// 无窗口自检：给 PoC 一个不占用屏幕、也不读取真实用户档案的验证入口。
pub fn self_test() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("aiquad-tauri-selftest-{}", std::process::id()));
    let store = ConfigStore::open_file(dir.join("config.json")).map_err(|e| e.to_string())?;
    let cfg = store.typed();
    let browsers = detect_browsers();
    let picked = pick_browser(&cfg.browser_preference, &cfg.custom_browser_path);
    let report = json!({
        "version": APP_VERSION,
        "shell": "tauri-2",
        "configVersion": cfg.version,
        "layout": cfg.layout,
        "windowMode": cfg.window_mode,
        "browsers": browsers,
        "pickedBrowser": picked,
        "profilesRoot": profiles_root(&dir).to_string_lossy(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
fn normalize_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}
fn stable_lock_key(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn run() {
    let user_data_dir = default_user_data_dir();
    if std::env::var_os("AIQUAD_USER_DATA_DIR").is_some()
        && std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none()
    {
        let webview_data = user_data_dir.join("webview2");
        let _ = std::fs::create_dir_all(&webview_data);
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &webview_data);
    }
    let lock_key = stable_lock_key(&user_data_dir.to_string_lossy().to_lowercase());
    let mutex_name = format!("Local\\AIQuad.Desktop.{lock_key:016x}");
    let event_name = format!("Local\\AIQuad.Desktop.{lock_key:016x}.wake");

    let instance_guard: Option<Arc<w32::SingleInstanceGuard>> =
        match w32::acquire_single_instance(&mutex_name, &event_name) {
            Ok(Some(guard)) => Some(Arc::new(guard)),
            Ok(None) => {
                w32::activate_window("Tauri Window", "AIQuad");
                return;
            }
            Err(err) => {
                eprintln!("[startup] 单实例锁不可用，继续启动：{err}");
                None
            }
        };

    let _ = install_file_log(&user_data_dir);
    log_info(format!(
        "[startup] AIQuad {} 启动（shell=tauri-2, userData={}）",
        APP_VERSION,
        user_data_dir.display()
    ));
    let gpu_fallback = startup::apply_gpu_fallback(&user_data_dir);

    let config_store = match ConfigStore::open(&user_data_dir) {
        Ok(store) => store,
        Err(err) => {
            log_error(format!("[startup] 读取配置失败，无法启动：{err}"));
            return;
        }
    };
    let config = Mutex::new(config_store);
    let _ = startup::refresh_system_proxy_snapshot(&config);
    startup::run_startup_gate_if_needed(&config, instance_guard.as_deref());

    let guard_for_watcher = instance_guard.clone();
    let setup_data_dir = user_data_dir.clone();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let (typed, warnings) = {
                let store = config
                    .lock()
                    .map_err(|_| std::io::Error::other("配置锁已损坏"))?;
                let typed = store.typed();
                let warnings = store
                    .warning()
                    .map(|warning| vec![warning.to_string()])
                    .unwrap_or_default();
                (typed, warnings)
            };
            let browsers = detect_browsers();
            let browser = pick_browser(&typed.browser_preference, &typed.custom_browser_path);
            let profiles = profiles_root(&setup_data_dir);
            let manager = BrowserManager::new(profiles.clone());
            let state = AppState {
                config,
                manager: Mutex::new(manager),
                browsers: Mutex::new(browsers),
                browser: Mutex::new(browser),
                shortcut_issues: Mutex::new(Vec::new()),
                registered_shortcuts: Mutex::new(HashMap::new()),
                shutdown_once: AtomicBool::new(false),
                _instance_guard: instance_guard,
                drag_base: Mutex::new(None),
                warnings: Mutex::new(warnings),
                auto_sync_started: AtomicBool::new(false),
                sync_running: AtomicBool::new(false),
                sync_pending: AtomicBool::new(false),
                update_status: Mutex::new(json!({ "status": "idle", "current": APP_VERSION })),
                user_data_dir: setup_data_dir.clone(),
                profiles_root: profiles,
            };
            app.manage(state);

            let handle = app.handle().clone();
            apply_panel_bounds(&handle, &typed)?;
            let state_ref = handle.state::<AppState>();
            sync_panel_geometry(&handle, &state_ref)?;
            if let Some(win) = handle.get_webview_window("panel") {
                win.show()?;
                #[cfg(windows)]
                {
                    let hwnd = window_hwnd(&win);
                    if hwnd != 0 {
                        w32::make_tool_window(hwnd, false);
                    }
                }
            }

            shortcuts::install_panel_hook(&handle);
            let _ = shortcuts::register_shortcuts(&handle, &state_ref);
            if let Err(err) = tray::build_tray(&handle, &typed) {
                log_warn(format!("[tray] 托盘图标初始化失败（其余功能继续）：{err}"));
            }
            startup::apply_autostart(typed.auto_start);
            startup::spawn_auto_cache_cleanup(handle.clone());
            startup::mark_panel_ready(&setup_data_dir, gpu_fallback);
            log_info("[startup] 面板初始化完成，写入 reachedReady=true");
            monitor::start(handle.clone());

            if let Some(guard) = guard_for_watcher {
                let app_for_watcher = handle.clone();
                std::thread::spawn(move || loop {
                    if guard.wait_wake(250) {
                        let app = app_for_watcher.clone();
                        std::thread::spawn(move || {
                            log_info("[startup] 第二实例唤醒主面板");
                            let _ = show_panel(&app);
                        });
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            get_app_info,
            save_config,
            probe_shortcut,
            shortcut_issues,
            set_pane_ai,
            set_layout,
            pane_rects,
            pane_occlude,
            instance_action,
            open_settings,
            settings_window_action,
            check_update,
            get_update_state,
            panel_toggle,
            panel_hide,
            panel_drag_start,
            panel_drag_move,
            panel_drag_end,
            mouse_passthrough,
            sync_instances,
            open_path,
            open_external,
            get_cache_stats,
            clear_cache,
            set_always_on_top,
            get_diagnostics,
            copy_text,
            test_proxy,
            get_version,
        ])
        .build(tauri::generate_context!())
        .expect("构建 AIQuad Tauri 应用失败");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            log_info("[shutdown] 收到退出事件，开始优雅关闭浏览器");
            shortcuts::unregister_all(app_handle);
            shortcuts::shutdown_browsers_once(app_handle);
            w32::uninstall_panel_hook();
            {
                let state = app_handle.state::<AppState>();
                startup::cleanup_on_exit(&state.config, &state.profiles_root);
            };
            log_info("[shutdown] 退出收尾完成");
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip_vector() {
        assert_eq!(base64_encode(b"AIQuad"), "QUlRdWFk");
        assert_eq!(base64_encode("你好".as_bytes()), "5L2g5aW9");
    }

    #[test]
    fn invalid_proxy_target_returns_error() {
        let result =
            tauri::async_runtime::block_on(test_proxy(Value::Null, "file:///tmp/x".into()));
        assert_eq!(result["ok"], false);
        assert!(result["error"].as_str().unwrap_or("").contains("不合法"));
    }
}
