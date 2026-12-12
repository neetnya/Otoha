#![windows_subsystem = "windows"]

mod audio;
mod core;
mod lyrics;
mod media;
mod models;
mod native;
mod ui;

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::core::command_line::CommandLine;
use crate::core::log;
use crate::core::paths;
use crate::core::single_instance::SingleInstance;
use crate::ui::main_window::MainWindow;

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let cli = CommandLine::parse(std::env::args().skip(1));
    if let Some(ref dir) = cli.data_dir_override {
        paths::override_data_dir(dir.clone());
    }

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
    }

    crate::core::config::flush_async_saves();

    unsafe {
        CoUninitialize();
    }
}
