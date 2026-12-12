use windows::Win32::Foundation::{GetLastError, HWND};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};

use crate::core::log;

pub const ID_PLAY_PAUSE: i32 = 0x4C01;
pub const ID_NEXT: i32 = 0x4C02;
pub const ID_PREV: i32 = 0x4C03;
pub const ID_STOP: i32 = 0x4C04;

const VK_MEDIA_NEXT_TRACK: u32 = 0xB0;
const VK_MEDIA_PREV_TRACK: u32 = 0xB1;
const VK_MEDIA_STOP: u32 = 0xB2;
const VK_MEDIA_PLAY_PAUSE: u32 = 0xB3;

/// 全局媒体键管理（直接挂载到主窗口 HWND，通过 WM_HOTKEY 接收）。
#[derive(Debug, Default)]
pub struct MediaKeys {
    hwnd: HWND,
    registered_ids: Vec<i32>,
    pub is_available: bool,
    pub failure_reason: Option<String>,
}

impl MediaKeys {
    pub fn register(hwnd: HWND) -> Self {
        let mut keys = Self {
            hwnd,
            registered_ids: Vec::new(),
            is_available: false,
            failure_reason: None,
        };

        let mut ok = 0;
        let mut failed: Vec<&'static str> = Vec::new();

        if keys.try_register(ID_PLAY_PAUSE, VK_MEDIA_PLAY_PAUSE) {
            ok += 1;
        } else {
            failed.push("播放/暂停");
        }
        if keys.try_register(ID_NEXT, VK_MEDIA_NEXT_TRACK) {
            ok += 1;
        } else {
            failed.push("下一首");
        }
        if keys.try_register(ID_PREV, VK_MEDIA_PREV_TRACK) {
            ok += 1;
        } else {
            failed.push("上一首");
        }
        if keys.try_register(ID_STOP, VK_MEDIA_STOP) {
            ok += 1;
        } else {
            failed.push("停止");
        }

        if ok == 0 {
            log::warn("媒体键注册失败：全部被占用（可能被别的播放器占用）");
            keys.failure_reason = Some("已被其他程序占用".to_string());
            return keys;
        }

        keys.is_available = true;
        if !failed.is_empty() {
            let joined = failed.join("/");
            keys.failure_reason = Some(format!("部分被占用: {joined}"));
            log::info(&format!("媒体键注册成功 {ok}/4，失败: {joined}"));
        } else {
            log::info("媒体键注册成功 4/4");
        }

        keys
    }

    fn try_register(&mut self, id: i32, vk: u32) -> bool {
        let res = unsafe {
            RegisterHotKey(
                self.hwnd,
                id,
                HOT_KEY_MODIFIERS(MOD_NOREPEAT.0),
                vk,
            )
        };
        if res.is_ok() {
            self.registered_ids.push(id);
            true
        } else {
            let err = unsafe { GetLastError().0 };
            log::warn(&format!(
                "媒体键 0x{vk:02X} 注册失败，错误码 {err}（1409 = 已被其他程序注册）"
            ));
            false
        }
    }

    pub fn unregister(&mut self) {
        if !self.hwnd.0.is_null() {
            for id in self.registered_ids.drain(..) {
                unsafe {
                    let _ = UnregisterHotKey(self.hwnd, id);
                }
            }
        }
        self.is_available = false;
    }
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        self.unregister();
    }
}
