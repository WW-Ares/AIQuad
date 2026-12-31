use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInfo {
    pub id: String,
    pub name: String,
    pub exe_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

struct Candidate {
    id: &'static str,
    name: &'static str,
    exe_name: &'static str,
    app_dirs: Vec<PathBuf>,
    reg_keys: Vec<String>,
}

fn expand_env(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let mut key = String::new();
            let mut closed = false;
            for n in chars.by_ref() {
                if n == '%' {
                    closed = true;
                    break;
                }
                key.push(n);
            }
            if closed {
                out.push_str(&std::env::var(&key).unwrap_or_default());
            } else {
                out.push('%');
                out.push_str(&key);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn env_path(key: &str, fallback: &str) -> PathBuf {
    PathBuf::from(std::env::var(key).unwrap_or_else(|_| fallback.to_string()))
}

fn app_path_reg_keys(exe: &str) -> Vec<String> {
    vec![
        format!("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}"),
        format!("HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}"),
    ]
}

fn candidates() -> Vec<Candidate> {
    let pf = env_path("ProgramFiles", "C:\\Program Files");
    let pf86 = env_path("ProgramFiles(x86)", "C:\\Program Files (x86)");
    let local = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_default();

    vec![
        Candidate {
            id: "chrome",
            name: "Google Chrome",
            exe_name: "chrome.exe",
            app_dirs: vec![
                local.join("Google").join("Chrome").join("Application"),
                pf.join("Google").join("Chrome").join("Application"),
                pf86.join("Google").join("Chrome").join("Application"),
            ],
            reg_keys: app_path_reg_keys("chrome.exe"),
        },
        Candidate {
            id: "edge",
            name: "Microsoft Edge",
            exe_name: "msedge.exe",
            app_dirs: vec![
                pf86.join("Microsoft").join("Edge").join("Application"),
                pf.join("Microsoft").join("Edge").join("Application"),
                local.join("Microsoft").join("Edge").join("Application"),
            ],
            reg_keys: app_path_reg_keys("msedge.exe"),
        },
    ]
}

fn compare_versions(a: &[u64], b: &[u64]) -> Ordering {
    for i in 0..a.len().max(b.len()) {
        match a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn is_version_dir(name: &str) -> bool {
    let mut parts = name.split('.');
    let first = parts.next().unwrap_or("");
    if first.is_empty() || !first.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    parts.all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn version_key(name: &str) -> Vec<u64> {
    name.split('.')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect()
}

fn pick_highest_version_dir(app_dir: &Path, exe_name: &str) -> Option<(PathBuf, String)> {
    let entries = std::fs::read_dir(app_dir).ok()?;
    let mut best: Option<(PathBuf, String, Vec<u64>)> = None;
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let ver = entry.file_name().to_string_lossy().into_owned();
        if !is_version_dir(&ver) {
            continue;
        }
        let exe = entry.path().join(exe_name);
        if !exe.exists() {
            continue;
        }
        let key = version_key(&ver);
        if best
            .as_ref()
            .map(|(_, _, k)| compare_versions(&key, k) == Ordering::Greater)
            .unwrap_or(true)
        {
            best = Some((exe, ver, key));
        }
    }
    best.map(|(exe, ver, _)| (exe, ver))
}

fn version_from_app_dir(app_dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(app_dir).ok()?;
    let mut best: Option<(String, Vec<u64>)> = None;
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let ver = entry.file_name().to_string_lossy().into_owned();
        if !is_version_dir(&ver) {
            continue;
        }
        let key = version_key(&ver);
        if best
            .as_ref()
            .map(|(_, k)| compare_versions(&key, k) == Ordering::Greater)
            .unwrap_or(true)
        {
            best = Some((ver, key));
        }
    }
    best.map(|(v, _)| v)
}

#[cfg(windows)]
fn reg_app_path(subkey: &str) -> Option<String> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let hk = RegKey::predef(root);
        if let Ok(key) = hk.open_subkey_with_flags(subkey, KEY_READ) {
            if let Ok(path) = key.get_value::<String, _>("") {
                let trimmed = path.trim().trim_matches('"').to_string();
                if !trimmed.is_empty() && Path::new(&trimmed).exists() {
                    return Some(trimmed);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn reg_app_path(_: &str) -> Option<String> {
    None
}

fn resolve_candidate(c: &Candidate) -> Option<BrowserInfo> {
    for dir in &c.app_dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let exe = dir.join(c.exe_name);
        if exe.exists() {
            return Some(BrowserInfo {
                id: c.id.into(),
                name: c.name.into(),
                exe_path: exe.to_string_lossy().into_owned(),
                version: version_from_app_dir(dir),
            });
        }
    }

    for dir in &c.app_dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if let Some((exe, ver)) = pick_highest_version_dir(dir, c.exe_name) {
            return Some(BrowserInfo {
                id: c.id.into(),
                name: c.name.into(),
                exe_path: exe.to_string_lossy().into_owned(),
                version: Some(ver),
            });
        }
    }

    for reg in &c.reg_keys {
        let subkey = reg.split_once('\\').map(|(_, rest)| rest).unwrap_or(reg);
        if let Some(exe) = reg_app_path(subkey) {
            let path = PathBuf::from(&exe);
            return Some(BrowserInfo {
                id: c.id.into(),
                name: c.name.into(),
                exe_path: exe,
                version: path.parent().and_then(version_from_app_dir),
            });
        }
    }
    None
}

pub fn detect_browsers() -> Vec<BrowserInfo> {
    candidates().iter().filter_map(resolve_candidate).collect()
}

pub fn pick_browser(preference: &str, custom_path: &str) -> Option<BrowserInfo> {
    let expanded = expand_env(custom_path.trim());
    if !expanded.is_empty() {
        let path = PathBuf::from(&expanded);
        if path.exists() {
            return Some(BrowserInfo {
                id: "chrome".into(),
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Custom Browser".into()),
                exe_path: expanded,
                version: path.parent().and_then(version_from_app_dir),
            });
        }
    }

    let list = detect_browsers();
    if preference != "auto" {
        if let Some(hit) = list.iter().find(|b| b.id == preference) {
            return Some(hit.clone());
        }
    }
    list.iter()
        .find(|b| b.id == "chrome")
        .or_else(|| list.first())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_dirs_are_compared_numerically() {
        assert!(is_version_dir("150.0.7871.125"));
        assert!(!is_version_dir("not-a-version"));
        assert_eq!(compare_versions(&[150, 10], &[150, 9]), Ordering::Greater);
        assert_eq!(compare_versions(&[1, 2], &[1, 2, 0]), Ordering::Equal);
    }

    #[test]
    fn picks_highest_version_directory() {
        let dir = std::env::temp_dir().join(format!(
            "aiquad-browser-detect-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("100.0.1")).unwrap();
        std::fs::create_dir_all(dir.join("100.0.10")).unwrap();
        std::fs::write(dir.join("100.0.1").join("chrome.exe"), b"").unwrap();
        std::fs::write(dir.join("100.0.10").join("chrome.exe"), b"").unwrap();
        let hit = pick_highest_version_dir(&dir, "chrome.exe").unwrap();
        assert_eq!(hit.1, "100.0.10");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
