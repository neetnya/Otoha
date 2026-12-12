use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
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

struct Shared {
    queue: Mutex<Vec<String>>,
    queued_set: Mutex<HashSet<String>>,
    completed: Mutex<Vec<FilledMetadata>>,
    active_workers: AtomicUsize,
    cancelled: AtomicBool,
    notify_hwnd: Mutex<Option<isize>>,
    last_flush: Mutex<Instant>,
}

/// 后台并发元数据补全器（限制并发线程数，按节流批次通过 WM_APP_METADATA_BATCH 回传 UI）。
pub struct MetadataFiller {
    shared: Arc<Shared>,
    max_parallel: usize,
}

impl MetadataFiller {
    pub fn new(hwnd: HWND) -> Self {
        let cpus = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let max_parallel = cpus.clamp(2, 6);
        let shared = Arc::new(Shared {
            queue: Mutex::new(Vec::new()),
            queued_set: Mutex::new(HashSet::new()),
            completed: Mutex::new(Vec::new()),
            active_workers: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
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
        self.shared.cancelled.store(false, Ordering::SeqCst);

        let queue_len = {
            let mut q = self.shared.queue.lock().unwrap();
            let mut set = self.shared.queued_set.lock().unwrap();
            for p in paths {
                if !p.is_empty() && set.insert(p.to_lowercase()) {
                    q.push(p);
                }
            }
            q.len()
        };

        if queue_len == 0 {
            return;
        }

        let current_active = self.shared.active_workers.load(Ordering::SeqCst);
        let slots = self.max_parallel.saturating_sub(current_active);
        let to_start = slots.min(queue_len);

        for _ in 0..to_start {
            self.shared.active_workers.fetch_add(1, Ordering::SeqCst);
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
        self.shared.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut q) = self.shared.queue.lock() {
            q.clear();
        }
        if let Ok(mut s) = self.shared.queued_set.lock() {
            s.clear();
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
    loop {
        if shared.cancelled.load(Ordering::SeqCst) {
            break;
        }

        let next_path = {
            let mut q = shared.queue.lock().unwrap();
            let p = q.pop();
            if let Some(ref s) = p {
                if let Ok(mut set) = shared.queued_set.lock() {
                    set.remove(&s.to_lowercase());
                }
            }
            p
        };

        let Some(path) = next_path else {
            break;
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

        if shared.cancelled.load(Ordering::SeqCst) {
            break;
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

    let remaining = shared.active_workers.fetch_sub(1, Ordering::SeqCst) - 1;
    let queue_empty = shared.queue.lock().map(|q| q.is_empty()).unwrap_or(true);
    if remaining == 0 && queue_empty && !shared.cancelled.load(Ordering::SeqCst) {
        post_ui(&shared, WM_APP_METADATA_BATCH);
        post_ui(&shared, WM_APP_METADATA_DONE);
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
