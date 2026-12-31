use std::path::{Path, PathBuf};

/// Electron 版的 `app.getPath('userData')` 在本机是 `%APPDATA%\aiquad`。
///
/// Tauri 默认会按 identifier 生成 `%APPDATA%\com.aiquad.app`，那样会读不到现有
/// `config.json`，更会重新生成空的浏览器档案，登录态全部丢失。新外壳必须显式
/// 沿用旧目录；`AIQUAD_USER_DATA_DIR` 只用于隔离 PoC / 回归测试。
pub fn default_user_data_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("AIQUAD_USER_DATA_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("aiquad");
            }
        }
    }

    dirs::data_dir()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join("aiquad")
}

pub fn profiles_root(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join("profiles")
}
