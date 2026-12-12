use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::paths;

static LOG_STATE: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn reset_path() {
    if let Ok(mut guard) = LOG_STATE.lock() {
        *guard = None;
    }
}

pub fn info(msg: &str) {
    write_entry("INFO", msg);
}

pub fn warn(msg: &str) {
    write_entry("WARN", msg);
}

pub fn error(msg: &str) {
    write_entry("ERROR", msg);
}

fn resolve_log_path() -> Option<PathBuf> {
    let mut guard = LOG_STATE.lock().ok()?;
    if let Some(ref p) = *guard {
        return Some(p.clone());
    }
    let dir = paths::data_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("otoha.log");
    // 日志超过 2MB 自动轮转，防止无限增长
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let old = dir.join("otoha.old.log");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(&path, &old);
        }
    }
    *guard = Some(path.clone());
    Some(path)
}

fn write_entry(level: &str, msg: &str) {
    let ts = format_timestamp();
    let line = format!("[{ts}] [{level}] {msg}\n");
    if let Some(path) = resolve_log_path() {
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

fn format_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let hours = (secs / 3600) % 24;
    let minutes = (secs / 60) % 60;
    let seconds = secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}
