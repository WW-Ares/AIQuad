use std::collections::HashSet;
use std::path::Path;
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use aiquad_browser::proxy::ProxyTestResult;
use aiquad_browser::proxy::{get_system_proxy, proxy_for_ai, test_proxy};
use aiquad_core::{AiService, AppConfig, ConfigStore, ProxyConfig};
use aiquad_diagnostics::cache::CacheCleanResult;
use aiquad_diagnostics::{clear_profile_cache, scan_profile_cache};
use aiquad_win32 as w32;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Manager};

use crate::AppState;

pub const AUTOSTART_ARG: &str = "--aiquad-autostart=1";
pub const AUTO_CLEAN_THRESHOLD_BYTES: u64 = 500 * 1024 * 1024;

const BACKOFF_MS: [u64; 6] = [0, 2000, 4000, 8000, 16000, 30000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupGateReason {
    Disabled,
    NoTarget,
    Ready,
    Timeout,
    Interrupted,
}

#[derive(Debug, Clone)]
pub struct StartupGateResult {
    pub reason: StartupGateReason,
    pub waited_ms: u64,
    pub rounds: u32,
    pub last_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartupState {
    pub reached_ready: Option<bool>,
    pub auto_fallback: Option<bool>,
    pub ts: Option<u64>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn startup_state_path(user_data_dir: &Path) -> std::path::PathBuf {
    user_data_dir.join("startup-state.json")
}

pub fn read_startup_state(user_data_dir: &Path) -> Option<StartupState> {
    let raw = std::fs::read(startup_state_path(user_data_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn write_startup_state(user_data_dir: &Path, state: &StartupState) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    w32::write_file_atomic(&startup_state_path(user_data_dir), &bytes).map_err(|e| e.to_string())
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            !v.is_empty() && v != "0" && v != "false"
        })
        .unwrap_or(false)
}

pub fn append_browser_arg(existing: &str, extra: &str) -> String {
    let extra = extra.trim();
    if extra.is_empty() {
        return existing.trim().to_string();
    }
    let already = existing
        .split_whitespace()
        .any(|part| part.eq_ignore_ascii_case(extra));
    if already {
        return existing.trim().to_string();
    }
    if existing.trim().is_empty() {
        extra.to_string()
    } else {
        format!("{} {extra}", existing.trim())
    }
}

pub fn should_use_gpu_fallback(
    prev: Option<&StartupState>,
    force_gpu: bool,
    manual_disable: bool,
) -> bool {
    !force_gpu
        && (manual_disable
            || prev.and_then(|s| s.reached_ready) == Some(false)
            || prev.and_then(|s| s.auto_fallback) == Some(true))
}

/// 启动 WebView2 前决定是否启用粘性软件渲染降级，并先写入 `reachedReady=false`。
pub fn apply_gpu_fallback(user_data_dir: &Path) -> bool {
    let force_gpu = env_flag("AIQUAD_FORCE_GPU");
    let manual_disable = env_flag("AIQUAD_DISABLE_GPU");
    let prev = read_startup_state(user_data_dir);
    let fallback = should_use_gpu_fallback(prev.as_ref(), force_gpu, manual_disable);
    if fallback {
        let current = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
        let next = append_browser_arg(&current, "--disable-gpu");
        std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", &next);
        aiquad_diagnostics::log_warn(
            "[startup] 启用 WebView2 软件渲染降级（--disable-gpu）；AIQUAD_FORCE_GPU=1 可解除",
        );
    }
    let state = StartupState {
        reached_ready: Some(false),
        auto_fallback: Some(fallback),
        ts: Some(now_ms()),
    };
    if let Err(err) = write_startup_state(user_data_dir, &state) {
        aiquad_diagnostics::log_warn(format!("[startup] 写 startup-state.json 失败：{err}"));
    }
    fallback
}

pub fn mark_panel_ready(user_data_dir: &Path, auto_fallback: bool) {
    let state = StartupState {
        reached_ready: Some(true),
        auto_fallback: Some(auto_fallback),
        ts: Some(now_ms()),
    };
    if let Err(err) = write_startup_state(user_data_dir, &state) {
        aiquad_diagnostics::log_warn(format!("[startup] 更新 startup-state.json 失败：{err}"));
    }
}
pub fn launched_at_login() -> bool {
    std::env::args().any(|arg| arg == AUTOSTART_ARG || arg == "--aiquad-autostart")
}

/// 把当前 Windows 系统代理写进 config.json 的 proxy.systemServer/systemType，并返回最新配置。
pub fn refresh_system_proxy_snapshot(config: &Mutex<ConfigStore>) -> ProxyConfig {
    let mut store = match config.lock() {
        Ok(store) => store,
        Err(_) => return ProxyConfig::default(),
    };
    let before = store.typed().proxy;
    let sp = get_system_proxy();
    if !sp.enabled || sp.server.trim().is_empty() {
        return before;
    }

    let mut next = before.clone();
    let proxy_type = if sp.server.to_ascii_lowercase().contains("socks") {
        "socks5"
    } else {
        "http"
    };
    if next.system_server.as_deref() != Some(sp.server.as_str()) {
        next.system_server = Some(sp.server.clone());
    }
    if next.system_type.as_deref() != Some(proxy_type) {
        next.system_type = Some(proxy_type.to_string());
    }
    if next.host.trim().is_empty() && next.mode != "system" {
        next.mode = "system".into();
    }
    if next.mode != before.mode
        || next.system_server != before.system_server
        || next.system_type != before.system_type
    {
        let _ = store.update(json!({ "proxy": next }));
        return store.typed().proxy;
    }
    before
}

fn layout_count(layout: &str) -> usize {
    match layout {
        "4" => 4,
        "2" => 2,
        _ => 1,
    }
}

pub fn startup_targets(cfg: &AppConfig) -> Vec<AiService> {
    let count = layout_count(&cfg.layout);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for pane in cfg.panes.iter().take(count) {
        let Some(ai) = cfg.ai_list.iter().find(|item| item.id == pane.ai_id) else {
            continue;
        };
        if ai.url.trim().is_empty() || !seen.insert(ai.url.clone()) {
            continue;
        }
        out.push(ai.clone());
    }
    out
}

fn sleep_interruptible(duration: Duration, guard: Option<&w32::SingleInstanceGuard>) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if guard.map(|g| g.wait_wake(0)).unwrap_or(false) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        thread::sleep(left.min(Duration::from_millis(100)));
    }
    guard.map(|g| g.wait_wake(0)).unwrap_or(false)
}

/// 与 Electron `waitForNetworkReady` 对齐的启动等待门。
pub fn wait_for_network_ready(
    config: &Mutex<ConfigStore>,
    targets: &[AiService],
    guard: Option<&w32::SingleInstanceGuard>,
) -> StartupGateResult {
    let cfg = match config.lock() {
        Ok(store) => store.typed(),
        Err(_) => {
            return StartupGateResult {
                reason: StartupGateReason::Disabled,
                waited_ms: 0,
                rounds: 0,
                last_errors: Vec::new(),
            }
        }
    };
    let started = Instant::now();
    let done = |reason, rounds, last_errors| StartupGateResult {
        reason,
        waited_ms: started.elapsed().as_millis() as u64,
        rounds,
        last_errors,
    };
    if !cfg.startup_wait_network || cfg.startup_wait_max_sec == 0 {
        return done(StartupGateReason::Disabled, 0, Vec::new());
    }
    if targets.is_empty() {
        return done(StartupGateReason::NoTarget, 0, Vec::new());
    }

    let deadline = started + Duration::from_secs(cfg.startup_wait_max_sec);
    let mut rounds = 0u32;
    let mut last_errors: Vec<String> = Vec::new();

    for round_index in 0.. {
        let wait_ms = BACKOFF_MS
            .get(round_index.min(BACKOFF_MS.len() - 1))
            .copied()
            .unwrap_or(30000);
        let now = Instant::now();
        if now >= deadline {
            return done(StartupGateReason::Timeout, rounds, last_errors);
        }
        if wait_ms > 0 {
            let wait = Duration::from_millis(wait_ms).min(deadline.saturating_duration_since(now));
            if sleep_interruptible(wait, guard) {
                return done(StartupGateReason::Interrupted, rounds, last_errors);
            }
        }
        if Instant::now() >= deadline {
            return done(StartupGateReason::Timeout, rounds, last_errors);
        }

        let global_proxy = refresh_system_proxy_snapshot(config);
        let cfg = match config.lock() {
            Ok(store) => store.typed(),
            Err(_) => return done(StartupGateReason::Disabled, rounds, last_errors),
        };
        let shared = cfg.shared_session;

        let (tx, rx) = mpsc::channel::<(String, ProxyTestResult)>();
        let mut active = 0usize;
        for ai in targets {
            let proxy = proxy_for_ai(ai, &global_proxy, shared);
            let tx = tx.clone();
            let url = ai.url.clone();
            active += 1;
            thread::spawn(move || {
                let result = test_proxy(Some(&proxy), &url);
                let _ = tx.send((url, result));
            });
        }
        drop(tx);

        let mut results: Vec<(String, ProxyTestResult)> = Vec::new();
        let mut interrupted = false;
        while results.len() < active {
            if guard.map(|g| g.wait_wake(0)).unwrap_or(false) {
                interrupted = true;
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let slice = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(200));
            match rx.recv_timeout(slice) {
                Ok(item) => results.push(item),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if interrupted {
            return done(StartupGateReason::Interrupted, rounds, last_errors);
        }

        rounds += 1;
        last_errors = results
            .iter()
            .filter(|(_, result)| !result.ok)
            .map(|(url, result)| {
                format!("{}: {}", url, result.error.as_deref().unwrap_or("不可达"))
            })
            .collect();
        if results.len() == active && last_errors.is_empty() {
            return done(StartupGateReason::Ready, rounds, Vec::new());
        }
        if results.len() < active {
            last_errors.push("部分目标探测超时".into());
        }
        aiquad_diagnostics::log_warn(format!(
            "[startup] 第 {rounds} 轮未就绪：{}",
            last_errors.join(" / ")
        ));
    }

    done(StartupGateReason::Timeout, rounds, last_errors)
}

pub fn run_startup_gate_if_needed(
    config: &Mutex<ConfigStore>,
    guard: Option<&w32::SingleInstanceGuard>,
) {
    let forced = std::env::var("AIQUAD_FORCE_STARTUP_GATE")
        .map(|v| v == "1")
        .unwrap_or(false);
    if !launched_at_login() && !forced {
        return;
    }
    let cfg = match config.lock() {
        Ok(store) => store.typed(),
        Err(_) => return,
    };
    let delay_sec = cfg.startup_delay_sec;
    let gate_on = cfg.startup_wait_network && cfg.startup_wait_max_sec > 0;
    if delay_sec == 0 && !gate_on {
        return;
    }

    aiquad_diagnostics::log_info(format!(
        "[startup] 开机自启：固定延时 {delay_sec}s，网络门={gate_on}，上限 {}s",
        cfg.startup_wait_max_sec
    ));
    if delay_sec > 0 && sleep_interruptible(Duration::from_secs(delay_sec), guard) {
        aiquad_diagnostics::log_info("[startup] 用户手动启动，跳过固定延时");
        return;
    }
    if !gate_on {
        return;
    }
    let targets = startup_targets(&cfg);
    let result = wait_for_network_ready(config, &targets, guard);
    aiquad_diagnostics::log_info(format!(
        "[startup] 放行（{:?}）：等待 {}ms，探测 {} 轮",
        result.reason, result.waited_ms, result.rounds
    ));
    if !result.last_errors.is_empty() {
        aiquad_diagnostics::log_warn(format!(
            "[startup] 最后未通：{}",
            result.last_errors.join(" / ")
        ));
    }
}

fn should_skip_autostart_write() -> bool {
    cfg!(debug_assertions)
        || std::env::var("AIQUAD_USER_DATA_DIR").is_ok()
        || std::env::var("AIQUAD_DISABLE_AUTOSTART")
            .map(|v| v == "1")
            .unwrap_or(false)
}

/// 读写 HKCU Run 项。开发/隔离实例永远不改真实登录项。
pub fn apply_autostart(enabled: bool) {
    if should_skip_autostart_write() {
        return;
    }
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let path = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
        if enabled {
            let exe = match std::env::current_exe() {
                Ok(path) => path,
                Err(err) => {
                    aiquad_diagnostics::log_warn(format!("[startup] 读取当前 exe 路径失败：{err}"));
                    return;
                }
            };
            let value = format!("\"{}\" {}", exe.display(), AUTOSTART_ARG);
            let result = hkcu
                .create_subkey(path)
                .and_then(|(key, _)| key.set_value("AIQuad", &value));
            if let Err(err) = result {
                aiquad_diagnostics::log_warn(format!("[startup] 写入开机自启失败：{err}"));
            }
        } else if let Ok(key) = hkcu.open_subkey_with_flags(path, KEY_SET_VALUE) {
            if let Err(err) = key.delete_value("AIQuad") {
                if err.kind() != std::io::ErrorKind::NotFound {
                    aiquad_diagnostics::log_warn(format!("[startup] 删除开机自启失败：{err}"));
                }
            }
        }
    }
}

pub fn run_auto_cache_cleanup(
    profiles_root: &Path,
    mode: &str,
    threshold_bytes: u64,
) -> Option<CacheCleanResult> {
    if mode != "auto" {
        return None;
    }
    let stat = scan_profile_cache(profiles_root);
    if stat.cache_bytes < threshold_bytes {
        return None;
    }
    Some(clear_profile_cache(profiles_root))
}

pub fn spawn_auto_cache_cleanup(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(3));
        let state = app.state::<AppState>();
        let mode = match state.config.lock() {
            Ok(store) => store.typed().cache_cleanup,
            Err(_) => return,
        };
        if let Some(removed) =
            run_auto_cache_cleanup(&state.profiles_root, &mode, AUTO_CLEAN_THRESHOLD_BYTES)
        {
            aiquad_diagnostics::log_info(format!(
                "[cache] 自动清理释放 {}，{} 项被占用",
                removed.removed_text,
                removed.skipped.len()
            ));
        }
    });
}

pub fn cleanup_on_exit(config: &Mutex<ConfigStore>, profiles_root: &Path) {
    let mode = match config.lock() {
        Ok(store) => store.typed().cache_cleanup,
        Err(_) => return,
    };
    if mode != "exit" {
        return;
    }
    let removed = clear_profile_cache(profiles_root);
    aiquad_diagnostics::log_info(format!(
        "[cache] 退出清理：释放 {}（{} 项）",
        removed.removed_text, removed.removed_items
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_config(layout: &str) -> AppConfig {
        let mut value = aiquad_core::default_config_value();
        value["layout"] = json!(layout);
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn startup_targets_follow_layout_and_deduplicate() {
        let cfg = test_config("4");
        let targets = startup_targets(&cfg);
        assert_eq!(targets.len(), 4);
        let first_urls: HashSet<_> = targets.iter().map(|t| t.url.clone()).collect();
        assert_eq!(first_urls.len(), 4);
    }

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "aiquad-startup-{tag}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn auto_cache_cleanup_respects_threshold_and_keeps_login_data() {
        let root = temp_root("cache-auto");
        let profile = root.join("shared");
        std::fs::create_dir_all(profile.join("Default").join("Cache")).unwrap();
        std::fs::create_dir_all(profile.join("Default").join("Local Storage")).unwrap();
        std::fs::write(
            profile.join("Default").join("Cache").join("blob"),
            vec![0u8; 2048],
        )
        .unwrap();
        std::fs::write(
            profile.join("Default").join("Local Storage").join("state"),
            b"login",
        )
        .unwrap();

        assert!(run_auto_cache_cleanup(&root, "off", 1).is_none());
        assert!(run_auto_cache_cleanup(&root, "auto", 4096).is_none());
        let removed = run_auto_cache_cleanup(&root, "auto", 1024).unwrap();
        assert!(removed.removed_bytes >= 2048);
        assert!(!profile.join("Default").join("Cache").exists());
        assert!(profile
            .join("Default")
            .join("Local Storage")
            .join("state")
            .exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn exit_cleanup_runs_only_when_configured() {
        let root = temp_root("cache-exit");
        let profile = root.join("shared");
        std::fs::create_dir_all(profile.join("Default").join("Cache")).unwrap();
        std::fs::create_dir_all(profile.join("Default").join("Local Storage")).unwrap();
        std::fs::write(
            profile.join("Default").join("Cache").join("blob"),
            vec![0u8; 1024],
        )
        .unwrap();
        std::fs::write(
            profile.join("Default").join("Local Storage").join("state"),
            b"login",
        )
        .unwrap();

        let mut store = ConfigStore::open_file(root.join("config.json")).unwrap();
        store.update(json!({ "cacheCleanup": "exit" })).unwrap();
        let config = Mutex::new(store);
        cleanup_on_exit(&config, &root);
        assert!(!profile.join("Default").join("Cache").exists());
        assert!(profile
            .join("Default")
            .join("Local Storage")
            .join("state")
            .exists());
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn layout_one_only_targets_first_pane() {
        let cfg = test_config("1");
        let targets = startup_targets(&cfg);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, "deepseek");
    }
    #[test]
    fn gpu_fallback_is_sticky_until_forced() {
        let prev = StartupState {
            reached_ready: Some(false),
            auto_fallback: Some(false),
            ts: Some(1),
        };
        assert!(should_use_gpu_fallback(Some(&prev), false, false));
        assert!(!should_use_gpu_fallback(Some(&prev), true, false));
        let sticky = StartupState {
            reached_ready: Some(true),
            auto_fallback: Some(true),
            ts: Some(2),
        };
        assert!(should_use_gpu_fallback(Some(&sticky), false, false));
        assert!(!should_use_gpu_fallback(None, false, false));
        assert!(should_use_gpu_fallback(None, false, true));
    }

    #[test]
    fn browser_arg_append_preserves_user_debug_flags() {
        let next = append_browser_arg("--remote-debugging-port=9333", "--disable-gpu");
        assert_eq!(next, "--remote-debugging-port=9333 --disable-gpu");
        assert_eq!(append_browser_arg(&next, "--disable-gpu"), next);
        assert_eq!(append_browser_arg("", "--disable-gpu"), "--disable-gpu");
    }
}
