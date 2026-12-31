use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

#[derive(Debug, Clone)]
pub struct JsonObjectRead {
    pub exists: bool,
    pub ok: bool,
    pub value: Option<Map<String, Value>>,
    pub error: Option<String>,
}

pub fn read_json_object(file: &Path) -> JsonObjectRead {
    if !file.exists() {
        return JsonObjectRead {
            exists: false,
            ok: true,
            value: None,
            error: None,
        };
    }
    match fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => JsonObjectRead {
                exists: true,
                ok: true,
                value: Some(map),
                error: None,
            },
            Ok(_) => JsonObjectRead {
                exists: true,
                ok: false,
                value: None,
                error: Some("JSON root is not an object".into()),
            },
            Err(err) => JsonObjectRead {
                exists: true,
                ok: false,
                value: None,
                error: Some(err.to_string()),
            },
        },
        Err(err) => JsonObjectRead {
            exists: true,
            ok: false,
            value: None,
            error: Some(err.to_string()),
        },
    }
}

pub fn write_json_atomic(file: &Path, value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    aiquad_win32::write_file_atomic(file, &bytes).map_err(|e| e.to_string())
}

fn ensure_object<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    if !map.get(key).map(Value::is_object).unwrap_or(false) {
        map.insert(key.into(), Value::Object(Map::new()));
    }
    map.get_mut(key)
        .and_then(Value::as_object_mut)
        .expect("object just inserted")
}

/// 只补 AIQuad 需要的字段；未知字段与 `os_crypt` 原样保留。
pub fn merge_local_state(state: &Map<String, Value>) -> Map<String, Value> {
    let mut out = state.clone();

    let profile = ensure_object(&mut out, "profile");
    profile.insert("last_used".into(), Value::String("Default".into()));
    let order_ok = profile
        .get("profiles_order")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if !order_ok {
        profile.insert(
            "profiles_order".into(),
            Value::Array(vec![Value::String("Default".into())]),
        );
    }
    profile.insert("picker_shown".into(), Value::Bool(true));

    let browser = ensure_object(&mut out, "browser");
    browser.insert("has_seen_welcome_page".into(), Value::Bool(true));
    browser.insert("first_run_finished".into(), Value::Bool(true));

    let distribution = ensure_object(&mut out, "distribution");
    distribution.insert("skip_first_run_ui".into(), Value::Bool(true));
    out
}

/// 只补 AIQuad 需要的字段；未知字段原样保留。
pub fn merge_preferences(prefs: &Map<String, Value>) -> Map<String, Value> {
    let mut out = prefs.clone();

    let translate = ensure_object(&mut out, "translate");
    translate.insert("enabled".into(), Value::Bool(false));

    let browser = ensure_object(&mut out, "browser");
    browser.insert("has_seen_welcome_page".into(), Value::Bool(true));
    browser.insert("check_default_browser".into(), Value::Bool(false));

    let distribution = ensure_object(&mut out, "distribution");
    distribution.insert("skip_first_run_ui".into(), Value::Bool(true));
    distribution.insert("make_chrome_default".into(), Value::Bool(false));

    let profile = ensure_object(&mut out, "profile");
    profile.insert("exit_type".into(), Value::String("Normal".into()));
    profile.insert("exited_cleanly".into(), Value::Bool(true));
    out
}

pub fn has_os_crypt(state: Option<&Map<String, Value>>) -> bool {
    state
        .and_then(|s| s.get("os_crypt"))
        .map(Value::is_object)
        .unwrap_or(false)
}

/// 启动浏览器前整理档案，关键是：解析失败的 JSON 绝不覆盖写回，避免把 os_crypt 清掉。
pub fn prepare_profile(dir: &Path) -> Result<bool, String> {
    if let Err(err) = fs::create_dir_all(dir) {
        aiquad_diagnostics::log_warn(format!(
            "[profile] 创建档案目录失败 {}: {err}",
            dir.display()
        ));
        return Ok(false);
    }

    let active_port = dir.join("DevToolsActivePort");
    let _ = fs::remove_file(active_port);

    let pref_file = dir.join("Default").join("Preferences");
    let pref_read = read_json_object(&pref_file);
    if pref_read.exists && !pref_read.ok {
        aiquad_diagnostics::log_warn(format!(
            "[profile] Preferences 解析失败，保留原文件不改写：{}",
            pref_read.error.unwrap_or_default()
        ));
    } else {
        let merged = merge_preferences(pref_read.value.as_ref().unwrap_or(&Map::new()));
        if let Err(err) = write_json_atomic(&pref_file, &Value::Object(merged)) {
            aiquad_diagnostics::log_warn(format!(
                "[profile] 写入 Preferences 失败（继续启动）：{err}"
            ));
        }
    }

    let state_file = dir.join("Local State");
    let state_read = read_json_object(&state_file);
    let cookies = dir.join("Default").join("Network").join("Cookies");
    if state_read.exists && !state_read.ok {
        aiquad_diagnostics::log_warn(format!(
            "[profile] Local State 解析失败，保留原文件不改写（避免 Cookie 解密密钥被清）：{}",
            state_read.error.unwrap_or_default()
        ));
    } else if state_read.exists && !has_os_crypt(state_read.value.as_ref()) && cookies.exists() {
        aiquad_diagnostics::log_warn(
            "[profile] Local State 缺少 os_crypt 但已有 Cookies，保留原文件不改写",
        );
    } else {
        let merged = merge_local_state(state_read.value.as_ref().unwrap_or(&Map::new()));
        if let Err(err) = write_json_atomic(&state_file, &Value::Object(merged)) {
            aiquad_diagnostics::log_warn(format!(
                "[profile] 写入 Local State 失败（继续启动）：{err}"
            ));
        }
    }

    let sentinel = dir.join("First Run");
    if !sentinel.exists() {
        if let Err(err) = fs::write(&sentinel, b"") {
            aiquad_diagnostics::log_warn(format!(
                "[profile] 写入 First Run 失败（继续启动）：{err}"
            ));
        }
    }
    Ok(true)
}

/// 从命令行里取 `--user-data-dir`；支持带引号和不带引号两种形态。
pub fn command_line_user_data_dir(cmd: &str) -> Option<String> {
    let lower = cmd.to_ascii_lowercase();
    let needle = "--user-data-dir=";
    let idx = lower.find(needle)?;
    let rest = &cmd[idx + needle.len()..];
    if let Some(stripped) = rest.strip_prefix('"') {
        return stripped.find('"').map(|end| stripped[..end].to_string());
    }
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let value = &rest[..end];
    (!value.is_empty()).then(|| value.to_string())
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
        _ => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
    }
}

pub fn expand_custom_path(raw: &str) -> PathBuf {
    PathBuf::from(raw.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("aiquad-profile-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn merge_local_state_preserves_os_crypt_and_unknown() {
        let input = json!({
            "os_crypt": {"encrypted_key": "abc", "app_bound_encrypted_key": "def"},
            "profile": {"last_used": "Profile 1", "custom": 1},
            "customTop": true
        });
        let out = merge_local_state(input.as_object().unwrap());
        assert_eq!(out["os_crypt"]["encrypted_key"], "abc");
        assert_eq!(out["profile"]["last_used"], "Default");
        assert_eq!(out["profile"]["picker_shown"], true);
        assert_eq!(out["profile"]["custom"], 1);
        assert_eq!(out["browser"]["first_run_finished"], true);
        assert_eq!(out["customTop"], true);
    }

    #[test]
    fn merge_preferences_preserves_unknown() {
        let input = json!({"custom": {"x": 1}, "browser": {"other": "ok"}});
        let out = merge_preferences(input.as_object().unwrap());
        assert_eq!(out["custom"]["x"], 1);
        assert_eq!(out["browser"]["other"], "ok");
        assert_eq!(out["browser"]["check_default_browser"], false);
        assert_eq!(out["profile"]["exited_cleanly"], true);
    }

    #[test]
    fn corrupt_preferences_are_not_overwritten() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(dir.join("Default")).unwrap();
        let pref = dir.join("Default").join("Preferences");
        fs::write(&pref, "{broken").unwrap();
        assert!(prepare_profile(&dir).unwrap());
        assert_eq!(fs::read_to_string(&pref).unwrap(), "{broken");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_os_crypt_with_cookies_is_not_rewritten() {
        let dir = temp_dir("oscrypt");
        fs::create_dir_all(dir.join("Default").join("Network")).unwrap();
        fs::write(
            dir.join("Default").join("Network").join("Cookies"),
            b"sqlite",
        )
        .unwrap();
        let state = dir.join("Local State");
        fs::write(&state, r#"{"browser":{"x":1}}"#).unwrap();
        assert!(prepare_profile(&dir).unwrap());
        let raw = fs::read_to_string(&state).unwrap();
        assert!(!raw.contains("first_run_finished"));
    }

    #[test]
    fn parses_user_data_dir_quoted_and_unquoted() {
        assert_eq!(
            command_line_user_data_dir(
                r#""chrome.exe" --user-data-dir="C:\a b\shared" --new-window"#
            )
            .as_deref(),
            Some(r"C:\a b\shared")
        );
        assert_eq!(
            command_line_user_data_dir("chrome.exe --user-data-dir=C:\\a\\shared").as_deref(),
            Some(r"C:\a\shared")
        );
    }
}
