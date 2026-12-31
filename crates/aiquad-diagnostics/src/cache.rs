use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const ROOT_CACHE_NAMES: [&str; 8] = [
    "GrShaderCache",
    "ShaderCache",
    "GraphiteDawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GPUPersistentCache",
    "BrowserMetrics",
    "BrowserMetrics-spare",
];

const PROFILE_CACHE_NAMES: [&str; 5] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "Media Cache",
    "Video Decode Stats",
];

const PROFILE_CACHE_SUBPATHS: [&str; 2] =
    ["Service Worker/CacheStorage", "Service Worker/ScriptCache"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheEntry {
    pub rel: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileCacheStat {
    pub name: String,
    pub total_bytes: u64,
    pub cache_bytes: u64,
    pub entries: Vec<CacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStat {
    pub root: String,
    pub profile_count: usize,
    pub total_bytes: u64,
    pub cache_bytes: u64,
    pub profiles: Vec<ProfileCacheStat>,
    pub truncated: bool,
    pub cache_text: String,
    pub total_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedItem {
    pub rel: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheCleanResult {
    pub removed_bytes: u64,
    pub removed_items: usize,
    pub skipped: Vec<SkippedItem>,
    pub removed_text: String,
}

pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1048576.0)
    } else {
        format!("{:.2} GB", bytes as f64 / 1073741824.0)
    }
}

fn list_dirs(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    out.sort();
    out
}

fn dir_size(dir: &Path, budget: &mut u64, cap: u64, truncated: &mut bool) -> u64 {
    if *budget >= cap {
        *truncated = true;
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if *budget >= cap {
            *truncated = true;
            break;
        }
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let size = if meta.is_file() {
            meta.len()
        } else if meta.is_dir() {
            dir_size(&entry.path(), budget, cap, truncated)
        } else {
            0
        };
        total = total.saturating_add(size);
        *budget = budget.saturating_add(size);
    }
    total
}

fn cache_targets(profile_dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for name in ROOT_CACHE_NAMES {
        out.push((profile_dir.join(name), name.to_string()));
    }
    for child in list_dirs(profile_dir) {
        for name in PROFILE_CACHE_NAMES {
            let rel = format!("{child}/{name}");
            out.push((profile_dir.join(&child).join(name), rel));
        }
        for sub in PROFILE_CACHE_SUBPATHS {
            let rel = format!("{child}/{sub}");
            let mut path = profile_dir.join(&child);
            for part in sub.split('/') {
                path.push(part);
            }
            out.push((path, rel));
        }
    }
    out
}

fn assert_inside(root: &Path, target: &Path) -> bool {
    target.strip_prefix(root).is_ok()
}

/// 只扫描 `${profilesRoot}/<档案>/...` 的缓存白名单，不碰 Cookies / Local Storage / IndexedDB。
pub fn scan_profile_cache(root: &Path) -> CacheStat {
    let mut stat = CacheStat {
        root: root.to_string_lossy().into_owned(),
        profile_count: 0,
        total_bytes: 0,
        cache_bytes: 0,
        profiles: Vec::new(),
        truncated: false,
        cache_text: String::new(),
        total_text: String::new(),
    };

    const TOTAL_CAP: u64 = 8 * 1024 * 1024 * 1024;
    let mut budget = 0u64;

    for name in list_dirs(root) {
        let profile_dir = root.join(&name);
        let mut profile = ProfileCacheStat {
            name: name.clone(),
            total_bytes: 0,
            cache_bytes: 0,
            entries: Vec::new(),
        };
        for (abs, rel) in cache_targets(&profile_dir) {
            if !assert_inside(root, &abs) {
                continue;
            }
            if abs.exists() {
                let mut cache_budget = 0u64;
                let bytes = dir_size(
                    &abs,
                    &mut cache_budget,
                    TOTAL_CAP.saturating_sub(budget),
                    &mut stat.truncated,
                );
                budget = budget.saturating_add(bytes);
                if bytes > 0 {
                    profile.cache_bytes = profile.cache_bytes.saturating_add(bytes);
                    profile.entries.push(CacheEntry { rel, bytes });
                }
            }
        }

        let mut total_budget = 0u64;
        profile.total_bytes = dir_size(
            &profile_dir,
            &mut total_budget,
            TOTAL_CAP,
            &mut stat.truncated,
        );
        profile.entries.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        stat.profile_count += 1;
        stat.cache_bytes = stat.cache_bytes.saturating_add(profile.cache_bytes);
        stat.total_bytes = stat.total_bytes.saturating_add(profile.total_bytes);
        stat.profiles.push(profile);
        if budget >= TOTAL_CAP {
            stat.truncated = true;
            break;
        }
    }

    stat.profiles
        .sort_by(|a, b| b.cache_bytes.cmp(&a.cache_bytes));
    stat.cache_text = human_size(stat.cache_bytes);
    stat.total_text = human_size(stat.total_bytes);
    stat
}

/// 清理白名单目录；占用中的文件会进入 skipped，绝不扩大删除范围。
pub fn clear_profile_cache(root: &Path) -> CacheCleanResult {
    let mut result = CacheCleanResult {
        removed_bytes: 0,
        removed_items: 0,
        skipped: Vec::new(),
        removed_text: String::new(),
    };

    for name in list_dirs(root) {
        let profile_dir = root.join(&name);
        for (abs, rel) in cache_targets(&profile_dir) {
            if !assert_inside(root, &abs) {
                result.skipped.push(SkippedItem {
                    rel,
                    reason: "拒绝操作档案目录之外的路径".into(),
                });
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&abs) else {
                continue;
            };
            if !meta.is_dir() || meta.file_type().is_symlink() {
                continue;
            }
            let mut budget = 0u64;
            let mut truncated = false;
            let bytes = dir_size(&abs, &mut budget, u64::MAX, &mut truncated);
            match fs::remove_dir_all(&abs) {
                Ok(()) => {
                    result.removed_bytes = result.removed_bytes.saturating_add(bytes);
                    result.removed_items += 1;
                }
                Err(err) => result.skipped.push(SkippedItem {
                    rel: format!("{name}/{rel}"),
                    reason: err.to_string(),
                }),
            }
        }
    }

    result.removed_text = human_size(result.removed_bytes);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("aiquad-cache-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scans_and_clears_only_whitelisted_cache() {
        let root = temp_dir("whitelist");
        let profile = root.join("shared");
        fs::create_dir_all(profile.join("Default").join("Cache")).unwrap();
        fs::create_dir_all(profile.join("Default").join("Local Storage")).unwrap();
        fs::write(
            profile.join("Default").join("Cache").join("blob"),
            vec![0u8; 2048],
        )
        .unwrap();
        fs::write(
            profile.join("Default").join("Local Storage").join("state"),
            b"login",
        )
        .unwrap();

        let stat = scan_profile_cache(&root);
        assert_eq!(stat.profile_count, 1);
        assert!(stat.cache_bytes >= 2048);
        assert!(stat.total_bytes >= stat.cache_bytes);

        let clean = clear_profile_cache(&root);
        assert_eq!(clean.removed_items, 1);
        assert!(!profile.join("Default").join("Cache").exists());
        assert!(profile
            .join("Default")
            .join("Local Storage")
            .join("state")
            .exists());
        let _ = fs::remove_dir_all(&root);
    }
}
