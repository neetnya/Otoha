use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI,
    FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetSystemMetrics, GetWindowLongPtrW, IsIconic, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE,
    HWND_NOTOPMOST, HWND_TOPMOST, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WM_APP, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

// 自定义应用消息 ID（替代 WPF Dispatcher.BeginInvoke）
pub const WM_APP_PLAYBACK_ENDED: u32 = WM_APP + 1;
pub const WM_APP_PLAYBACK_FAILED: u32 = WM_APP + 2;
pub const WM_APP_PLAYBACK_STARTED: u32 = WM_APP + 3;
pub const WM_APP_METADATA_BATCH: u32 = WM_APP + 4;
pub const WM_APP_METADATA_DONE: u32 = WM_APP + 5;
pub const WM_APP_LYRICS_LOADED: u32 = WM_APP + 6;
pub const WM_APP_IMPORT_DONE: u32 = WM_APP + 7;
pub const WM_APP_SINGLE_INSTANCE: u32 = WM_APP + 8;
pub const WM_APP_TRAY_CALLBACK: u32 = WM_APP + 9;
pub const WM_APP_DESKTOP_LYRICS_CMD: u32 = WM_APP + 10;
pub const WM_APP_AUDIO_DEVICE_CHANGED: u32 = WM_APP + 11;

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub fn from_wide(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

pub fn dpi_scale_for_hwnd(hwnd: HWND) -> f32 {
    if hwnd.0.is_null() {
        return 1.0;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

pub fn set_click_through(hwnd: HWND, enabled: bool) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mask = (WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as isize;
        if enabled {
            ex |= (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0) as isize;
        } else {
            ex &= !mask;
            ex |= WS_EX_LAYERED.0 as isize;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

pub fn set_topmost(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn set_tool_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW.0 as isize);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

pub fn get_work_area(hwnd: HWND) -> RECT {
    unsafe {
        if !hwnd.0.is_null() {
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !mon.is_invalid() && GetMonitorInfoW(mon, &mut info).as_bool() {
                return info.rcWork;
            }
        }

        let tray_cls = to_wide("Shell_TrayWnd");
        if let Ok(tray) = FindWindowW(PCWSTR(tray_cls.as_ptr()), PCWSTR::null()) {
            if !tray.0.is_null() {
                let mon = MonitorFromWindow(tray, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !mon.is_invalid() && GetMonitorInfoW(mon, &mut info).as_bool() {
                    return info.rcWork;
                }
            }
        }

        let mut work = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            return work;
        }

        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        RECT {
            left: 0,
            top: 0,
            right: if w > 0 { w } else { 1920 },
            bottom: if h > 0 { h } else { 1080 },
        }
    }
}

pub fn get_virtual_screen_rect() -> RECT {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }
}

pub fn bring_to_front(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
        // 轻量置顶再取消，确保在 Windows 后台激活限制下能浮出
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

/// 将文件送入 Windows 回收站（可恢复）。返回 0 表示成功。
pub fn delete_to_recycle_bin(path: &str) -> i32 {
    if path.trim().is_empty() {
        return -1;
    }
    let full = std::fs::canonicalize(Path::new(path))
        .map(|p| crate::core::command_line::strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| path.to_string());

    // SHFileOperationW 要求 pFrom 以双 null 结尾
    let mut wide: Vec<u16> = OsStr::new(&full).encode_wide().collect();
    wide.push(0);
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_SILENT
            | FOF_NOCONFIRMMKDIR
            | FOF_NOERRORUI)
            .0 as u16,
        fAnyOperationsAborted: windows::Win32::Foundation::BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };

    unsafe { SHFileOperationW(&mut op) }
}

pub fn reveal_in_explorer(path: &str) {
    use std::os::windows::process::CommandExt;

    if path.trim().is_empty() {
        return;
    }
    // 使用 raw_arg 避免 Rust Command::arg 对内部双引号二次转义导致 explorer /select 失效
    let safe = path.replace('"', "");
    let _ = Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{safe}\""))
        .spawn();
}
