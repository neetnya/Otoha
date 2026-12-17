use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::audio::dsp;
use crate::lyrics::finder;
use crate::media::scanner;
use crate::native::win32::{WM_APP_METADATA_BATCH, WM_APP_METADATA_DONE};

const FLUSH_INTERVAL: Duration = Duration::from_millis(350);

#[derive(Debug, Clone)]
pub struct FilledMetadata {
    pub path: String,
    pub duration: f64,
    pub has_lyrics: i32,
    pub loudness_rms_db: Option<f32>,
}

struct QueueState {
    queue: Vec<String>,
    queued_set: HashSet<String>,
    active_workers: usize,
    generation: u64,
}

struct Shared {
    state: Mutex<QueueState>,
    completed: Mutex<Vec<FilledMetadata>>,
    notify_hwnd: Mutex<Option<isize>>,
    last_flush: Mutex<Instant>,
}

/// 后台并发元数据补全器：单锁原子管理队列/代次/工作线程数，彻底消除 TOCTOU 卡死与取消后脏结果。
pub struct MetadataFiller {
    shared: Arc<Shared>,
    max_parallel: usize,
}

impl MetadataFiller {
    pub fn new(hwnd: HWND) -> Self {
        let cpus = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let max_parallel = (cpus / 2).clamp(1, 2);
        let shared = Arc::new(Shared {
            state: Mutex::new(QueueState {
                queue: Vec::new(),
                queued_set: HashSet::new(),
                active_workers: 0,
                generation: 1,
            }),
            completed: Mutex::new(Vec::new()),
            notify_hwnd: Mutex::new(Some(hwnd.0 as isize)),
            last_flush: Mutex::new(Instant::now()),
        });
        Self {
            shared,
            max_parallel,
        }
    }

    pub fn enqueue(&self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }

        let to_start = {
            let Ok(mut st) = self.shared.state.lock() else {
                return;
            };
            for p in paths {
                if !p.is_empty() && st.queued_set.insert(p.to_lowercase()) {
                    st.queue.push(p);
                }
            }
            let queue_len = st.queue.len();
            if queue_len == 0 {
                return;
            }
            let slots = self.max_parallel.saturating_sub(st.active_workers);
            let spawn_n = slots.min(queue_len);
            st.active_workers += spawn_n;
            spawn_n
        };

        for _ in 0..to_start {
            let shared = Arc::clone(&self.shared);
            thread::spawn(move || worker_loop(shared));
        }
    }

    pub fn drain_completed(&self) -> Vec<FilledMetadata> {
        self.shared
            .completed
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }

    pub fn cancel(&self) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.generation = st.generation.wrapping_add(1);
            st.queue.clear();
            st.queued_set.clear();
        }
        if let Ok(mut c) = self.shared.completed.lock() {
            c.clear();
        }
    }
}

impl Drop for MetadataFiller {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn worker_loop(shared: Arc<Shared>) {
    // 降低后台扫描与响度计算线程优先级，避免大批量导入时与 UI/音频播放争抢 CPU
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }

    loop {
        let next_job = {
            let Ok(mut st) = shared.state.lock() else {
                return;
            };
            if let Some(p) = st.queue.pop() {
                st.queued_set.remove(&p.to_lowercase());
                Some((p, st.generation))
            } else {
                // 在同一把锁下递减活跃计数并判定整批结束，杜绝 TOCTOU 永久卡死
                st.active_workers = st.active_workers.saturating_sub(1);
                let finished = st.active_workers == 0 && st.queue.is_empty();
                drop(st);
                if finished {
                    post_ui(&shared, WM_APP_METADATA_BATCH);
                    post_ui(&shared, WM_APP_METADATA_DONE);
                }
                return;
            }
        };

        let Some((path, job_gen)) = next_job else {
            return;
        };

        let p = Path::new(&path);
        let (duration, loudness_rms_db) = if p.exists() {
            if let Some(probe) = dsp::probe_track_audio(p) {
                let dur = if probe.duration > 0.0 {
                    probe.duration
                } else {
                    scanner::probe_duration(p)
                };
                (dur, probe.rms_db)
            } else {
                (scanner::probe_duration(p), None)
            }
        } else {
            (0.0, None)
        };
        let has_lyrics = if finder::find_lyrics_file(&path).is_some() {
            1
        } else {
            0
        };

        // 提交前校验代次：若已被 cancel()，直接丢弃脏结果
        let still_valid = shared
            .state
            .lock()
            .map(|st| st.generation == job_gen)
            .unwrap_or(false);
        if !still_valid {
            continue;
        }

        if let Ok(mut comp) = shared.completed.lock() {
            comp.push(FilledMetadata {
                path,
                duration,
                has_lyrics,
                loudness_rms_db,
            });
        }

        let should_flush = shared
            .last_flush
            .lock()
            .map(|mut last| {
                if last.elapsed() >= FLUSH_INTERVAL {
                    *last = Instant::now();
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);

        if should_flush {
            post_ui(&shared, WM_APP_METADATA_BATCH);
        }
    }
}

fn post_ui(shared: &Shared, msg: u32) {
    if let Ok(g) = shared.notify_hwnd.lock() {
        if let Some(raw) = *g {
            unsafe {
                let _ = PostMessageW(HWND(raw as *mut _), msg, None, None);
            }
        }
    }
}
