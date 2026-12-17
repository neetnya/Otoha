use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::core::paths;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

struct LogWriter {
    path: PathBuf,
    file: File,
    bytes: u64,
}

static LOG_STATE: Mutex<Option<LogWriter>> = Mutex::new(None);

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

fn open_writer() -> Option<LogWriter> {
    let dir = paths::data_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("otoha.log");
    rotate_if_needed(&path);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(LogWriter { path, file, bytes })
}

fn rotate_if_needed(path: &PathBuf) {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= MAX_LOG_BYTES {
            if let Some(dir) = path.parent() {
                let old = dir.join("otoha.old.log");
                let _ = fs::remove_file(&old);
                let _ = fs::rename(path, &old);
            }
        }
    }
}

fn write_entry(level: &str, msg: &str) {
    let ts = format_local_timestamp();
    let line = format!("[{ts}] [{level}] {msg}\n");
    let Ok(mut guard) = LOG_STATE.lock() else {
        return;
    };
    if guard.is_none() {
        *guard = open_writer();
    }
    if let Some(w) = guard.as_mut() {
        if w.bytes + line.len() as u64 >= MAX_LOG_BYTES {
            let path = w.path.clone();
            *guard = None;
            rotate_if_needed(&path);
            *guard = open_writer();
        }
    }
    if let Some(w) = guard.as_mut() {
        if w.file.write_all(line.as_bytes()).is_ok() {
            w.bytes = w.bytes.saturating_add(line.len() as u64);
        }
    }
}

fn format_local_timestamp() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}
