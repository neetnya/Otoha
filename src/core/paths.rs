use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::core::log;

static DATA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn exe_dir() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 便携优先数据目录：
/// 1. 环境变量 OTOHA_DATA_DIR（兼容 LUMEN_DATA_DIR）
/// 2. 程序旁边的 data\
/// 3. 当前工作目录下的 data\
/// 4. %APPDATA%\Otoha
pub fn data_dir() -> PathBuf {
    if let Ok(mut guard) = DATA_DIR.lock() {
        if let Some(ref p) = *guard {
            return p.clone();
        }

        if let Ok(forced) = env::var("OTOHA_DATA_DIR").or_else(|_| env::var("LUMEN_DATA_DIR")) {
            let trimmed = forced.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if try_prepare(&p) {
                    *guard = Some(p.clone());
                    return p;
                }
            }
        }

        let portable = exe_dir().join("data");
        if try_prepare(&portable) {
            *guard = Some(portable.clone());
            return portable;
        }

        if let Ok(cwd) = env::current_dir() {
            if !cwd.as_os_str().eq_ignore_ascii_case(exe_dir().as_os_str()) {
                let local = cwd.join("data");
                if try_prepare(&local) {
                    *guard = Some(local.clone());
                    return local;
                }
            }
        }

        let roaming = env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| exe_dir())
            .join("Otoha");
        let _ = try_prepare(&roaming);
        *guard = Some(roaming.clone());
        return roaming;
    }

    exe_dir().join("data")
}

pub fn config_file() -> PathBuf {
    data_dir().join("library.json")
}

pub fn override_data_dir(dir: PathBuf) {
    let _ = try_prepare(&dir);
    if let Ok(mut guard) = DATA_DIR.lock() {
        *guard = Some(dir);
    }
    log::reset_path();
}

fn try_prepare(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(
        ".writable.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    if fs::write(&probe, b"1").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}
