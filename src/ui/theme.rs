use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: a as f32 / 255.0,
    }
}

pub const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    rgba(r, g, b, 255)
}

pub const fn colorref(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

// ---- 与原 WPF Theme.xaml 完全一致的深色现代配色 ----
pub const COLOR_WINDOW: D2D1_COLOR_F = rgb(0x14, 0x15, 0x17);
pub const COLOR_PANEL: D2D1_COLOR_F = rgb(0x19, 0x1A, 0x1D);
pub const COLOR_PANEL_ALT: D2D1_COLOR_F = rgb(0x1F, 0x21, 0x24);
pub const COLOR_RAISED: D2D1_COLOR_F = rgb(0x26, 0x28, 0x2C);
pub const COLOR_HOVER: D2D1_COLOR_F = rgb(0x2E, 0x31, 0x35);
pub const COLOR_ACTIVE: D2D1_COLOR_F = rgb(0x3A, 0x3E, 0x43);
pub const COLOR_LINE: D2D1_COLOR_F = rgb(0x2A, 0x2C, 0x30);
pub const COLOR_WINDOW_BORDER: D2D1_COLOR_F = rgb(0x34, 0x37, 0x3C);
pub const COLOR_SCROLL_THUMB: D2D1_COLOR_F = rgb(0x45, 0x48, 0x4D);

pub const COLOR_TEXT: D2D1_COLOR_F = rgb(0xE6, 0xE8, 0xEA);
pub const COLOR_TEXT_DIM: D2D1_COLOR_F = rgb(0x9A, 0xA0, 0xA6);
pub const COLOR_TEXT_FAINT: D2D1_COLOR_F = rgb(0x6B, 0x71, 0x76);

pub const COLOR_ACCENT: D2D1_COLOR_F = rgb(0x4F, 0xA3, 0xFF);
pub const COLOR_ACCENT_HOVER: D2D1_COLOR_F = rgb(0x63, 0xB0, 0xFF);
pub const COLOR_ACCENT_PRESSED: D2D1_COLOR_F = rgb(0x3C, 0x86, 0xD6);
pub const COLOR_ACCENT_SOFT: D2D1_COLOR_F = rgb(0x2A, 0x4A, 0x6B);

pub const COLOR_DANGER: D2D1_COLOR_F = rgb(0xE0, 0x55, 0x5A);
pub const COLOR_CLOSE_HOVER: D2D1_COLOR_F = rgb(0xC4, 0x2B, 0x1C);
pub const COLOR_CLOSE_PRESSED: D2D1_COLOR_F = rgb(0xA3, 0x23, 0x16);
pub const COLOR_WHITE: D2D1_COLOR_F = rgb(0xFF, 0xFF, 0xFF);
pub const COLOR_BLACK: D2D1_COLOR_F = rgb(0x00, 0x00, 0x00);

// Win32 GDI 控件/菜单用 COLORREF
pub const GDI_PANEL: COLORREF = colorref(0x19, 0x1A, 0x1D);
pub const GDI_PANEL_ALT: COLORREF = colorref(0x1F, 0x21, 0x24);
pub const GDI_RAISED: COLORREF = colorref(0x26, 0x28, 0x2C);
pub const GDI_HOVER: COLORREF = colorref(0x2E, 0x31, 0x35);
pub const GDI_LINE: COLORREF = colorref(0x2A, 0x2C, 0x30);
pub const GDI_TEXT: COLORREF = colorref(0xE6, 0xE8, 0xEA);
pub const GDI_TEXT_DIM: COLORREF = colorref(0x9A, 0xA0, 0xA6);
pub const GDI_TEXT_FAINT: COLORREF = colorref(0x6B, 0x71, 0x76);
pub const GDI_ACCENT: COLORREF = colorref(0x4F, 0xA3, 0xFF);

// ---- 布局尺寸常量（单位 DIP） ----
pub const TITLE_BAR_HEIGHT: f32 = 44.0;
pub const CAPTION_BTN_WIDTH: f32 = 46.0;
pub const CAPTION_BTN_HEIGHT: f32 = 32.0;
pub const BOTTOM_BAR_HEIGHT: f32 = 84.0;
pub const PROGRESS_ROW_HEIGHT: f32 = 18.0;
pub const TRACK_ROW_HEIGHT: f32 = 32.0;
pub const TRACK_ROW_STRIDE: f32 = 34.0; // 32 + 上下各 1px Margin
pub const SCROLLBAR_WIDTH: f32 = 10.0;
pub const MIN_WINDOW_WIDTH: f32 = 600.0;
pub const MIN_WINDOW_HEIGHT: f32 = 420.0;

pub const FONT_FAMILY_UI: &str = "Microsoft YaHei UI";
pub const FONT_FAMILY_LYRICS: &str = "Microsoft YaHei";

#[derive(Debug, Clone, Copy, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    #[allow(dead_code)]
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    pub fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}
