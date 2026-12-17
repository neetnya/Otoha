use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, GENERIC_WRITE, HANDLE,
    HWND, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::core::log;
use crate::native::win32::{to_wide, WM_APP_SINGLE_INSTANCE};

const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub enum SingleInstanceEvent {
    Activate,
    OpenFiles(Vec<String>),
}

/// 单实例管理器：使用 Win32 命名互斥体 + 命名管道，将新实例的文件参数转交给主实例。
pub struct SingleInstance {
    mutex_handle: HANDLE,
    pipe_name: String,
    running: Arc<AtomicBool>,
    target_hwnd: Arc<Mutex<Option<isize>>>,
    pending_events: Arc<Mutex<Vec<SingleInstanceEvent>>>,
    listener: Option<JoinHandle<()>>,
}

impl SingleInstance {
    pub fn try_acquire() -> Result<Self, String> {
        let suffix = compute_user_suffix();
        let mutex_name = format!("Local\\Otoha.SingleInstance.Mutex.{suffix}");
        let pipe_name = format!("\\\\.\\pipe\\Otoha.SingleInstance.Pipe.{suffix}");

        let wide_mutex = to_wide(&mutex_name);
        let handle_res = unsafe { CreateMutexW(None, true, PCWSTR(wide_mutex.as_ptr())) };
        // 必须在任何日志/IO 调用之前立刻捕获 GetLastError()，防止被打开日志文件覆写为 ERROR_ALREADY_EXISTS
        let last_err = unsafe { GetLastError() };
        let handle = match handle_res {
            Ok(h) => {
                if last_err == ERROR_ALREADY_EXISTS {
                    if !h.is_invalid() && !h.0.is_null() {
                        unsafe {
                            let _ = CloseHandle(h);
                        }
                    }
                    return Err(pipe_name);
                }
                h
            }
            Err(e) => {
                log::warn(&format!("创建单实例互斥体失败，按多实例继续: {e}"));
                HANDLE::default()
            }
        };

        let running = Arc::new(AtomicBool::new(true));
        let target_hwnd = Arc::new(Mutex::new(None));
        let pending_events = Arc::new(Mutex::new(Vec::new()));

        let mut inst = Self {
            mutex_handle: handle,
            pipe_name,
            running,
            target_hwnd,
            pending_events,
            listener: None,
        };
        inst.start_listener();
        Ok(inst)
    }

    pub fn bind_hwnd(&self, hwnd: HWND) {
        if let Ok(mut g) = self.target_hwnd.lock() {
            *g = Some(hwnd.0 as isize);
        }
        // 如果绑定前已经有排队消息，立即唤醒主窗口处理
        let has_pending = self
            .pending_events
            .lock()
            .map(|q| !q.is_empty())
            .unwrap_or(false);
        if has_pending {
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_SINGLE_INSTANCE, None, None);
            }
        }
    }

    pub fn drain_events(&self) -> Vec<SingleInstanceEvent> {
        self.pending_events
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    fn start_listener(&mut self) {
        let pipe_name = self.pipe_name.clone();
        let running = Arc::clone(&self.running);
        let target_hwnd = Arc::clone(&self.target_hwnd);
        let pending = Arc::clone(&self.pending_events);

        let handle = thread::spawn(move || {
            let wide_pipe = to_wide(&pipe_name);
            while running.load(Ordering::Relaxed) {
                let pipe = unsafe {
                    CreateNamedPipeW(
                        PCWSTR(wide_pipe.as_ptr()),
                        PIPE_ACCESS_INBOUND,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                        PIPE_UNLIMITED_INSTANCES,
                        4096,
                        4096,
                        5000,
                        None,
                    )
                };

                if pipe == INVALID_HANDLE_VALUE || pipe.0.is_null() {
                    thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                }

                let connected = unsafe { ConnectNamedPipe(pipe, None) };
                let ok = connected.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if ok && running.load(Ordering::Relaxed) {
                    if let Some(msg) = read_pipe_message(pipe) {
                        if let Some(ev) = parse_message(&msg) {
                            if let Ok(mut q) = pending.lock() {
                                q.push(ev);
                            }
                            if let Ok(g) = target_hwnd.lock() {
                                if let Some(raw) = *g {
                                    unsafe {
                                        let _ = PostMessageW(
                                            HWND(raw as *mut _),
                                            WM_APP_SINGLE_INSTANCE,
                                            None,
                                            None,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                unsafe {
                    let _ = DisconnectNamedPipe(pipe);
                    let _ = CloseHandle(pipe);
                }
            }
        });

        self.listener = Some(handle);
    }

    /// 第二个实例调用：向已有实例发送唤醒或待打开文件列表。
    pub fn send_to_existing(pipe_name: &str, files: &[String]) -> bool {
        let mut payload = String::new();
        if files.is_empty() {
            payload.push_str("ACTIVATE\n");
        } else {
            payload.push_str("OPEN\n");
            for f in files {
                payload.push_str(f);
                payload.push('\n');
            }
        }

        let wide = to_wide(pipe_name);
        unsafe {
            // 主实例刚抢到互斥体但命名管道尚未创建时短退避重试，避免同时双击多个文件时丢失参数
            for attempt in 0..10 {
                let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), 250);
                let h = CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    None,
                );
                if let Ok(h) = h {
                    let mut written = 0u32;
                    let ok =
                        WriteFile(h, Some(payload.as_bytes()), Some(&mut written), None).is_ok();
                    let _ = CloseHandle(h);
                    return ok;
                }
                if attempt < 9 {
                    thread::sleep(std::time::Duration::from_millis(80));
                }
            }
            false
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        // 唤醒可能阻塞在 ConnectNamedPipe 的监听线程
        let _ = Self::send_to_existing(&self.pipe_name, &[]);
        if let Some(h) = self.listener.take() {
            let _ = h.join();
        }
        if !self.mutex_handle.is_invalid() && !self.mutex_handle.0.is_null() {
            unsafe {
                let _ = ReleaseMutex(self.mutex_handle);
                let _ = CloseHandle(self.mutex_handle);
            }
        }
    }
}

fn read_pipe_message(pipe: HANDLE) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(pipe, Some(&mut chunk), Some(&mut read), None).is_ok() };
        if !ok || read == 0 {
            break;
        }
        if buf.len() + read as usize > MAX_MESSAGE_BYTES {
            log::warn("单实例管道消息超过 1MB 上限，已忽略");
            return None;
        }
        buf.extend_from_slice(&chunk[..read as usize]);
    }
    String::from_utf8(buf).ok()
}

fn parse_message(msg: &str) -> Option<SingleInstanceEvent> {
    let mut lines = msg.lines();
    let cmd = lines.next()?.trim();
    match cmd {
        "ACTIVATE" => Some(SingleInstanceEvent::Activate),
        "OPEN" => {
            let files: Vec<String> = lines
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect();
            if files.is_empty() {
                Some(SingleInstanceEvent::Activate)
            } else {
                Some(SingleInstanceEvent::OpenFiles(files))
            }
        }
        _ => None,
    }
}

fn compute_user_suffix() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let raw = format!("{domain}\\{user}");
    let mut hasher = DefaultHasher::new();
    raw.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}
