use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::audio::decoder::AudioDecoder;
use crate::audio::dsp::{self, DspParams, DspProcessor};
use crate::audio::wasapi_out::{AudioDeviceInfo, DeviceMonitor, WasapiOut, WindowsVolumeState};
use crate::core::log;
use crate::native::win32::{
    WM_APP_AUDIO_DEVICE_CHANGED, WM_APP_PLAYBACK_ENDED, WM_APP_PLAYBACK_FAILED,
    WM_APP_PLAYBACK_STARTED,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PlayMode {
    Sequential = 0, // 顺序播放（到底停止）
    RepeatList = 1, // 列表循环
    RepeatOne = 2,  // 单曲循环
}

impl PlayMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::RepeatList,
            2 => Self::RepeatOne,
            _ => Self::Sequential,
        }
    }
}

enum Command {
    Play {
        path: String,
        start_seconds: f64,
        track_lufs: Option<f32>,
        generation: u64,
    },
    Load {
        path: String,
        start_seconds: f64,
        track_lufs: Option<f32>,
        generation: u64,
    },
    Pause,
    Resume,
    Stop,
    StopSync(SyncSender<()>),
    Seek(f64),
    Shutdown,
}

struct SharedState {
    is_playing: AtomicBool,
    is_paused: AtomicBool,
    has_track: AtomicBool,
    position_bits: AtomicU64,
    duration_bits: AtomicU64,
    volume_bits: AtomicU32,
    muted: AtomicBool,
    mode: AtomicU8,
    generation: AtomicU64,

    // 护耳 / 方案 B Windows 音量反向抵消上限（音频线程无锁读取，永不做数字放大）
    active_ceiling_percent: AtomicI32,
    active_ceiling_db_bits: AtomicU32, // f32::NAN 表示按曲线估算，有限值表示精确标定 dB
    default_new_device_ceiling: AtomicI32,
    ceiling_ref_lufs_bits: AtomicU32,  // 上限基准响度（LUFS，默认 -14.0）
    win_vol_scalar_bits: AtomicU32,    // 当前 Windows 系统音量标量 (0.0~1.0, NAN 表示未知)
    win_vol_db_bits: AtomicU32,        // 当前 Windows 系统音量实际 dB
    win_vol_min_db_bits: AtomicU32,
    win_vol_max_db_bits: AtomicU32,
    win_comp_db_bits: AtomicU32,       // 当前生效的稳态反向抵消衰减 dB (<= 0.0)
    log_volume_curve: AtomicBool,
    track_lufs_bits: AtomicU32, // f32::NAN 表示尚未扫描

    device_ceilings: Mutex<HashMap<String, i32>>,
    device_ceiling_dbs: Mutex<HashMap<String, f32>>,
    current_device: Mutex<Option<AudioDeviceInfo>>,
    current_path: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
    notify_hwnd: Mutex<Option<isize>>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            is_playing: AtomicBool::new(false),
            is_paused: AtomicBool::new(false),
            has_track: AtomicBool::new(false),
            position_bits: AtomicU64::new(0.0f64.to_bits()),
            duration_bits: AtomicU64::new(0.0f64.to_bits()),
            volume_bits: AtomicU32::new(0.8f32.to_bits()),
            muted: AtomicBool::new(false),
            mode: AtomicU8::new(PlayMode::Sequential as u8),
            generation: AtomicU64::new(0),
            active_ceiling_percent: AtomicI32::new(15),
            active_ceiling_db_bits: AtomicU32::new(f32::NAN.to_bits()),
            default_new_device_ceiling: AtomicI32::new(15),
            ceiling_ref_lufs_bits: AtomicU32::new(dsp::DEFAULT_CEILING_REF_LUFS.to_bits()),
            win_vol_scalar_bits: AtomicU32::new(f32::NAN.to_bits()),
            win_vol_db_bits: AtomicU32::new(0.0f32.to_bits()),
            win_vol_min_db_bits: AtomicU32::new((-65.25f32).to_bits()),
            win_vol_max_db_bits: AtomicU32::new(0.0f32.to_bits()),
            win_comp_db_bits: AtomicU32::new(0.0f32.to_bits()),
            log_volume_curve: AtomicBool::new(true),
            track_lufs_bits: AtomicU32::new(f32::NAN.to_bits()),
            device_ceilings: Mutex::new(HashMap::new()),
            device_ceiling_dbs: Mutex::new(HashMap::new()),
            current_device: Mutex::new(None),
            current_path: Mutex::new(None),
            last_error: Mutex::new(None),
            notify_hwnd: Mutex::new(None),
        }
    }

    fn post_ui(&self, msg: u32) {
        self.post_ui_with_wparam(msg, 0);
    }

    fn post_ui_with_wparam(&self, msg: u32, wparam: usize) {
        if let Ok(g) = self.notify_hwnd.lock() {
            if let Some(raw) = *g {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), msg, WPARAM(wparam), None);
                }
            }
        }
    }

    fn dsp_params(&self) -> DspParams {
        let comp = f32::from_bits(self.win_comp_db_bits.load(Ordering::Relaxed));
        DspParams {
            volume: f32::from_bits(self.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0),
            muted: self.muted.load(Ordering::Relaxed),
            win_compensation_db: if comp.is_finite() { comp.min(0.0) } else { 0.0 },
            log_volume_curve: self.log_volume_curve.load(Ordering::Relaxed),
        }
    }

    fn current_ceiling_ref_lufs(&self) -> f32 {
        let v = f32::from_bits(self.ceiling_ref_lufs_bits.load(Ordering::Relaxed));
        if v.is_finite() {
            v.clamp(dsp::MIN_CEILING_REF_LUFS, dsp::MAX_CEILING_REF_LUFS)
        } else {
            dsp::DEFAULT_CEILING_REF_LUFS
        }
    }

    fn current_track_lufs(&self) -> f32 {
        let raw_lufs = f32::from_bits(self.track_lufs_bits.load(Ordering::Relaxed));
        if raw_lufs.is_finite() {
            raw_lufs.clamp(-60.0, 0.0)
        } else {
            // 未扫描曲目按略高于当前基准（+2 LU，上限 -7.0 LUFS）保守估算，兼顾防爆耳与扫完回填时的平滑度
            (self.current_ceiling_ref_lufs() + 2.0).min(-7.0)
        }
    }

    fn recompute_compensation(&self) -> bool {
        let ceiling_pct = self.active_ceiling_percent.load(Ordering::Relaxed).clamp(1, 100);
        let ceiling_ref_lufs = self.current_ceiling_ref_lufs();
        let win_scalar = f32::from_bits(self.win_vol_scalar_bits.load(Ordering::Relaxed));
        if !win_scalar.is_finite() || ceiling_pct >= 100 {
            let old = f32::from_bits(
                self.win_comp_db_bits
                    .swap(0.0f32.to_bits(), Ordering::Relaxed),
            );
            return old < -0.25;
        }
        let win_db = f32::from_bits(self.win_vol_db_bits.load(Ordering::Relaxed));
        let min_db = f32::from_bits(self.win_vol_min_db_bits.load(Ordering::Relaxed));
        let max_db = f32::from_bits(self.win_vol_max_db_bits.load(Ordering::Relaxed));

        let mut exact_db = f32::from_bits(self.active_ceiling_db_bits.load(Ordering::Relaxed));
        // 若 Windows 当前恰好位于设定百分比附近，自动捕捉该驱动真实的精确硬件 dB 并缓存到设备表
        let c = ceiling_pct as f32 / 100.0;
        if !exact_db.is_finite() && (win_scalar - c).abs() <= 0.006 && win_db.is_finite() {
            exact_db = win_db;
            self.active_ceiling_db_bits
                .store(win_db.to_bits(), Ordering::Relaxed);
            if let Ok(cur) = self.current_device.try_lock() {
                if let Some(ref dev) = *cur {
                    if let Ok(mut dbs) = self.device_ceiling_dbs.try_lock() {
                        dbs.insert(dev.id.clone(), win_db);
                    }
                }
            }
        }

        let track_lufs = self.current_track_lufs();
        let user_vol_gain = if self.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            let vol = f32::from_bits(self.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
            dsp::volume_to_gain(vol, self.log_volume_curve.load(Ordering::Relaxed))
        };
        let comp_db = dsp::compute_windows_compensation_db(
            ceiling_pct,
            ceiling_ref_lufs,
            if exact_db.is_finite() {
                Some(exact_db)
            } else {
                None
            },
            win_db,
            min_db,
            max_db,
            track_lufs,
            user_vol_gain,
        );
        let old = f32::from_bits(
            self.win_comp_db_bits
                .swap(comp_db.to_bits(), Ordering::Relaxed),
        );
        (old < -0.25) != (comp_db < -0.25)
    }

    fn update_windows_volume(&self, vol: WindowsVolumeState) -> bool {
        self.win_vol_scalar_bits
            .store(vol.scalar.to_bits(), Ordering::Relaxed);
        self.win_vol_db_bits
            .store(vol.db.to_bits(), Ordering::Relaxed);
        self.win_vol_min_db_bits
            .store(vol.min_db.to_bits(), Ordering::Relaxed);
        self.win_vol_max_db_bits
            .store(vol.max_db.to_bits(), Ordering::Relaxed);
        self.recompute_compensation()
    }

    /// 按设备 ID 立刻应用对应的上限（未配置的新设备走安全兜底上限）。
    fn apply_device(&self, dev: AudioDeviceInfo) -> bool {
        let ceiling = self
            .device_ceilings
            .lock()
            .ok()
            .and_then(|m| m.get(&dev.id).copied())
            .unwrap_or_else(|| self.default_new_device_ceiling.load(Ordering::Relaxed))
            .clamp(1, 100);

        let exact_db = self
            .device_ceiling_dbs
            .lock()
            .ok()
            .and_then(|m| m.get(&dev.id).copied())
            .filter(|v| v.is_finite())
            .unwrap_or(f32::NAN);

        self.active_ceiling_percent.store(ceiling, Ordering::SeqCst);
        self.active_ceiling_db_bits
            .store(exact_db.to_bits(), Ordering::SeqCst);
        let _ = self.recompute_compensation();

        self.current_device
            .lock()
            .map(|mut cur| {
                let diff = cur
                    .as_ref()
                    .map(|d| d.id != dev.id || d.name != dev.name)
                    .unwrap_or(true);
                *cur = Some(dev);
                diff
            })
            .unwrap_or(false)
    }

    fn clear_track_state(&self) {
        self.is_playing.store(false, Ordering::Relaxed);
        self.is_paused.store(false, Ordering::Relaxed);
        self.has_track.store(false, Ordering::Relaxed);
        self.position_bits
            .store(0.0f64.to_bits(), Ordering::Relaxed);
        self.duration_bits
            .store(0.0f64.to_bits(), Ordering::Relaxed);
        self.track_lufs_bits
            .store(f32::NAN.to_bits(), Ordering::Relaxed);
        if let Ok(mut g) = self.current_path.lock() {
            *g = None;
        }
        if self.recompute_compensation() {
            self.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
        }
    }
}

/// 线程安全的播放器外观：独立无 GC 音频线程驱动 Symphonia + DSP 护耳封顶 + WASAPI。
pub struct Player {
    tx: Sender<Command>,
    shared: Arc<SharedState>,
    worker: Option<JoinHandle<()>>,
}

#[allow(dead_code)]
impl Player {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(SharedState::new());
        let shared_clone = Arc::clone(&shared);

        let worker = thread::Builder::new()
            .name("otoha-audio".to_string())
            .spawn(move || audio_thread_main(rx, shared_clone))
            .expect("failed to spawn audio thread");

        Self {
            tx,
            shared,
            worker: Some(worker),
        }
    }

    pub fn bind_hwnd(&self, hwnd: HWND) {
        if let Ok(mut g) = self.shared.notify_hwnd.lock() {
            *g = Some(hwnd.0 as isize);
        }
    }

    pub fn current_generation(&self) -> u64 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    pub fn current_device(&self) -> Option<AudioDeviceInfo> {
        self.shared
            .current_device
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub fn active_ceiling_percent(&self) -> i32 {
        self.shared
            .active_ceiling_percent
            .load(Ordering::Relaxed)
            .clamp(1, 100)
    }

    pub fn windows_volume_percent(&self) -> Option<i32> {
        let s = f32::from_bits(self.shared.win_vol_scalar_bits.load(Ordering::Relaxed));
        if s.is_finite() {
            Some((s * 100.0).round().clamp(0.0, 100.0) as i32)
        } else {
            None
        }
    }

    pub fn windows_volume_db(&self) -> Option<f32> {
        let s = f32::from_bits(self.shared.win_vol_scalar_bits.load(Ordering::Relaxed));
        let db = f32::from_bits(self.shared.win_vol_db_bits.load(Ordering::Relaxed));
        if s.is_finite() && db.is_finite() {
            Some(db)
        } else {
            None
        }
    }

    pub fn is_actively_capping(&self) -> bool {
        let comp = f32::from_bits(self.shared.win_comp_db_bits.load(Ordering::Relaxed));
        comp.is_finite() && comp < -0.25
    }

    pub fn active_compensation_db(&self) -> f32 {
        let comp = f32::from_bits(self.shared.win_comp_db_bits.load(Ordering::Relaxed));
        if comp.is_finite() {
            comp
        } else {
            0.0
        }
    }

    /// 由 UI 在打开护耳菜单前同步一次实时 Windows 音量，确保补偿显示与当前系统音量零滞后一致。
    pub fn refresh_windows_volume(&self, vol: WindowsVolumeState) {
        if self.shared.update_windows_volume(vol) {
            self.shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
        }
    }

    pub fn sync_protection_config(
        &self,
        device_ceilings: HashMap<String, i32>,
        device_ceiling_dbs: HashMap<String, f32>,
        default_new_device_ceiling: i32,
        ceiling_ref_lufs: f32,
        log_volume_curve: bool,
    ) {
        let def_c = default_new_device_ceiling.clamp(1, 100);
        let prev_def_c = self
            .shared
            .default_new_device_ceiling
            .swap(def_c, Ordering::SeqCst);
        let ref_lufs = if ceiling_ref_lufs.is_finite() {
            ceiling_ref_lufs.clamp(dsp::MIN_CEILING_REF_LUFS, dsp::MAX_CEILING_REF_LUFS)
        } else {
            dsp::DEFAULT_CEILING_REF_LUFS
        };
        self.shared
            .ceiling_ref_lufs_bits
            .store(ref_lufs.to_bits(), Ordering::SeqCst);
        self.shared
            .log_volume_curve
            .store(log_volume_curve, Ordering::Relaxed);

        let prev_ceilings = self
            .shared
            .device_ceilings
            .lock()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();
        let prev_dbs = self
            .shared
            .device_ceiling_dbs
            .lock()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();

        // 若某设备上限百分比未变且此前已自动捕捉过硬件精确 dB，保留之以避免改其他设置时音量跳变
        let mut merged_dbs = device_ceiling_dbs;
        for (dev_id, prev_db) in prev_dbs {
            if !prev_db.is_finite() || merged_dbs.contains_key(&dev_id) {
                continue;
            }
            let old_pct = prev_ceilings
                .get(&dev_id)
                .copied()
                .unwrap_or(prev_def_c)
                .clamp(1, 100);
            let new_pct = device_ceilings
                .get(&dev_id)
                .copied()
                .unwrap_or(def_c)
                .clamp(1, 100);
            if old_pct == new_pct && new_pct < 100 {
                merged_dbs.insert(dev_id, prev_db);
            }
        }

        if let Ok(mut map) = self.shared.device_ceilings.lock() {
            *map = device_ceilings;
        }
        if let Ok(mut map) = self.shared.device_ceiling_dbs.lock() {
            *map = merged_dbs;
        }

        // 立刻刷新当前活跃设备的上限与补偿 dB
        let cur_id = self
            .shared
            .current_device
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|d| d.id.clone()));
        if let Some(id) = cur_id {
            let ceiling = self
                .shared
                .device_ceilings
                .lock()
                .ok()
                .and_then(|m| m.get(&id).copied())
                .unwrap_or(def_c)
                .clamp(1, 100);
            let exact_db = self
                .shared
                .device_ceiling_dbs
                .lock()
                .ok()
                .and_then(|m| m.get(&id).copied())
                .filter(|v| v.is_finite())
                .unwrap_or(f32::NAN);
            self.shared
                .active_ceiling_percent
                .store(ceiling, Ordering::SeqCst);
            self.shared
                .active_ceiling_db_bits
                .store(exact_db.to_bits(), Ordering::SeqCst);
        } else {
            self.shared
                .active_ceiling_percent
                .store(def_c, Ordering::SeqCst);
            self.shared
                .active_ceiling_db_bits
                .store(f32::NAN.to_bits(), Ordering::SeqCst);
        }
        let _ = self.shared.recompute_compensation();
    }

    pub fn set_track_lufs(&self, lufs: Option<f32>) {
        let r = lufs.filter(|v| v.is_finite()).unwrap_or(f32::NAN);
        self.shared
            .track_lufs_bits
            .store(r.to_bits(), Ordering::Relaxed);
        if self.shared.recompute_compensation() {
            self.shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
        }
    }

    pub fn current_path(&self) -> Option<String> {
        self.shared.current_path.lock().ok().and_then(|g| g.clone())
    }

    pub fn take_last_error(&self) -> Option<String> {
        self.shared.last_error.lock().ok().and_then(|mut g| g.take())
    }

    pub fn has_track(&self) -> bool {
        self.shared.has_track.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.shared.is_playing.load(Ordering::Relaxed)
    }

    pub fn is_paused(&self) -> bool {
        self.shared.is_paused.load(Ordering::Relaxed)
    }

    pub fn position_seconds(&self) -> f64 {
        f64::from_bits(self.shared.position_bits.load(Ordering::Relaxed))
    }

    pub fn duration_seconds(&self) -> f64 {
        f64::from_bits(self.shared.duration_bits.load(Ordering::Relaxed))
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.shared.volume_bits.load(Ordering::Relaxed))
    }

    pub fn set_volume(&self, volume: f32) {
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            self.volume()
        };
        self.shared
            .volume_bits
            .store(clamped.to_bits(), Ordering::Relaxed);
        if self.shared.recompute_compensation() {
            self.shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
        }
    }

    pub fn muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
        if self.shared.recompute_compensation() {
            self.shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
        }
    }

    pub fn mode(&self) -> PlayMode {
        PlayMode::from_i32(self.shared.mode.load(Ordering::Relaxed) as i32)
    }

    pub fn set_mode(&self, mode: PlayMode) {
        self.shared.mode.store(mode as u8, Ordering::Relaxed);
    }

    pub fn play(&self, path: String, start_seconds: f64, track_lufs: Option<f32>) {
        let gen = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let start = if start_seconds.is_finite() {
            start_seconds.max(0.0)
        } else {
            0.0
        };
        if let Ok(mut g) = self.shared.current_path.lock() {
            *g = Some(path.clone());
        }
        self.shared
            .position_bits
            .store(start.to_bits(), Ordering::Relaxed);
        let _ = self.tx.send(Command::Play {
            path,
            start_seconds: start,
            track_lufs,
            generation: gen,
        });
    }

    pub fn load(&self, path: String, start_seconds: f64, track_lufs: Option<f32>) {
        let gen = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let start = if start_seconds.is_finite() {
            start_seconds.max(0.0)
        } else {
            0.0
        };
        if let Ok(mut g) = self.shared.current_path.lock() {
            *g = Some(path.clone());
        }
        self.shared.has_track.store(true, Ordering::Relaxed);
        self.shared.is_playing.store(false, Ordering::Relaxed);
        self.shared.is_paused.store(true, Ordering::Relaxed);
        self.shared
            .position_bits
            .store(start.to_bits(), Ordering::Relaxed);
        let _ = self.tx.send(Command::Load {
            path,
            start_seconds: start,
            track_lufs,
            generation: gen,
        });
    }

    pub fn pause(&self) {
        self.shared.is_playing.store(false, Ordering::Relaxed);
        self.shared.is_paused.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Command::Pause);
    }

    pub fn resume(&self) {
        if self.shared.has_track.load(Ordering::Relaxed) {
            self.shared.is_playing.store(true, Ordering::Relaxed);
            self.shared.is_paused.store(false, Ordering::Relaxed);
        }
        let _ = self.tx.send(Command::Resume);
    }

    pub fn toggle_play_pause(&self) {
        if self.is_playing() {
            self.pause();
        } else if self.has_track() {
            self.resume();
        }
    }

    pub fn stop(&self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.clear_track_state();
        let _ = self.tx.send(Command::Stop);
    }

    /// 同步停止并等待音频线程释放当前文件句柄（用于删除正在播放的文件前，最多等待 300ms）。
    pub fn stop_sync(&self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.clear_track_state();
        let (ack_tx, ack_rx) = mpsc::sync_channel(0);
        if self.tx.send(Command::StopSync(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_millis(300));
        }
    }

    pub fn seek(&self, seconds: f64) {
        if seconds.is_finite() {
            let clamped = seconds.max(0.0);
            self.shared
                .position_bits
                .store(clamped.to_bits(), Ordering::Relaxed);
            let _ = self.tx.send(Command::Seek(clamped));
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn try_reopen_output(
    monitor: &mut DeviceMonitor,
    shared: &SharedState,
    output: &mut Option<WasapiOut>,
    dsp: &mut DspProcessor,
    preferred_sr: Option<u32>,
) -> bool {
    *output = None;
    match monitor.open_default_output(preferred_sr) {
        Ok(mut new_out) => {
            shared.apply_device(new_out.device.clone());
            if let Some(vol) = new_out.read_windows_volume() {
                let _ = shared.update_windows_volume(vol);
            }
            // 热切到新设备（如插上高灵敏度耳机）时首帧直接对齐新目标衰减，防止沿用旧设备高增益
            dsp.reset_for_new_track();
            shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
            if new_out.start().is_ok() {
                *output = Some(new_out);
                return true;
            }
            false
        }
        Err(e) => {
            log::warn(&format!("热重建 WASAPI 音频设备失败: {e}"));
            false
        }
    }
}

fn audio_thread_main(rx: Receiver<Command>, shared: Arc<SharedState>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }

    let mut monitor = DeviceMonitor::new();

    // 启动时立刻探测默认设备与 Windows 系统音量，套用对应上限
    if let Some(dev) = monitor.default_device_info() {
        shared.apply_device(dev);
        if let Some(vol) = monitor.default_device_volume() {
            let _ = shared.update_windows_volume(vol);
        }
        shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
    }

    let mut decoder: Option<AudioDecoder> = None;
    let mut output: Option<WasapiOut> = None;
    let mut dsp = DspProcessor::new();
    let mut playing = false;
    let mut sample_scratch: Vec<f32> = Vec::new();
    let mut active_path: Option<String> = None;
    let mut active_generation: u64 = 0;
    let mut last_device_poll = Instant::now();

    loop {
        if !playing {
            // 空闲时带 500ms 超时等待，顺便检测插拔耳机/默认设备切换并即时更新 UI 上限显示
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(cmd) => {
                    if !handle_command(
                        cmd,
                        &mut monitor,
                        &shared,
                        &mut decoder,
                        &mut output,
                        &mut dsp,
                        &mut playing,
                        &mut active_path,
                        &mut active_generation,
                    ) {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let mut notify = false;
                    if let Some(dev) = monitor.default_device_info() {
                        if shared.apply_device(dev.clone()) {
                            log::info(&format!("检测到默认音频设备切换: {}", dev.name));
                            if output
                                .as_ref()
                                .map(|o| o.device.id != dev.id)
                                .unwrap_or(false)
                            {
                                output = None;
                            }
                            notify = true;
                        }
                    }
                    if let Some(vol) = monitor.default_device_volume() {
                        if shared.update_windows_volume(vol) {
                            notify = true;
                        }
                    }
                    if notify {
                        shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }

        // 播放中：先非阻塞排空所有积压命令
        let mut should_exit = false;
        while let Ok(cmd) = rx.try_recv() {
            if !handle_command(
                cmd,
                &mut monitor,
                &shared,
                &mut decoder,
                &mut output,
                &mut dsp,
                &mut playing,
                &mut active_path,
                &mut active_generation,
            ) {
                should_exit = true;
                break;
            }
        }
        if should_exit {
            break;
        }
        if !playing {
            continue;
        }

        // 每 400ms 复用单一 COM 枚举器检查默认设备热插拔，无缝切流并先切安全上限再出声
        if last_device_poll.elapsed() >= Duration::from_millis(400) {
            last_device_poll = Instant::now();
            if let Some(dev) = monitor.default_device_info() {
                let device_changed = output
                    .as_ref()
                    .map(|o| o.device.id != dev.id)
                    .unwrap_or(true);
                if device_changed {
                    log::info(&format!("播放中检测到音频设备热切换: {}", dev.name));
                    let pref_sr = decoder.as_mut().map(|d| d.sample_rate());
                    if !try_reopen_output(&mut monitor, &shared, &mut output, &mut dsp, pref_sr) {
                        playing = false;
                        shared.is_playing.store(false, Ordering::Relaxed);
                        shared.is_paused.store(true, Ordering::Relaxed);
                        shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
                        continue;
                    }
                }
            }
        }

        let (Some(ref mut dec), Some(ref mut out)) = (&mut decoder, &mut output) else {
            playing = false;
            shared.is_playing.store(false, Ordering::Relaxed);
            shared.is_paused.store(true, Ordering::Relaxed);
            continue;
        };

        out.wait_for_buffer(15);

        let avail = match out.available_frames() {
            Ok(a) => a,
            Err(e) => {
                log::warn(&format!("音频设备中断，尝试热重建输出: {e}"));
                let pref_sr = Some(dec.sample_rate());
                if try_reopen_output(&mut monitor, &shared, &mut output, &mut dsp, pref_sr) {
                    continue;
                }
                playing = false;
                shared.is_playing.store(false, Ordering::Relaxed);
                shared.is_paused.store(true, Ordering::Relaxed);
                shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
                continue;
            }
        };

        if avail == 0 {
            continue;
        }

        let needed_samples = avail as usize * out.channels;
        if sample_scratch.len() < needed_samples {
            sample_scratch.resize(needed_samples, 0.0);
        }

        let read_frames = dec.read_frames(
            &mut sample_scratch[..needed_samples],
            out.sample_rate,
            out.channels,
        );

        // 每帧缓冲写入前实时读取 Windows 系统音量，确保超上限立刻反向抵消（方案 B）
        if let Some(vol) = out.read_windows_volume() {
            if shared.update_windows_volume(vol) {
                shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
            }
        }

        let written_samples = read_frames * out.channels;
        if written_samples > 0 {
            let params = shared.dsp_params();
            dsp.process_interleaved(
                &mut sample_scratch[..written_samples],
                out.channels,
                out.sample_rate,
                params,
            );
        }
        if written_samples < needed_samples {
            sample_scratch[written_samples..needed_samples].fill(0.0);
        }

        if read_frames > 0 {
            if let Err(e) =
                out.write_f32_frames(&sample_scratch[..needed_samples], read_frames as u32)
            {
                log::warn(&format!("写入 WASAPI 缓冲失败，尝试热重建: {e}"));
                let pref_sr = Some(dec.sample_rate());
                if try_reopen_output(&mut monitor, &shared, &mut output, &mut dsp, pref_sr) {
                    continue;
                }
                playing = false;
                shared.is_playing.store(false, Ordering::Relaxed);
                shared.is_paused.store(true, Ordering::Relaxed);
                shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
                continue;
            }
            shared
                .position_bits
                .store(dec.position_seconds().to_bits(), Ordering::Relaxed);
        }

        if dec.is_eof() {
            // 等待约 45ms 让最后 35ms 共享缓冲排空，同时若收到新命令则立即打断
            if let Ok(cmd) = rx.recv_timeout(Duration::from_millis(45)) {
                if !handle_command(
                    cmd,
                    &mut monitor,
                    &shared,
                    &mut decoder,
                    &mut output,
                    &mut dsp,
                    &mut playing,
                    &mut active_path,
                    &mut active_generation,
                ) {
                    break;
                }
                continue;
            }
            if let Some(out) = output.as_mut() {
                out.stop();
            }
            playing = false;
            shared.is_playing.store(false, Ordering::Relaxed);
            shared.is_paused.store(false, Ordering::Relaxed);
            shared.post_ui_with_wparam(WM_APP_PLAYBACK_ENDED, active_generation as usize);
        }
    }

    drop(output);
    drop(decoder);
    drop(monitor);
    unsafe {
        CoUninitialize();
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: Command,
    monitor: &mut DeviceMonitor,
    shared: &SharedState,
    decoder: &mut Option<AudioDecoder>,
    output: &mut Option<WasapiOut>,
    dsp: &mut DspProcessor,
    playing: &mut bool,
    active_path: &mut Option<String>,
    active_generation: &mut u64,
) -> bool {
    match cmd {
        Command::Shutdown => {
            if let Some(out) = output.as_mut() {
                out.stop();
            }
            *playing = false;
            return false;
        }
        Command::Stop => {
            if let Some(out) = output.as_mut() {
                out.reset();
            }
            *decoder = None;
            *active_path = None;
            *playing = false;
            shared.clear_track_state();
        }
        Command::StopSync(ack) => {
            if let Some(out) = output.as_mut() {
                out.reset();
            }
            *decoder = None;
            *active_path = None;
            *playing = false;
            shared.clear_track_state();
            let _ = ack.send(());
        }
        Command::Pause => {
            if *playing {
                if let Some(out) = output.as_mut() {
                    out.stop();
                }
                *playing = false;
                shared.is_playing.store(false, Ordering::Relaxed);
                shared.is_paused.store(true, Ordering::Relaxed);
            }
        }
        Command::Resume => {
            if decoder.is_some() {
                // 恢复前确认默认设备未变
                if let Some(dev) = monitor.default_device_info() {
                    if output.as_ref().map(|o| o.device.id != dev.id).unwrap_or(true) {
                        *output = None;
                    }
                }
                if output.is_none() {
                    let pref_sr = decoder.as_mut().map(|d| d.sample_rate());
                    match monitor.open_default_output(pref_sr) {
                        Ok(o) => {
                            let mut notify = shared.apply_device(o.device.clone());
                            if let Some(vol) = o.read_windows_volume() {
                                notify |= shared.update_windows_volume(vol);
                            }
                            if notify {
                                shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
                            }
                            *output = Some(o);
                        }
                        Err(e) => {
                            report_failure(
                                shared,
                                active_path.as_deref(),
                                &e,
                                *active_generation,
                            );
                            return true;
                        }
                    }
                }
                if let Some(out) = output.as_mut() {
                    if let Some(vol) = out.read_windows_volume() {
                        let _ = shared.update_windows_volume(vol);
                    }
                    if let Err(e) = out.start() {
                        report_failure(shared, active_path.as_deref(), &e, *active_generation);
                        return true;
                    }
                    *playing = true;
                    shared.is_playing.store(true, Ordering::Relaxed);
                    shared.is_paused.store(false, Ordering::Relaxed);
                }
            }
        }
        Command::Seek(secs) => {
            if let Some(dec) = decoder.as_mut() {
                let was_playing = *playing;
                if let Some(out) = output.as_mut() {
                    out.reset();
                }
                if let Err(e) = dec.seek(secs) {
                    log::warn(&e);
                } else {
                    shared
                        .position_bits
                        .store(dec.position_seconds().to_bits(), Ordering::Relaxed);
                }
                if was_playing {
                    if let Some(out) = output.as_mut() {
                        let _ = out.start();
                    }
                }
            }
        }
        Command::Play {
            path,
            start_seconds,
            track_lufs,
            generation,
        } => {
            if generation != shared.generation.load(Ordering::SeqCst) {
                return true;
            }
            open_track(
                &path,
                start_seconds,
                track_lufs,
                true,
                generation,
                monitor,
                shared,
                decoder,
                output,
                dsp,
                playing,
                active_path,
                active_generation,
            );
        }
        Command::Load {
            path,
            start_seconds,
            track_lufs,
            generation,
        } => {
            if generation != shared.generation.load(Ordering::SeqCst) {
                return true;
            }
            open_track(
                &path,
                start_seconds,
                track_lufs,
                false,
                generation,
                monitor,
                shared,
                decoder,
                output,
                dsp,
                playing,
                active_path,
                active_generation,
            );
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn open_track(
    path: &str,
    start_seconds: f64,
    track_lufs: Option<f32>,
    auto_play: bool,
    generation: u64,
    monitor: &mut DeviceMonitor,
    shared: &SharedState,
    decoder: &mut Option<AudioDecoder>,
    output: &mut Option<WasapiOut>,
    dsp: &mut DspProcessor,
    playing: &mut bool,
    active_path: &mut Option<String>,
    active_generation: &mut u64,
) {
    if let Some(out) = output.as_mut() {
        out.reset();
    }
    *playing = false;
    *decoder = None;
    *active_path = None;
    *active_generation = generation;

    // 停掉旧曲目后再切新曲目 LUFS，避免污染上一首尾音或被过期命令误改
    let lufs_bits = track_lufs.filter(|v| v.is_finite()).unwrap_or(f32::NAN).to_bits();
    shared.track_lufs_bits.store(lufs_bits, Ordering::Relaxed);
    if shared.recompute_compensation() {
        shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
    }

    let pb = PathBuf::from(path);
    if !pb.exists() {
        shared.clear_track_state();
        if auto_play {
            report_failure(shared, Some(path), "文件不存在", generation);
        }
        return;
    }

    let mut dec = match AudioDecoder::open(&pb) {
        Ok(d) => d,
        Err(e) => {
            shared.clear_track_state();
            if auto_play {
                report_failure(shared, Some(path), &e, generation);
            } else {
                log::warn(&format!("恢复加载失败 {path}: {e}"));
            }
            return;
        }
    };

    if start_seconds.is_finite() && start_seconds > 0.05 {
        let dur = dec.duration_seconds();
        if dur <= 0.0 || start_seconds < dur {
            let _ = dec.seek(start_seconds);
        }
    }

    // 切歌前确认默认设备与曲目原始采样率是否变更（采样率不同时重建 WASAPI 流，由 Windows 高质量 SRC 接管）
    let track_sr = dec.sample_rate();
    if let Some(dev) = monitor.default_device_info() {
        if output
            .as_ref()
            .map(|o| o.device.id != dev.id || o.requested_sample_rate != Some(track_sr))
            .unwrap_or(false)
        {
            *output = None;
        }
    }

    if output.is_none() {
        match monitor.open_default_output(Some(track_sr)) {
            Ok(o) => {
                let mut notify = shared.apply_device(o.device.clone());
                if let Some(vol) = o.read_windows_volume() {
                    notify |= shared.update_windows_volume(vol);
                }
                if notify {
                    shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
                }
                *output = Some(o);
            }
            Err(e) => {
                shared.clear_track_state();
                if auto_play {
                    report_failure(shared, Some(path), &e, generation);
                } else {
                    log::warn(&format!("打开音频设备失败: {e}"));
                }
                return;
            }
        }
    } else if let Some(out) = output.as_ref() {
        if let Some(vol) = out.read_windows_volume() {
            if shared.update_windows_volume(vol) {
                shared.post_ui(WM_APP_AUDIO_DEVICE_CHANGED);
            }
        }
    }

    dsp.reset_for_new_track();
    let pos = dec.position_seconds();
    let dur = dec.duration_seconds();
    *decoder = Some(dec);
    *active_path = Some(path.to_string());

    if let Ok(mut g) = shared.current_path.lock() {
        *g = Some(path.to_string());
    }
    shared.has_track.store(true, Ordering::Relaxed);
    shared.position_bits.store(pos.to_bits(), Ordering::Relaxed);
    shared.duration_bits.store(dur.to_bits(), Ordering::Relaxed);

    if auto_play {
        if let Some(out) = output.as_mut() {
            if let Err(e) = out.start() {
                shared.clear_track_state();
                *decoder = None;
                *active_path = None;
                report_failure(shared, Some(path), &e, generation);
                return;
            }
        }
        *playing = true;
        shared.is_playing.store(true, Ordering::Relaxed);
        shared.is_paused.store(false, Ordering::Relaxed);
        shared.post_ui_with_wparam(WM_APP_PLAYBACK_STARTED, generation as usize);
    } else {
        shared.is_playing.store(false, Ordering::Relaxed);
        shared.is_paused.store(true, Ordering::Relaxed);
    }
}

fn report_failure(shared: &SharedState, path: Option<&str>, reason: &str, generation: u64) {
    let name = path
        .and_then(|p| {
            PathBuf::from(p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let msg = if name.is_empty() {
        format!("播放失败：{reason}")
    } else {
        format!("{name} 播放失败：{reason}")
    };
    log::error(&msg);
    if let Ok(mut g) = shared.last_error.lock() {
        *g = Some(msg);
    }
    shared.is_playing.store(false, Ordering::Relaxed);
    shared.post_ui_with_wparam(WM_APP_PLAYBACK_FAILED, generation as usize);
}
