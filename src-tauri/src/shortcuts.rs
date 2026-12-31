use std::collections::HashMap;
use std::sync::atomic::Ordering;

use aiquad_core::accelerator::parse_accelerator;
use aiquad_core::AppConfig;
use aiquad_win32::{self as w32, PanelHookEvent};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::{apply_layout, toggle_panel_window, window_hwnd, AppState};

pub const HOTKEY_TOGGLE: u32 = 1;
pub const HOTKEY_LAYOUT1: u32 = 2;
pub const HOTKEY_LAYOUT2: u32 = 3;
pub const HOTKEY_LAYOUT4: u32 = 4;
const HOTKEY_PROBE: u32 = 99;

const MOD_ALT: u32 = 0x0001;
const MOD_CONTROL: u32 = 0x0002;
const MOD_SHIFT: u32 = 0x0004;
const MOD_WIN: u32 = 0x0008;
const MOD_NOREPEAT: u32 = 0x4000;

fn panel_hwnd(app: &AppHandle) -> isize {
    app.get_webview_window("panel")
        .map(|w| window_hwnd(&w))
        .unwrap_or(0)
}

fn modifier_mask(modifiers: &[String]) -> u32 {
    let mut mask = MOD_NOREPEAT;
    for modifier in modifiers {
        match modifier.as_str() {
            "Ctrl" => mask |= MOD_CONTROL,
            "Alt" => mask |= MOD_ALT,
            "Shift" => mask |= MOD_SHIFT,
            "Super" => mask |= MOD_WIN,
            _ => {}
        }
    }
    mask
}

fn key_to_vk(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let c = key.chars().next()?;
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u32);
        }
        return match c {
            '`' => Some(0xC0),
            '-' => Some(0xBD),
            '=' => Some(0xBB),
            '[' => Some(0xDB),
            ']' => Some(0xDD),
            '\\' => Some(0xDC),
            ';' => Some(0xBA),
            '\'' => Some(0xDE),
            ',' => Some(0xBC),
            '.' => Some(0xBE),
            '/' => Some(0xBF),
            _ => None,
        };
    }

    if let Some(rest) = key.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }

    Some(match key {
        "Space" => 0x20,
        "Tab" => 0x09,
        "Capslock" => 0x14,
        "Numlock" => 0x90,
        "Scrolllock" => 0x91,
        "Backspace" => 0x08,
        "Delete" => 0x2E,
        "Insert" => 0x2D,
        "Return" => 0x0D,
        "Up" => 0x26,
        "Down" => 0x28,
        "Left" => 0x25,
        "Right" => 0x27,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "Escape" => 0x1B,
        "PrintScreen" => 0x2C,
        "Pause" => 0x13,
        "VolumeUp" => 0xAF,
        "VolumeDown" => 0xAE,
        "VolumeMute" => 0xAD,
        "MediaNextTrack" => 0xB0,
        "MediaPreviousTrack" => 0xB1,
        "MediaStop" => 0xB2,
        "MediaPlayPause" => 0xB3,
        "num0" => 0x60,
        "num1" => 0x61,
        "num2" => 0x62,
        "num3" => 0x63,
        "num4" => 0x64,
        "num5" => 0x65,
        "num6" => 0x66,
        "num7" => 0x67,
        "num8" => 0x68,
        "num9" => 0x69,
        "nummult" => 0x6A,
        "numadd" => 0x6B,
        "numsub" => 0x6D,
        "numdec" => 0x6E,
        "numdiv" => 0x6F,
        _ => return None,
    })
}

fn parse_hotkey(acc: &str) -> Option<(u32, u32, String)> {
    let parsed = parse_accelerator(acc)?;
    let vk = key_to_vk(&parsed.key)?;
    let mods = modifier_mask(&parsed.modifiers);
    Some((mods, vk, parsed.accelerator))
}

fn shortcut_entries(cfg: &AppConfig) -> Vec<(&'static str, &'static str, u32, String)> {
    vec![
        (
            "toggleFloat",
            "呼出快捷键",
            HOTKEY_TOGGLE,
            cfg.shortcuts.toggle_float.clone(),
        ),
        (
            "layout1",
            "分格切换 1",
            HOTKEY_LAYOUT1,
            cfg.shortcuts.layout1.clone(),
        ),
        (
            "layout2",
            "分格切换 2",
            HOTKEY_LAYOUT2,
            cfg.shortcuts.layout2.clone(),
        ),
        (
            "layout4",
            "分格切换 4",
            HOTKEY_LAYOUT4,
            cfg.shortcuts.layout4.clone(),
        ),
    ]
}

fn unregister_ids(hwnd: isize, ids: &[u32]) {
    if hwnd == 0 {
        return;
    }
    for id in ids {
        let _ = w32::unregister_hotkey(hwnd, *id);
    }
}

pub fn unregister_all(app: &AppHandle) {
    unregister_ids(
        panel_hwnd(app),
        &[
            HOTKEY_TOGGLE,
            HOTKEY_LAYOUT1,
            HOTKEY_LAYOUT2,
            HOTKEY_LAYOUT4,
            HOTKEY_PROBE,
        ],
    );
}

pub fn register_shortcuts(app: &AppHandle, state: &AppState) -> Vec<Value> {
    let hwnd = panel_hwnd(app);
    unregister_ids(
        hwnd,
        &[
            HOTKEY_TOGGLE,
            HOTKEY_LAYOUT1,
            HOTKEY_LAYOUT2,
            HOTKEY_LAYOUT4,
            HOTKEY_PROBE,
        ],
    );
    if let Ok(mut registered) = state.registered_shortcuts.lock() {
        registered.clear();
    }

    let cfg = match state.config.lock() {
        Ok(store) => store.typed(),
        Err(_) => return Vec::new(),
    };

    let mut issues = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new();

    if hwnd != 0 {
        for (key, label, id, raw) in shortcut_entries(&cfg) {
            let raw = raw.trim().to_string();
            if raw.is_empty() {
                continue;
            }
            let Some((mods, vk, norm)) = parse_hotkey(&raw) else {
                issues.push(json!({
                    "key": key,
                    "label": label,
                    "acc": raw,
                    "reason": "invalid"
                }));
                continue;
            };
            let lower = norm.to_ascii_lowercase();
            if let Some(other_label) = seen.get(&lower) {
                issues.push(json!({
                    "key": key,
                    "label": label,
                    "acc": norm,
                    "reason": "duplicate",
                    "conflictWith": other_label
                }));
                continue;
            }
            seen.insert(lower, label.to_string());

            if w32::register_hotkey(hwnd, id, mods, vk) {
                if let Ok(mut registered) = state.registered_shortcuts.lock() {
                    registered.insert(id, norm);
                }
            } else {
                issues.push(json!({
                    "key": key,
                    "label": label,
                    "acc": norm,
                    "reason": "taken"
                }));
            }
        }
    }

    if let Ok(mut stored) = state.shortcut_issues.lock() {
        *stored = issues.clone();
    }
    issues
}

pub fn probe_shortcut(raw: &str, app: &AppHandle, state: &AppState) -> Value {
    let raw = raw.trim();
    if raw.is_empty() {
        return json!({ "ok": true });
    }
    let Some((mods, vk, norm)) = parse_hotkey(raw) else {
        return json!({ "ok": false, "reason": "invalid" });
    };

    let owned = state
        .registered_shortcuts
        .lock()
        .map(|m| m.values().any(|v| v.eq_ignore_ascii_case(&norm)))
        .unwrap_or(false);
    if owned {
        return json!({ "ok": true });
    }

    let hwnd = panel_hwnd(app);
    if hwnd == 0 {
        return json!({ "ok": false, "reason": "taken" });
    }
    if w32::register_hotkey(hwnd, HOTKEY_PROBE, mods, vk) {
        let _ = w32::unregister_hotkey(hwnd, HOTKEY_PROBE);
        json!({ "ok": true })
    } else {
        json!({ "ok": false, "reason": "taken" })
    }
}

fn handle_hotkey(app: &AppHandle, id: u32) {
    match id {
        HOTKEY_TOGGLE => {
            let _ = toggle_panel_window(app);
        }
        HOTKEY_LAYOUT1 => {
            let _ = apply_layout("1".into(), app);
        }
        HOTKEY_LAYOUT2 => {
            let _ = apply_layout("2".into(), app);
        }
        HOTKEY_LAYOUT4 => {
            let _ = apply_layout("4".into(), app);
        }
        _ => {}
    }
}

/// 正常退出和 Windows WM_ENDSESSION 共用的同步关闭入口。
pub fn shutdown_browsers_once(app: &AppHandle) {
    {
        let state = app.state::<AppState>();
        if state.shutdown_once.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut manager) = state.manager.lock() {
            let _ = manager.shutdown_all_blocking(4000);
        };
    };
}

pub fn install_panel_hook(app: &AppHandle) {
    let Some(win) = app.get_webview_window("panel") else {
        return;
    };
    let hwnd = window_hwnd(&win);
    if hwnd == 0 {
        return;
    }
    let app_for_hook = app.clone();
    let installed = w32::install_panel_hook(
        hwnd,
        Box::new(move |event| match event {
            PanelHookEvent::QueryEndSession => {
                // 挂起进程会在下面的同步关闭入口里先 resume，再发送 WM_CLOSE。
            }
            PanelHookEvent::EndSession => {
                // 必须在 WndProc 内同步批处理，确保 Windows 杀进程前 Cookie 已落盘。
                shutdown_browsers_once(&app_for_hook);
            }
            PanelHookEvent::Hotkey(id) => {
                let app = app_for_hook.clone();
                std::thread::spawn(move || handle_hotkey(&app, id));
            }
        }),
    );
    if !installed {
        aiquad_diagnostics::log_warn(
            "[shortcuts] 面板消息钩子安装失败（关机钩子与全局快捷键不可用）",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_accelerators_to_win32_codes() {
        let (mods, vk, norm) = parse_hotkey("Alt+Space").unwrap();
        assert_eq!(norm, "Alt+Space");
        assert_eq!(mods & MOD_ALT, MOD_ALT);
        assert_eq!(mods & MOD_NOREPEAT, MOD_NOREPEAT);
        assert_eq!(vk, 0x20);

        let (_, vk, _) = parse_hotkey("Ctrl+Alt+K").unwrap();
        assert_eq!(vk, b'K' as u32);
        let (_, vk, _) = parse_hotkey("F8").unwrap();
        assert_eq!(vk, 0x77);
    }

    #[test]
    fn rejects_invalid_accelerator() {
        assert!(parse_hotkey("Shift+A").is_none());
        assert!(parse_hotkey("").is_none());
    }
}
