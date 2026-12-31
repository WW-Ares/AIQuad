use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aiquad_core::{AiService, AppConfig, PaneRect, Rect};
use aiquad_diagnostics::{log_error, log_info, log_warn};
use aiquad_win32 as w32;
use serde::{Deserialize, Serialize};

use crate::cdp::{
    host_of_url, list_page_targets, pick_cdp_target, read_devtools_port, site_hosts_from_urls,
    CdpSession, CdpTarget,
};
use crate::detect::BrowserInfo;
use crate::profile::{command_line_user_data_dir, prepare_profile};
use crate::proxy::{build_bypass_arg, build_proxy_server_arg, proxy_for_ai};

const SHARED_DIR_NAME: &str = "shared";
const FALLBACK_INSETS: w32::Insets = w32::Insets {
    left: 8,
    top: 87,
    right: 8,
    bottom: 8,
};
const PANE_RADIUS: i32 = 5;
const LAUNCH_WINDOW_TIMEOUT: Duration = Duration::from_secs(30);
const SETTLE_OFFSETS_MS: [u64; 4] = [40, 120, 320, 800];
const CLAIM_AUDIT_INTERVAL: Duration = Duration::from_secs(30);
const REPOSITION_WINDOW: Duration = Duration::from_secs(5);
const REPOSITION_LIMIT: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceStatus {
    Idle,
    Starting,
    Ready,
    Failed,
    Suspended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FullscreenMode {
    #[default]
    None,
    Overlay,
    Exclusive,
}

impl FullscreenMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Overlay => "overlay",
            Self::Exclusive => "exclusive",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchdogReport {
    pub needs_sync: bool,
    pub fullscreen_mode: FullscreenMode,
}

#[derive(Debug, Clone)]
pub struct CdpSnapshot {
    pub pane_id: String,
    pub url: String,
    pub port: u16,
    pub pid: Option<u32>,
    pub target_id: Option<String>,
    pub cdp: Option<Arc<CdpSession>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSummary {
    pub pane_id: String,
    pub ai_id: String,
    pub status: InstanceStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuspendMode {
    Page,
    Process,
}

#[derive(Debug, Clone)]
struct RegionSpec {
    base: w32::Rect,
    holes: Vec<w32::Rect>,
    radius: i32,
}

#[derive(Debug, Clone, Copy)]
struct RepositionGuard {
    since: Instant,
    count: u32,
}

#[derive(Debug, Clone)]
struct PaneLayout {
    window: w32::Rect,
    region: RegionSpec,
}

#[derive(Debug, Clone)]
pub struct ManagedInstance {
    pub pane_id: String,
    pub ai_id: String,
    pub url: String,
    pub status: InstanceStatus,
    pub pid: Option<u32>,
    pub hwnd: Option<isize>,
    pub shared: bool,
    pub profile_dir: PathBuf,
    pub error: Option<String>,
    pub desired_visible: bool,
    pub occluded: bool,
    pub hole: Option<Rect>,
    pub insets: Option<w32::Insets>,
    pub port: Option<u16>,
    pub target_id: Option<String>,
    pub cdp: Option<Arc<CdpSession>>,
    shown: bool,
    region_spec: Option<RegionSpec>,
    settle_due: Vec<Instant>,
    original_style: Option<isize>,
    original_exstyle: Option<isize>,
    suspend_mode: Option<SuspendMode>,
    drift_logged: bool,
    frame_warned: bool,
    backdrop_warned: bool,
    topmost_warned: bool,
    loop_warned: bool,
    reposition_guard: Option<RepositionGuard>,
    hidden_since: Option<Instant>,
}

impl ManagedInstance {
    fn with_defaults(
        pane_id: &str,
        ai: &AiService,
        shared: bool,
        profile_dir: PathBuf,
        status: InstanceStatus,
        error: Option<String>,
    ) -> Self {
        Self {
            pane_id: pane_id.to_string(),
            ai_id: ai.id.clone(),
            url: ai.url.clone(),
            status,
            pid: None,
            hwnd: None,
            shared,
            profile_dir,
            error,
            desired_visible: true,
            occluded: false,
            hole: None,
            insets: None,
            port: None,
            target_id: None,
            cdp: None,
            shown: false,
            region_spec: None,
            settle_due: Vec::new(),
            original_style: None,
            original_exstyle: None,
            suspend_mode: None,
            drift_logged: false,
            frame_warned: false,
            backdrop_warned: false,
            topmost_warned: false,
            loop_warned: false,
            reposition_guard: None,
            hidden_since: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub hwnd: isize,
    pub topmost: bool,
}

fn slug(name: &str) -> String {
    let out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-')
                || ('\u{4e00}'..='\u{9fa5}').contains(&c)
            {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    if out.is_empty() {
        "ai".into()
    } else {
        out
    }
}

fn visible_pane_ids(layout: &str) -> Vec<&'static str> {
    match layout {
        "4" => vec!["p1", "p2", "p3", "p4"],
        "2" => vec!["p1", "p2"],
        _ => vec!["p1"],
    }
}

fn sane_insets(i: w32::Insets) -> bool {
    i.left >= 0
        && i.left < 60
        && i.top >= 0
        && i.top < 400
        && i.right >= 0
        && i.right < 60
        && i.bottom >= 0
        && i.bottom < 60
}

fn insets_close(a: w32::Insets, b: w32::Insets) -> bool {
    (a.left - b.left).abs() <= 1
        && (a.top - b.top).abs() <= 1
        && (a.right - b.right).abs() <= 1
        && (a.bottom - b.bottom).abs() <= 1
}

fn normalize_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn paths_equal(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => {
            normalize_path(&a.to_string_lossy()) == normalize_path(&b.to_string_lossy())
        }
        _ => normalize_path(a) == normalize_path(b),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn compute_pane_layout(
    panel: PanelGeometry,
    rect: &PaneRect,
    insets: w32::Insets,
    occluded: bool,
    hole: Option<Rect>,
) -> Option<PaneLayout> {
    let scale = panel.scale.max(0.1);
    let page_x = panel.x + (rect.x as f64 * scale).round() as i32;
    let page_y = panel.y + (rect.y as f64 * scale).round() as i32;
    let page_w = ((rect.width as f64 * scale).round() as i32).max(1);
    let page_h = ((rect.height as f64 * scale).round() as i32).max(1);

    let x = page_x - insets.left;
    let y = page_y - insets.top;
    let w = (page_w + insets.left + insets.right).max(1);
    let h = (page_h + insets.top + insets.bottom).max(1);

    let mut holes: Vec<w32::Rect> = Vec::new();
    if let Some(anchor) = rect.anchor {
        let aw = (anchor.width as f64 * scale).round() as i32;
        let ah = (anchor.height as f64 * scale).round() as i32;
        if aw >= 2 && ah >= 2 {
            holes.push(w32::Rect {
                x: insets.left + (anchor.x as f64 * scale).round() as i32,
                y: insets.top + (anchor.y as f64 * scale).round() as i32,
                width: aw,
                height: ah,
            });
        }
    }
    if occluded {
        if let Some(hole) = hole {
            let hw = (hole.width as f64 * scale).round() as i32;
            let hh = (hole.height as f64 * scale).round() as i32;
            if hw >= 2 && hh >= 2 {
                holes.push(w32::Rect {
                    x: insets.left + (hole.x as f64 * scale).round() as i32,
                    y: insets.top + (hole.y as f64 * scale).round() as i32,
                    width: hw,
                    height: hh,
                });
            }
        }
    }

    Some(PaneLayout {
        window: w32::Rect {
            x,
            y,
            width: w,
            height: h,
        },
        region: RegionSpec {
            base: w32::Rect {
                x: insets.left,
                y: insets.top,
                width: page_w,
                height: page_h,
            },
            holes,
            radius: (PANE_RADIUS as f64 * scale).round() as i32,
        },
    })
}

/// 与 `InstanceManager.buildArgs` 保持一致的浏览器启动参数。
///
/// 尤其注意：`standard` 是登录兼容性默认值；`--disable-blink-features` 必须和
/// `--test-type` 成对出现，否则 Chrome 会加回“不受支持的命令行标记”提示条。
pub fn build_browser_args(
    ai: &AiService,
    profile_dir: &Path,
    shared: bool,
    config: &AppConfig,
) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile_dir.display()),
        "--profile-directory=Default".into(),
        "--remote-debugging-port=0".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-features=Translate,TranslateUI,OptimizationHints,MediaRouter,ChromeWhatsNewUI"
            .into(),
        "--disable-session-crashed-bubble".into(),
        "--hide-crash-restore-bubble".into(),
        "--disable-background-networking".into(),
        "--disable-component-update".into(),
        "--disable-default-apps".into(),
        "--no-service-autorun".into(),
        "--noerrdialogs".into(),
        "--disable-prompt-on-repost".into(),
        "--disable-external-intent-requests".into(),
        "--window-position=-32000,-32000".into(),
        "--window-size=1000,760".into(),
        "--disable-blink-features=AutomationControlled".into(),
        "--test-type".into(),
    ];

    if config.keep_background_active {
        args.push("--disable-backgrounding-occluded-windows".into());
        args.push("--disable-renderer-backgrounding".into());
        args.push("--disable-background-timer-throttling".into());
    }

    if config.window_mode == "app" {
        args.push(format!("--app={}", ai.url));
    } else {
        args.push("--new-window".into());
        args.push(ai.url.clone());
    }

    let proxy = proxy_for_ai(ai, &config.proxy, shared);
    if let Some(server) = build_proxy_server_arg(&proxy) {
        args.push(format!("--proxy-server={server}"));
        args.push(format!("--proxy-bypass-list={}", build_bypass_arg(&proxy)));
    }

    args
}

fn wait_for_devtools_port(profile_dir: &Path, timeout: Duration) -> Option<u16> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(port) = read_devtools_port(profile_dir) {
            return Some(port);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(150));
    }
}

fn wait_for_cdp_target(
    port: u16,
    before_ids: &HashSet<String>,
    taken_ids: &HashSet<String>,
    want_host: &str,
    timeout: Duration,
) -> Option<CdpTarget> {
    let deadline = Instant::now() + timeout;
    loop {
        let targets = list_page_targets(port);
        if let Some(target) =
            pick_cdp_target(&targets, None, before_ids, taken_ids, want_host).cloned()
        {
            return Some(target);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(200));
    }
}
pub struct BrowserManager {
    profiles_root: PathBuf,
    instances: HashMap<String, ManagedInstance>,
    rects: HashMap<String, PaneRect>,
    panel: Option<PanelGeometry>,
    shared_pid: Option<u32>,
    shared_port: Option<u16>,
    passthrough: bool,
    suppressed: bool,
    browser_exe_path: Option<String>,
    fullscreen_mode: FullscreenMode,
    fullscreen_none_streak: u8,
    fullscreen_probe_at: Option<Instant>,
    fullscreen_quiet_until: Option<Instant>,
    last_claim_audit: Option<Instant>,
    last_z_warn: Option<Instant>,
}

impl BrowserManager {
    pub fn new(profiles_root: PathBuf) -> Self {
        Self {
            profiles_root,
            instances: HashMap::new(),
            rects: HashMap::new(),
            panel: None,
            shared_pid: None,
            shared_port: None,
            passthrough: true,
            suppressed: false,
            browser_exe_path: None,
            fullscreen_mode: FullscreenMode::None,
            fullscreen_none_streak: 0,
            fullscreen_probe_at: None,
            fullscreen_quiet_until: None,
            last_claim_audit: None,
            last_z_warn: None,
        }
    }

    pub fn profiles_root(&self) -> &Path {
        &self.profiles_root
    }

    pub fn fullscreen_mode(&self) -> FullscreenMode {
        self.fullscreen_mode
    }

    pub fn list(&self) -> Vec<InstanceSummary> {
        let mut keys: Vec<String> = self.instances.keys().cloned().collect();
        keys.sort();
        keys.into_iter()
            .filter_map(|k| self.instances.get(&k))
            .map(|i| InstanceSummary {
                pane_id: i.pane_id.clone(),
                ai_id: i.ai_id.clone(),
                status: i.status,
                pid: i.pid,
                error: i.error.clone(),
                url: i.url.clone(),
            })
            .collect()
    }

    pub fn get(&self, pane_id: &str) -> Option<&ManagedInstance> {
        self.instances.get(pane_id)
    }

    pub fn set_panel(&mut self, panel: PanelGeometry) {
        let old = self.panel;
        self.panel = Some(panel);
        if old == Some(panel) {
            return;
        }
        if self.fullscreen_mode != FullscreenMode::None {
            return;
        }
        let position_only = old
            .map(|p| {
                (p.x != panel.x || p.y != panel.y)
                    && p.width == panel.width
                    && p.height == panel.height
                    && (p.scale - panel.scale).abs() < 0.001
                    && p.hwnd == panel.hwnd
                    && p.topmost == panel.topmost
            })
            .unwrap_or(false);
        if position_only {
            self.relocate_all();
            return;
        }
        self.apply_all();
        self.apply_panel_region();
    }

    /// 拖动面板时只平移分格窗口，不重测内衬、不重设区域、不排 settle，避免逐帧闪烁。
    pub fn set_panel_position(&mut self, x: i32, y: i32) {
        let Some(panel) = self.panel.as_mut() else {
            return;
        };
        panel.x = x;
        panel.y = y;
        if self.fullscreen_mode == FullscreenMode::None {
            self.relocate_all();
        }
    }

    pub fn set_rects(&mut self, rects: Vec<PaneRect>) {
        self.rects.clear();
        for rect in rects {
            self.rects.insert(rect.pane_id.clone(), rect);
        }
        if self.fullscreen_mode == FullscreenMode::None {
            self.apply_all();
            self.apply_panel_region();
        }
    }

    pub fn set_passthrough(&mut self, through: bool) {
        self.passthrough = through;
        self.apply_panel_region();
    }

    pub fn set_suppressed(&mut self, suppressed: bool) {
        if self.suppressed == suppressed {
            return;
        }
        self.suppressed = suppressed;
        self.apply_all();
        self.apply_panel_region();
    }

    pub fn set_occluded(&mut self, pane_id: &str, on: bool, hole: Option<Rect>) {
        if let Some(inst) = self.instances.get_mut(pane_id) {
            inst.occluded = on;
            inst.hole = if on { hole } else { None };
        }
        self.apply_pane(pane_id);
        self.apply_panel_region();
    }

    fn should_show(&self, inst: &ManagedInstance) -> bool {
        inst.status == InstanceStatus::Ready
            && inst.desired_visible
            && !self.suppressed
            && !(inst.occluded && inst.hole.is_none())
    }

    pub fn apply_all(&mut self) {
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        for id in ids {
            self.apply_pane(&id);
        }
    }

    fn relocate_all(&mut self) {
        let Some(panel) = self.panel else {
            return;
        };
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(inst) = self.instances.get(&id) else {
                continue;
            };
            if inst.status != InstanceStatus::Ready || !inst.desired_visible || self.suppressed {
                continue;
            }
            let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) else {
                continue;
            };
            let Some(rect) = self.rects.get(&id) else {
                continue;
            };
            let insets = inst
                .insets
                .filter(|i| sane_insets(*i))
                .unwrap_or(FALLBACK_INSETS);
            let Some(layout) = compute_pane_layout(panel, rect, insets, inst.occluded, inst.hole)
            else {
                continue;
            };
            w32::move_window_no_clamp(
                hwnd,
                layout.window.x,
                layout.window.y,
                layout.window.width,
                layout.window.height,
            );
        }
    }

    pub fn apply_panel_region(&self) {
        let Some(panel) = self.panel else { return };
        if panel.hwnd == 0 {
            return;
        }
        if !self.passthrough {
            w32::set_region(panel.hwnd, None, &[], &[], 0);
            return;
        }

        let scale = panel.scale.max(0.1);
        let mut holes: Vec<w32::Rect> = Vec::new();
        let mut widgets = Vec::new();

        for (pane_id, rect) in &self.rects {
            let Some(inst) = self.instances.get(pane_id) else {
                continue;
            };
            if inst.status != InstanceStatus::Ready
                || !inst.desired_visible
                || !inst.hwnd.map(w32::is_window).unwrap_or(false)
            {
                continue;
            }
            let x = (rect.x as f64 * scale).round() as i32;
            let y = (rect.y as f64 * scale).round() as i32;
            let width = (rect.width as f64 * scale).round() as i32;
            let height = (rect.height as f64 * scale).round() as i32;
            if width >= 2 && height >= 2 {
                holes.push(w32::Rect {
                    x,
                    y,
                    width,
                    height,
                });
            }
            if let Some(a) = rect.anchor {
                let aw = (a.width as f64 * scale).round() as i32;
                let ah = (a.height as f64 * scale).round() as i32;
                if aw >= 2 && ah >= 2 {
                    widgets.push(w32::Rect {
                        x: x + (a.x as f64 * scale).round() as i32,
                        y: y + (a.y as f64 * scale).round() as i32,
                        width: aw,
                        height: ah,
                    });
                }
            }
        }

        w32::set_panel_input_region(panel.hwnd, panel.width, panel.height, &holes, &widgets);
    }

    fn apply_pane(&mut self, pane_id: &str) {
        let (hwnd, show, stored_insets, occluded, hole, frame_warned, backdrop_warned) = {
            let Some(inst) = self.instances.get(pane_id) else {
                return;
            };
            let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) else {
                return;
            };
            (
                hwnd,
                self.should_show(inst),
                inst.insets,
                inst.occluded,
                inst.hole,
                inst.frame_warned,
                inst.backdrop_warned,
            )
        };
        if !show {
            if w32::is_window_visible(hwnd) {
                w32::show_window(hwnd, false);
            }
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                inst_mut.shown = false;
            }
            return;
        }
        let Some(panel) = self.panel else { return };
        let Some(rect) = self.rects.get(pane_id).cloned() else {
            w32::show_window(hwnd, false);
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                inst_mut.shown = false;
            }
            return;
        };

        w32::make_tool_window(hwnd, false);
        if w32::window_has_frame(hwnd) {
            w32::strip_window_frame(hwnd);
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                if !frame_warned {
                    inst_mut.frame_warned = true;
                    log_warn(format!("[panel] {pane_id} 定位时发现原生框架，已摘除"));
                }
            }
        }
        if w32::window_backdrop_is_painted(hwnd) {
            w32::disable_window_backdrop(hwnd);
            if !backdrop_warned {
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.backdrop_warned = true;
                }
                log_warn(format!("[panel] {pane_id} 的系统背板回来了，已再次关闭"));
            }
        }
        let mut insets = w32::chrome_content_insets(hwnd).filter(|i| sane_insets(*i));
        if insets.is_none() {
            insets = stored_insets.filter(|i| sane_insets(*i));
        }
        let ins = insets.unwrap_or(FALLBACK_INSETS);
        let Some(layout) = compute_pane_layout(panel, &rect, ins, occluded, hole) else {
            return;
        };

        w32::move_window_no_clamp(
            hwnd,
            layout.window.x,
            layout.window.y,
            layout.window.width,
            layout.window.height,
        );
        if w32::window_backdrop_is_painted(hwnd) {
            w32::disable_window_backdrop(hwnd);
        }
        w32::set_region(
            hwnd,
            Some(layout.region.base),
            &layout.region.holes,
            &[],
            layout.region.radius,
        );
        if !w32::is_window_visible(hwnd) {
            w32::show_window(hwnd, true);
        }
        w32::set_window_topmost(hwnd, panel.topmost, (panel.hwnd != 0).then_some(panel.hwnd));

        let now = Instant::now();
        if let Some(inst_mut) = self.instances.get_mut(pane_id) {
            inst_mut.insets = Some(ins);
            inst_mut.region_spec = Some(layout.region);
            inst_mut.shown = true;
            inst_mut.reposition_guard = None;
            inst_mut.settle_due = SETTLE_OFFSETS_MS
                .iter()
                .map(|ms| now + Duration::from_millis(*ms))
                .collect();
            if inst_mut.desired_visible {
                inst_mut.hidden_since = None;
            }
        }
    }

    fn apply_region_only(&mut self, pane_id: &str) {
        let Some(inst) = self.instances.get(pane_id) else {
            return;
        };
        let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) else {
            return;
        };
        if !self.should_show(inst) {
            return;
        }
        let Some(panel) = self.panel else { return };
        let Some(rect) = self.rects.get(pane_id).cloned() else {
            return;
        };
        let insets = inst
            .insets
            .filter(|i| sane_insets(*i))
            .unwrap_or(FALLBACK_INSETS);
        let Some(layout) = compute_pane_layout(panel, &rect, insets, inst.occluded, inst.hole)
        else {
            return;
        };
        w32::set_region(
            hwnd,
            Some(layout.region.base),
            &layout.region.holes,
            &[],
            layout.region.radius,
        );
        if let Some(inst_mut) = self.instances.get_mut(pane_id) {
            inst_mut.region_spec = Some(layout.region);
        }
    }

    fn process_settle_regions(&mut self) {
        let now = Instant::now();
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let fired = if let Some(inst) = self.instances.get_mut(&id) {
                let mut count = 0usize;
                inst.settle_due.retain(|at| {
                    if *at <= now {
                        count += 1;
                        false
                    } else {
                        true
                    }
                });
                count
            } else {
                0
            };
            if fired > 0 {
                self.apply_region_only(&id);
            }
        }
    }

    fn region_matches(hwnd: isize, spec: &RegionSpec) -> bool {
        let Some(actual) = w32::window_region_box(hwnd) else {
            return false;
        };
        let base_matches = (actual.x - spec.base.x).abs() <= 2
            && (actual.y - spec.base.y).abs() <= 2
            && (actual.width - spec.base.width).abs() <= 2
            && (actual.height - spec.base.height).abs() <= 2;
        if !base_matches {
            return false;
        }
        for hole in &spec.holes {
            if hole.width < 2 || hole.height < 2 {
                continue;
            }
            let cx = hole.x + hole.width / 2;
            let cy = hole.y + hole.height / 2;
            if w32::point_in_window_region(hwnd, cx, cy) == Some(true) {
                return false;
            }
        }
        true
    }

    fn verify_one_pane(&mut self, pane_id: &str, panel: PanelGeometry) -> bool {
        let Some(inst) = self.instances.get(pane_id) else {
            return false;
        };
        let Some(hwnd) = inst.hwnd else {
            return false;
        };
        if !w32::is_window(hwnd) {
            if inst.status == InstanceStatus::Ready || inst.status == InstanceStatus::Suspended {
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.status = InstanceStatus::Failed;
                    inst_mut.hwnd = None;
                    inst_mut.error = Some("浏览器窗口已消失".into());
                }
                log_warn(format!("[watchdog] {pane_id} 的浏览器窗口消失，准备重建"));
                return true;
            }
            return false;
        }
        if inst.status == InstanceStatus::Suspended {
            if w32::is_window_visible(hwnd) {
                w32::show_window(hwnd, false);
            }
            return false;
        }
        if inst.status != InstanceStatus::Ready {
            return false;
        }

        let should_show =
            inst.desired_visible && !self.suppressed && !(inst.occluded && inst.hole.is_none());
        if !should_show {
            if w32::is_window_visible(hwnd) {
                w32::show_window(hwnd, false);
            }
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                inst_mut.shown = false;
            }
            return false;
        }
        if !w32::is_window_visible(hwnd) {
            self.apply_pane(pane_id);
            return false;
        }

        let mut need_move = false;
        if w32::window_has_frame(hwnd) {
            w32::strip_window_frame(hwnd);
            need_move = true;
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                if !inst_mut.frame_warned {
                    inst_mut.frame_warned = true;
                    log_warn(format!(
                        "[watchdog] {pane_id} 的原生窗口框架回来了，已再次摘除"
                    ));
                }
            }
        }

        let mut insets = self
            .instances
            .get(pane_id)
            .and_then(|i| i.insets)
            .filter(|i| sane_insets(*i))
            .unwrap_or(FALLBACK_INSETS);
        if let Some(native) = w32::chrome_content_insets(hwnd).filter(|i| sane_insets(*i)) {
            if !insets_close(native, insets) {
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.insets = Some(native);
                    if !inst_mut.drift_logged {
                        inst_mut.drift_logged = true;
                        log_warn(format!(
                            "[watchdog] {pane_id} 浏览器外壳厚度变化：{:?} → {:?}，重新定位",
                            insets, native
                        ));
                    }
                }
                insets = native;
                need_move = true;
            }
        }

        let Some(rect) = self.rects.get(pane_id).cloned() else {
            return false;
        };
        let inst = self.instances.get(pane_id).expect("checked");
        let occluded = inst.occluded;
        let hole = inst.hole;
        let Some(layout) = compute_pane_layout(panel, &rect, insets, occluded, hole) else {
            return false;
        };

        if !need_move {
            if let Some(current) = w32::get_window_rect(hwnd) {
                if (current.x - layout.window.x).abs() > 1
                    || (current.y - layout.window.y).abs() > 1
                    || (current.width - layout.window.width).abs() > 1
                    || (current.height - layout.window.height).abs() > 1
                {
                    need_move = true;
                    if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                        if !inst_mut.drift_logged {
                            inst_mut.drift_logged = true;
                            log_warn(format!(
                                "[watchdog] {pane_id} 窗口被外部移动/缩放（{}x{}@ {},{}），已摆回",
                                current.width, current.height, current.x, current.y
                            ));
                        }
                    }
                }
            }
        }

        if need_move {
            let now = Instant::now();
            let allow = if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                let rec = match inst_mut.reposition_guard {
                    Some(rec) if now.duration_since(rec.since) <= REPOSITION_WINDOW => rec,
                    _ => RepositionGuard {
                        since: now,
                        count: 0,
                    },
                };
                let next = RepositionGuard {
                    since: rec.since,
                    count: rec.count + 1,
                };
                inst_mut.reposition_guard = Some(next);
                if next.count > REPOSITION_LIMIT && !inst_mut.loop_warned {
                    inst_mut.loop_warned = true;
                    log_warn(format!(
                        "[watchdog] {pane_id} 在 5 秒内被外部改动超过 {REPOSITION_LIMIT} 次，停止反复摆位以免抖动"
                    ));
                }
                next.count <= REPOSITION_LIMIT
            } else {
                false
            };
            if allow {
                w32::move_window_no_clamp(
                    hwnd,
                    layout.window.x,
                    layout.window.y,
                    layout.window.width,
                    layout.window.height,
                );
                w32::set_region(
                    hwnd,
                    Some(layout.region.base),
                    &layout.region.holes,
                    &[],
                    layout.region.radius,
                );
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.region_spec = Some(layout.region);
                }
                if panel.topmost && w32::window_is_topmost(hwnd) == Some(false) {
                    w32::set_window_topmost(hwnd, true, (panel.hwnd != 0).then_some(panel.hwnd));
                }
            } else {
                w32::set_region(
                    hwnd,
                    Some(layout.region.base),
                    &layout.region.holes,
                    &[],
                    layout.region.radius,
                );
            }
            return false;
        }
        if let Some(inst_mut) = self.instances.get_mut(pane_id) {
            inst_mut.reposition_guard = None;
        }

        if w32::window_backdrop_is_painted(hwnd) {
            w32::disable_window_backdrop(hwnd);
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                if !inst_mut.backdrop_warned {
                    inst_mut.backdrop_warned = true;
                    log_warn(format!(
                        "[watchdog] {pane_id} 的系统背板又回来了，已再次关闭"
                    ));
                }
            }
        }

        let expected_topmost = panel.topmost;
        if let Some(actual) = w32::window_is_topmost(hwnd) {
            if actual != expected_topmost {
                w32::set_window_topmost(
                    hwnd,
                    expected_topmost,
                    if expected_topmost {
                        (panel.hwnd != 0).then_some(panel.hwnd)
                    } else {
                        None
                    },
                );
                if expected_topmost {
                    if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                        if !inst_mut.topmost_warned {
                            inst_mut.topmost_warned = true;
                            log_warn(format!(
                                "[watchdog] {pane_id} 掉出置顶带，已补回并插到面板下方"
                            ));
                        }
                    }
                }
            }
        }

        if !Self::region_matches(hwnd, &layout.region) {
            w32::set_region(
                hwnd,
                Some(layout.region.base),
                &layout.region.holes,
                &[],
                layout.region.radius,
            );
            if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                if !inst_mut.drift_logged {
                    inst_mut.drift_logged = true;
                    log_warn(format!(
                        "[watchdog] {pane_id} 的窗口可见区被外部改动，已重新施加"
                    ));
                }
                inst_mut.region_spec = Some(layout.region);
            }
        }
        false
    }

    fn verify_geometry(&mut self) -> bool {
        let Some(panel) = self.panel else {
            return false;
        };
        if panel.hwnd == 0 || !w32::is_window(panel.hwnd) || self.suppressed {
            return false;
        }

        let mut z_fixed = 0usize;
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        for id in &ids {
            let Some(inst) = self.instances.get(id) else {
                continue;
            };
            let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) else {
                continue;
            };
            if inst.shown && w32::window_is_above(hwnd, panel.hwnd) == Some(true) {
                w32::set_window_topmost(
                    hwnd,
                    panel.topmost,
                    (panel.hwnd != 0).then_some(panel.hwnd),
                );
                z_fixed += 1;
            }
        }
        if z_fixed > 0 {
            let now = Instant::now();
            if self
                .last_z_warn
                .map(|last| now.duration_since(last) >= Duration::from_secs(5))
                .unwrap_or(true)
            {
                self.last_z_warn = Some(now);
                log_warn(format!(
                    "[watchdog] {z_fixed} 个分格窗口跑到面板之上，已按回面板下方"
                ));
            }
        }

        let mut needs_sync = false;
        for id in ids {
            needs_sync |= self.verify_one_pane(&id, panel);
        }
        needs_sync
    }

    fn owns_window(&self, raw: isize) -> bool {
        if raw == 0 {
            return false;
        }
        if self.panel.map(|p| p.hwnd == raw).unwrap_or(false) {
            return true;
        }
        self.instances.values().any(|inst| inst.hwnd == Some(raw))
    }

    fn covers_monitor(frame: w32::Rect, monitor: w32::Rect) -> bool {
        let tol = 16;
        let min_w = (monitor.width as f64 * 0.95) as i32;
        let min_h = (monitor.height as f64 * 0.95) as i32;
        (frame.x - monitor.x).abs() <= tol
            && (frame.y - monitor.y).abs() <= tol
            && ((frame.x + frame.width) - (monitor.x + monitor.width)).abs() <= tol
            && ((frame.y + frame.height) - (monitor.y + monitor.height)).abs() <= tol
            && frame.width >= min_w
            && frame.height >= min_h
    }

    fn detect_fullscreen_mode(&self) -> FullscreenMode {
        if std::env::var("AIQUAD_FULLSCREEN_GATE")
            .map(|v| v == "0")
            .unwrap_or(false)
        {
            return FullscreenMode::None;
        }
        let q = w32::query_user_notification_state();
        if q == Some(3) {
            return FullscreenMode::Exclusive;
        }
        if matches!(q, Some(2) | Some(4)) {
            return FullscreenMode::Overlay;
        }

        let fg = w32::foreground_root_window();
        if fg == 0 || self.owns_window(fg) {
            return FullscreenMode::None;
        }
        let class = w32::window_class_name(fg);
        if matches!(
            class.as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
        ) {
            return FullscreenMode::None;
        }
        let Some(frame) =
            w32::window_extended_frame_bounds(fg).or_else(|| w32::get_window_rect(fg))
        else {
            return FullscreenMode::None;
        };
        let Some(monitor) = w32::monitor_rect_for_window(fg) else {
            return FullscreenMode::None;
        };
        if Self::covers_monitor(frame, monitor) {
            FullscreenMode::Overlay
        } else {
            FullscreenMode::None
        }
    }

    fn refresh_fullscreen_mode(&mut self, now: Instant) -> bool {
        if let Some(last) = self.fullscreen_probe_at {
            if now.duration_since(last) < Duration::from_millis(250) {
                return false;
            }
        }
        self.fullscreen_probe_at = Some(now);
        let next = self.detect_fullscreen_mode();
        if next == FullscreenMode::None && self.fullscreen_mode != FullscreenMode::None {
            self.fullscreen_none_streak = self.fullscreen_none_streak.saturating_add(1);
            if self.fullscreen_none_streak < 3 {
                return false;
            }
        } else {
            self.fullscreen_none_streak = 0;
        }
        if next == self.fullscreen_mode {
            return false;
        }
        let prev = self.fullscreen_mode;
        self.fullscreen_mode = next;
        if next == FullscreenMode::None {
            self.fullscreen_quiet_until = Some(now + Duration::from_millis(200));
            if !self.suppressed {
                self.apply_all();
                self.apply_panel_region();
            }
            log_info(format!(
                "[fullscreen] {} → none，恢复几何看门狗",
                prev.as_str()
            ));
        } else {
            self.fullscreen_quiet_until = Some(now + Duration::from_millis(800));
            log_info(format!(
                "[fullscreen] {} → {}，停止周期性窗口写入",
                prev.as_str(),
                next.as_str()
            ));
        }
        true
    }

    pub fn watchdog_tick(&mut self) -> WatchdogReport {
        let now = Instant::now();
        self.refresh_fullscreen_mode(now);
        let mode = self.fullscreen_mode;
        if mode != FullscreenMode::None {
            return WatchdogReport {
                needs_sync: false,
                fullscreen_mode: mode,
            };
        }
        if self
            .fullscreen_quiet_until
            .map(|until| now < until)
            .unwrap_or(false)
        {
            return WatchdogReport {
                needs_sync: false,
                fullscreen_mode: mode,
            };
        }

        let mut needs_sync = false;
        if self
            .last_claim_audit
            .map(|last| now.duration_since(last) >= CLAIM_AUDIT_INTERVAL)
            .unwrap_or(true)
        {
            self.last_claim_audit = Some(now);
            needs_sync |= self.audit_claims();
        }
        if !self.suppressed {
            self.process_settle_regions();
            needs_sync |= self.verify_geometry();
        }
        WatchdogReport {
            needs_sync,
            fullscreen_mode: mode,
        }
    }
}
impl BrowserManager {
    fn shared_alive(&mut self) -> bool {
        if let Some(pid) = self.shared_pid {
            if w32::process_alive(pid) {
                return true;
            }
        }
        self.shared_pid = None;
        false
    }

    fn is_expected_browser_exe(&self, exe: &str, known: &str) -> bool {
        if exe.is_empty() {
            return true;
        }
        let norm = normalize_path(exe);
        if !known.trim().is_empty() {
            return norm == normalize_path(known);
        }
        matches!(
            norm.rsplit('/').next().unwrap_or(""),
            "chrome.exe" | "msedge.exe"
        )
    }

    fn is_browser_exe(&self, exe: &str) -> bool {
        match self.browser_exe_path.as_deref() {
            Some(known) if !known.trim().is_empty() => self.is_expected_browser_exe(exe, known),
            _ => self.is_expected_browser_exe(exe, ""),
        }
    }

    /// 三态：Some(true)=命令行里的档案目录正是本格；Some(false)=明确不是；None=读不到。
    fn command_line_is_ours(&self, pid: u32, profile_dir: &Path) -> Option<bool> {
        let cl = w32::process_command_line(pid)?;
        let Some(dir) = command_line_user_data_dir(&cl) else {
            return Some(false);
        };
        let expected = profile_dir.to_string_lossy();
        Some(paths_equal(&dir, &expected))
    }

    fn claims_as_own_browser(
        &self,
        window: &w32::BrowserWindowInfo,
        browser: &BrowserInfo,
        profile_dir: &Path,
        spawn_at_ms: u64,
        shared: bool,
    ) -> bool {
        let exe = w32::process_image_path(window.pid);
        if !exe.is_empty() && !self.is_expected_browser_exe(&exe, &browser.exe_path) {
            return false;
        }
        if self.command_line_is_ours(window.pid, profile_dir) == Some(false) {
            return false;
        }
        if !shared && spawn_at_ms > 0 {
            if let Some(created) = w32::process_creation_time(window.pid) {
                if created.saturating_add(5000) < spawn_at_ms {
                    return false;
                }
            }
        }
        true
    }

    fn wait_new_window(
        &self,
        before: &HashSet<isize>,
        browser: &BrowserInfo,
        profile_dir: &Path,
        spawn_at_ms: u64,
        shared: bool,
    ) -> Option<w32::BrowserWindowInfo> {
        let deadline = Instant::now() + LAUNCH_WINDOW_TIMEOUT;
        let claimed: HashSet<isize> = self
            .instances
            .values()
            .filter_map(|inst| inst.hwnd)
            .collect();
        loop {
            let mut fresh: Vec<w32::BrowserWindowInfo> = w32::list_browser_windows()
                .into_iter()
                .filter(|w| !before.contains(&w.hwnd) && !claimed.contains(&w.hwnd))
                .filter(|w| {
                    self.claims_as_own_browser(w, browser, profile_dir, spawn_at_ms, shared)
                })
                .collect();
            if !fresh.is_empty() {
                fresh.sort_by(|a, b| {
                    let aa = i64::from(a.rect.width) * i64::from(a.rect.height);
                    let bb = i64::from(b.rect.width) * i64::from(b.rect.height);
                    bb.cmp(&aa)
                });
                let pick = fresh.remove(0);
                w32::show_window(pick.hwnd, false);
                thread::sleep(Duration::from_millis(600));
                if w32::is_window(pick.hwnd) {
                    return Some(pick);
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(80));
        }
    }

    fn profile_in_use(&self, profile_dir: &Path) -> bool {
        let me = std::process::id();
        w32::list_processes().into_iter().any(|proc_info| {
            proc_info.pid != me
                && self.is_browser_exe(&proc_info.image_path)
                && self.command_line_is_ours(proc_info.pid, profile_dir) == Some(true)
        })
    }

    fn release_foreign_window(&mut self, pane_id: &str, reason: &str) {
        let Some(inst) = self.instances.remove(pane_id) else {
            return;
        };
        if let Some(cdp) = &inst.cdp {
            cdp.close();
        }
        if let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) {
            w32::restore_claimed_window(hwnd, inst.original_style, inst.original_exstyle);
        }
        log_warn(format!(
            "[watchdog] 分格 {pane_id} {reason}，已恢复该窗口并准备重建"
        ));
    }

    fn audit_claims(&mut self) -> bool {
        if self.instances.is_empty() {
            return false;
        }
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        let mut needs_sync = false;
        for id in ids {
            let Some(inst) = self.instances.get(&id) else {
                continue;
            };
            let Some(hwnd) = inst.hwnd else {
                continue;
            };
            if !w32::is_window(hwnd) {
                if let Some(inst_mut) = self.instances.get_mut(&id) {
                    inst_mut.status = InstanceStatus::Failed;
                    inst_mut.hwnd = None;
                    inst_mut.error = Some("浏览器窗口已消失".into());
                }
                log_warn(format!("[watchdog] 分格 {id} 的窗口已不存在，准备重建"));
                needs_sync = true;
                continue;
            }
            let pid = w32::window_pid(hwnd);
            let exe = w32::process_image_path(pid);
            if exe.is_empty() {
                continue;
            }
            if !self.is_browser_exe(&exe) {
                self.release_foreign_window(&id, &format!("认到了非浏览器窗口（{exe}）"));
                needs_sync = true;
                continue;
            }
            let profile_dir = inst.profile_dir.clone();
            if self.command_line_is_ours(pid, &profile_dir) == Some(false) {
                self.release_foreign_window(&id, "认到了同 exe 但不属于本应用档案的窗口");
                needs_sync = true;
            }
        }
        needs_sync
    }

    pub fn launch(
        &mut self,
        pane_id: &str,
        browser: &BrowserInfo,
        ai: &AiService,
        config: &AppConfig,
    ) -> Result<ManagedInstance, String> {
        if let Some(existing) = self.instances.get(pane_id) {
            let window_ok = existing.hwnd.map(w32::is_window).unwrap_or(false);
            if existing.status == InstanceStatus::Ready && window_ok && existing.ai_id == ai.id {
                let clone = existing.clone();
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.desired_visible = true;
                }
                self.apply_pane(pane_id);
                return Ok(clone);
            }
            if existing.status == InstanceStatus::Ready
                && window_ok
                && existing.shared
                && config.shared_session
            {
                if let Some(cdp) = existing.cdp.clone() {
                    let hosts = site_hosts_from_urls(config.ai_list.iter().map(|s| s.url.as_str()));
                    let hooked = cdp.install_external_link_hook(hosts);
                    if !hooked {
                        log_warn(format!("[cdp] {pane_id} 换站点后链接拦截器未确认"));
                    }
                    if cdp.navigate(&ai.url).is_ok() {
                        if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                            inst_mut.ai_id = ai.id.clone();
                            inst_mut.url = ai.url.clone();
                            inst_mut.desired_visible = true;
                            inst_mut.error = None;
                        }
                        log_info(format!(
                            "[instance] {pane_id} 共享会话内直接切换到 {}",
                            ai.id
                        ));
                        self.apply_pane(pane_id);
                        return Ok(self.instances.get(pane_id).expect("checked").clone());
                    }
                }
            }
        }

        // 同一格要重建时先优雅关旧窗口，避免 Chrome 认为档案仍在使用中。
        self.close_pane(pane_id);

        let shared = config.shared_session;
        let profile_dir = if shared {
            self.profiles_root.join(SHARED_DIR_NAME)
        } else {
            self.profiles_root
                .join(format!("{}_{}", slug(&ai.id), pane_id))
        };

        self.instances.insert(
            pane_id.to_string(),
            ManagedInstance::with_defaults(
                pane_id,
                ai,
                shared,
                profile_dir.clone(),
                InstanceStatus::Starting,
                None,
            ),
        );

        let shared_live = shared && self.shared_alive();
        if !shared_live {
            if self.profile_in_use(&profile_dir) {
                log_warn(format!(
                    "[profile] {} 仍被浏览器进程占用，跳过 Local State/Preferences 改写",
                    profile_dir.display()
                ));
            } else if let Err(err) = prepare_profile(&profile_dir) {
                log_warn(format!("[profile] 准备档案失败（继续启动）：{err}"));
            }
        }

        let live_port = if shared_live {
            self.shared_port
                .or_else(|| read_devtools_port(&self.profiles_root.join(SHARED_DIR_NAME)))
        } else {
            None
        };
        let before_targets: HashSet<String> = live_port
            .map(|port| {
                list_page_targets(port)
                    .into_iter()
                    .map(|target| target.id)
                    .collect()
            })
            .unwrap_or_default();
        let before: HashSet<isize> = w32::list_browser_windows()
            .into_iter()
            .map(|w| w.hwnd)
            .collect();
        let args = build_browser_args(ai, &profile_dir, shared, config);
        let spawn_at_ms = now_ms();
        let spawn_result = Command::new(&browser.exe_path)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        if let Err(err) = spawn_result {
            let msg = format!("启动浏览器失败（{}）：{err}", browser.exe_path);
            if let Some(inst) = self.instances.get_mut(pane_id) {
                inst.status = InstanceStatus::Failed;
                inst.error = Some(msg.clone());
            }
            log_error(format!("[instance] {pane_id} {msg}"));
            return Err(msg);
        }

        let Some(win) = self.wait_new_window(&before, browser, &profile_dir, spawn_at_ms, shared)
        else {
            let msg = "未找到浏览器窗口（30 秒超时）".to_string();
            if let Some(inst) = self.instances.get_mut(pane_id) {
                inst.status = InstanceStatus::Failed;
                inst.error = Some(msg.clone());
            }
            log_error(format!("[instance] {pane_id} {msg}"));
            return Err(msg);
        };

        let styles = w32::window_styles(win.hwnd);
        self.browser_exe_path = Some(browser.exe_path.clone());
        if shared {
            self.shared_pid = Some(win.pid);
        }
        if let Some(inst) = self.instances.get_mut(pane_id) {
            inst.pid = Some(win.pid);
            inst.hwnd = Some(win.hwnd);
            inst.original_style = styles.map(|s| s.0);
            inst.original_exstyle = styles.map(|s| s.1);
            inst.status = InstanceStatus::Ready;
            inst.error = None;
        }

        w32::make_tool_window(win.hwnd, false);
        w32::disable_window_backdrop(win.hwnd);
        w32::strip_window_frame(win.hwnd);
        w32::show_window(win.hwnd, false);

        let port = if shared {
            let port =
                live_port.or_else(|| wait_for_devtools_port(&profile_dir, Duration::from_secs(15)));
            if let Some(value) = port {
                self.shared_port = Some(value);
            }
            port
        } else {
            wait_for_devtools_port(&profile_dir, Duration::from_secs(15))
        };

        let mut target_id = None;
        let mut cdp_session = None;
        if let Some(port) = port {
            let taken: HashSet<String> = self
                .instances
                .iter()
                .filter(|(id, _)| id.as_str() != pane_id)
                .filter_map(|(_, inst)| inst.target_id.clone())
                .collect();
            let want_host = host_of_url(&ai.url);
            if let Some(target) = wait_for_cdp_target(
                port,
                &before_targets,
                &taken,
                &want_host,
                Duration::from_secs(15),
            ) {
                let site_hosts =
                    site_hosts_from_urls(config.ai_list.iter().map(|service| service.url.as_str()));
                for attempt in 0..3 {
                    match CdpSession::connect(&target.web_socket_debugger_url) {
                        Ok(cdp) => {
                            if !cdp.install_external_link_hook(site_hosts.clone()) {
                                log_warn(format!(
                                    "[cdp] {pane_id} 链接拦截器未确认，继续使用浏览器"
                                ));
                            }
                            target_id = Some(target.id.clone());
                            cdp_session = Some(Arc::new(cdp));
                            break;
                        }
                        Err(err) => {
                            if attempt == 2 {
                                log_warn(format!("[cdp] {pane_id} 连接失败：{err}"));
                            } else {
                                thread::sleep(Duration::from_millis(200));
                            }
                        }
                    }
                }
            } else {
                log_warn(format!("[cdp] {pane_id} 未找到对应页面目标"));
            }
        } else {
            log_warn(format!("[cdp] {pane_id} 未找到 DevToolsActivePort"));
        }

        if let Some(inst) = self.instances.get_mut(pane_id) {
            inst.port = port;
            inst.target_id = target_id;
            inst.cdp = cdp_session;
        }

        self.apply_pane(pane_id);
        self.apply_panel_region();
        log_info(format!(
            "[instance] {pane_id} 已启动 {}（pid={} hwnd=0x{:x} shared={}）",
            ai.id, win.pid, win.hwnd, shared
        ));
        Ok(self.instances.get(pane_id).expect("just inserted").clone())
    }

    pub fn sync_instances(
        &mut self,
        browser: Option<&BrowserInfo>,
        config: &AppConfig,
    ) -> Result<Vec<InstanceSummary>, String> {
        let visible = visible_pane_ids(&config.layout);

        for pane_id in &visible {
            let Some(pane) = config.panes.iter().find(|p| p.id == *pane_id) else {
                continue;
            };
            let Some(ai) = config
                .ai_list
                .iter()
                .find(|a| a.id == pane.ai_id)
                .or_else(|| config.ai_list.first())
            else {
                continue;
            };
            let needs_launch = match self.instances.get(*pane_id) {
                Some(inst) => {
                    inst.ai_id != ai.id
                        || inst.status == InstanceStatus::Failed
                        || !inst.hwnd.map(w32::is_window).unwrap_or(false)
                }
                None => true,
            };
            if needs_launch {
                let Some(browser) = browser else {
                    let msg = "未检测到 Chrome / Edge，请安装或指定路径".to_string();
                    self.instances.insert(
                        (*pane_id).to_string(),
                        ManagedInstance::with_defaults(
                            pane_id,
                            ai,
                            config.shared_session,
                            self.profiles_root.clone(),
                            InstanceStatus::Failed,
                            Some(msg.clone()),
                        ),
                    );
                    continue;
                };
                if let Err(err) = self.launch(pane_id, browser, ai, config) {
                    log_warn(format!("[instance] {pane_id} 启动失败：{err}"));
                }
            }
        }

        let now = Instant::now();
        let visible_set: HashSet<&str> = visible.iter().copied().collect();
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        for id in &ids {
            let is_visible = visible_set.contains(id.as_str());
            if let Some(inst) = self.instances.get_mut(id) {
                inst.desired_visible = is_visible;
                if is_visible {
                    inst.hidden_since = None;
                } else if inst.hidden_since.is_none() {
                    inst.hidden_since = Some(now);
                }
            }
        }

        for id in &visible {
            self.resume_instance(id);
        }
        self.apply_all();
        for id in ids {
            let visible_now = visible_set.contains(id.as_str());
            if !visible_now {
                if config.hibernate_background {
                    self.suspend_instance(&id);
                } else {
                    self.resume_instance(&id);
                }
            }
        }
        self.apply_panel_region();
        Ok(self.list())
    }

    fn suspend_instance(&mut self, pane_id: &str) {
        let Some(inst) = self.instances.get(pane_id) else {
            return;
        };
        if inst.status != InstanceStatus::Ready {
            return;
        }
        let hwnd = inst.hwnd;
        let shared = inst.shared;
        let pid = inst.pid;
        let cdp = inst.cdp.clone();
        if let Some(hwnd) = hwnd.filter(|h| w32::is_window(*h)) {
            if w32::is_window_visible(hwnd) {
                w32::show_window(hwnd, false);
            }
        }
        if let Some(inst_mut) = self.instances.get_mut(pane_id) {
            inst_mut.shown = false;
        }

        if shared {
            if let Some(cdp) = cdp {
                if cdp.set_web_lifecycle_state("frozen") {
                    if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                        inst_mut.status = InstanceStatus::Suspended;
                        inst_mut.suspend_mode = Some(SuspendMode::Page);
                    }
                    log_info(format!("[hibernate] {pane_id} 页面已冻结"));
                }
            }
        } else if let Some(pid) = pid {
            if w32::suspend_process(pid) {
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.status = InstanceStatus::Suspended;
                    inst_mut.suspend_mode = Some(SuspendMode::Process);
                }
                log_info(format!(
                    "[hibernate] {pane_id} 浏览器进程已挂起（pid={pid}）"
                ));
            }
        }
    }

    fn resume_instance(&mut self, pane_id: &str) {
        let Some(inst) = self.instances.get(pane_id) else {
            return;
        };
        if inst.status != InstanceStatus::Suspended {
            return;
        }
        let mode = inst.suspend_mode;
        let pid = inst.pid;
        let cdp = inst.cdp.clone();
        match mode {
            Some(SuspendMode::Page) => {
                let ok = cdp
                    .as_ref()
                    .map(|c| c.set_web_lifecycle_state("active"))
                    .unwrap_or(true);
                if ok {
                    if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                        inst_mut.status = InstanceStatus::Ready;
                        inst_mut.suspend_mode = None;
                    }
                    log_info(format!("[hibernate] {pane_id} 页面已恢复"));
                } else {
                    log_warn(format!("[hibernate] {pane_id} 页面恢复失败"));
                }
            }
            Some(SuspendMode::Process) => {
                if pid.map(w32::resume_process).unwrap_or(false) {
                    if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                        inst_mut.status = InstanceStatus::Ready;
                        inst_mut.suspend_mode = None;
                    }
                    log_info(format!("[hibernate] {pane_id} 浏览器进程已恢复"));
                } else {
                    log_warn(format!("[hibernate] {pane_id} 浏览器进程恢复失败"));
                }
            }
            None => {
                if let Some(inst_mut) = self.instances.get_mut(pane_id) {
                    inst_mut.status = InstanceStatus::Ready;
                }
            }
        }
    }

    pub fn cleanup_idle_panes(&mut self, timeout: Duration) -> Vec<String> {
        let now = Instant::now();
        let mut expired: Vec<String> = self
            .instances
            .iter()
            .filter(|(_, inst)| {
                !inst.desired_visible
                    && inst.status != InstanceStatus::Starting
                    && inst
                        .hidden_since
                        .map(|since| now.duration_since(since) >= timeout)
                        .unwrap_or(false)
            })
            .map(|(id, _)| id.clone())
            .collect();
        expired.sort();
        let mut closed = Vec::new();
        for id in expired {
            self.close_pane(&id);
            closed.push(id);
        }
        closed
    }

    pub fn focus(&self, pane_id: &str) {
        if let Some(inst) = self.instances.get(pane_id) {
            if let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) {
                w32::focus_window(hwnd);
            }
            if let Some(cdp) = inst.cdp.clone() {
                thread::spawn(move || {
                    let _ = cdp.focus_input();
                });
            }
        }
    }

    pub fn focus_first_input(&self) -> bool {
        let mut ids: Vec<&String> = self.instances.keys().collect();
        ids.sort();
        for id in ids {
            let Some(inst) = self.instances.get(id) else {
                continue;
            };
            if inst.status == InstanceStatus::Ready && inst.desired_visible {
                if let Some(cdp) = inst.cdp.clone() {
                    thread::spawn(move || {
                        let _ = cdp.focus_input();
                    });
                    return true;
                }
            }
        }
        false
    }

    pub fn reload(&self, pane_id: &str) -> Result<(), String> {
        let inst = self
            .instances
            .get(pane_id)
            .ok_or_else(|| "分格不存在".to_string())?;
        let cdp = inst
            .cdp
            .as_ref()
            .ok_or_else(|| "该分格尚未连接 CDP".to_string())?;
        cdp.reload()
    }

    pub fn cdp_snapshots(&self) -> Vec<CdpSnapshot> {
        let mut ids: Vec<String> = self.instances.keys().cloned().collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|id| {
                let inst = self.instances.get(&id)?;
                let port = inst.port?;
                Some(CdpSnapshot {
                    pane_id: id,
                    url: inst.url.clone(),
                    port,
                    pid: inst.pid,
                    target_id: inst.target_id.clone(),
                    cdp: inst.cdp.clone(),
                })
            })
            .collect()
    }

    pub fn replace_cdp(
        &mut self,
        pane_id: &str,
        expected_pid: Option<u32>,
        old_target_id: Option<&str>,
        new_target_id: String,
        new_cdp: Arc<CdpSession>,
    ) -> bool {
        let Some(inst) = self.instances.get_mut(pane_id) else {
            return false;
        };
        if inst.pid != expected_pid {
            return false;
        }
        if let Some(old) = old_target_id {
            if inst.target_id.as_deref() != Some(old) {
                return false;
            }
        }
        if let Some(old_cdp) = inst.cdp.replace(new_cdp) {
            old_cdp.close();
        }
        inst.target_id = Some(new_target_id);
        true
    }

    pub fn close_pane(&mut self, pane_id: &str) {
        self.resume_instance(pane_id);
        if let Some(old) = self.instances.remove(pane_id) {
            if let Some(cdp) = &old.cdp {
                cdp.close();
            }
            let pid = old.pid;
            if let Some(hwnd) = old.hwnd.filter(|h| w32::is_window(*h)) {
                w32::post_close(hwnd);
            }
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                let window_gone = old.hwnd.map(|h| !w32::is_window(h)).unwrap_or(true);
                let process_gone =
                    old.shared || pid.map(|p| !w32::process_alive(p)).unwrap_or(true);
                if (window_gone && process_gone) || Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        if self.instances.is_empty() {
            self.shared_pid = None;
            self.shared_port = None;
        }
        self.apply_panel_region();
    }

    /// 退出前恢复被挂起的进程并优雅关闭所有浏览器窗口：WM_CLOSE + 最长等待落盘。
    /// 绝不用映像名强杀；共享页面的 lifecycle 不需要在关机路径里等待 CDP 往返。
    pub fn shutdown_all_blocking(&mut self, timeout_ms: u64) -> bool {
        let ids: Vec<String> = self.instances.keys().cloned().collect();
        for id in ids {
            let Some(inst) = self.instances.get_mut(&id) else {
                continue;
            };
            if inst.status == InstanceStatus::Suspended {
                if inst.suspend_mode == Some(SuspendMode::Process) {
                    if let Some(pid) = inst.pid {
                        w32::resume_process(pid);
                    }
                }
                inst.status = InstanceStatus::Ready;
                inst.suspend_mode = None;
            }
        }

        let cdp_sessions: Vec<Arc<CdpSession>> = self
            .instances
            .values()
            .filter_map(|i| i.cdp.clone())
            .collect();
        for cdp in cdp_sessions {
            cdp.close();
        }
        let hwnds: Vec<isize> = self
            .instances
            .values()
            .filter_map(|i| i.hwnd)
            .filter(|h| w32::is_window(*h))
            .collect();
        let mut pids: Vec<u32> = self.instances.values().filter_map(|i| i.pid).collect();
        pids.sort_unstable();
        pids.dedup();
        for hwnd in &hwnds {
            w32::post_close(*hwnd);
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            let windows_closed = hwnds.iter().all(|h| !w32::is_window(*h));
            let processes_closed = pids.iter().all(|pid| !w32::process_alive(*pid));
            if windows_closed && processes_closed {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let all_windows = hwnds.iter().all(|h| !w32::is_window(*h));
        let all_processes = pids.iter().all(|pid| !w32::process_alive(*pid));
        if !all_windows || !all_processes {
            log_warn(format!(
                "[shutdown] 等待 {timeout_ms}ms 后窗口关闭={all_windows} 进程退出={all_processes}；按约定不强杀"
            ));
        }
        self.instances.clear();
        self.shared_pid = None;
        self.shared_port = None;
        all_windows && all_processes
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_args_keep_login_compatible_flags() {
        let mut cfg = aiquad_core::default_config_value();
        cfg["sharedSession"] = serde_json::json!(true);
        let mut store = aiquad_core::ConfigStore::open_file(
            std::env::temp_dir().join(format!("aiquad-launch-config-{}.json", std::process::id())),
        )
        .unwrap();
        let _ = store.update(cfg);
        let cfg = store.typed();
        let ai = &cfg.ai_list[5]; // deepseek
        let args = build_browser_args(ai, Path::new(r"D:\profiles\shared"), true, &cfg);
        assert!(args
            .iter()
            .any(|a| a == r"--user-data-dir=D:\profiles\shared"));
        assert!(args.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(args
            .iter()
            .any(|a| a == "--disable-blink-features=AutomationControlled"));
        assert!(args.iter().any(|a| a == "--test-type"));
        assert!(args.iter().any(|a| a == "--new-window"));
        assert!(!args.iter().any(|a| a.starts_with("--app=")));
        assert!(args.iter().any(|a| a == &ai.url));
    }

    #[test]
    fn visible_panes_follow_layout() {
        assert_eq!(visible_pane_ids("1"), vec!["p1"]);
        assert_eq!(visible_pane_ids("2"), vec!["p1", "p2"]);
        assert_eq!(visible_pane_ids("4"), vec!["p1", "p2", "p3", "p4"]);
    }

    #[test]
    fn slug_keeps_safe_chars_and_limits_length() {
        assert_eq!(slug("custom_ai-1"), "custom_ai-1");
        assert_eq!(slug("a/b:c"), "a_b_c");
        assert_eq!(slug(""), "ai");
    }

    #[test]
    fn pane_layout_scales_insets_anchor_and_doc_hole() {
        let panel = PanelGeometry {
            x: 100,
            y: 50,
            width: 700,
            height: 1000,
            scale: 1.25,
            hwnd: 1,
            topmost: true,
        };
        let rect = PaneRect {
            pane_id: "p1".into(),
            x: 0,
            y: 0,
            width: 400,
            height: 300,
            anchor: Some(Rect {
                x: 10,
                y: 20,
                width: 100,
                height: 40,
            }),
            hole: None,
        };
        let insets = w32::Insets {
            left: 6,
            top: 90,
            right: 7,
            bottom: 8,
        };
        let layout = compute_pane_layout(panel, &rect, insets, false, None).unwrap();
        assert_eq!(layout.window.x, 94);
        assert_eq!(layout.window.y, -40);
        assert_eq!(layout.window.width, 513);
        assert_eq!(layout.window.height, 473);
        assert_eq!(layout.region.base.x, 6);
        assert_eq!(layout.region.base.y, 90);
        assert_eq!(layout.region.base.width, 500);
        assert_eq!(layout.region.base.height, 375);
        assert_eq!(layout.region.holes.len(), 1);
        assert_eq!(layout.region.holes[0].x, 19);
        assert_eq!(layout.region.holes[0].y, 115);
        assert_eq!(layout.region.holes[0].width, 125);
        assert_eq!(layout.region.holes[0].height, 50);
    }

    #[test]
    fn fullscreen_geometry_does_not_treat_maximized_as_fullscreen() {
        let monitor = w32::Rect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let full = w32::Rect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let maximized = w32::Rect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1387,
        };
        assert!(BrowserManager::covers_monitor(full, monitor));
        assert!(!BrowserManager::covers_monitor(maximized, monitor));
    }

    #[test]
    fn normalized_paths_compare_case_insensitively() {
        assert_eq!(
            normalize_path(r"C:\Users\Test\Profiles\Shared\"),
            normalize_path("c:/users/test/profiles/shared")
        );
    }
}
