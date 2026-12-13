use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, RegisterWindowMessageW, HICON, ICONINFO,
};

use crate::audio::player::PlayMode;
use crate::native::win32::{to_wide, WM_APP_TRAY_CALLBACK};
use crate::ui::menu::MenuItemSpec;

pub const TRAY_CMD_SHOW: u32 = 5001;
pub const TRAY_CMD_PLAY_PAUSE: u32 = 5002;
pub const TRAY_CMD_PREV: u32 = 5003;
pub const TRAY_CMD_NEXT: u32 = 5004;
pub const TRAY_CMD_MODE: u32 = 5005;
pub const TRAY_CMD_DESKTOP_LYRICS: u32 = 5006;
pub const TRAY_CMD_LOCK_LYRICS: u32 = 5007;
pub const TRAY_CMD_EXIT: u32 = 5008;

/// 纯 Win32 系统托盘图标（完全替代原项目的 WinForms NotifyIcon）。
pub struct TrayIcon {
    owner_hwnd: HWND,
    icon_playing: HICON,
    icon_paused: HICON,
    added: bool,
    last_playing: Option<bool>,
    last_tooltip: String,
    pub taskbar_created_msg: u32,
}

impl TrayIcon {
    pub fn new(owner_hwnd: HWND) -> Self {
        let icon_playing = create_state_icon(true);
        let icon_paused = create_state_icon(false);
        let msg_name = to_wide("TaskbarCreated");
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(msg_name.as_ptr())) };

        let mut tray = Self {
            owner_hwnd,
            icon_playing,
            icon_paused,
            added: false,
            last_playing: None,
            last_tooltip: String::new(),
            taskbar_created_msg,
        };
        tray.register_icon(false, "Otoha · 音羽");
        tray
    }

    fn build_full_nid(&self, playing: bool, tooltip: &str) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner_hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY_CALLBACK,
            hIcon: if playing {
                self.icon_playing
            } else {
                self.icon_paused
            },
            ..Default::default()
        };
        write_tooltip(&mut data.szTip, tooltip);
        data
    }

    /// 幂等注册托盘图标：包含完整回调消息标志，并在 Explorer 短暂繁忙或旧图标残留时自动重试/接管。
    fn register_icon(&mut self, playing: bool, tooltip: &str) -> bool {
        let data = self.build_full_nid(playing, tooltip);
        unsafe {
            for attempt in 0..3 {
                if Shell_NotifyIconW(NIM_ADD, &data).as_bool()
                    || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
                {
                    self.added = true;
                    self.last_playing = Some(playing);
                    self.last_tooltip = tooltip.to_string();
                    return true;
                }
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
            }
        }
        false
    }

    /// 确保托盘图标已在通知区域注册（用于最小化到托盘前兜底）。
    pub fn ensure_added(&mut self, playing: bool) -> bool {
        if self.added {
            return true;
        }
        let tip = if self.last_tooltip.is_empty() {
            "Otoha · 音羽".to_string()
        } else {
            self.last_tooltip.clone()
        };
        self.register_icon(playing, &tip)
    }

    /// Explorer 重启后自动重建托盘图标（先清理可能残留的旧项再幂等重建）。
    pub fn restore(&mut self, playing: bool, tooltip: &str) {
        let del = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner_hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &del);
        }
        self.added = false;
        self.last_playing = None;
        self.last_tooltip.clear();
        self.register_icon(playing, tooltip);
    }

    pub fn update_state(
        &mut self,
        playing: bool,
        track_name: Option<&str>,
        media_keys_ok: bool,
        media_keys_detail: Option<&str>,
    ) {
        let keys_line = if media_keys_ok {
            "媒体键：已启用".to_string()
        } else {
            match media_keys_detail {
                Some(d) if !d.is_empty() => format!("媒体键：不可用（{d}）"),
                _ => "媒体键：不可用".to_string(),
            }
        };

        let first_line = match track_name {
            Some(name) if !name.is_empty() => {
                format!("{name}{}", if playing { " - 播放中" } else { " - 已暂停" })
            }
            _ => "Otoha · 音羽".to_string(),
        };

        let tooltip = build_127_tooltip(&first_line, &keys_line);
        if self.added && self.last_playing == Some(playing) && self.last_tooltip == tooltip {
            return;
        }

        if !self.added {
            self.register_icon(playing, &tooltip);
            return;
        }

        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner_hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP,
            hIcon: if playing {
                self.icon_playing
            } else {
                self.icon_paused
            },
            ..Default::default()
        };
        write_tooltip(&mut data.szTip, &tooltip);
        unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                self.last_playing = Some(playing);
                self.last_tooltip = tooltip;
            } else {
                // Explorer 可能刚重启导致旧句柄失效，完整重新注册（含 NIF_MESSAGE）
                self.added = false;
                self.register_icon(playing, &tooltip);
            }
        }
    }

    pub fn build_context_menu_items(
        playing: bool,
        mode: PlayMode,
        desktop_lyrics_visible: bool,
        desktop_lyrics_locked: bool,
    ) -> Vec<MenuItemSpec> {
        let mode_name = match mode {
            PlayMode::Sequential => "顺序播放",
            PlayMode::RepeatList => "列表循环",
            PlayMode::RepeatOne => "单曲循环",
        };

        vec![
            MenuItemSpec::action(TRAY_CMD_SHOW, "显示窗口"),
            MenuItemSpec::Separator,
            MenuItemSpec::action(TRAY_CMD_PLAY_PAUSE, if playing { "暂停" } else { "播放" }),
            MenuItemSpec::action(TRAY_CMD_PREV, "上一首"),
            MenuItemSpec::action(TRAY_CMD_NEXT, "下一首"),
            MenuItemSpec::action(TRAY_CMD_MODE, format!("播放模式：{mode_name}")),
            MenuItemSpec::Separator,
            MenuItemSpec::action_checked(
                TRAY_CMD_DESKTOP_LYRICS,
                "显示桌面歌词",
                desktop_lyrics_visible,
            ),
            MenuItemSpec::Action {
                id: TRAY_CMD_LOCK_LYRICS,
                label: if desktop_lyrics_locked {
                    "解锁桌面歌词".to_string()
                } else {
                    "锁定桌面歌词".to_string()
                },
                shortcut: None,
                checked: desktop_lyrics_locked,
                enabled: desktop_lyrics_visible,
            },
            MenuItemSpec::Separator,
            MenuItemSpec::action(TRAY_CMD_EXIT, "退出"),
        ]
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let data = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.owner_hwnd,
                    uID: 1,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                self.added = false;
            }
            if !self.icon_playing.0.is_null() {
                let _ = DestroyIcon(self.icon_playing);
            }
            if !self.icon_paused.0.is_null() {
                let _ = DestroyIcon(self.icon_paused);
            }
        }
    }
}

fn write_tooltip(dst: &mut [u16; 128], text: &str) {
    dst.fill(0);
    let mut pos = 0usize;
    let mut tmp = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut tmp);
        if pos + units.len() > 127 {
            break;
        }
        for &u in units.iter() {
            dst[pos] = u;
            pos += 1;
        }
    }
}

fn build_127_tooltip(first: &str, second: &str) -> String {
    let sec: String = second.chars().take(127).collect();
    let max_first = 127usize.saturating_sub(1 + sec.chars().count());
    if max_first == 0 {
        return sec;
    }
    let f_chars: Vec<char> = first.chars().collect();
    let f_trimmed = if f_chars.len() > max_first {
        if max_first > 1 {
            let mut s: String = f_chars[..max_first - 1].iter().collect();
            s.push('…');
            s
        } else {
            f_chars[..max_first].iter().collect()
        }
    } else {
        first.to_string()
    };
    format!("{f_trimmed}\n{sec}")
}

/// 程序化生成 32x32 抗锯齿圆形状态托盘图标（播放=主题蓝+白三角，暂停=深灰+白竖条）。
fn create_state_icon(playing: bool) -> HICON {
    const SIZE: i32 = 32;
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(color_bmp) =
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            return HICON::default();
        };

        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (SIZE * SIZE) as usize);
        let (br, bg, bb) = if playing {
            (0xFFu32, 0xA3u32, 0x4Fu32) // #4FA3FF (BGRA)
        } else {
            (0x76u32, 0x71u32, 0x6Bu32) // #6B7176
        };

        for y in 0..SIZE {
            for x in 0..SIZE {
                let dx = x as f32 + 0.5 - 16.0;
                let dy = y as f32 + 0.5 - 16.0;
                let dist = (dx * dx + dy * dy).sqrt();
                let alpha = (15.0 - dist).clamp(0.0, 1.0);
                if alpha <= 0.0 {
                    pixels[(y * SIZE + x) as usize] = 0;
                    continue;
                }

                let in_glyph = if playing {
                    // 白色播放三角（x in [12..23], 沿水平中线对称收窄）
                    let gx = x as f32 + 0.5;
                    let gy = (y as f32 + 0.5 - 16.0).abs();
                    gx >= 12.0 && gx <= 23.0 && gy <= (23.0 - gx) * 0.62
                } else {
                    // 白色暂停双竖条
                    let gx = x as f32 + 0.5;
                    let gy = y as f32 + 0.5;
                    gy >= 9.5 && gy <= 22.5 && ((gx >= 10.5 && gx <= 14.5) || (gx >= 17.5 && gx <= 21.5))
                };

                let a = (alpha * 255.0).round() as u32;
                let pixel = if in_glyph {
                    (a << 24) | (0xFF << 16) | (0xFF << 8) | 0xFF
                } else {
                    (a << 24) | (bb << 16) | (bg << 8) | br
                };
                pixels[(y * SIZE + x) as usize] = pixel;
            }
        }

        // 32x32 1bpp 单色掩码每行 4 字节，共 128 字节，显式清零避免未初始化垃圾内存
        let mask_bits = [0u8; (SIZE as usize / 8) * SIZE as usize];
        let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: windows::Win32::Foundation::BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon
    }
}
