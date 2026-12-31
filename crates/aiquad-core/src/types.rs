use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfig {
    #[serde(default = "default_proxy_mode")]
    pub mode: String,
    #[serde(rename = "type", default = "default_proxy_type")]
    pub proxy_type: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: Value,
    #[serde(default)]
    pub bypass_list: String,
    #[serde(default)]
    pub system_server: Option<String>,
    #[serde(default)]
    pub system_type: Option<String>,
}

fn default_proxy_mode() -> String {
    "system".into()
}
fn default_proxy_type() -> String {
    "http".into()
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mode: default_proxy_mode(),
            proxy_type: default_proxy_type(),
            host: String::new(),
            port: Value::String(String::new()),
            bypass_list: String::new(),
            system_server: None,
            system_type: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiService {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub logo: String,
    #[serde(default = "default_ai_proxy_mode")]
    pub proxy_mode: String,
    #[serde(default)]
    pub proxy: Option<ProxyConfig>,
    #[serde(default)]
    pub builtin: Option<bool>,
    #[serde(default)]
    pub hidden: Option<bool>,
}

fn default_category() -> String {
    "cn".into()
}
fn default_ai_proxy_mode() -> String {
    "global".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneState {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub ai_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutConfig {
    #[serde(default)]
    pub toggle_float: String,
    #[serde(default)]
    pub layout1: String,
    #[serde(default)]
    pub layout2: String,
    #[serde(default)]
    pub layout4: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub version: u64,
    pub panes: Vec<PaneState>,
    pub layout: String,
    pub ai_list: Vec<AiService>,
    pub proxy: ProxyConfig,
    pub shortcuts: ShortcutConfig,
    pub position: String,
    pub window_width_ratio: f64,
    pub window_mode: String,
    pub shared_session: bool,
    pub always_on_top: bool,
    pub hibernate_background: bool,
    pub keep_background_active: bool,
    pub pane_cleanup: bool,
    pub pane_cleanup_delay_min: u64,
    pub auto_start: bool,
    pub hide_tray: bool,
    pub startup_wait_network: bool,
    pub startup_wait_max_sec: u64,
    pub startup_delay_sec: u64,
    pub browser_preference: String,
    pub custom_browser_path: String,
    pub cache_cleanup: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: crate::CONFIG_VERSION,
            panes: default_panes(),
            layout: "1".into(),
            ai_list: Vec::new(),
            proxy: ProxyConfig::default(),
            shortcuts: ShortcutConfig {
                toggle_float: "Alt+Space".into(),
                ..ShortcutConfig::default()
            },
            position: "right".into(),
            window_width_ratio: 0.3,
            window_mode: "standard".into(),
            shared_session: true,
            always_on_top: true,
            hibernate_background: false,
            keep_background_active: true,
            pane_cleanup: true,
            pane_cleanup_delay_min: 10,
            auto_start: false,
            hide_tray: false,
            startup_wait_network: true,
            startup_wait_max_sec: 60,
            startup_delay_sec: 10,
            browser_preference: "auto".into(),
            custom_browser_path: String::new(),
            cache_cleanup: "auto".into(),
        }
    }
}

fn default_panes() -> Vec<PaneState> {
    vec![
        PaneState {
            id: "p1".into(),
            ai_id: "deepseek".into(),
        },
        PaneState {
            id: "p2".into(),
            ai_id: "chatgpt".into(),
        },
        PaneState {
            id: "p3".into(),
            ai_id: "gemini".into(),
        },
        PaneState {
            id: "p4".into(),
            ai_id: "doubao".into(),
        },
    ]
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneRect {
    pub pane_id: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub anchor: Option<Rect>,
    #[serde(default)]
    pub hole: Option<Rect>,
}
