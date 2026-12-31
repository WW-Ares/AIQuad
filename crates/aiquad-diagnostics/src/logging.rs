use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

struct Logger {
    file: Option<File>,
    path: PathBuf,
    max_bytes: u64,
}

impl Logger {
    fn open(dir: &Path, max_bytes: u64) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join("main.log");
        let rotated = dir.join("main.1.log");
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() > max_bytes {
                let _ = fs::remove_file(&rotated);
                let _ = fs::rename(&path, &rotated);
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            file: Some(file),
            path,
            max_bytes,
        })
    }

    fn rotate(&mut self) {
        let _ = self.file.take();
        let backup = self.path.with_file_name("main.1.log");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&self.path, &backup);
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .ok();
    }

    fn write_line(&mut self, level: &str, message: &str) {
        let line = format!(
            "{} [{}] {}\n",
            iso_now(),
            level,
            message.replace(['\r', '\n'], " ")
        );
        let too_large = self
            .file
            .as_ref()
            .and_then(|file| file.metadata().ok())
            .map(|meta| meta.len() > 0 && meta.len() + line.len() as u64 > self.max_bytes)
            .unwrap_or(false);
        if too_large {
            self.rotate();
        }
        if let Some(file) = self.file.as_mut() {
            if file.write_all(line.as_bytes()).is_err() {
                self.file = None;
                return;
            }
            let _ = file.flush();
        }
    }
}

static LOGGER: OnceLock<Mutex<Option<Logger>>> = OnceLock::new();

fn logger_slot() -> &'static Mutex<Option<Logger>> {
    LOGGER.get_or_init(|| Mutex::new(None))
}

/// 启用 `<userData>/logs/main.log`，超过 2 MB 轮转到 `main.1.log`。
/// 写日志失败一律静默，不能影响主流程。
pub fn install_file_log(user_data_dir: &Path) -> Option<PathBuf> {
    install_file_log_with_limit(user_data_dir, MAX_LOG_BYTES)
}

fn install_file_log_with_limit(user_data_dir: &Path, max_bytes: u64) -> Option<PathBuf> {
    let mut logger = Logger::open(&user_data_dir.join("logs"), max_bytes).ok()?;
    logger.write_line("INFO", "文件日志已启用");
    let path = logger.path.clone();
    if let Ok(mut slot) = logger_slot().lock() {
        *slot = Some(logger);
    }
    Some(path)
}

pub fn log_path() -> Option<PathBuf> {
    logger_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|logger| logger.path.clone()))
}

pub fn write_log(level: &str, message: &str) {
    let level = level.to_ascii_uppercase();
    let message = message.trim();
    if message.is_empty() {
        return;
    }
    if let Ok(mut slot) = logger_slot().lock() {
        if let Some(logger) = slot.as_mut() {
            logger.write_line(&level, message);
        }
    }
}

pub fn info(message: impl AsRef<str>) {
    let message = message.as_ref();
    eprintln!("[info] {message}");
    write_log("INFO", message);
}

pub fn warn(message: impl AsRef<str>) {
    let message = message.as_ref();
    eprintln!("[warn] {message}");
    write_log("WARN", message);
}

pub fn error(message: impl AsRef<str>) {
    let message = message.as_ref();
    eprintln!("[error] {message}");
    write_log("ERROR", message);
}

pub fn iso_now() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    iso_from_unix_ms(ms)
}

fn iso_from_unix_ms(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let secs = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs / 3600;
    let minute = (secs % 3600) / 60;
    let second = secs % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

/// 只读尾部内容，避免把可能很大的日志整份读进诊断包。
pub fn read_tail(path: &Path, max_bytes: u64, max_lines: usize) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&raw);
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(max_lines);
    lines[from..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("aiquad-log-{tag}-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn timestamp_is_utc_iso() {
        assert_eq!(iso_from_unix_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso_from_unix_ms(1_767_225_600_000),
            "2026-01-01T00:00:00.000Z"
        );
    }

    #[test]
    fn logger_rotates_and_reads_tail() {
        let dir = temp_dir("rotate");
        let mut logger = Logger::open(&dir, 128).unwrap();
        logger.write_line("INFO", &"a".repeat(100));
        logger.write_line("INFO", &"b".repeat(100));
        assert!(dir.join("main.log").exists());
        assert!(dir.join("main.1.log").exists());
        let tail = read_tail(&dir.join("main.log"), 4096, 10);
        assert!(tail.contains("bbb"));
        let _ = fs::remove_dir_all(dir);
    }
}
