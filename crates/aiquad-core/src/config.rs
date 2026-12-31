use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use thiserror::Error;

use crate::accelerator::normalize_accelerator;
use crate::types::AppConfig;

pub const CONFIG_VERSION: u64 = 8;

const LEGACY_LAYOUT_SHORTCUTS: [(&str, &str); 3] = [
    ("layout1", "Ctrl+Alt+1"),
    ("layout2", "Ctrl+Alt+2"),
    ("layout4", "Ctrl+Alt+4"),
];

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("读写配置失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("配置序列化失败：{0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    file: PathBuf,
    data: Value,
    loaded_version: u64,
    warning: Option<String>,
}

fn default_ai_list_value() -> Vec<Value> {
    vec![
        json!({"id":"chatgpt","name":"ChatGPT","url":"https://chatgpt.com/","category":"us","logo":"chatgpt.png","proxyMode":"global","builtin":true}),
        json!({"id":"gemini","name":"Gemini","url":"https://gemini.google.com/app","category":"us","logo":"gemini.png","proxyMode":"global","builtin":true}),
        json!({"id":"grok","name":"Grok","url":"https://grok.com/","category":"us","logo":"grok.png","proxyMode":"global","builtin":true}),
        json!({"id":"claude","name":"Claude","url":"https://claude.ai/new","category":"us","logo":"","proxyMode":"global","builtin":true}),
        json!({"id":"perplexity","name":"Perplexity","url":"https://www.perplexity.ai/","category":"us","logo":"","proxyMode":"global","builtin":true}),
        json!({"id":"deepseek","name":"DeepSeek","url":"https://chat.deepseek.com/","category":"cn","logo":"deepseek.png","proxyMode":"direct","builtin":true}),
        json!({"id":"kimi","name":"Kimi","url":"https://www.kimi.com/","category":"cn","logo":"kimi.png","proxyMode":"direct","builtin":true}),
        json!({"id":"qwen","name":"千问","url":"https://www.qianwen.com/","category":"cn","logo":"qwen.png","proxyMode":"direct","builtin":true}),
        json!({"id":"doubao","name":"豆包","url":"https://www.doubao.com/chat/","category":"cn","logo":"doubao.png","proxyMode":"direct","builtin":true}),
        json!({"id":"yuanbao","name":"元宝","url":"https://yuanbao.tencent.com/chat/","category":"cn","logo":"yuanbao.png","proxyMode":"direct","builtin":true}),
        json!({"id":"glm","name":"智谱清言","url":"https://chatglm.cn/","category":"cn","logo":"","proxyMode":"direct","builtin":true}),
    ]
}

pub fn default_config_value() -> Value {
    json!({
        "version": CONFIG_VERSION,
        "panes": [
            {"id":"p1","aiId":"deepseek"},
            {"id":"p2","aiId":"chatgpt"},
            {"id":"p3","aiId":"gemini"},
            {"id":"p4","aiId":"doubao"}
        ],
        "layout": "1",
        "aiList": default_ai_list_value(),
        "proxy": {
            "mode": "system",
            "type": "http",
            "host": "",
            "port": "",
            "bypassList": ""
        },
        "shortcuts": {
            "toggleFloat": "Alt+Space",
            "layout1": "",
            "layout2": "",
            "layout4": ""
        },
        "position": "right",
        "windowWidthRatio": 0.3,
        "windowMode": "standard",
        "sharedSession": true,
        "alwaysOnTop": true,
        "hibernateBackground": false,
        "keepBackgroundActive": true,
        "paneCleanup": true,
        "paneCleanupDelayMin": 10,
        "autoStart": false,
        "hideTray": false,
        "startupWaitNetwork": true,
        "startupWaitMaxSec": 60,
        "startupDelaySec": 10,
        "browserPreference": "auto",
        "customBrowserPath": "",
        "cacheCleanup": "auto"
    })
}

/// 与 Electron `ConfigStore.merge` 一致：对象递归补齐，数组整体替换，未知字段保留。
fn deep_merge(base: Value, patch: Value) -> Value {
    match (base, patch) {
        (Value::Object(mut base_map), Value::Object(patch_map)) => {
            for (key, patch_value) in patch_map {
                if let Some(base_value) = base_map.remove(&key) {
                    base_map.insert(key, deep_merge(base_value, patch_value));
                } else {
                    base_map.insert(key, patch_value);
                }
            }
            Value::Object(base_map)
        }
        (Value::Array(_base_arr), Value::Array(patch_arr)) => Value::Array(patch_arr),
        (Value::Object(base_map), _) => Value::Object(base_map),
        (Value::Array(base_arr), _) => Value::Array(base_arr),
        (_, patch_value) => patch_value,
    }
}

fn number_like(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn builtin_map() -> Map<String, Value> {
    let mut map = Map::new();
    for ai in default_ai_list_value() {
        if let Some(id) = ai.get("id").and_then(Value::as_str) {
            map.insert(id.to_string(), ai);
        }
    }
    map
}

fn normalize_ai_list(data: &mut Map<String, Value>, loaded_version: u64) {
    let builtin = builtin_map();
    let list = data
        .get("aiList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::with_capacity(list.len());
    let mut seen = std::collections::HashSet::new();

    for raw_ai in list {
        let mut ai = match raw_ai {
            Value::Object(m) => Value::Object(m),
            _ => continue,
        };
        let id = ai
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let base = builtin.get(&id).cloned();

        if let Some(base_value) = base.clone() {
            ai = deep_merge(base_value, ai);
        }

        let obj = ai.as_object_mut().expect("ai is object");
        let base_category = base
            .as_ref()
            .and_then(|b| b.get("category"))
            .and_then(Value::as_str)
            .unwrap_or("cn");
        let cur_category = obj.get("category").and_then(Value::as_str).unwrap_or("");
        if cur_category.is_empty() {
            obj.insert("category".into(), Value::String(base_category.into()));
        }

        if !obj.contains_key("logo") || obj.get("logo").map(Value::is_null).unwrap_or(false) {
            let logo = base
                .as_ref()
                .and_then(|b| b.get("logo"))
                .and_then(Value::as_str)
                .unwrap_or("");
            obj.insert("logo".into(), Value::String(logo.into()));
        }

        if loaded_version < 6 && id == "qwen" {
            if obj.get("url").and_then(Value::as_str) == Some("https://chat.qwen.ai/") {
                obj.insert(
                    "url".into(),
                    Value::String("https://www.qianwen.com/".into()),
                );
            }
            if obj.get("name").and_then(Value::as_str) == Some("通义千问") {
                obj.insert("name".into(), Value::String("千问".into()));
            }
        }

        if !seen.insert(id) {
            continue;
        }
        out.push(ai);
    }

    if out.is_empty() {
        out = default_ai_list_value();
    }
    data.insert("aiList".into(), Value::Array(out));
}

fn normalize_shortcuts(data: &mut Map<String, Value>, loaded_version: u64) {
    let shortcuts = data.entry("shortcuts".to_string()).or_insert_with(
        || json!({"toggleFloat":"Alt+Space","layout1":"","layout2":"","layout4":""}),
    );

    let Some(obj) = shortcuts.as_object_mut() else {
        data.insert(
            "shortcuts".into(),
            json!({"toggleFloat":"Alt+Space","layout1":"","layout2":"","layout4":""}),
        );
        return;
    };

    obj.remove("layout3");

    if loaded_version < 4 {
        for (key, legacy) in LEGACY_LAYOUT_SHORTCUTS {
            if obj.get(key).and_then(Value::as_str) == Some(legacy) {
                obj.insert(key.into(), Value::String(String::new()));
            }
        }
    }

    for key in ["toggleFloat", "layout1", "layout2", "layout4"] {
        if let Some(cur) = obj.get(key).and_then(Value::as_str) {
            if let Some(norm) = normalize_accelerator(cur) {
                obj.insert(key.into(), Value::String(norm));
            }
        }
    }
}

fn normalize_panes(data: &mut Map<String, Value>) {
    let fallback = [
        ("p1", "deepseek"),
        ("p2", "chatgpt"),
        ("p3", "gemini"),
        ("p4", "doubao"),
    ];
    let ais = data
        .get("aiList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let ids: Vec<String> = ais
        .iter()
        .filter_map(|a| a.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let existing = data
        .get("panes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut panes = Vec::with_capacity(4);
    for (i, (pane_id, preferred)) in fallback.iter().enumerate() {
        let found = existing
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(*pane_id));
        let found_ai = found.and_then(|p| p.get("aiId")).and_then(Value::as_str);
        let ai_id = if let Some(ai) = found_ai.filter(|ai| ids.iter().any(|id| id == ai)) {
            ai.to_string()
        } else if ids.iter().any(|id| id == preferred) {
            (*preferred).to_string()
        } else {
            ids.get(i)
                .or_else(|| ids.first())
                .cloned()
                .unwrap_or_default()
        };
        panes.push(json!({"id": pane_id, "aiId": ai_id}));
    }
    data.insert("panes".into(), Value::Array(panes));
}

/// 在 JSON 层面做归一化，保持未知字段原样；与 `src/main/config.ts` 的 v8 行为对齐。
pub fn normalize_config_value(data: &mut Value, loaded_version: u64) {
    if !data.is_object() {
        *data = default_config_value();
    }
    let Some(obj) = data.as_object_mut() else {
        return;
    };

    normalize_ai_list(obj, loaded_version);

    let layout = match obj.get("layout") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let layout = if layout == "3" {
        "2"
    } else if matches!(layout.as_str(), "1" | "2" | "4") {
        layout.as_str()
    } else {
        "1"
    };
    obj.insert("layout".into(), Value::String(layout.into()));

    normalize_shortcuts(obj, loaded_version);

    let position = match obj.get("position").and_then(Value::as_str) {
        Some("left") => "left",
        _ => "right",
    };
    obj.insert("position".into(), Value::String(position.into()));

    let wait_sec = obj
        .get("startupWaitMaxSec")
        .and_then(number_like)
        .map(|n| n.round() as i64);
    if !matches!(wait_sec, Some(15 | 30 | 60 | 120)) {
        obj.insert("startupWaitMaxSec".into(), json!(60));
    }
    let delay_sec = obj
        .get("startupDelaySec")
        .and_then(number_like)
        .map(|n| n.round() as i64);
    if !matches!(delay_sec, Some(0 | 5 | 10 | 20 | 30 | 60)) {
        obj.insert("startupDelaySec".into(), json!(10));
    }

    for (key, default) in [
        ("alwaysOnTop", true),
        ("hibernateBackground", false),
        ("autoStart", false),
        ("startupWaitNetwork", true),
    ] {
        let value = match obj.get(key) {
            Some(Value::Bool(b)) => *b,
            _ if key == "startupWaitNetwork" || key == "alwaysOnTop" => default,
            _ => default,
        };
        obj.insert(key.into(), Value::Bool(value));
    }

    // 这几个旧字段缺省时按旧行为开启；只有显式 false 才关闭。
    for key in ["sharedSession", "keepBackgroundActive", "paneCleanup"] {
        let value = obj.get(key).and_then(Value::as_bool).unwrap_or(true);
        obj.insert(key.into(), Value::Bool(value));
    }
    obj.insert(
        "hideTray".into(),
        Value::Bool(
            obj.get("hideTray")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
    );

    let window_mode = match obj.get("windowMode").and_then(Value::as_str) {
        Some("app") => "app",
        _ => "standard",
    };
    obj.insert("windowMode".into(), Value::String(window_mode.into()));

    let cache = match obj.get("cacheCleanup").and_then(Value::as_str) {
        Some(v @ ("off" | "auto" | "exit")) => v,
        _ => "auto",
    };
    obj.insert("cacheCleanup".into(), Value::String(cache.into()));

    let delay = obj
        .get("paneCleanupDelayMin")
        .and_then(number_like)
        .map(|n| n.round().clamp(1.0, 120.0) as u64)
        .unwrap_or(10);
    obj.insert("paneCleanupDelayMin".into(), json!(delay));

    let ratio = obj
        .get("windowWidthRatio")
        .and_then(number_like)
        .unwrap_or(0.3);
    let ratio = if (0.15..=0.9).contains(&ratio) {
        ratio
    } else {
        0.3
    };
    obj.insert("windowWidthRatio".into(), json!(ratio));

    normalize_panes(obj);

    for key in ["browserPreference", "customBrowserPath", "cacheCleanup"] {
        if !obj.get(key).map(Value::is_string).unwrap_or(false) {
            let fallback = match key {
                "browserPreference" => Value::String("auto".into()),
                _ => Value::String(String::new()),
            };
            obj.insert(key.into(), fallback);
        }
    }

    obj.insert("version".into(), json!(CONFIG_VERSION));
}

impl ConfigStore {
    pub fn open(user_data_dir: &Path) -> Result<Self, ConfigError> {
        Self::open_file(user_data_dir.join("config.json"))
    }

    pub fn open_file(file: PathBuf) -> Result<Self, ConfigError> {
        let defaults = default_config_value();
        let mut data = defaults.clone();
        let mut loaded_version = CONFIG_VERSION;
        let mut warning = None;

        if file.exists() {
            match fs::read_to_string(&file)
                .map_err(ConfigError::from)
                .and_then(|text| serde_json::from_str::<Value>(&text).map_err(ConfigError::from))
            {
                Ok(Value::Object(raw)) => {
                    loaded_version = raw
                        .get("version")
                        .and_then(number_like)
                        .map(|n| n.max(0.0) as u64)
                        .unwrap_or(0);
                    let raw_value = Value::Object(raw);
                    data = deep_merge(defaults, raw_value);
                }
                Ok(_) => {
                    warning = Some("config.json 顶层不是对象，本次使用默认值且不改写原文件".into());
                }
                Err(err) => {
                    warning = Some(format!(
                        "config.json 解析失败，本次使用默认值且不改写原文件：{err}"
                    ));
                }
            }
        }

        normalize_config_value(&mut data, loaded_version);
        let mut store = Self {
            file,
            data,
            loaded_version,
            warning,
        };

        // 迁移过才写回；解析失败时 loaded_version 仍是 8，不会覆盖损坏现场。
        if store.loaded_version != CONFIG_VERSION {
            store.data["version"] = json!(CONFIG_VERSION);
            if let Err(err) = store.save() {
                store.warning = Some(format!("配置迁移后写回失败：{err}"));
            }
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    pub fn data(&self) -> &Value {
        &self.data
    }

    pub fn typed(&self) -> AppConfig {
        serde_json::from_value(self.data.clone()).unwrap_or_default()
    }

    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// 顶层浅合并，和 Electron `ConfigStore.update` 一致；未知字段与嵌套对象保留。
    pub fn update(&mut self, patch: Value) -> Result<Value, ConfigError> {
        if let Value::Object(patch_map) = patch {
            if let Some(obj) = self.data.as_object_mut() {
                for (key, value) in patch_map {
                    obj.insert(key, value);
                }
            }
        }
        normalize_config_value(&mut self.data, self.loaded_version);
        self.save()?;
        Ok(self.data.clone())
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&self.data)?;
        aiquad_win32::write_file_atomic(&self.file, &bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("aiquad-core-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_match_v8() {
        let cfg = default_config_value();
        assert_eq!(cfg["version"], 8);
        assert_eq!(cfg["layout"], "1");
        assert_eq!(cfg["panes"].as_array().unwrap().len(), 4);
        assert_eq!(cfg["proxy"]["mode"], "system");
        assert_eq!(cfg["windowMode"], "standard");
    }

    #[test]
    fn loads_legacy_config_and_preserves_unknown_fields() {
        let dir = temp_dir("legacy");
        let file = dir.join("config.json");
        fs::write(
            &file,
            r#"{
              "version": 3,
              "layout": "3",
              "shortcuts": {"toggleFloat":"alt+ctrl+k","layout1":"Ctrl+Alt+1","layout3":"Ctrl+Alt+3"},
              "proxy": {"mode":"system","systemServer":"127.0.0.1:7890"},
              "customTopLevel": {"keep": true},
              "aiList": [
                {"id":"qwen","name":"通义千问","url":"https://chat.qwen.ai/","category":"cn","logo":"qwen.png","proxyMode":"direct"},
                {"id":"qwen","name":"duplicate","url":"https://example.com/","category":"cn","logo":"","proxyMode":"direct"}
              ],
              "panes": [{"id":"p1","aiId":"not-exist"}]
            }"#,
        )
        .unwrap();

        let store = ConfigStore::open_file(file).unwrap();
        let cfg = store.data();
        assert_eq!(cfg["version"], 8);
        assert_eq!(cfg["layout"], "2");
        assert_eq!(cfg["shortcuts"]["layout1"], "");
        assert_eq!(cfg["shortcuts"]["toggleFloat"], "Ctrl+Alt+K");
        assert!(cfg["shortcuts"].get("layout3").is_none());
        assert_eq!(cfg["customTopLevel"]["keep"], true);
        assert_eq!(cfg["proxy"]["systemServer"], "127.0.0.1:7890");
        assert_eq!(cfg["aiList"].as_array().unwrap().len(), 1);
        assert_eq!(cfg["aiList"][0]["url"], "https://www.qianwen.com/");
        assert_eq!(cfg["aiList"][0]["name"], "千问");
        assert_eq!(cfg["panes"].as_array().unwrap().len(), 4);
        assert!(cfg["panes"][0]["aiId"].is_string());
    }

    #[test]
    fn update_is_shallow_and_persists() {
        let dir = temp_dir("update");
        let file = dir.join("config.json");
        let mut store = ConfigStore::open_file(file.clone()).unwrap();
        let next = store
            .update(json!({"layout":"4","windowWidthRatio":5.0}))
            .unwrap();
        assert_eq!(next["layout"], "4");
        assert_eq!(next["windowWidthRatio"], 0.3);
        let reloaded = ConfigStore::open_file(file).unwrap();
        assert_eq!(reloaded.data()["layout"], "4");
        assert_eq!(reloaded.data()["windowWidthRatio"], 0.3);
    }

    #[test]
    fn corrupt_config_is_not_overwritten_on_load() {
        let dir = temp_dir("corrupt");
        let file = dir.join("config.json");
        fs::write(&file, "{not-json").unwrap();
        let store = ConfigStore::open_file(file.clone()).unwrap();
        assert!(store.warning().is_some());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{not-json");
    }
}
