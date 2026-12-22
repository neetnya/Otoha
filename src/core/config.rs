use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};

use serde::{Deserialize, Deserializer, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

use crate::audio::dsp;
use crate::core::{log, paths};
use crate::models::group::Group;
use crate::models::sorter;
use crate::native::win32::to_wide;

static IO_GATE: Mutex<()> = Mutex::new(());

struct AsyncSaveQueue {
    pending: Option<(Config, PathBuf)>,
    writing: bool,
}

struct AsyncSaver {
    state: Mutex<AsyncSaveQueue>,
    cv: Condvar,
}

static ASYNC_SAVER: OnceLock<AsyncSaver> = OnceLock::new();

fn async_saver() -> &'static AsyncSaver {
    ASYNC_SAVER.get_or_init(|| {
        let saver = AsyncSaver {
            state: Mutex::new(AsyncSaveQueue {
                pending: None,
                writing: false,
            }),
            cv: Condvar::new(),
        };
        let _ = std::thread::Builder::new()
            .name("otoha-config-io".to_string())
            .spawn(|| loop {
                let saver = async_saver();
                let job = {
                    let Ok(mut st) = saver.state.lock() else {
                        break;
                    };
                    while st.pending.is_none() {
                        st = match saver.cv.wait(st) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                    st.writing = true;
                    st.pending.take()
                };
                if let Some((cfg, path)) = job {
                    cfg.write_disk_atomic(&path);
                }
                if let Ok(mut st) = saver.state.lock() {
                    st.writing = false;
                    if st.pending.is_none() {
                        saver.cv.notify_all();
                    }
                }
            });
        saver
    })
}

/// 等待所有排队中的异步配置写盘完成（供退出或系统关机前调用）。
pub fn flush_async_saves() {
    if let Some(saver) = ASYNC_SAVER.get() {
        if let Ok(mut st) = saver.state.lock() {
            while st.pending.is_some() || st.writing {
                st = match saver.cv.wait(st) {
                    Ok(g) => g,
                    Err(_) => break,
                };
            }
        }
    }
}

/// 反序列化可选坐标：兼容旧 WPF 版写出的 `"NaN"` / `"Infinity"` 字符串与 JSON `null`。
fn de_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Value {
        Num(f64),
        Str(String),
        Null,
    }

    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Num(v)) => Ok(if v.is_finite() { Some(v) } else { None }),
        Some(Value::Str(s)) => match s.trim().parse::<f64>() {
            Ok(v) if v.is_finite() => Ok(Some(v)),
            _ => Ok(None),
        },
    }
}

fn de_f64_or_default<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_f64(deserializer)?.unwrap_or(0.0))
}

fn default_volume() -> i32 {
    80
}
fn default_true() -> bool {
    true
}
fn default_win_w() -> f64 {
    1180.0
}
fn default_win_h() -> f64 {
    720.0
}
fn default_sort_mode() -> String {
    sorter::ADDED.to_string()
}
fn default_dl_height() -> f64 {
    92.0
}
fn default_dl_scale() -> f64 {
    1.0
}
fn default_safe_ceiling() -> i32 {
    15
}
fn default_ceiling_ref_lufs_sentinel() -> f32 {
    f32::NAN
}

/// 持久化配置（字段名沿用旧 WPF 版 library.json，可直接复用现有曲库文件）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Config {
    // ---- 播放 ----
    #[serde(default = "default_volume")]
    pub volume_percent: i32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub play_mode: i32, // 0 顺序 / 1 列表循环 / 2 单曲循环

    // ---- 护耳 / 音量上限 ----
    #[serde(default = "default_true")]
    pub log_volume_curve: bool,
    /// 未配置过的新音频设备的默认 Windows 音量上限（1~100，默认 15%，超过后由软件反向抵消）。
    #[serde(default = "default_safe_ceiling")]
    pub default_new_device_ceiling: i32,
    /// 上限公式「ref_lufs × 上限% = 最大入耳响度」的基准响度（LUFS，默认 -14.0，范围 -40.0 ~ 0.0）。
    #[serde(default = "default_ceiling_ref_lufs_sentinel")]
    pub ceiling_ref_lufs: f32,
    /// 兼容旧版 `CeilingRefDb`（60~110 dB SPL），仅用于反序列化迁移，不再写出。
    #[serde(default, rename = "CeilingRefDb", skip_serializing)]
    legacy_ceiling_ref_db: Option<i32>,
    /// 按 Windows WASAPI 设备 ID 记录的系统音量上限百分比（1~100，100 表示不限制）。
    #[serde(default)]
    pub device_ceilings: HashMap<String, i32>,
    /// 按设备 ID 缓存的精确标定上限 dB（通过“以当前系统音量封顶”记录）。
    #[serde(default)]
    pub device_ceiling_dbs: HashMap<String, f32>,
    /// 设备 ID -> 友好名称缓存（便于在 library.json 中阅读）。
    #[serde(default)]
    pub device_names: HashMap<String, String>,

    // ---- 界面 ----
    #[serde(default = "default_true")]
    pub show_lyrics_pane: bool,
    #[serde(default = "default_true")]
    pub show_list_pane: bool,

    #[serde(default, deserialize_with = "de_opt_f64")]
    pub window_left: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub window_top: Option<f64>,
    #[serde(default = "default_win_w", deserialize_with = "de_f64_or_default")]
    pub window_width: f64,
    #[serde(default = "default_win_h", deserialize_with = "de_f64_or_default")]
    pub window_height: f64,
    #[serde(default)]
    pub window_maximized: bool,

    // ---- 列表 ----
    #[serde(default = "default_sort_mode")]
    pub sort_mode: String,
    #[serde(default)]
    pub current_group_id: Option<String>,

    // ---- 桌面歌词 ----
    #[serde(default)]
    pub desktop_lyrics_visible: bool,
    #[serde(default)]
    pub desktop_lyrics_locked: bool,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub desktop_lyrics_left: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub desktop_lyrics_top: Option<f64>,
    #[serde(default = "default_dl_height", deserialize_with = "de_f64_or_default")]
    pub desktop_lyrics_height: f64,
    #[serde(default = "default_dl_scale", deserialize_with = "de_f64_or_default")]
    pub desktop_lyrics_font_scale: f64,

    // ---- 曲库 ----
    #[serde(default)]
    pub groups: Vec<Group>,
}

impl Default for Config {
    fn default() -> Self {
        let mut cfg = Self {
            volume_percent: 80,
            muted: false,
            play_mode: 0,
            log_volume_curve: true,
            default_new_device_ceiling: 15,
            ceiling_ref_lufs: dsp::DEFAULT_CEILING_REF_LUFS,
            legacy_ceiling_ref_db: None,
            device_ceilings: HashMap::new(),
            device_ceiling_dbs: HashMap::new(),
            device_names: HashMap::new(),
            show_lyrics_pane: true,
            show_list_pane: true,
            window_left: None,
            window_top: None,
            window_width: 1180.0,
            window_height: 720.0,
            window_maximized: false,
            sort_mode: sorter::ADDED.to_string(),
            current_group_id: None,
            desktop_lyrics_visible: false,
            desktop_lyrics_locked: false,
            desktop_lyrics_left: None,
            desktop_lyrics_top: None,
            desktop_lyrics_height: 92.0,
            desktop_lyrics_font_scale: 1.0,
            groups: Vec::new(),
        };
        cfg.ensure_group();
        cfg
    }
}

impl Config {
    pub fn ensure_group(&mut self) -> usize {
        if self.groups.is_empty() {
            self.groups.push(Group::new("默认分组"));
        }
        let valid_idx = self
            .current_group_id
            .as_deref()
            .and_then(|id| self.groups.iter().position(|g| g.id == id));

        match valid_idx {
            Some(idx) => idx,
            None => {
                self.current_group_id = Some(self.groups[0].id.clone());
                0
            }
        }
    }

    pub fn current_group_index(&self) -> usize {
        self.current_group_id
            .as_deref()
            .and_then(|id| self.groups.iter().position(|g| g.id == id))
            .unwrap_or(0)
    }

    pub fn current_group(&self) -> Option<&Group> {
        self.groups.get(self.current_group_index())
    }

    pub fn current_group_mut(&mut self) -> Option<&mut Group> {
        let idx = self.current_group_index();
        self.groups.get_mut(idx)
    }

    pub fn find_group_index(&self, id: &str) -> Option<usize> {
        self.groups.iter().position(|g| g.id == id)
    }

    pub fn find_group_index_by_name(&self, name: &str) -> Option<usize> {
        self.groups
            .iter()
            .position(|g| g.name.eq_ignore_ascii_case(name))
    }

    pub fn normalize(&mut self) {
        self.volume_percent = self.volume_percent.clamp(0, 100);
        self.play_mode = self.play_mode.clamp(0, 2);
        self.default_new_device_ceiling = self.default_new_device_ceiling.clamp(1, 100);
        if !self.ceiling_ref_lufs.is_finite() {
            self.ceiling_ref_lufs = match self.legacy_ceiling_ref_db.take() {
                Some(db) => dsp::legacy_spl_db_to_lufs(db),
                None => dsp::DEFAULT_CEILING_REF_LUFS,
            };
        } else {
            self.legacy_ceiling_ref_db = None;
        }
        self.ceiling_ref_lufs = (self
            .ceiling_ref_lufs
            .clamp(dsp::MIN_CEILING_REF_LUFS, dsp::MAX_CEILING_REF_LUFS)
            * 10.0)
            .round()
            / 10.0;
        for v in self.device_ceilings.values_mut() {
            *v = (*v).clamp(1, 100);
        }
        self.device_ceiling_dbs.retain(|id, db| {
            db.is_finite()
                && self
                    .device_ceilings
                    .get(id)
                    .copied()
                    .unwrap_or(self.default_new_device_ceiling)
                    < 100
        });
        if !self.window_width.is_finite() || self.window_width < 400.0 {
            self.window_width = 1180.0;
        }
        if !self.window_height.is_finite() || self.window_height < 300.0 {
            self.window_height = 720.0;
        }
        if !self.desktop_lyrics_height.is_finite() || self.desktop_lyrics_height < 46.0 {
            self.desktop_lyrics_height = 92.0;
        } else if self.desktop_lyrics_height > 320.0 {
            self.desktop_lyrics_height = 320.0;
        }
        if !self.desktop_lyrics_font_scale.is_finite() || self.desktop_lyrics_font_scale <= 0.0 {
            self.desktop_lyrics_font_scale = 1.0;
        } else {
            self.desktop_lyrics_font_scale = self.desktop_lyrics_font_scale.clamp(0.5, 3.0);
        }
        if self.sort_mode.trim().is_empty() {
            self.sort_mode = sorter::ADDED.to_string();
        }
        for g in &mut self.groups {
            if g.id.trim().is_empty() {
                g.id = uuid::Uuid::new_v4().simple().to_string();
            }
            if g.name.trim().is_empty() {
                g.name = "默认分组".to_string();
            }
            if !g.last_position_seconds.is_finite() || g.last_position_seconds < 0.0 {
                g.last_position_seconds = 0.0;
            }
        }
        self.ensure_group();
    }

    pub fn load() -> Self {
        Self::load_from(&paths::config_file())
    }

    pub fn load_from(path: &Path) -> Self {
        let _lock = IO_GATE.lock();
        let backup = backup_path(path);

        if !path.exists() {
            if backup.exists() {
                if let Some(mut cfg) = try_read_file(&backup) {
                    log::warn(&format!("主配置文件缺失，已从备份恢复: {}", backup.display()));
                    cfg.normalize();
                    return cfg;
                }
            }
            return Self::default();
        }

        if let Some(mut cfg) = try_read_file(path) {
            cfg.normalize();
            return cfg;
        }

        log::error(&format!("读取配置失败，尝试保留现场并从备份恢复: {}", path.display()));
        preserve_corrupt(path);

        if backup.exists() {
            if let Some(mut cfg) = try_read_file(&backup) {
                log::warn(&format!("已从备份恢复配置: {}", backup.display()));
                cfg.normalize();
                return cfg;
            }
        }

        Self::default()
    }

    pub fn save(&self) {
        self.save_to(&paths::config_file());
    }

    /// 后台单线程合并异步保存（永远只落盘最新快照，彻底杜绝多线程乱序覆盖旧数据）。
    pub fn save_async(&self) {
        let saver = async_saver();
        if let Ok(mut st) = saver.state.lock() {
            st.pending = Some((self.clone(), paths::config_file()));
            saver.cv.notify_one();
        }
    }

    pub fn save_to(&self, path: &Path) {
        // 同步保存前丢弃尚未落盘的更旧异步快照，确保最新状态不被旧后台任务覆盖
        if let Some(saver) = ASYNC_SAVER.get() {
            if let Ok(mut st) = saver.state.lock() {
                if st
                    .pending
                    .as_ref()
                    .map(|(_, p)| p == path)
                    .unwrap_or(false)
                {
                    st.pending = None;
                }
            }
        }
        self.write_disk_atomic(path);
    }

    fn write_disk_atomic(&self, path: &Path) {
        let _lock = IO_GATE.lock();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let json = match serde_json::to_string_pretty(self) {
            Ok(s) => s,
            Err(e) => {
                log::error(&format!("序列化配置失败: {e}"));
                return;
            }
        };

        let tmp = path.with_extension("json.tmp");
        let bak = backup_path(path);

        match File::create(&tmp) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(json.as_bytes()).and_then(|_| f.sync_data()) {
                    log::error(&format!("写入临时配置失败: {e}"));
                    let _ = fs::remove_file(&tmp);
                    return;
                }
            }
            Err(e) => {
                log::error(&format!("创建临时配置文件失败: {e}"));
                return;
            }
        }

        if path.exists() {
            let _ = fs::copy(path, &bak);
        }

        // 使用 Win32 MoveFileExW 原子覆盖目标文件，避免先删后重命名在断电/退出时丢失主配置
        let src_w = to_wide(&tmp.to_string_lossy());
        let dst_w = to_wide(&path.to_string_lossy());
        let moved = unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
            .is_ok()
        };
        if !moved {
            if let Err(e) = fs::rename(&tmp, path) {
                log::error(&format!("替换配置文件失败: {e}"));
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".bak");
    PathBuf::from(s)
}

fn try_read_file(path: &Path) -> Option<Config> {
    let bytes = fs::read(path).ok()?;
    // 兼容 UTF-8 BOM
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    serde_json::from_slice::<Config>(slice).ok()
}

fn preserve_corrupt(path: &Path) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".corrupt.{ts}"));
    let _ = fs::rename(path, PathBuf::from(s));
}
