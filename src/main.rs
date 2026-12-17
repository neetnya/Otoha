#![windows_subsystem = "windows"]

mod audio;
mod core;
mod lyrics;
mod media;
mod models;
mod native;
mod ui;

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

use crate::core::command_line::CommandLine;
use crate::core::log;
use crate::core::paths;
use crate::core::single_instance::SingleInstance;
use crate::native::win32::to_wide;
use crate::ui::main_window::MainWindow;

static PANIC_DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);

fn show_error_dialog(title: &str, body: &str) {
    let w_title = to_wide(title);
    let w_body = to_wide(body);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(w_body.as_ptr()),
            PCWSTR(w_title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "未知异常".to_string()
        };

        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();

        let log_msg = format!("未捕获 panic (thread={thread_name}, at={location}): {payload}");
        log::error(&log_msg);

        if !PANIC_DIALOG_SHOWN.swap(true, Ordering::SeqCst) {
            let log_path = paths::data_dir().join("otoha.log");
            let user_msg = format!(
                "Otoha 遇到意外错误，即将退出。\n\n原因：{payload}\n位置：{location}\n日志：{}",
                log_path.display()
            );
            show_error_dialog("Otoha 意外终止", &user_msg);
        }
    }));
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let cli = CommandLine::parse(std::env::args().skip(1));
    if let Some(ref dir) = cli.data_dir_override {
        paths::override_data_dir(dir.clone());
    }

    install_panic_hook();

    if cli.show_help {
        CommandLine::print_help();
        unsafe {
            CoUninitialize();
        }
        return;
    }

    let single = match SingleInstance::try_acquire() {
        Ok(s) => s,
        Err(pipe_name) => {
            SingleInstance::send_to_existing(&pipe_name, &cli.files);
            unsafe {
                CoUninitialize();
            }
            return;
        }
    };

    log::info("Otoha · 音羽 (Rust 原生版) 启动");

    if let Err(e) = MainWindow::create_and_run(cli, single) {
        log::error(&format!("主窗口运行失败: {e}"));
        let log_path = paths::data_dir().join("otoha.log");
        show_error_dialog(
            "Otoha 启动失败",
            &format!("主窗口初始化失败：{e}\n\n详细信息已写入日志：{}", log_path.display()),
        );
    }

    crate::core::config::flush_async_saves();

    unsafe {
        CoUninitialize();
    }
}
