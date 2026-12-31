use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use aiquad_core::{AiService, AppConfig, PaneRect, Rect};
use aiquad_win32 as w32;
use serde::{Deserialize, Serialize};

use crate::cdp::{
    host_of_url, list_page_targets, read_devtools_port, site_hosts_from_urls, CdpSession, CdpTarget,
};
use crate::detect::BrowserInfo;
use crate::profile::prepare_profile;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceStatus {
    Idle,
    Starting,
    Ready,
    Failed,
    Suspended,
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
}

#[derive(Debug, Clone, Copy)]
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
        let fresh_free = |t: &&CdpTarget| !before_ids.contains(&t.id) && !taken_ids.contains(&t.id);

        if let Some(t) = targets
            .iter()
            .find(|t| fresh_free(t) && host_of_url(&t.url) == want_host)
        {
            return Some(t.clone());
        }
        if let Some(t) = targets.iter().find(fresh_free) {
            return Some(t.clone());
        }

        if before_ids.is_empty() {
            if let Some(t) = targets
                .iter()
                .find(|t| !taken_ids.contains(&t.id) && host_of_url(&t.url) == want_host)
            {
                return Some(t.clone());
            }
            if let Some(t) = targets.iter().find(|t| !taken_ids.contains(&t.id)) {
                return Some(t.clone());
            }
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
        }
    }

    pub fn profiles_root(&self) -> &Path {
        &self.profiles_root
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
        self.panel = Some(panel);
        self.apply_all();
        self.apply_panel_region();
    }

    pub fn set_rects(&mut self, rects: Vec<PaneRect>) {
        self.rects.clear();
        for rect in rects {
            self.rects.insert(rect.pane_id.clone(), rect);
        }
        self.apply_all();
        self.apply_panel_region();
    }

    pub fn set_passthrough(&mut self, through: bool) {
        self.passthrough = through;
        self.apply_panel_region();
    }

    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
        self.apply_all();
    }

    pub fn set_occluded(&mut self, pane_id: &str, on: bool, hole: Option<Rect>) {
        if let Some(inst) = self.instances.get_mut(pane_id) {
            inst.occluded = on;
            inst.hole = if on { hole } else { None };
        }
        self.apply_pane(pane_id);
        self.apply_panel_region();
    }

    pub fn apply_all(&mut self) {
        let ids: Vec<String> = self.instances.keys().cloned().collect();
        for id in ids {
            self.apply_pane(&id);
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
        let mut holes = Vec::new();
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
        let Some(inst) = self.instances.get(pane_id) else {
            return;
        };
        let Some(hwnd) = inst.hwnd.filter(|h| w32::is_window(*h)) else {
            return;
        };
        let suppressed = self.suppressed;
        if !inst.desired_visible || suppressed {
            w32::show_window(hwnd, false);
            return;
        }
        let Some(panel) = self.panel else { return };
        let Some(rect) = self.rects.get(pane_id).cloned() else {
            w32::show_window(hwnd, false);
            return;
        };

        w32::make_tool_window(hwnd, false);
        w32::strip_window_frame(hwnd);

        let stored_insets = inst.insets;
        let occluded = inst.occluded;
        let hole = inst.hole;
        let mut insets = w32::chrome_content_insets(hwnd).filter(|i| sane_insets(*i));
        if insets.is_none() {
            insets = stored_insets.filter(|i| sane_insets(*i));
        }
        let ins = insets.unwrap_or(FALLBACK_INSETS);
        if let Some(inst_mut) = self.instances.get_mut(pane_id) {
            inst_mut.insets = Some(ins);
        }

        let scale = panel.scale.max(0.1);
        let page_x = panel.x + (rect.x as f64 * scale).round() as i32;
        let page_y = panel.y + (rect.y as f64 * scale).round() as i32;
        let page_w = ((rect.width as f64 * scale).round() as i32).max(1);
        let page_h = ((rect.height as f64 * scale).round() as i32).max(1);

        let x = page_x - ins.left;
        let y = page_y - ins.top;
        let w = page_w + ins.left + ins.right;
        let h = page_h + ins.top + ins.bottom;

        let mut subtract = Vec::new();
        if let Some(anchor) = rect.anchor {
            let aw = (anchor.width as f64 * scale).round() as i32;
            let ah = (anchor.height as f64 * scale).round() as i32;
            if aw >= 2 && ah >= 2 {
                subtract.push(w32::Rect {
                    x: ins.left + (anchor.x as f64 * scale).round() as i32,
                    y: ins.top + (anchor.y as f64 * scale).round() as i32,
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
                    subtract.push(w32::Rect {
                        x: ins.left + (hole.x as f64 * scale).round() as i32,
                        y: ins.top + (hole.y as f64 * scale).round() as i32,
                        width: hw,
                        height: hh,
                    });
                }
            }
        }

        let page_region = w32::Rect {
            x: ins.left,
            y: ins.top,
            width: page_w,
            height: page_h,
        };
        w32::set_region(
            hwnd,
            Some(page_region),
            &subtract,
            &[],
            (PANE_RADIUS as f64 * scale).round() as i32,
        );
        w32::place_window(
            hwnd,
            x,
            y,
            w,
            h,
            panel.topmost,
            (panel.hwnd != 0).then_some(panel.hwnd),
            true,
        );
    }

    fn shared_alive(&mut self) -> bool {
        if let Some(pid) = self.shared_pid {
            if w32::process_alive(pid) {
                return true;
            }
        }
        self.shared_pid = None;
        false
    }

    fn wait_new_window(
        before: &HashSet<isize>,
        prefer_pid: Option<u32>,
    ) -> Option<w32::BrowserWindowInfo> {
        let deadline = Instant::now() + LAUNCH_WINDOW_TIMEOUT;
        loop {
            let windows = w32::list_browser_windows();
            let fresh: Vec<&w32::BrowserWindowInfo> = windows
                .iter()
                .filter(|w| !before.contains(&w.hwnd))
                .collect();
            if let Some(pid) = prefer_pid {
                if let Some(hit) = fresh.iter().find(|w| w.pid == pid) {
                    return Some((*hit).clone());
                }
            }
            if let Some(hit) = fresh.first() {
                return Some((*hit).clone());
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn launch(
        &mut self,
        pane_id: &str,
        browser: &BrowserInfo,
        ai: &AiService,
        config: &AppConfig,
    ) -> Result<ManagedInstance, String> {
        if let Some(existing) = self.instances.get(pane_id) {
            let usable = existing.status == InstanceStatus::Ready
                && existing.ai_id == ai.id
                && existing.hwnd.map(w32::is_window).unwrap_or(false);
            if usable {
                let inst = self.instances.get_mut(pane_id).expect("checked");
                inst.desired_visible = true;
                let clone = inst.clone();
                self.apply_pane(pane_id);
                return Ok(clone);
            }
        }

        // 同一格要重建时先优雅关旧窗口，避免 Chrome 认为档案仍在使用中。
        if let Some(old) = self.instances.remove(pane_id) {
            if let Some(cdp) = &old.cdp {
                cdp.close();
            }
            if let Some(hwnd) = old.hwnd.filter(|h| w32::is_window(*h)) {
                w32::post_close(hwnd);
                let deadline = Instant::now() + Duration::from_secs(4);
                while w32::is_window(hwnd) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }

        let shared = config.shared_session;
        let profile_dir = if shared {
            self.profiles_root.join(SHARED_DIR_NAME)
        } else {
            self.profiles_root
                .join(format!("{}_{}", slug(&ai.id), pane_id))
        };

        let inst = ManagedInstance {
            pane_id: pane_id.to_string(),
            ai_id: ai.id.clone(),
            url: ai.url.clone(),
            status: InstanceStatus::Starting,
            pid: None,
            hwnd: None,
            shared,
            profile_dir: profile_dir.clone(),
            error: None,
            desired_visible: true,
            occluded: false,
            hole: None,
            insets: None,
            port: None,
            target_id: None,
            cdp: None,
        };
        self.instances.insert(pane_id.to_string(), inst);

        let shared_live = shared && self.shared_alive();
        if !shared_live {
            let _ = prepare_profile(&profile_dir);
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
            return Err(msg);
        }

        let prefer_pid = if shared_live { self.shared_pid } else { None };
        let Some(win) = Self::wait_new_window(&before, prefer_pid) else {
            let msg = "未找到浏览器窗口（30 秒超时）".to_string();
            if let Some(inst) = self.instances.get_mut(pane_id) {
                inst.status = InstanceStatus::Failed;
                inst.error = Some(msg.clone());
            }
            return Err(msg);
        };

        if shared {
            self.shared_pid = Some(win.pid);
        }
        if let Some(inst) = self.instances.get_mut(pane_id) {
            inst.pid = Some(win.pid);
            inst.hwnd = Some(win.hwnd);
            inst.status = InstanceStatus::Ready;
            inst.error = None;
        }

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
                                eprintln!("[cdp] {pane_id} 链接拦截器未确认，继续使用浏览器");
                            }
                            target_id = Some(target.id.clone());
                            cdp_session = Some(Arc::new(cdp));
                            break;
                        }
                        Err(err) => {
                            if attempt == 2 {
                                eprintln!("[cdp] {pane_id} 连接失败：{err}");
                            } else {
                                thread::sleep(Duration::from_millis(200));
                            }
                        }
                    }
                }
            } else {
                eprintln!("[cdp] {pane_id} 未找到对应页面目标");
            }
        } else {
            eprintln!("[cdp] {pane_id} 未找到 DevToolsActivePort");
        }

        if let Some(inst) = self.instances.get_mut(pane_id) {
            inst.port = port;
            inst.target_id = target_id;
            inst.cdp = cdp_session;
        }

        self.apply_pane(pane_id);
        self.apply_panel_region();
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
                    inst.status != InstanceStatus::Ready
                        || inst.ai_id != ai.id
                        || !inst.hwnd.map(w32::is_window).unwrap_or(false)
                }
                None => true,
            };
            if needs_launch {
                let Some(browser) = browser else {
                    let msg = "未检测到 Chrome / Edge，请安装或指定路径".to_string();
                    self.instances.insert(
                        (*pane_id).to_string(),
                        ManagedInstance {
                            pane_id: (*pane_id).to_string(),
                            ai_id: ai.id.clone(),
                            url: ai.url.clone(),
                            status: InstanceStatus::Failed,
                            pid: None,
                            hwnd: None,
                            shared: config.shared_session,
                            profile_dir: self.profiles_root.clone(),
                            error: Some(msg.clone()),
                            desired_visible: true,
                            occluded: false,
                            hole: None,
                            insets: None,
                            port: None,
                            target_id: None,
                            cdp: None,
                        },
                    );
                    continue;
                };
                let _ = self.launch(pane_id, browser, ai, config);
            }
        }

        for (pane_id, inst) in self.instances.iter_mut() {
            inst.desired_visible = visible.contains(&pane_id.as_str());
        }
        self.apply_all();
        self.apply_panel_region();
        Ok(self.list())
    }

    pub fn focus(&self, pane_id: &str) {
        if let Some(hwnd) = self.instances.get(pane_id).and_then(|i| i.hwnd) {
            w32::focus_window(hwnd);
        }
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

    pub fn close_pane(&mut self, pane_id: &str) {
        if let Some(old) = self.instances.remove(pane_id) {
            if let Some(cdp) = &old.cdp {
                cdp.close();
            }
            if let Some(hwnd) = old.hwnd.filter(|h| w32::is_window(*h)) {
                w32::post_close(hwnd);
                let deadline = Instant::now() + Duration::from_secs(4);
                while w32::is_window(hwnd) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        if self.instances.is_empty() {
            self.shared_pid = None;
            self.shared_port = None;
        }
        self.apply_panel_region();
    }

    /// 退出前优雅关闭所有浏览器窗口：WM_CLOSE + 最长等待落盘。绝不用映像名强杀。
    pub fn shutdown_all_blocking(&mut self, timeout_ms: u64) -> bool {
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
        for hwnd in &hwnds {
            w32::post_close(*hwnd);
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            if hwnds.iter().all(|h| !w32::is_window(*h)) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let all_closed = hwnds.iter().all(|h| !w32::is_window(*h));
        self.instances.clear();
        self.shared_pid = None;
        self.shared_port = None;
        all_closed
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
}
