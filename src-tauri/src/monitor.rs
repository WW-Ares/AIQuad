use std::collections::{HashMap, HashSet};
use std::sync::{Arc, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use aiquad_browser::cdp::{
    host_of_url, list_page_targets, pick_cdp_target, site_hosts_from_urls, CdpSession,
};
use aiquad_diagnostics::{log_error, log_info, log_warn};
use tauri::{AppHandle, Emitter, Manager};

use crate::{spawn_sync_instances, AppState};

const GEOMETRY_INTERVAL_MS: u64 = 30;
const MAINTENANCE_INTERVAL_MS: u64 = 500;
const CDP_CHECK_INTERVAL: Duration = Duration::from_secs(3);
const CDP_RETRY_INTERVAL: Duration = Duration::from_secs(12);
const CLEANUP_CHECK_INTERVAL: Duration = Duration::from_secs(1);

pub fn start(app: AppHandle) {
    let geometry_app = app.clone();
    thread::spawn(move || geometry_loop(geometry_app));
    thread::spawn(move || maintenance_loop(app));
}

fn geometry_loop(app: AppHandle) {
    loop {
        thread::sleep(Duration::from_millis(GEOMETRY_INTERVAL_MS));
        let state = app.state::<AppState>();
        if state
            .shutdown_once
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            break;
        }
        let report = match state.manager.try_lock() {
            Ok(mut manager) => manager.watchdog_tick(),
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Poisoned(_)) => {
                log_error("[watchdog] 浏览器管理器锁已损坏，几何看门狗停止");
                break;
            }
        };
        if report.needs_sync {
            log_info("[watchdog] 检测到需要重建的分格，触发同步");
            spawn_sync_instances(app.clone());
        }
    }
}

fn maintenance_loop(app: AppHandle) {
    let mut last_cleanup = Instant::now();
    let mut last_cdp_check = Instant::now() - CDP_CHECK_INTERVAL;
    let mut cdp_retry_after: HashMap<String, Instant> = HashMap::new();

    loop {
        thread::sleep(Duration::from_millis(MAINTENANCE_INTERVAL_MS));
        let state = app.state::<AppState>();
        if state
            .shutdown_once
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            break;
        }

        if last_cleanup.elapsed() >= CLEANUP_CHECK_INTERVAL {
            last_cleanup = Instant::now();
            run_idle_cleanup(&app);
        }

        if last_cdp_check.elapsed() >= CDP_CHECK_INTERVAL {
            last_cdp_check = Instant::now();
            run_cdp_self_heal(&app, &mut cdp_retry_after);
        }
    }
}

fn run_idle_cleanup(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(cfg) = state.config.lock().map(|store| store.typed()) else {
        return;
    };
    if !cfg.pane_cleanup {
        return;
    }
    let minutes = cfg.pane_cleanup_delay_min.clamp(1, 120);
    let timeout = Duration::from_secs(minutes * 60);
    let removed = match state.manager.try_lock() {
        Ok(mut manager) => {
            let removed = manager.cleanup_idle_panes(timeout);
            if !removed.is_empty() {
                let list = manager.list();
                drop(manager);
                let _ = app.emit("instances-updated", list);
            }
            removed
        }
        Err(_) => Vec::new(),
    };
    if !removed.is_empty() {
        log_info(format!(
            "[pane] 已清理 {} 个闲置分格（后台超过 {} 分钟）：{}",
            removed.len(),
            minutes,
            removed.join(", ")
        ));
    }
}

fn run_cdp_self_heal(app: &AppHandle, retry_after: &mut HashMap<String, Instant>) {
    let state = app.state::<AppState>();
    let Ok(cfg) = state.config.lock().map(|store| store.typed()) else {
        return;
    };
    let site_hosts = site_hosts_from_urls(cfg.ai_list.iter().map(|service| service.url.as_str()));
    let snapshots = match state.manager.try_lock() {
        Ok(manager) => manager.cdp_snapshots(),
        Err(_) => return,
    };
    if snapshots.is_empty() {
        return;
    }
    let now = Instant::now();
    for snapshot in &snapshots {
        if retry_after
            .get(&snapshot.pane_id)
            .map(|until| now < *until)
            .unwrap_or(false)
        {
            continue;
        }

        let mut reconnect = snapshot.cdp.is_none();
        if let Some(cdp) = &snapshot.cdp {
            if cdp.is_closed() {
                reconnect = true;
            } else {
                match cdp.is_external_link_hook_installed() {
                    Some(true) => {
                        retry_after.remove(&snapshot.pane_id);
                        continue;
                    }
                    Some(false) => {
                        if cdp.install_external_link_hook(site_hosts.clone()) {
                            retry_after.remove(&snapshot.pane_id);
                            log_info(format!(
                                "[cdp] {} 的链接拦截器已由看门狗原地补装",
                                snapshot.pane_id
                            ));
                            continue;
                        }
                        log_warn(format!(
                            "[cdp] {} 原地补装链接拦截器失败，尝试重连页面目标",
                            snapshot.pane_id
                        ));
                        reconnect = true;
                    }
                    None => {
                        // 读不到结果时按 Electron 版约定不动手，避免一次连接抖动误改页面。
                        continue;
                    }
                }
            }
        }

        if !reconnect {
            continue;
        }

        let taken: HashSet<String> = snapshots
            .iter()
            .filter(|other| other.pane_id != snapshot.pane_id)
            .filter_map(|other| other.target_id.clone())
            .collect();
        let targets = list_page_targets(snapshot.port);
        let want_host = host_of_url(&snapshot.url);
        let empty_before = HashSet::new();
        let Some(target) = pick_cdp_target(
            &targets,
            snapshot.target_id.as_deref(),
            &empty_before,
            &taken,
            &want_host,
        )
        .cloned() else {
            cdp_retry_later(
                retry_after,
                &snapshot.pane_id,
                format!(
                    "[cdp] {} 会话不可用，但没找到可重连的页面目标",
                    snapshot.pane_id
                ),
            );
            continue;
        };

        let cdp = match CdpSession::connect(&target.web_socket_debugger_url) {
            Ok(cdp) => cdp,
            Err(err) => {
                cdp_retry_later(
                    retry_after,
                    &snapshot.pane_id,
                    format!("[cdp] {} 重连失败：{err}", snapshot.pane_id),
                );
                continue;
            }
        };
        if !cdp.install_external_link_hook(site_hosts.clone()) {
            cdp_retry_later(
                retry_after,
                &snapshot.pane_id,
                format!("[cdp] {} 重连后链接拦截器仍未确认", snapshot.pane_id),
            );
            continue;
        }

        let new_cdp = Arc::new(cdp);
        let replaced = state
            .manager
            .lock()
            .map(|mut manager| {
                manager.replace_cdp(
                    &snapshot.pane_id,
                    snapshot.pid,
                    snapshot.target_id.as_deref(),
                    target.id.clone(),
                    new_cdp,
                )
            })
            .unwrap_or(false);
        if replaced {
            retry_after.remove(&snapshot.pane_id);
            log_info(format!(
                "[cdp] {} 的 CDP 会话与链接拦截器已重建（target={}）",
                snapshot.pane_id, target.id
            ));
        } else {
            cdp_retry_later(
                retry_after,
                &snapshot.pane_id,
                format!(
                    "[cdp] {} 重连完成但目标分格已变化，丢弃结果",
                    snapshot.pane_id
                ),
            );
        }
    }
}

fn cdp_retry_later(map: &mut HashMap<String, Instant>, pane_id: &str, message: String) {
    map.insert(pane_id.to_string(), Instant::now() + CDP_RETRY_INTERVAL);
    log_warn(message);
}
