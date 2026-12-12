use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::core::{IUnknown, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1PathGeometry, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteInlineObject, IDWritePixelSnapping_Impl,
    IDWriteTextRenderer, IDWriteTextRenderer_Impl, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
    DWRITE_STRIKETHROUGH, DWRITE_UNDERLINE, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW,
    GetWindowRect, KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SetCursor, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_DBLCLKS, GWLP_USERDATA,
    HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_SIZEALL, IDC_SIZENS, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_CAPTURECHANGED, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::core::config::Config;
use crate::lyrics::document::LyricsDocument;
use crate::native::win32::{
    dpi_scale_for_hwnd, get_virtual_screen_rect, get_work_area, set_click_through, set_tool_window,
    set_topmost, to_wide, WM_APP_DESKTOP_LYRICS_CMD,
};
use crate::ui::menu::MenuItemSpec;
use crate::ui::theme::{rgba, COLOR_BLACK, COLOR_WHITE, FONT_FAMILY_LYRICS};

const WIDTH_RATIO: f64 = 0.60;
const MIN_BAR_HEIGHT: f64 = 46.0;
const MAX_BAR_HEIGHT: f64 = 320.0;
const BASE_FONT_SIZE: f64 = 30.0;
const MARQUEE_SPEED_DIP_PER_SEC: f64 = 56.0;
const DEFAULT_TOP_GAP: f64 = 60.0;

const TIMER_MARQUEE: usize = 2001;

// 桌面歌词右键菜单命令 ID
pub const DL_CMD_FONT_UP_SMALL: u32 = 4001;
pub const DL_CMD_FONT_DOWN_SMALL: u32 = 4002;
pub const DL_CMD_FONT_UP_LARGE: u32 = 4003;
pub const DL_CMD_FONT_DOWN_LARGE: u32 = 4004;
pub const DL_CMD_FONT_CUSTOM: u32 = 4005;
pub const DL_CMD_TOGGLE_LOCK: u32 = 4006;
pub const DL_CMD_HIDE: u32 = 4007;

// 通知主窗口的事件类型（放 WPARAM）
pub const DL_NOTIFY_CHANGED: usize = 1;
pub const DL_NOTIFY_HIDDEN: usize = 2;
pub const DL_NOTIFY_SHOW_MENU: usize = 3;

/// 自定义 DirectWrite 文本轮廓采集器：只在歌词文本或字号变化时提取一次字形矢量路径，
/// 60fps 跑马灯滚动期间直接复用缓存的 `ID2D1PathGeometry`，消除每帧重新提取轮廓的开销。
#[windows::core::implement(IDWriteTextRenderer)]
struct OutlineCollectorRenderer {
    factory: ID2D1Factory,
    outlines: Rc<RefCell<Vec<(f32, f32, ID2D1PathGeometry)>>>,
}

impl IDWritePixelSnapping_Impl for OutlineCollectorRenderer_Impl {
    fn IsPixelSnappingDisabled(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
    ) -> windows::core::Result<BOOL> {
        Ok(BOOL(1))
    }

    fn GetCurrentTransform(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> windows::core::Result<()> {
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
    ) -> windows::core::Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for OutlineCollectorRenderer_Impl {
    fn DrawGlyphRun(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
        baseline_origin_x: f32,
        baseline_origin_y: f32,
        _measuring_mode: DWRITE_MEASURING_MODE,
        glyph_run: *const DWRITE_GLYPH_RUN,
        _glyph_run_description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _client_drawing_effect: Option<&IUnknown>,
    ) -> windows::core::Result<()> {
        unsafe {
            let run = &*glyph_run;
            if run.glyphCount == 0 {
                return Ok(());
            }
            let Some(ref font_face) = *run.fontFace else {
                return Ok(());
            };
            let path = self.factory.CreatePathGeometry()?;
            let sink = path.Open()?;

            font_face.GetGlyphRunOutline(
                run.fontEmSize,
                run.glyphIndices,
                Some(run.glyphAdvances),
                Some(run.glyphOffsets),
                run.glyphCount,
                run.isSideways.as_bool(),
                (run.bidiLevel & 1) != 0,
                &sink,
            )?;
            sink.Close()?;

            self.outlines
                .borrow_mut()
                .push((baseline_origin_x, baseline_origin_y, path));
        }
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
        _baseline_origin_x: f32,
        _baseline_origin_y: f32,
        _underline: *const DWRITE_UNDERLINE,
        _client_drawing_effect: Option<&IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
        _baseline_origin_x: f32,
        _baseline_origin_y: f32,
        _strikethrough: *const DWRITE_STRIKETHROUGH,
        _client_drawing_effect: Option<&IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        _client_drawing_context: *const core::ffi::c_void,
        _origin_x: f32,
        _origin_y: f32,
        _inline_object: Option<&IDWriteInlineObject>,
        _is_sideways: BOOL,
        _is_right_to_left: BOOL,
        _client_drawing_effect: Option<&IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragAction {
    None,
    Move,
    ResizeTop,
    ResizeBottom,
}

/// 独立置顶桌面歌词窗口：UpdateLayeredWindow 每像素透明 + DirectWrite 矢量描边 + 鼠标穿透 + 跑马灯。
pub struct DesktopLyricsWindow {
    hwnd: HWND,
    owner_hwnd: HWND,
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    dc_rt: ID2D1DCRenderTarget,
    stroke_style: ID2D1StrokeStyle,

    visible: bool,
    locked: bool,
    is_playing: bool,
    is_hover: bool,
    tracking_mouse: bool,

    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub font_scale: f64,
    has_saved_pos: bool,

    doc: Option<LyricsDocument>,
    current_index: Option<usize>,
    current_text: String,

    // 跑马灯状态
    needs_marquee: bool,
    marquee_offset: f64,
    marquee_target: f64,
    marquee_pause_until: Instant,
    marquee_last_tick: Instant,
    text_width: f64,
    text_height: f64,

    // 拖拽移动/改高度状态
    drag: DragAction,
    drag_start_cursor: POINT,
    drag_start_left: f64,
    drag_start_top: f64,
    drag_start_height: f64,
    drag_start_bottom: f64,
    hover_resize_cursor: bool,

    // 复用的 GDI DIB 表面、D2D 画刷与字形矢量轮廓缓存（避免 60fps 跑马灯每帧重复分配）
    outline_brush: ID2D1SolidColorBrush,
    fill_brush: ID2D1SolidColorBrush,
    cached_dc: HDC,
    cached_bmp: HBITMAP,
    cached_old_bmp: HGDIOBJ,
    cached_px_w: i32,
    cached_px_h: i32,
    cached_outlines_key: (String, u32),
    cached_outlines: Vec<(f32, f32, ID2D1PathGeometry)>,
}

impl DesktopLyricsWindow {
    pub fn create(owner_hwnd: HWND) -> Result<Box<Self>, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("DesktopLyrics D2D1CreateFactory 失败: {e}"))?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DesktopLyrics DWriteCreateFactory 失败: {e}"))?;

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let dc_rt = d2d_factory
                .CreateDCRenderTarget(&rt_props)
                .map_err(|e| format!("CreateDCRenderTarget 失败: {e}"))?;
            dc_rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                ..Default::default()
            };
            let stroke_style = d2d_factory
                .CreateStrokeStyle(&stroke_props, None)
                .map_err(|e| format!("CreateStrokeStyle 失败: {e}"))?;
            let outline_brush = dc_rt
                .CreateSolidColorBrush(&COLOR_BLACK, None)
                .map_err(|e| format!("CreateSolidColorBrush(black) 失败: {e}"))?;
            let fill_brush = dc_rt
                .CreateSolidColorBrush(&COLOR_WHITE, None)
                .map_err(|e| format!("CreateSolidColorBrush(white) 失败: {e}"))?;

            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls_name = to_wide("OtohaDesktopLyricsWnd");
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(desktop_lyrics_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let title = to_wide("Otoha 桌面歌词");
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                PCWSTR(cls_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                60,
                800,
                92,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("创建桌面歌词窗口失败: {e}"))?;

            let mut win = Box::new(Self {
                hwnd,
                owner_hwnd,
                d2d_factory,
                dwrite_factory,
                dc_rt,
                stroke_style,
                visible: false,
                locked: false,
                is_playing: false,
                is_hover: false,
                tracking_mouse: false,
                left: 0.0,
                top: DEFAULT_TOP_GAP,
                width: 800.0,
                height: 92.0,
                font_scale: 1.0,
                has_saved_pos: false,
                doc: None,
                current_index: None,
                current_text: String::new(),
                needs_marquee: false,
                marquee_offset: 0.0,
                marquee_target: 0.0,
                marquee_pause_until: Instant::now(),
                marquee_last_tick: Instant::now(),
                text_width: 0.0,
                text_height: 0.0,
                drag: DragAction::None,
                drag_start_cursor: POINT::default(),
                drag_start_left: 0.0,
                drag_start_top: 0.0,
                drag_start_height: 92.0,
                drag_start_bottom: 152.0,
                hover_resize_cursor: false,
                outline_brush,
                fill_brush,
                cached_dc: HDC::default(),
                cached_bmp: HBITMAP::default(),
                cached_old_bmp: HGDIOBJ::default(),
                cached_px_w: 0,
                cached_px_h: 0,
                cached_outlines_key: (String::new(), 0),
                cached_outlines: Vec::new(),
            });

            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                &mut *win as *mut DesktopLyricsWindow as isize,
            );
            set_topmost(hwnd);
            set_tool_window(hwnd);
            win.apply_position();
            Ok(win)
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    #[allow(dead_code)]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn apply_config(&mut self, cfg: &Config) {
        self.font_scale = if cfg.desktop_lyrics_font_scale > 0.0 {
            cfg.desktop_lyrics_font_scale.clamp(0.5, 3.0)
        } else {
            1.0
        };
        if cfg.desktop_lyrics_height >= MIN_BAR_HEIGHT {
            self.height = cfg.desktop_lyrics_height.clamp(MIN_BAR_HEIGHT, MAX_BAR_HEIGHT);
        }
        if let (Some(l), Some(t)) = (cfg.desktop_lyrics_left, cfg.desktop_lyrics_top) {
            self.left = l;
            self.top = t;
            self.has_saved_pos = true;
        }
        self.locked = cfg.desktop_lyrics_locked;
        if self.visible {
            self.apply_position();
            set_click_through(self.hwnd, self.locked);
            set_topmost(self.hwnd);
            set_tool_window(self.hwnd);
            self.measure_and_render();
        }
    }

    pub fn show(&mut self) {
        self.visible = true;
        self.is_hover = false;
        self.drag = DragAction::None;
        self.apply_position();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        set_topmost(self.hwnd);
        set_tool_window(self.hwnd);
        set_click_through(self.hwnd, self.locked);
        self.measure_and_render();
        self.sync_marquee_timer();
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.is_hover = false;
        self.drag = DragAction::None;
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_MARQUEE);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn set_locked(&mut self, locked: bool, notify: bool) {
        self.locked = locked;
        if locked {
            self.drag = DragAction::None;
            self.is_hover = false;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        set_click_through(self.hwnd, locked);
        set_topmost(self.hwnd);
        set_tool_window(self.hwnd);
        self.render_layered();
        if notify {
            self.notify_owner(DL_NOTIFY_CHANGED);
        }
    }

    pub fn set_lyrics(&mut self, doc: Option<LyricsDocument>, initial_position: f64) {
        self.doc = doc;
        self.current_index = None;
        // 切歌时必须先清空旧歌词文本，防止新歌前奏期（index_at == None）一直残留上一首歌词
        self.current_text.clear();
        self.marquee_offset = 0.0;
        self.needs_marquee = false;

        let empty = self.doc.as_ref().map(|d| d.is_empty()).unwrap_or(true);
        if empty || !self.is_playing {
            self.measure_and_render();
            self.sync_marquee_timer();
            return;
        }

        self.update_position_force(initial_position);
    }

    pub fn set_playing(&mut self, playing: bool, position: f64) {
        self.is_playing = playing;
        if !playing {
            if !self.current_text.is_empty() || self.needs_marquee {
                self.current_text.clear();
                self.needs_marquee = false;
                self.sync_marquee_timer();
                self.render_layered();
            }
            return;
        }
        self.update_position_force(position);
    }

    pub fn update_position(&mut self, seconds: f64) {
        if !self.is_playing {
            return;
        }
        let Some(ref doc) = self.doc else {
            if !self.current_text.is_empty() {
                self.show_line(String::new());
            }
            return;
        };
        if doc.is_empty() {
            if !self.current_text.is_empty() {
                self.show_line(String::new());
            }
            return;
        }
        if !doc.is_synced {
            if self.current_index != Some(0) || self.current_text.is_empty() {
                self.current_index = Some(0);
                let text = doc.lines[0].text.clone();
                self.show_line(text);
            }
            return;
        }
        let next = doc.index_at(seconds);
        if next == self.current_index {
            return;
        }
        self.current_index = next;
        match next {
            None => self.show_line(String::new()),
            Some(idx) => {
                let text = doc
                    .lines
                    .get(idx)
                    .map(|l| l.text.clone())
                    .unwrap_or_default();
                self.show_line(text);
            }
        }
    }

    fn update_position_force(&mut self, seconds: f64) {
        if !self.is_playing {
            self.current_text.clear();
            self.measure_and_render();
            self.sync_marquee_timer();
            return;
        }
        let Some(ref doc) = self.doc else {
            self.current_index = None;
            self.show_line(String::new());
            return;
        };
        if doc.is_empty() {
            self.current_index = None;
            self.show_line(String::new());
            return;
        }
        if !doc.is_synced {
            self.current_index = Some(0);
            let text = doc.lines[0].text.clone();
            self.show_line(text);
            return;
        }
        let next = doc.index_at(seconds);
        self.current_index = next;
        match next {
            None => self.show_line(String::new()),
            Some(idx) => {
                let text = doc
                    .lines
                    .get(idx)
                    .map(|l| l.text.clone())
                    .unwrap_or_default();
                self.show_line(text);
            }
        }
    }

    fn show_line(&mut self, text: String) {
        // 桌面歌词单行展示，将双语换行替为空格避免超框裁切
        self.current_text = text.replace('\n', "  ");
        self.marquee_offset = 0.0;
        self.marquee_pause_until = Instant::now() + Duration::from_millis(1200);
        self.marquee_last_tick = Instant::now();
        self.measure_and_render();
        self.sync_marquee_timer();
    }

    fn apply_position(&mut self) {
        let area = get_work_area(self.hwnd);
        let scale = dpi_scale_for_hwnd(self.hwnd).max(1.0) as f64;
        let work_left = area.left as f64 / scale;
        let work_top = area.top as f64 / scale;
        let work_w = ((area.right - area.left) as f64 / scale).max(600.0);

        self.width = (work_w * WIDTH_RATIO).max(320.0);
        let default_left = work_left + (work_w - self.width) * 0.5;
        let default_top = work_top + DEFAULT_TOP_GAP;

        if self.has_saved_pos {
            let v = get_virtual_screen_rect();
            let v_left = v.left as f64 / scale;
            let v_top = v.top as f64 / scale;
            let v_right = v.right as f64 / scale;
            let v_bottom = v.bottom as f64 / scale;

            let in_view = self.left + self.width > v_left + 40.0
                && self.left < v_right - 40.0
                && self.top + self.height > v_top + 20.0
                && self.top < v_bottom - 20.0;
            if !in_view {
                self.left = default_left;
                self.top = default_top;
            }
        } else {
            self.left = default_left;
            self.top = default_top;
        }

        self.sync_window_rect();
    }

    fn sync_window_rect(&self) {
        let scale = dpi_scale_for_hwnd(self.hwnd).max(1.0) as f64;
        let x = (self.left * scale).round() as i32;
        let y = (self.top * scale).round() as i32;
        let w = (self.width * scale).round().max(100.0) as i32;
        let h = (self.height * scale).round().max(32.0) as i32;
        let flags = if self.visible {
            SWP_NOACTIVATE | SWP_SHOWWINDOW
        } else {
            SWP_NOACTIVATE
        };
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w, h, flags);
        }
    }

    fn current_font_size(&self) -> f32 {
        let screen_factor = (self.height / 92.0).max(0.6);
        (BASE_FONT_SIZE * self.font_scale * screen_factor) as f32
    }

    fn measure_and_render(&mut self) {
        let available = (self.width - 24.0).max(0.0);
        if self.current_text.is_empty() {
            self.text_width = 0.0;
            self.text_height = 0.0;
            self.needs_marquee = false;
            self.marquee_target = 0.0;
            self.marquee_offset = 0.0;
            self.render_layered();
            return;
        }

        let font_size = self.current_font_size();
        let family = to_wide(FONT_FAMILY_LYRICS);
        let locale = to_wide("zh-CN");
        let wide: Vec<u16> = self.current_text.encode_utf16().collect();

        unsafe {
            if let Ok(fmt) = self.dwrite_factory.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                PCWSTR(locale.as_ptr()),
            ) {
                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                if let Ok(layout) = self
                    .dwrite_factory
                    .CreateTextLayout(&wide, &fmt, 100_000.0, 10_000.0)
                {
                    let mut m = Default::default();
                    if layout.GetMetrics(&mut m).is_ok() {
                        self.text_width = m.widthIncludingTrailingWhitespace as f64 + 6.0;
                        self.text_height = m.height as f64 + 6.0;
                    }
                }
            }
        }

        self.needs_marquee = self.text_width > available && available > 0.0;
        self.marquee_target = if self.needs_marquee {
            self.text_width - available + 24.0
        } else {
            0.0
        };
        if !self.needs_marquee {
            self.marquee_offset = 0.0;
        }
        self.render_layered();
    }

    fn sync_marquee_timer(&mut self) {
        unsafe {
            if self.visible && self.is_playing && self.needs_marquee {
                self.marquee_last_tick = Instant::now();
                SetTimer(self.hwnd, TIMER_MARQUEE, 16, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_MARQUEE);
            }
        }
    }

    fn on_marquee_tick(&mut self) {
        if !self.visible || !self.is_playing || !self.needs_marquee {
            self.sync_marquee_timer();
            return;
        }
        let now = Instant::now();
        let dt = now.duration_since(self.marquee_last_tick).as_secs_f64().min(0.1);
        self.marquee_last_tick = now;

        if now < self.marquee_pause_until {
            return;
        }
        self.marquee_offset += MARQUEE_SPEED_DIP_PER_SEC * dt;
        if self.marquee_offset >= self.marquee_target {
            self.marquee_offset = 0.0;
            self.marquee_pause_until = now + Duration::from_millis(1600);
        }
        self.render_layered();
    }

    fn release_cached_surface(&mut self) {
        unsafe {
            if !self.cached_dc.is_invalid() && !self.cached_dc.0.is_null() {
                if !self.cached_old_bmp.is_invalid() && !self.cached_old_bmp.0.is_null() {
                    SelectObject(self.cached_dc, self.cached_old_bmp);
                    self.cached_old_bmp = HGDIOBJ::default();
                }
                if !self.cached_bmp.is_invalid() && !self.cached_bmp.0.is_null() {
                    let _ = DeleteObject(self.cached_bmp);
                    self.cached_bmp = HBITMAP::default();
                }
                let _ = DeleteDC(self.cached_dc);
                self.cached_dc = HDC::default();
            }
        }
        self.cached_px_w = 0;
        self.cached_px_h = 0;
    }

    fn ensure_surface(&mut self, px_w: i32, px_h: i32) -> bool {
        if !self.cached_dc.0.is_null()
            && !self.cached_bmp.0.is_null()
            && self.cached_px_w == px_w
            && self.cached_px_h == px_h
        {
            return true;
        }
        self.release_cached_surface();
        unsafe {
            let mem_dc = CreateCompatibleDC(HDC::default());
            if mem_dc.is_invalid() {
                return false;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: px_w,
                    biHeight: -px_h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(hbmp): Result<HBITMAP, _> =
                CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(mem_dc);
                return false;
            };
            let old_bmp = SelectObject(mem_dc, hbmp);
            self.cached_dc = mem_dc;
            self.cached_bmp = hbmp;
            self.cached_old_bmp = old_bmp;
            self.cached_px_w = px_w;
            self.cached_px_h = px_h;
            true
        }
    }

    fn ensure_outlines(&mut self) {
        let font_size = self.current_font_size();
        let size_key = (font_size * 10.0).round() as u32;
        if self.cached_outlines_key.0 == self.current_text
            && self.cached_outlines_key.1 == size_key
        {
            return;
        }
        self.cached_outlines.clear();
        self.cached_outlines_key = (self.current_text.clone(), size_key);
        if self.current_text.is_empty() {
            return;
        }
        unsafe {
            let family = to_wide(FONT_FAMILY_LYRICS);
            let locale = to_wide("zh-CN");
            let wide: Vec<u16> = self.current_text.encode_utf16().collect();
            let Ok(fmt) = self.dwrite_factory.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                PCWSTR(locale.as_ptr()),
            ) else {
                return;
            };
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let Ok(layout) = self
                .dwrite_factory
                .CreateTextLayout(&wide, &fmt, 100_000.0, 10_000.0)
            else {
                return;
            };
            let collected = Rc::new(RefCell::new(Vec::new()));
            let renderer: IDWriteTextRenderer = OutlineCollectorRenderer {
                factory: self.d2d_factory.clone(),
                outlines: Rc::clone(&collected),
            }
            .into();
            let _ = layout.Draw(None, &renderer, 0.0, 0.0);
            drop(renderer);
            self.cached_outlines = std::mem::take(&mut *collected.borrow_mut());
        }
    }

    /// 将当前桌面歌词帧绘制到复用的 32-bit 预乘 BGRA DIBSection 并通过 UpdateLayeredWindow 提交。
    fn render_layered(&mut self) {
        if !self.visible || self.hwnd.0.is_null() {
            return;
        }
        let scale = dpi_scale_for_hwnd(self.hwnd).max(1.0);
        let px_w = ((self.width as f32) * scale).round().max(1.0) as i32;
        let px_h = ((self.height as f32) * scale).round().max(1.0) as i32;

        if !self.ensure_surface(px_w, px_h) {
            return;
        }
        if !self.current_text.is_empty() {
            self.ensure_outlines();
        }

        unsafe {
            let sub_rect = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };
            if self.dc_rt.BindDC(self.cached_dc, &sub_rect).is_ok() {
                self.dc_rt.SetDpi(96.0 * scale, 96.0 * scale);
                self.dc_rt.BeginDraw();
                self.dc_rt
                    .SetTransform(&crate::ui::d2d::identity_matrix());

                // 解锁态画微弱底色保证鼠标命中/悬停提示；锁定态完全透明
                let bg = if self.locked {
                    rgba(0, 0, 0, 0)
                } else if self.is_hover || self.drag != DragAction::None {
                    rgba(20, 22, 26, 88)
                } else {
                    rgba(0, 0, 0, 1)
                };
                self.dc_rt.Clear(Some(&bg));

                if !self.current_text.is_empty() && !self.cached_outlines.is_empty() {
                    let origin_x = if self.needs_marquee {
                        12.0 - self.marquee_offset as f32
                    } else {
                        ((self.width - self.text_width) * 0.5).max(12.0) as f32
                    };
                    let origin_y = ((self.height - self.text_height) * 0.5).max(0.0) as f32;
                    for (gx, gy, geo) in &self.cached_outlines {
                        let m = Matrix3x2 {
                            M11: 1.0,
                            M12: 0.0,
                            M21: 0.0,
                            M22: 1.0,
                            M31: origin_x + *gx,
                            M32: origin_y + *gy,
                        };
                        self.dc_rt.SetTransform(&m);
                        self.dc_rt.DrawGeometry(
                            geo,
                            &self.outline_brush,
                            4.0,
                            &self.stroke_style,
                        );
                        self.dc_rt.FillGeometry(geo, &self.fill_brush, None);
                    }
                    self.dc_rt
                        .SetTransform(&crate::ui::d2d::identity_matrix());
                }

                let _ = self.dc_rt.EndDraw(None, None);
            }

            let mut wrc = RECT::default();
            let _ = GetWindowRect(self.hwnd, &mut wrc);
            let dst_pt = POINT {
                x: wrc.left,
                y: wrc.top,
            };
            let size = SIZE { cx: px_w, cy: px_h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let _ = UpdateLayeredWindow(
                self.hwnd,
                HDC::default(),
                Some(&dst_pt),
                Some(&size),
                self.cached_dc,
                Some(&src_pt),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn build_context_menu_items(&self) -> Vec<MenuItemSpec> {
        vec![
            MenuItemSpec::Submenu {
                label: "字体大小".to_string(),
                items: vec![
                    MenuItemSpec::action(DL_CMD_FONT_UP_SMALL, "稍大一点"),
                    MenuItemSpec::action(DL_CMD_FONT_DOWN_SMALL, "稍小一点"),
                    MenuItemSpec::Separator,
                    MenuItemSpec::action(DL_CMD_FONT_UP_LARGE, "大很多"),
                    MenuItemSpec::action(DL_CMD_FONT_DOWN_LARGE, "小很多"),
                    MenuItemSpec::Separator,
                    MenuItemSpec::action(DL_CMD_FONT_CUSTOM, "输入百分比…"),
                ],
            },
            MenuItemSpec::Separator,
            MenuItemSpec::action(
                DL_CMD_TOGGLE_LOCK,
                if self.locked { "解锁" } else { "锁定" },
            ),
            MenuItemSpec::Separator,
            MenuItemSpec::action(DL_CMD_HIDE, "隐藏桌面歌词"),
        ]
    }

    pub fn apply_menu_command(&mut self, cmd: u32, custom_font_val: Option<&str>) {
        match cmd {
            DL_CMD_FONT_UP_SMALL => self.set_font_scale(self.font_scale * 1.1),
            DL_CMD_FONT_DOWN_SMALL => self.set_font_scale(self.font_scale / 1.1),
            DL_CMD_FONT_UP_LARGE => self.set_font_scale(self.font_scale * 1.35),
            DL_CMD_FONT_DOWN_LARGE => self.set_font_scale(self.font_scale / 1.35),
            DL_CMD_FONT_CUSTOM => {
                if let Some(val) = custom_font_val {
                    let cleaned = val.trim().trim_end_matches('%');
                    if let Ok(pct) = cleaned.parse::<f64>() {
                        if pct.is_finite() {
                            self.set_font_scale(pct.clamp(50.0, 300.0) / 100.0);
                        }
                    }
                }
            }
            DL_CMD_TOGGLE_LOCK => self.set_locked(!self.locked, true),
            DL_CMD_HIDE => {
                self.hide();
                self.notify_owner(DL_NOTIFY_HIDDEN);
            }
            _ => {}
        }
    }

    fn set_font_scale(&mut self, scale: f64) {
        if !scale.is_finite() {
            return;
        }
        self.font_scale = scale.clamp(0.5, 3.0);
        self.measure_and_render();
        self.sync_marquee_timer();
        self.notify_owner(DL_NOTIFY_CHANGED);
    }

    fn notify_owner(&self, kind: usize) {
        if !self.owner_hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(self.owner_hwnd, WM_APP_DESKTOP_LYRICS_CMD, WPARAM(kind), LPARAM(0));
            }
        }
    }

    unsafe fn handle_msg(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TIMER if wparam.0 == TIMER_MARQUEE => {
                self.on_marquee_tick();
                return Some(LRESULT(0));
            }
            WM_LBUTTONDBLCLK => {
                if !self.locked {
                    self.set_locked(true, true);
                    return Some(LRESULT(0));
                }
            }
            WM_LBUTTONDOWN => {
                if !self.locked {
                    let scale = dpi_scale_for_hwnd(self.hwnd).max(1.0) as f64;
                    let local_y = (lparam.0 >> 16) as i16 as f64 / scale;
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    self.drag_start_cursor = pt;
                    self.drag_start_left = self.left;
                    self.drag_start_top = self.top;
                    self.drag_start_height = self.height;
                    self.drag_start_bottom = self.top + self.height;

                    if local_y < 6.0 {
                        self.drag = DragAction::ResizeTop;
                    } else if local_y > self.height - 6.0 {
                        self.drag = DragAction::ResizeBottom;
                    } else {
                        self.drag = DragAction::Move;
                    }
                    SetCapture(self.hwnd);
                    self.render_layered();
                    return Some(LRESULT(0));
                }
            }
            WM_MOUSEMOVE => {
                if !self.locked {
                    if !self.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        self.tracking_mouse = true;
                        if !self.is_hover {
                            self.is_hover = true;
                            self.render_layered();
                        }
                    }

                    let scale = dpi_scale_for_hwnd(self.hwnd).max(1.0) as f64;
                    if self.drag != DragAction::None {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let dx = (pt.x - self.drag_start_cursor.x) as f64 / scale;
                        let dy = (pt.y - self.drag_start_cursor.y) as f64 / scale;

                        match self.drag {
                            DragAction::Move => {
                                self.left = self.drag_start_left + dx;
                                self.top = self.drag_start_top + dy;
                                self.has_saved_pos = true;
                                self.sync_window_rect();
                            }
                            DragAction::ResizeTop => {
                                let new_h = (self.drag_start_height - dy)
                                    .clamp(MIN_BAR_HEIGHT, MAX_BAR_HEIGHT);
                                self.top = self.drag_start_bottom - new_h;
                                self.height = new_h;
                                self.has_saved_pos = true;
                                self.sync_window_rect();
                                self.measure_and_render();
                            }
                            DragAction::ResizeBottom => {
                                let new_h = (self.drag_start_height + dy)
                                    .clamp(MIN_BAR_HEIGHT, MAX_BAR_HEIGHT);
                                self.height = new_h;
                                self.sync_window_rect();
                                self.measure_and_render();
                            }
                            DragAction::None => {}
                        }
                        return Some(LRESULT(0));
                    }

                    let local_y = (lparam.0 >> 16) as i16 as f64 / scale;
                    self.hover_resize_cursor = local_y < 6.0 || local_y > self.height - 6.0;
                    let cursor_id = if self.hover_resize_cursor {
                        IDC_SIZENS
                    } else {
                        IDC_SIZEALL
                    };
                    if let Ok(c) = LoadCursorW(None, cursor_id) {
                        SetCursor(c);
                    }
                    return Some(LRESULT(0));
                }
            }
            WM_SETCURSOR => {
                if !self.locked && (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                    let cursor_id = if self.hover_resize_cursor
                        || matches!(self.drag, DragAction::ResizeTop | DragAction::ResizeBottom)
                    {
                        IDC_SIZENS
                    } else {
                        IDC_SIZEALL
                    };
                    if let Ok(c) = LoadCursorW(None, cursor_id) {
                        SetCursor(c);
                    }
                    return Some(LRESULT(1));
                }
            }
            WM_MOUSELEAVE => {
                self.tracking_mouse = false;
                if self.is_hover {
                    self.is_hover = false;
                    self.render_layered();
                }
                return Some(LRESULT(0));
            }
            WM_LBUTTONUP => {
                if self.drag != DragAction::None {
                    self.drag = DragAction::None;
                    if GetCapture() == self.hwnd {
                        let _ = ReleaseCapture();
                    }
                    self.render_layered();
                    self.notify_owner(DL_NOTIFY_CHANGED);
                }
                return Some(LRESULT(0));
            }
            WM_CAPTURECHANGED => {
                if self.drag != DragAction::None {
                    self.drag = DragAction::None;
                    self.render_layered();
                }
                return Some(LRESULT(0));
            }
            WM_RBUTTONUP => {
                // 不在窗口过程内直接跑嵌套模态菜单循环，通知主窗口在安全外层循环中弹出菜单（防重入与 UAF）
                self.notify_owner(DL_NOTIFY_SHOW_MENU);
                return Some(LRESULT(0));
            }
            _ => {}
        }
        None
    }
}

impl Drop for DesktopLyricsWindow {
    fn drop(&mut self) {
        self.release_cached_surface();
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = KillTimer(self.hwnd, TIMER_MARQUEE);
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn desktop_lyrics_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DesktopLyricsWindow;
    if !ptr.is_null() {
        if let Some(res) = (*ptr).handle_msg(msg, wparam, lparam) {
            return res;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
