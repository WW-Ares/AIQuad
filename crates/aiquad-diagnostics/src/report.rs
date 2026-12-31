use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileHealth {
    pub name: String,
    pub local_state_exists: bool,
    pub local_state_ok: bool,
    pub has_os_crypt: bool,
    pub local_state_bytes: u64,
    pub cookies_exists: bool,
    pub cookies_bytes: u64,
    pub cookies_mtime: Option<u64>,
    pub preferences_exists: bool,
    pub preferences_bytes: u64,
    pub dev_tools_port_exists: bool,
    pub dev_tools_port: Option<u16>,
    pub browser_pids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsExtras {
    pub generated_at: String,
    pub profile_health: Vec<ProfileHealth>,
    pub startup_state: Value,
    pub logs: Value,
    pub fullscreen_mode: String,
    pub notes: Vec<String>,
}

fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|m| m.len())
}

fn file_mtime_ms(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn read_devtools_port(path: &Path) -> Option<u16> {
    fs::read_to_string(path)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse::<u16>()
        .ok()
}

/// 扫描浏览器档案健康状态。只读，且只返回尺寸/解析结果，绝不读取或输出 Cookie 内容。
pub fn collect_profile_health<F>(
    profiles_root: &Path,
    browser_pids: F,
) -> (Vec<ProfileHealth>, Vec<String>)
where
    F: Fn(&str, &Path) -> Vec<u32>,
{
    let mut out = Vec::new();
    let mut notes = Vec::new();
    let entries = match fs::read_dir(profiles_root) {
        Ok(entries) => entries,
        Err(_) => {
            notes.push("浏览器档案根目录不存在或不可读".to_string());
            return (out, notes);
        }
    };

    let mut dirs: Vec<(String, std::path::PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let ty = entry.file_type().ok()?;
            if !ty.is_dir() || ty.is_symlink() {
                return None;
            }
            Some((
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            ))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, dir) in dirs {
        let local_state = dir.join("Local State");
        let local_state_exists = local_state.exists();
        let local_state_bytes = file_size(&local_state).unwrap_or(0);
        let (local_state_ok, has_os_crypt) = if !local_state_exists {
            (false, false)
        } else {
            match fs::read(&local_state)
                .ok()
                .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            {
                Some(Value::Object(map)) => {
                    let has_os_crypt = map.get("os_crypt").map(Value::is_object).unwrap_or(false);
                    (true, has_os_crypt)
                }
                _ => (false, false),
            }
        };

        let cookies = dir.join("Default").join("Network").join("Cookies");
        let preferences = dir.join("Default").join("Preferences");
        let devtools = dir.join("DevToolsActivePort");
        let cookies_exists = cookies.exists();
        let preferences_exists = preferences.exists();
        let pids = browser_pids(&name, &dir);
        out.push(ProfileHealth {
            name,
            local_state_exists,
            local_state_ok,
            has_os_crypt,
            local_state_bytes,
            cookies_exists,
            cookies_bytes: file_size(&cookies).unwrap_or(0),
            cookies_mtime: file_mtime_ms(&cookies),
            preferences_exists,
            preferences_bytes: file_size(&preferences).unwrap_or(0),
            dev_tools_port_exists: devtools.exists(),
            dev_tools_port: read_devtools_port(&devtools),
            browser_pids: pids,
        });
    }

    if out.is_empty() {
        notes.push("还没有浏览器档案".to_string());
    }
    if out
        .iter()
        .any(|p| p.local_state_exists && !p.local_state_ok)
    {
        notes.push(
            "检测到 Local State 解析失败：请不要覆盖它，先备份现场并让 Chrome 自行恢复".to_string(),
        );
    }
    if out
        .iter()
        .any(|p| p.local_state_exists && p.local_state_ok && !p.has_os_crypt && p.cookies_exists)
    {
        notes
            .push("检测到有 Cookies 但 Local State 缺少 os_crypt：Cookie 解密可能失效".to_string());
    }
    if out.iter().any(|p| !p.browser_pids.is_empty()) {
        notes.push("检测到浏览器进程占用档案（正常运行时是当前实例；若 AIQuad 已退出仍有 PID，则可能是孤儿 Chrome）".to_string());
    }
    (out, notes)
}

pub fn startup_state_summary(user_data_dir: &Path) -> Value {
    let file = user_data_dir.join("startup-state.json");
    if !file.exists() {
        return json!({ "exists": false, "ok": false, "reachedReady": null, "autoFallback": null });
    }
    match fs::read(&file)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
    {
        Some(value) => json!({
            "exists": true,
            "ok": true,
            "reachedReady": value.get("reachedReady").cloned().unwrap_or(Value::Null),
            "autoFallback": value.get("autoFallback").cloned().unwrap_or(Value::Null),
            "ts": value.get("ts").cloned().unwrap_or(Value::Null),
        }),
        None => json!({ "exists": true, "ok": false, "reachedReady": null, "autoFallback": null }),
    }
}

pub fn build_diagnostics_value(
    version: &str,
    user_data: &str,
    profiles: &str,
    browser: Value,
    browsers: Value,
    config_summary: Value,
    instances: Value,
    extras: DiagnosticsExtras,
    warnings: &[String],
) -> Value {
    let report = json!({
        "shell": "tauri-2",
        "version": version,
        "rust": env!("CARGO_PKG_VERSION"),
        "generatedAt": extras.generated_at,
        "userData": user_data,
        "profiles": profiles,
        "browser": browser,
        "browsers": browsers,
        "config": config_summary,
        "instances": instances,
        "profileHealth": extras.profile_health,
        "startupState": extras.startup_state,
        "logs": extras.logs,
        "fullscreenMode": extras.fullscreen_mode,
        "notes": extras.notes,
        "warnings": warnings,
    });
    let text = serde_json::to_string_pretty(&report).unwrap_or_else(|_| report.to_string());
    let mut out = report;
    if let Some(obj) = out.as_object_mut() {
        obj.insert("text".into(), Value::String(text));
    }
    out
}

impl Default for DiagnosticsExtras {
    fn default() -> Self {
        Self {
            generated_at: String::new(),
            profile_health: Vec::new(),
            startup_state: json!({}),
            logs: json!({}),
            fullscreen_mode: "none".into(),
            notes: Vec::new(),
        }
    }
}

pub fn new_extras() -> (DiagnosticsExtras, Vec<String>) {
    (
        DiagnosticsExtras {
            generated_at: crate::logging::iso_now(),
            ..DiagnosticsExtras::default()
        },
        Vec::new(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "aiquad-report-{tag}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn profile_health_is_read_only_and_detects_os_crypt() {
        let root = temp_dir("health");
        let shared = root.join("shared");
        fs::create_dir_all(shared.join("Default").join("Network")).unwrap();
        fs::write(
            shared.join("Local State"),
            br#"{"os_crypt":{"encrypted_key":"secret-value"}}"#,
        )
        .unwrap();
        fs::write(
            shared.join("Default").join("Network").join("Cookies"),
            b"cookie-bytes",
        )
        .unwrap();
        fs::write(shared.join("Default").join("Preferences"), b"{}").unwrap();
        let (profiles, notes) = collect_profile_health(&root, |_, _| vec![42]);
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].local_state_ok);
        assert!(profiles[0].has_os_crypt);
        assert_eq!(profiles[0].cookies_bytes, 12);
        assert_eq!(profiles[0].browser_pids, vec![42]);
        let serialized = serde_json::to_string(&profiles).unwrap();
        assert!(!serialized.contains("secret-value"));
        assert!(!notes.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_local_state_is_flagged_without_rewriting() {
        let root = temp_dir("bad");
        let shared = root.join("shared");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("Local State"), b"{ broken").unwrap();
        let before = fs::read(shared.join("Local State")).unwrap();
        let (profiles, notes) = collect_profile_health(&root, |_, _| Vec::new());
        assert!(profiles[0].local_state_exists);
        assert!(!profiles[0].local_state_ok);
        assert!(notes.iter().any(|n| n.contains("Local State")));
        assert_eq!(fs::read(shared.join("Local State")).unwrap(), before);
        let _ = fs::remove_dir_all(root);
    }
}
