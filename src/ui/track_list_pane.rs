use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, FillRect, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, FF_SWISS, FW_NORMAL, HDC, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETCUEBANNER, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DestroyWindow, GetClientRect, GetWindowTextLengthW,
    GetWindowTextW, SendMessageW, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    ES_AUTOHSCROLL, GWLP_WNDPROC, HMENU, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOZORDER, SW_HIDE,
    SW_SHOW, WINDOW_STYLE, WM_ERASEBKGND, WM_SETFONT, WNDPROC, WS_CHILD, WS_VISIBLE,
};

use crate::models::group::Group;
use crate::models::sorter;
use crate::models::track::Track;
use crate::native::win32::{from_wide, to_wide};
use crate::ui::d2d::{D2DRenderer, TextAlign, TextWeight};
use crate::ui::icons;
use crate::ui::theme::{
    RectF, COLOR_ACCENT, COLOR_ACCENT_SOFT, COLOR_ACTIVE, COLOR_HOVER, COLOR_PANEL_ALT,
    COLOR_RAISED, COLOR_SCROLL_THUMB, COLOR_TEXT, COLOR_TEXT_DIM, COLOR_TEXT_FAINT, COLOR_WINDOW,
    FONT_FAMILY_UI, GDI_RAISED, SCROLLBAR_WIDTH, TRACK_ROW_HEIGHT, TRACK_ROW_STRIDE,
};

static SEARCH_ORIG_WNDPROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

unsafe extern "system" fn search_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        let hdc = HDC(wparam.0 as *mut _);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let brush = CreateSolidBrush(GDI_RAISED);
        FillRect(hdc, &rc, brush);
        let _ = DeleteObject(brush);
        return LRESULT(1);
    }
    let orig = SEARCH_ORIG_WNDPROC.load(std::sync::atomic::Ordering::Relaxed);
    if orig != 0 {
        let proc: WNDPROC = std::mem::transmute(orig);
        return CallWindowProcW(proc, hwnd, msg, wparam, lparam);
    }
    windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub const ID_SEARCH_EDIT: usize = 3001;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackListAction {
    OpenGroupMenu(i32, i32),
    OpenMoreMenu(i32, i32),
    OpenSortMenu(i32, i32),
    OpenTrackMenu {
        screen_x: i32,
        screen_y: i32,
        clicked_path: String,
        selected_paths: Vec<String>,
    },
    ActivateTrack(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarHover {
    None,
    Group,
    More,
    Locate,
    Sort,
}

/// 虚拟化歌曲列表面板：
/// - 顶部工具栏：分组下拉 | 原生深色 Win32 搜索框（完整中文 IME 支持） | 更多 | 定位 | 排序
/// - 列表区：O(可见行) Direct2D 虚拟化绘制 + 自定义 10px 滚动条 + Ctrl/Shift 多选 + 拖拽导入
/// - 底部临时状态提示条（3 秒自动消失）
pub struct TrackListPane {
    pub bounds: RectF,
    parent_hwnd: HWND,
    search_hwnd: HWND,
    search_font: HFONT,
    last_font_scale: f32,
    last_search_px: (i32, i32, i32, i32),

    group_name: String,
    group_track_count: usize,
    is_shuffled: bool,
    sort_mode: String,

    all_tracks: Vec<Track>,
    filtered_indices: Vec<usize>,
    filtered_by_path: HashMap<String, usize>,

    playing_path: Option<String>,
    selected_rows: HashSet<usize>,
    anchor_row: Option<usize>,
    hovered_row: Option<usize>,
    toolbar_hover: ToolbarHover,
    toolbar_pressed: ToolbarHover,

    search_text: String,
    scroll_offset: f32,
    hover_scrollbar: bool,
    dragging_scrollbar: bool,
    sb_drag_start_y: f32,
    sb_drag_start_offset: f32,

    status_message: String,
    status_until: Option<Instant>,

    // 布局缓存
    rect_group_btn: RectF,
    rect_search_box: RectF,
    rect_more_btn: RectF,
    rect_locate_btn: RectF,
    rect_sort_btn: RectF,
    rect_list: RectF,
    rect_scrollbar: RectF,
    rect_status: RectF,
    number_col_width: f32,
    // 分组按钮文本测量缓存（避免每帧重绘重复创建 IDWriteTextLayout）
    cached_group_key: (String, usize, i32),
    cached_group_name_w: f32,
    cached_group_count_w: f32,
}

impl TrackListPane {
    pub fn new(parent_hwnd: HWND) -> Self {
        let mut pane = Self {
            bounds: RectF::default(),
            parent_hwnd,
            search_hwnd: HWND::default(),
            search_font: HFONT::default(),
            last_font_scale: 0.0,
            last_search_px: (0, 0, 0, 0),
            group_name: "默认分组".to_string(),
            group_track_count: 0,
            is_shuffled: false,
            sort_mode: sorter::ADDED.to_string(),
            all_tracks: Vec::new(),
            filtered_indices: Vec::new(),
            filtered_by_path: HashMap::new(),
            playing_path: None,
            selected_rows: HashSet::new(),
            anchor_row: None,
            hovered_row: None,
            toolbar_hover: ToolbarHover::None,
            toolbar_pressed: ToolbarHover::None,
            search_text: String::new(),
            scroll_offset: 0.0,
            hover_scrollbar: false,
            dragging_scrollbar: false,
            sb_drag_start_y: 0.0,
            sb_drag_start_offset: 0.0,
            status_message: String::new(),
            status_until: None,
            rect_group_btn: RectF::default(),
            rect_search_box: RectF::default(),
            rect_more_btn: RectF::default(),
            rect_locate_btn: RectF::default(),
            rect_sort_btn: RectF::default(),
            rect_list: RectF::default(),
            rect_scrollbar: RectF::default(),
            rect_status: RectF::default(),
            number_col_width: 32.0,
            cached_group_key: (String::new(), 0, 0),
            cached_group_name_w: 48.0,
            cached_group_count_w: 16.0,
        };
        pane.create_search_control();
        pane
    }

    fn create_search_control(&mut self) {
        if self.parent_hwnd.0.is_null() {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("EDIT");
            let empty = to_wide("");
            self.search_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(cls.as_ptr()),
                PCWSTR(empty.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                100,
                22,
                self.parent_hwnd,
                HMENU(ID_SEARCH_EDIT as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();
            if !self.search_hwnd.0.is_null() {
                let prev = SetWindowLongPtrW(
                    self.search_hwnd,
                    GWLP_WNDPROC,
                    search_edit_subclass_proc as *const () as isize,
                );
                SEARCH_ORIG_WNDPROC.store(prev, std::sync::atomic::Ordering::Relaxed);

                let cue = to_wide("搜索标题 / 艺术家 / 专辑…");
                SendMessageW(
                    self.search_hwnd,
                    EM_SETCUEBANNER,
                    WPARAM(1),
                    LPARAM(cue.as_ptr() as isize),
                );
            }
        }
    }

    pub fn search_hwnd(&self) -> HWND {
        self.search_hwnd
    }

    pub fn is_search_focused(&self) -> bool {
        unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == self.search_hwnd }
    }

    pub fn focus_search(&self) {
        if !self.search_hwnd.0.is_null() {
            unsafe {
                let _ = SetFocus(self.search_hwnd);
                SendMessageW(
                    self.search_hwnd,
                    EM_SETSEL,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(-1),
                );
            }
        }
    }

    pub fn clear_search(&mut self) {
        if self.search_text.is_empty() {
            return;
        }
        self.search_text.clear();
        if !self.search_hwnd.0.is_null() {
            let empty = to_wide("");
            unsafe {
                let _ = SetWindowTextW(self.search_hwnd, PCWSTR(empty.as_ptr()));
            }
        }
        self.apply_filter();
    }

    pub fn on_search_edit_changed(&mut self) {
        if self.search_hwnd.0.is_null() {
            return;
        }
        let text = unsafe {
            let len = GetWindowTextLengthW(self.search_hwnd);
            if len <= 0 {
                String::new()
            } else {
                let mut buf = vec![0u16; len as usize + 1];
                GetWindowTextW(self.search_hwnd, &mut buf);
                from_wide(&buf)
            }
        };
        if text != self.search_text {
            self.search_text = text;
            self.apply_filter();
        }
    }

    pub fn set_visible(&self, visible: bool) {
        if !self.search_hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.search_hwnd, if visible { SW_SHOW } else { SW_HIDE });
            }
        }
    }

    pub fn set_group_info(&mut self, group: &Group) {
        self.group_name = group.name.clone();
        self.group_track_count = group.tracks.len();
        self.is_shuffled = group.is_shuffled();
        if self.bounds.w > 1.0 && self.last_font_scale > 0.0 {
            let b = self.bounds;
            let s = self.last_font_scale;
            self.layout(b, s);
        }
    }

    pub fn update_track_metadata_batch(&mut self, updates: &HashMap<String, (f64, i32)>) {
        if updates.is_empty() {
            return;
        }
        for t in &mut self.all_tracks {
            if let Some(&(duration, has_lyrics)) = updates.get(&t.path.to_lowercase()) {
                t.duration = duration;
                t.has_lyrics = has_lyrics;
                t.metadata_loaded = true;
            }
        }
    }

    pub fn set_tracks(&mut self, tracks: Vec<Track>, sort_mode: &str) {
        self.all_tracks = tracks;
        self.sort_mode = sort_mode.to_string();
        self.apply_filter();
    }

    pub fn set_playing_path(&mut self, path: Option<String>) {
        self.playing_path = path;
    }

    pub fn has_status(&self) -> bool {
        !self.status_message.is_empty()
    }

    pub fn flash_status(&mut self, message: impl Into<String>) {
        let msg = message.into();
        if msg.is_empty() {
            self.status_message.clear();
            self.status_until = None;
        } else {
            self.status_message = msg;
            self.status_until = Some(Instant::now() + Duration::from_secs(3));
        }
    }

    pub fn tick_status(&mut self) -> bool {
        if let Some(until) = self.status_until {
            if Instant::now() >= until {
                self.status_message.clear();
                self.status_until = None;
                return true;
            }
        }
        false
    }

    pub fn scroll_to_playing(&mut self) {
        let Some(ref path) = self.playing_path else {
            return;
        };
        let key = path.to_lowercase();
        let Some(&vis_row) = self.filtered_by_path.get(&key) else {
            if !self.search_text.trim().is_empty() {
                self.flash_status("当前播放的歌曲不在搜索结果里");
            }
            return;
        };

        self.selected_rows.clear();
        self.selected_rows.insert(vis_row);
        self.anchor_row = Some(vis_row);

        let row_y = vis_row as f32 * TRACK_ROW_STRIDE;
        let target = (row_y - self.rect_list.h * 0.4).clamp(0.0, self.max_scroll());
        self.scroll_offset = target;
    }

    pub fn select_all(&mut self) {
        self.selected_rows.clear();
        for i in 0..self.filtered_indices.len() {
            self.selected_rows.insert(i);
        }
    }

    pub fn selected_paths(&self) -> Vec<String> {
        let mut rows: Vec<usize> = self.selected_rows.iter().copied().collect();
        rows.sort_unstable();
        rows.into_iter()
            .filter_map(|r| self.filtered_indices.get(r))
            .filter_map(|&ti| self.all_tracks.get(ti))
            .map(|t| t.path.clone())
            .collect()
    }

    pub fn first_selected_path(&self) -> Option<String> {
        self.selected_paths().into_iter().next()
    }

    fn apply_filter(&mut self) {
        let keywords: Vec<String> = self
            .search_text
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();

        self.filtered_indices.clear();
        self.filtered_by_path.clear();
        self.selected_rows.clear();
        self.anchor_row = None;
        self.hovered_row = None;

        for (i, t) in self.all_tracks.iter().enumerate() {
            if t.matches(&keywords) {
                let vis_idx = self.filtered_indices.len();
                self.filtered_indices.push(i);
                self.filtered_by_path
                    .entry(t.path.to_lowercase())
                    .or_insert(vis_idx);
            }
        }

        let digits = self.filtered_indices.len().max(1).to_string().len();
        self.number_col_width = (digits as f32 * 8.0 + 10.0).max(26.0);
        self.scroll_offset = self.scroll_offset.clamp(0.0, self.max_scroll());
    }

    pub fn layout(&mut self, bounds: RectF, dpi_scale: f32) {
        self.bounds = bounds;

        // 顶部工具栏（margin: 10, 10, 10, 8，高 28）
        let top_y = bounds.y + 10.0;
        let top_h = 28.0;

        // 分组按钮按分组名长度自适应拉长（140 ~ 248 DIP，最多占工具栏 42%，确保常见长名不截断）
        let est_name_w: f32 = self
            .group_name
            .chars()
            .map(|c| if c.is_ascii() { 7.4 } else { 13.0 })
            .sum::<f32>()
            .min(176.0);
        let est_count_w = (self.group_track_count.max(1).to_string().len() as f32) * 7.2 + 8.0;
        let desired_group_w = (est_name_w + est_count_w + 46.0).clamp(140.0, 248.0);
        let max_group_w = (bounds.w * 0.42).max(120.0);
        let group_w = desired_group_w.min(max_group_w);
        self.rect_group_btn = RectF::new(bounds.x + 10.0, top_y, group_w, top_h);

        let sort_w = 30.0;
        let locate_w = 32.0;
        let more_w = 32.0;

        let sort_x = bounds.right() - 10.0 - sort_w;
        let locate_x = sort_x - 8.0 - locate_w;
        let more_x = locate_x - 8.0 - more_w;

        self.rect_sort_btn = RectF::new(sort_x, top_y, sort_w, top_h);
        self.rect_locate_btn = RectF::new(locate_x, top_y, locate_w, top_h);
        self.rect_more_btn = RectF::new(more_x, top_y, more_w, top_h);

        let search_x = self.rect_group_btn.right() + 8.0;
        let search_w = (more_x - 8.0 - search_x).max(40.0);
        self.rect_search_box = RectF::new(search_x, top_y, search_w, top_h);

        // 同步原生 Win32 搜索输入框位置和 DPI 字体
        self.sync_search_hwnd(dpi_scale);

        // 底部浮层状态提示条（叠加绘制在列表底部，不压缩列表高度，杜绝提示消失后底部残留空白）
        self.rect_status = RectF::new(
            bounds.x + 10.0,
            bounds.bottom() - 32.0,
            (bounds.w - 20.0).max(0.0),
            24.0,
        );

        let list_y = top_y + top_h + 8.0;
        let list_h = (bounds.bottom() - list_y).max(0.0);
        self.rect_scrollbar = RectF::new(
            bounds.right() - SCROLLBAR_WIDTH - 2.0,
            list_y + 2.0,
            SCROLLBAR_WIDTH,
            (list_h - 4.0).max(0.0),
        );
        self.rect_list = RectF::new(
            bounds.x + 6.0,
            list_y,
            (bounds.w - 12.0 - SCROLLBAR_WIDTH).max(0.0),
            list_h,
        );

        self.scroll_offset = self.scroll_offset.clamp(0.0, self.max_scroll());
    }

    fn sync_search_hwnd(&mut self, dpi_scale: f32) {
        if self.search_hwnd.0.is_null() {
            return;
        }
        unsafe {
            if (self.last_font_scale - dpi_scale).abs() > 0.01 {
                self.last_font_scale = dpi_scale;
                if !self.search_font.0.is_null() {
                    let _ = DeleteObject(self.search_font);
                }
                let face = to_wide(FONT_FAMILY_UI);
                self.search_font = CreateFontW(
                    -(13.0 * dpi_scale) as i32,
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR(face.as_ptr()),
                );
                SendMessageW(
                    self.search_hwnd,
                    WM_SETFONT,
                    windows::Win32::Foundation::WPARAM(self.search_font.0 as usize),
                    windows::Win32::Foundation::LPARAM(1),
                );
            }

            let pad_x = 8.0;
            let edit_h_dip = 17.0f32.min(self.rect_search_box.h - 4.0);
            let pad_y = ((self.rect_search_box.h - edit_h_dip) * 0.5).max(2.0);
            let x = ((self.rect_search_box.x + pad_x) * dpi_scale).round() as i32;
            let y = ((self.rect_search_box.y + pad_y) * dpi_scale).round() as i32;
            let w = ((self.rect_search_box.w - pad_x * 2.0).max(10.0) * dpi_scale).round() as i32;
            let h = (edit_h_dip * dpi_scale).round().max(14.0) as i32;
            if self.last_search_px != (x, y, w, h) {
                self.last_search_px = (x, y, w, h);
                let _ = SetWindowPos(
                    self.search_hwnd,
                    HWND::default(),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
                );
            }
        }
    }

    fn max_scroll(&self) -> f32 {
        let total_h = self.filtered_indices.len() as f32 * TRACK_ROW_STRIDE;
        (total_h - self.rect_list.h).max(0.0)
    }

    pub fn render(&mut self, d2d: &mut D2DRenderer) {
        if self.bounds.w <= 1.0 || self.bounds.h <= 1.0 {
            return;
        }
        d2d.fill_rect(self.bounds, COLOR_WINDOW);

        // 1) 工具栏：分组按钮（分组名 + 紧随其后的曲目数 + 右侧下拉箭头）
        self.draw_tool_button_bg(d2d, self.rect_group_btn, ToolbarHover::Group);
        let chevron_r = RectF::new(
            self.rect_group_btn.right() - 20.0,
            self.rect_group_btn.y + (self.rect_group_btn.h - 11.0) * 0.5,
            11.0,
            11.0,
        );
        d2d.draw_svg_icon(icons::CHEVRON_DOWN, chevron_r, None, Some((COLOR_TEXT_DIM, 1.5)));
        let count_str = self.group_track_count.to_string();
        let btn_w_key = self.rect_group_btn.w.round() as i32;
        if self.cached_group_key.0 != self.group_name
            || self.cached_group_key.1 != self.group_track_count
            || self.cached_group_key.2 != btn_w_key
        {
            let (cw, _) = d2d.measure_text(&count_str, 11.0, TextWeight::Normal, 60.0, false);
            let count_w = cw.ceil().max(10.0);
            let max_name_w =
                (chevron_r.x - self.rect_group_btn.x - 10.0 - 8.0 - count_w - 8.0).max(16.0);
            let (nw, _) =
                d2d.measure_text(&self.group_name, 12.0, TextWeight::Normal, max_name_w, false);
            self.cached_group_count_w = count_w;
            self.cached_group_name_w = nw.ceil().min(max_name_w);
            self.cached_group_key = (self.group_name.clone(), self.group_track_count, btn_w_key);
        }
        let count_w = self.cached_group_count_w;
        let name_w = self.cached_group_name_w;

        let name_rect = RectF::new(
            self.rect_group_btn.x + 10.0,
            self.rect_group_btn.y,
            name_w,
            self.rect_group_btn.h,
        );
        d2d.draw_text(
            &self.group_name,
            name_rect,
            12.0,
            TextWeight::Normal,
            TextAlign::Left,
            COLOR_TEXT,
            false,
            true,
            true,
        );
        let count_rect = RectF::new(
            name_rect.right() + 7.0,
            self.rect_group_btn.y,
            count_w + 4.0,
            self.rect_group_btn.h,
        );
        d2d.draw_text(
            &count_str,
            count_rect,
            11.0,
            TextWeight::Normal,
            TextAlign::Left,
            COLOR_TEXT_FAINT,
            false,
            false,
            true,
        );

        // 搜索框圆角底板（原生 EDIT 浮于其内部）
        d2d.fill_rounded_rect(self.rect_search_box, 5.0, COLOR_RAISED);

        // 更多 / 定位 / 排序按钮
        self.draw_tool_icon_btn(d2d, self.rect_more_btn, ToolbarHover::More, icons::MORE, 15.0, 1.6);
        self.draw_tool_icon_btn(d2d, self.rect_locate_btn, ToolbarHover::Locate, icons::LOCATE, 14.0, 1.5);
        let sort_icon = if self.sort_mode == sorter::TITLE_DESC || self.sort_mode == sorter::DURATION_DESC {
            icons::SORT_DESC
        } else {
            icons::SORT_ASC
        };
        self.draw_tool_icon_btn(d2d, self.rect_sort_btn, ToolbarHover::Sort, sort_icon, 14.0, 1.5);

        // 2) 空列表提示或虚拟化列表行
        if self.filtered_indices.is_empty() {
            let empty_msg = if self.all_tracks.is_empty() {
                "列表还是空的\n\n把音频文件或文件夹拖进这里，\n或者点右上角 ⋯ 导入"
            } else {
                "没有匹配的歌曲\n\n换个关键词试试"
            };
            d2d.draw_text(
                empty_msg,
                self.rect_list,
                13.0,
                TextWeight::Normal,
                TextAlign::Center,
                COLOR_TEXT_FAINT,
                true,
                false,
                true,
            );
        } else {
            d2d.push_clip(self.rect_list);
            let first = (self.scroll_offset / TRACK_ROW_STRIDE).floor().max(0.0) as usize;
            let visible_count = (self.rect_list.h / TRACK_ROW_STRIDE).ceil() as usize + 2;
            let end = (first + visible_count).min(self.filtered_indices.len());

            for vis_idx in first..end {
                let track = &self.all_tracks[self.filtered_indices[vis_idx]];
                let row_y = self.rect_list.y + vis_idx as f32 * TRACK_ROW_STRIDE - self.scroll_offset + 1.0;
                let row_rect = RectF::new(self.rect_list.x, row_y, self.rect_list.w, TRACK_ROW_HEIGHT);

                let is_playing = self
                    .playing_path
                    .as_deref()
                    .map(|p| p.eq_ignore_ascii_case(&track.path))
                    .unwrap_or(false);
                let is_selected = self.selected_rows.contains(&vis_idx);
                let is_hovered = self.hovered_row == Some(vis_idx);

                if is_playing {
                    let bg = if is_selected {
                        crate::ui::theme::rgb(0x34, 0x5B, 0x82)
                    } else if is_hovered {
                        crate::ui::theme::rgb(0x2F, 0x53, 0x77)
                    } else {
                        COLOR_ACCENT_SOFT
                    };
                    d2d.fill_rounded_rect(row_rect, 4.0, bg);
                } else if is_selected {
                    d2d.fill_rounded_rect(row_rect, 4.0, COLOR_ACTIVE);
                } else if is_hovered {
                    d2d.fill_rounded_rect(row_rect, 4.0, COLOR_HOVER);
                }

                // 列 0：序号
                let num_rect = RectF::new(
                    row_rect.x + 8.0,
                    row_rect.y,
                    self.number_col_width,
                    row_rect.h,
                );
                let num_str = (vis_idx + 1).to_string();
                d2d.draw_text(
                    &num_str,
                    num_rect,
                    11.5,
                    TextWeight::Normal,
                    TextAlign::Right,
                    if is_playing { COLOR_ACCENT } else { COLOR_TEXT_FAINT },
                    false,
                    false,
                    true,
                );

                let mut title_left = num_rect.right() + 10.0;

                // 列 1：播放指示三角（仅正在播放行显示）
                if is_playing {
                    let ind = RectF::new(
                        title_left,
                        row_rect.y + (row_rect.h - 9.0) * 0.5,
                        9.0,
                        9.0,
                    );
                    d2d.draw_svg_icon(icons::PLAY_SMALL, ind, Some(COLOR_ACCENT), None);
                    title_left += 17.0;
                }

                // 列 4：格式（右对齐 30px）
                let fmt_rect = RectF::new(row_rect.right() - 38.0, row_rect.y, 30.0, row_rect.h);
                let fmt_text = track.format_text();
                d2d.draw_text(
                    &fmt_text,
                    fmt_rect,
                    10.5,
                    TextWeight::Normal,
                    TextAlign::Right,
                    COLOR_TEXT_FAINT,
                    false,
                    false,
                    true,
                );

                // 列 3：时长（右对齐 46px）
                let dur_rect = RectF::new(fmt_rect.x - 56.0, row_rect.y, 46.0, row_rect.h);
                let dur_text = track.duration_text();
                d2d.draw_text(
                    &dur_text,
                    dur_rect,
                    11.5,
                    TextWeight::Normal,
                    TextAlign::Right,
                    COLOR_TEXT_FAINT,
                    false,
                    false,
                    true,
                );

                // 列 2：标题（省略号截断）
                let title_rect = RectF::new(
                    title_left,
                    row_rect.y,
                    (dur_rect.x - title_left - 10.0).max(20.0),
                    row_rect.h,
                );
                d2d.draw_text(
                    &track.title,
                    title_rect,
                    12.5,
                    TextWeight::Normal,
                    TextAlign::Left,
                    if is_playing { COLOR_ACCENT } else { COLOR_TEXT },
                    false,
                    true,
                    true,
                );
            }

            d2d.pop_clip();

            // 3) 自定义 10px 细滚动条
            if let Some(thumb) = self.scrollbar_thumb_rect() {
                let thumb_color = if self.dragging_scrollbar || self.hover_scrollbar {
                    crate::ui::theme::rgb(0x5E, 0x62, 0x6A)
                } else {
                    COLOR_SCROLL_THUMB
                };
                d2d.fill_rounded_rect(thumb, 3.0, thumb_color);
            }
        }

        // 4) 底部浮层状态提示条
        if !self.status_message.is_empty() {
            d2d.fill_rounded_rect(self.rect_status, 5.0, COLOR_PANEL_ALT);
            d2d.draw_rounded_rect(
                self.rect_status,
                5.0,
                crate::ui::theme::COLOR_WINDOW_BORDER,
                1.0,
            );
            d2d.draw_text(
                &self.status_message,
                RectF::new(
                    self.rect_status.x + 8.0,
                    self.rect_status.y,
                    (self.rect_status.w - 16.0).max(0.0),
                    self.rect_status.h,
                ),
                11.5,
                TextWeight::Normal,
                TextAlign::Left,
                COLOR_ACCENT,
                false,
                true,
                true,
            );
        }
    }

    fn draw_tool_button_bg(&self, d2d: &D2DRenderer, rect: RectF, target: ToolbarHover) {
        let color = if self.toolbar_pressed == target {
            COLOR_ACTIVE
        } else if self.toolbar_hover == target {
            COLOR_HOVER
        } else {
            COLOR_RAISED
        };
        d2d.fill_rounded_rect(rect, 5.0, color);
    }

    fn draw_tool_icon_btn(
        &self,
        d2d: &mut D2DRenderer,
        rect: RectF,
        target: ToolbarHover,
        icon: &'static str,
        size: f32,
        stroke: f32,
    ) {
        self.draw_tool_button_bg(d2d, rect, target);
        let ir = RectF::new(
            rect.x + (rect.w - size) * 0.5,
            rect.y + (rect.h - size) * 0.5,
            size,
            size,
        );
        d2d.draw_svg_icon(icon, ir, None, Some((COLOR_TEXT, stroke)));
    }

    fn scrollbar_thumb_rect(&self) -> Option<RectF> {
        let max_s = self.max_scroll();
        if max_s <= 0.5 || self.rect_scrollbar.h <= 10.0 {
            return None;
        }
        let total_h = self.filtered_indices.len() as f32 * TRACK_ROW_STRIDE;
        let thumb_h = ((self.rect_list.h / total_h) * self.rect_scrollbar.h)
            .clamp(28.0, self.rect_scrollbar.h);
        let travel = (self.rect_scrollbar.h - thumb_h).max(1.0);
        let thumb_y = self.rect_scrollbar.y + (self.scroll_offset / max_s) * travel;
        Some(RectF::new(
            self.rect_scrollbar.x + 2.0,
            thumb_y,
            (self.rect_scrollbar.w - 4.0).max(4.0),
            thumb_h,
        ))
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging_scrollbar || self.toolbar_pressed != ToolbarHover::None
    }

    pub fn cancel_interaction(&mut self) {
        self.dragging_scrollbar = false;
        self.toolbar_pressed = ToolbarHover::None;
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.dragging_scrollbar {
            if let Some(thumb) = self.scrollbar_thumb_rect() {
                let travel = (self.rect_scrollbar.h - thumb.h).max(1.0);
                let dy = y - self.sb_drag_start_y;
                self.scroll_offset = (self.sb_drag_start_offset + (dy / travel) * self.max_scroll())
                    .clamp(0.0, self.max_scroll());
                return true;
            }
        }

        let next_tb = self.hit_toolbar(x, y);
        let next_row = self.hit_row(x, y);
        let next_sb = self.rect_scrollbar.contains(x, y);
        let changed = next_tb != self.toolbar_hover
            || next_row != self.hovered_row
            || next_sb != self.hover_scrollbar;
        self.toolbar_hover = next_tb;
        self.hovered_row = next_row;
        self.hover_scrollbar = next_sb;
        changed
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let changed = self.toolbar_hover != ToolbarHover::None
            || self.hovered_row.is_some()
            || self.hover_scrollbar;
        self.toolbar_hover = ToolbarHover::None;
        self.hovered_row = None;
        self.hover_scrollbar = false;
        changed
    }

    pub fn on_mouse_down(&mut self, x: f32, y: f32, ctrl: bool, shift: bool) -> bool {
        // 滚动条拖动
        if self.rect_scrollbar.contains(x, y) {
            if let Some(thumb) = self.scrollbar_thumb_rect() {
                if y >= thumb.y && y <= thumb.bottom() {
                    self.dragging_scrollbar = true;
                    self.sb_drag_start_y = y;
                    self.sb_drag_start_offset = self.scroll_offset;
                    return true;
                } else {
                    let ratio = ((y - self.rect_scrollbar.y) / self.rect_scrollbar.h.max(1.0))
                        .clamp(0.0, 1.0);
                    self.scroll_offset = ratio * self.max_scroll();
                    return true;
                }
            }
        }

        let tb = self.hit_toolbar(x, y);
        if tb != ToolbarHover::None {
            self.toolbar_pressed = tb;
            return true;
        }

        if let Some(row) = self.hit_row(x, y) {
            if shift {
                let anchor = self.anchor_row.unwrap_or(row);
                let (lo, hi) = if anchor <= row {
                    (anchor, row)
                } else {
                    (row, anchor)
                };
                if !ctrl {
                    self.selected_rows.clear();
                }
                for r in lo..=hi {
                    self.selected_rows.insert(r);
                }
            } else if ctrl {
                if !self.selected_rows.remove(&row) {
                    self.selected_rows.insert(row);
                }
                self.anchor_row = Some(row);
            } else {
                self.selected_rows.clear();
                self.selected_rows.insert(row);
                self.anchor_row = Some(row);
            }
            return true;
        }

        false
    }

    pub fn on_mouse_up(
        &mut self,
        x: f32,
        y: f32,
        client_to_screen: impl Fn(f32, f32) -> (i32, i32),
    ) -> Option<TrackListAction> {
        if self.dragging_scrollbar {
            self.dragging_scrollbar = false;
            return None;
        }

        let pressed = self.toolbar_pressed;
        self.toolbar_pressed = ToolbarHover::None;
        let released = self.hit_toolbar(x, y);
        if pressed == released {
            match released {
                ToolbarHover::Group => {
                    let (sx, sy) = client_to_screen(self.rect_group_btn.x, self.rect_group_btn.bottom() + 2.0);
                    return Some(TrackListAction::OpenGroupMenu(sx, sy));
                }
                ToolbarHover::More => {
                    let (sx, sy) = client_to_screen(self.rect_more_btn.x, self.rect_more_btn.bottom() + 2.0);
                    return Some(TrackListAction::OpenMoreMenu(sx, sy));
                }
                ToolbarHover::Locate => {
                    self.scroll_to_playing();
                    return None;
                }
                ToolbarHover::Sort => {
                    let (sx, sy) = client_to_screen(self.rect_sort_btn.x, self.rect_sort_btn.bottom() + 2.0);
                    return Some(TrackListAction::OpenSortMenu(sx, sy));
                }
                ToolbarHover::None => {}
            }
        }
        None
    }

    pub fn on_double_click(&self, x: f32, y: f32) -> Option<TrackListAction> {
        let row = self.hit_row(x, y)?;
        let ti = *self.filtered_indices.get(row)?;
        let track = self.all_tracks.get(ti)?;
        Some(TrackListAction::ActivateTrack(track.path.clone()))
    }

    pub fn on_right_click(
        &mut self,
        x: f32,
        y: f32,
        screen_x: i32,
        screen_y: i32,
    ) -> Option<TrackListAction> {
        let row = self.hit_row(x, y)?;
        if !self.selected_rows.contains(&row) {
            self.selected_rows.clear();
            self.selected_rows.insert(row);
            self.anchor_row = Some(row);
        }
        let ti = *self.filtered_indices.get(row)?;
        let clicked_path = self.all_tracks.get(ti)?.path.clone();
        let selected_paths = self.selected_paths();
        Some(TrackListAction::OpenTrackMenu {
            screen_x,
            screen_y,
            clicked_path,
            selected_paths,
        })
    }

    pub fn on_mouse_wheel(&mut self, delta: i16) -> bool {
        if self.max_scroll() <= 0.0 {
            return false;
        }
        let step = -(delta as f32 / 120.0) * TRACK_ROW_STRIDE * 3.0;
        self.scroll_offset = (self.scroll_offset + step).clamp(0.0, self.max_scroll());
        true
    }

    pub fn wants_hand_cursor(&self, x: f32, y: f32) -> bool {
        self.hit_toolbar(x, y) != ToolbarHover::None
    }

    fn hit_toolbar(&self, x: f32, y: f32) -> ToolbarHover {
        if self.rect_group_btn.contains(x, y) {
            ToolbarHover::Group
        } else if self.rect_more_btn.contains(x, y) {
            ToolbarHover::More
        } else if self.rect_locate_btn.contains(x, y) {
            ToolbarHover::Locate
        } else if self.rect_sort_btn.contains(x, y) {
            ToolbarHover::Sort
        } else {
            ToolbarHover::None
        }
    }

    fn hit_row(&self, x: f32, y: f32) -> Option<usize> {
        if !self.rect_list.contains(x, y) || self.filtered_indices.is_empty() {
            return None;
        }
        let idx = ((y - self.rect_list.y + self.scroll_offset) / TRACK_ROW_STRIDE).floor() as isize;
        if idx >= 0 && (idx as usize) < self.filtered_indices.len() {
            Some(idx as usize)
        } else {
            None
        }
    }
}

impl Drop for TrackListPane {
    fn drop(&mut self) {
        unsafe {
            if !self.search_hwnd.0.is_null() {
                let _ = DestroyWindow(self.search_hwnd);
            }
            if !self.search_font.0.is_null() {
                let _ = DeleteObject(self.search_font);
            }
        }
    }
}
