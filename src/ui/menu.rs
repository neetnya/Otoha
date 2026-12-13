use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    GetMonitorInfoW, GetTextExtentPoint32W, InvalidateRect, LineTo, MonitorFromPoint, MoveToEx,
    RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_SWISS,
    FW_NORMAL, HDC, HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
    PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetActiveWindow, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN,
    VK_ESCAPE, VK_LBUTTON, VK_RBUTTON, VK_RETURN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MSG,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_RBUTTONDOWN, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TIMER_MENU_WATCH: usize = 9101;

use crate::native::win32::{dpi_scale_for_hwnd, get_work_area, to_wide};
use crate::ui::theme::{
    FONT_FAMILY_UI, GDI_ACCENT, GDI_HOVER, GDI_LINE, GDI_RAISED, GDI_TEXT, GDI_TEXT_DIM,
    GDI_TEXT_FAINT,
};

/// 深色自绘弹出菜单项（支持勾选、快捷键文本、分隔线、禁用与子菜单）。
#[derive(Debug, Clone)]
pub enum MenuItemSpec {
    Action {
        id: u32,
        label: String,
        shortcut: Option<String>,
        checked: bool,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<MenuItemSpec>,
    },
}

impl MenuItemSpec {
    pub fn action(id: u32, label: impl Into<String>) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: None,
            checked: false,
            enabled: true,
        }
    }

    pub fn action_checked(id: u32, label: impl Into<String>, checked: bool) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: None,
            checked,
            enabled: true,
        }
    }

    pub fn action_shortcut(
        id: u32,
        label: impl Into<String>,
        shortcut: impl Into<String>,
    ) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: Some(shortcut.into()),
            checked: false,
            enabled: true,
        }
    }
}

struct MenuRowLayout {
    y: i32,
    h: i32,
}

struct PopupMenuState {
    hwnd: HWND,
    scale: f32,
    width: i32,
    height: i32,
    items: Vec<MenuItemSpec>,
    rows: Vec<MenuRowLayout>,
    has_check_col: bool,
    hovered: Option<usize>,
    tracking: bool,
    done: bool,
    selected_cmd: Option<u32>,
    in_submenu: bool,
    pending_submenu: Option<(i32, i32, Vec<MenuItemSpec>)>,
    opened_at: Instant,
    ever_activated: bool,
    need_refocus: bool,
    refocus_attempts: u8,
}

/// 跨进程可靠将弹出菜单置顶并抢占前台焦点（规避 Windows 前台锁与任务栏 Z-order 遮挡）。
unsafe fn force_activate_popup(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let attached = fg != hwnd && fg_tid != 0 && fg_tid != cur_tid
        && AttachThreadInput(fg_tid, cur_tid, true).as_bool();

    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetActiveWindow(hwnd);

    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, false);
    }
}

unsafe fn cursor_outside_window(hwnd: HWND) -> bool {
    let mut pt = POINT::default();
    let mut rc = RECT::default();
    if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rc).is_ok() {
        pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom
    } else {
        true
    }
}

/// 同步弹出纯深色无白边自绘菜单窗口（自动防出屏、支持子菜单与键盘导航），返回用户点击的命令 ID。
pub fn show_popup_menu(
    owner: HWND,
    screen_x: i32,
    screen_y: i32,
    items: &[MenuItemSpec],
) -> Option<u32> {
    if items.is_empty() {
        return None;
    }

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = to_wide("OtohaDarkPopupMenuWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popup_menu_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let scale = dpi_scale_for_hwnd(owner).max(1.0);
        let font = create_menu_font(scale);
        let (width, height, rows, has_check_col) = measure_menu(owner, font, items, scale);
        let _ = DeleteObject(font);

        // 自动保证菜单完全在鼠标所在显示器工作区内（托盘右键在任务栏附近自动向上展开）
        let wa = work_area_for_point(screen_x, screen_y, owner);
        let mut x = screen_x;
        let mut y = screen_y;
        if x + width > wa.right - 4 {
            x = (screen_x - width).max(wa.left + 4);
        }
        if y + height > wa.bottom - 4 {
            y = (screen_y - height).max(wa.top + 4);
        }
        if x < wa.left + 4 {
            x = wa.left + 4;
        }
        if y < wa.top + 4 {
            y = wa.top + 4;
        }

        // 主窗口隐藏在托盘时，避免以隐藏窗口作为 owner 干扰弹出菜单的 Z-order 与前台激活
        let effective_owner = if !owner.0.is_null() && IsWindowVisible(owner).as_bool() {
            owner
        } else {
            HWND::default()
        };

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            width,
            height,
            effective_owner,
            None,
            hinst,
            None,
        )
        .ok()?;

        // Win11 圆角（Win10 上自动忽略，不影响绘制）
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );

        let state = Box::new(RefCell::new(PopupMenuState {
            hwnd,
            scale,
            width,
            height,
            items: items.to_vec(),
            rows,
            has_check_col,
            hovered: None,
            tracking: false,
            done: false,
            selected_cmd: None,
            in_submenu: false,
            pending_submenu: None,
            opened_at: Instant::now(),
            ever_activated: false,
            need_refocus: false,
            refocus_attempts: 0,
        }));

        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            &*state as *const RefCell<PopupMenuState> as isize,
        );

        let _ = ShowWindow(hwnd, SW_SHOW);
        force_activate_popup(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = SetTimer(hwnd, TIMER_MENU_WATCH, 80, None);

        let mut msg = MSG::default();
        while !state.borrow().done {
            let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if ret <= 0 {
                if ret == 0 {
                    // 转发 WM_QUIT 给外层主循环，避免吞掉退出信号形成僵尸进程
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            // 点击菜单外部任何位置立即关闭菜单
            if (msg.message == WM_LBUTTONDOWN || msg.message == WM_RBUTTONDOWN)
                && msg.hwnd != hwnd
                && !state.borrow().in_submenu
            {
                state.borrow_mut().done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);

            // 若刚弹出瞬间被任务栏/托盘溢出区抢走焦点，退出 wnd_proc 后补救一次置前台
            let do_refocus = {
                let mut st = state.borrow_mut();
                if st.need_refocus && !st.done && !st.in_submenu && st.refocus_attempts < 1 {
                    st.need_refocus = false;
                    st.refocus_attempts += 1;
                    true
                } else {
                    st.need_refocus = false;
                    false
                }
            };
            if do_refocus {
                force_activate_popup(hwnd);
            }

            // 子菜单延迟到退出 popup_menu_wnd_proc 后无借用时弹出，彻底避免 &mut 重入 UB
            let next_sub = state.borrow_mut().pending_submenu.take();
            if let Some((sx, sy, sub_items)) = next_sub {
                state.borrow_mut().in_submenu = true;
                let sub_cmd = show_popup_menu(hwnd, sx, sy, &sub_items);
                let mut st = state.borrow_mut();
                st.in_submenu = false;
                if let Some(id) = sub_cmd {
                    st.selected_cmd = Some(id);
                    st.done = true;
                } else {
                    drop(st);
                    force_activate_popup(hwnd);
                }
            }
        }

        let _ = KillTimer(hwnd, TIMER_MENU_WATCH);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        if !owner.0.is_null() {
            let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        }
        let selected = state.borrow().selected_cmd;
        selected
    }
}

unsafe fn measure_menu(
    hwnd: HWND,
    font: HFONT,
    items: &[MenuItemSpec],
    scale: f32,
) -> (i32, i32, Vec<MenuRowLayout>, bool) {
    let hdc = windows::Win32::Graphics::Gdi::GetDC(hwnd);
    let old_font = SelectObject(hdc, font);

    let pad = (5.0 * scale).round() as i32;
    let row_h = (30.0 * scale).round() as i32;
    let sep_h = (9.0 * scale).round() as i32;

    let has_check_col = items.iter().any(|it| {
        matches!(
            it,
            MenuItemSpec::Action { checked: true, .. }
        )
    });

    let left_pad = if has_check_col {
        (30.0 * scale).round() as i32
    } else {
        (14.0 * scale).round() as i32
    };
    let right_pad = (16.0 * scale).round() as i32;
    let shortcut_gap = (24.0 * scale).round() as i32;
    let arrow_w = (18.0 * scale).round() as i32;

    let mut max_w = (148.0 * scale).round() as i32;
    let mut rows = Vec::with_capacity(items.len());
    let mut y = pad;

    for item in items {
        match item {
            MenuItemSpec::Separator => {
                rows.push(MenuRowLayout { y, h: sep_h });
                y += sep_h;
            }
            MenuItemSpec::Action {
                label, shortcut, ..
            } => {
                let lw = measure_text_px(hdc, label);
                let sw = shortcut
                    .as_deref()
                    .map(|s| measure_text_px(hdc, s) + shortcut_gap)
                    .unwrap_or(0);
                max_w = max_w.max(pad * 2 + left_pad + lw + sw + right_pad);
                rows.push(MenuRowLayout { y, h: row_h });
                y += row_h;
            }
            MenuItemSpec::Submenu { label, .. } => {
                let lw = measure_text_px(hdc, label);
                max_w = max_w.max(pad * 2 + left_pad + lw + arrow_w + right_pad);
                rows.push(MenuRowLayout { y, h: row_h });
                y += row_h;
            }
        }
    }

    SelectObject(hdc, old_font);
    windows::Win32::Graphics::Gdi::ReleaseDC(hwnd, hdc);

    (max_w, y + pad, rows, has_check_col)
}

unsafe fn measure_text_px(hdc: HDC, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut sz = windows::Win32::Foundation::SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
    sz.cx
}

unsafe fn create_menu_font(scale: f32) -> HFONT {
    let face = to_wide(FONT_FAMILY_UI);
    CreateFontW(
        -(13.0 * scale).round() as i32,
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
    )
}

impl PopupMenuState {
    fn hit_row(&self, y: i32) -> Option<usize> {
        for (i, r) in self.rows.iter().enumerate() {
            if y >= r.y && y < r.y + r.h {
                if !matches!(self.items[i], MenuItemSpec::Separator) {
                    return Some(i);
                }
                return None;
            }
        }
        None
    }

    fn is_selectable(&self, idx: usize) -> bool {
        match self.items.get(idx) {
            Some(MenuItemSpec::Action { enabled, .. }) => *enabled,
            Some(MenuItemSpec::Submenu { .. }) => true,
            _ => false,
        }
    }

    fn move_selection(&mut self, dir: i32) {
        let len = self.items.len();
        if len == 0 {
            return;
        }
        let mut idx = match self.hovered {
            Some(i) => i as i32,
            None => if dir > 0 { -1 } else { len as i32 },
        };
        for _ in 0..len {
            idx = (idx + dir).rem_euclid(len as i32);
            if self.is_selectable(idx as usize) {
                self.hovered = Some(idx as usize);
                unsafe {
                    let _ = InvalidateRect(self.hwnd, None, false);
                }
                return;
            }
        }
    }

    fn activate_row(&mut self, idx: usize) {
        match self.items.get(idx).cloned() {
            Some(MenuItemSpec::Action {
                id, enabled: true, ..
            }) => {
                self.selected_cmd = Some(id);
                self.done = true;
            }
            Some(MenuItemSpec::Submenu { items: sub, .. }) => {
                let mut wrc = RECT::default();
                unsafe {
                    let _ = GetWindowRect(self.hwnd, &mut wrc);
                }
                let row_y = self.rows.get(idx).map(|r| r.y).unwrap_or(0);
                let sx = wrc.right - 2;
                let sy = wrc.top + row_y;
                self.pending_submenu = Some((sx, sy, sub));
            }
            _ => {}
        }
    }

    unsafe fn paint(&self, hdc: HDC) {
        // 双缓冲绘制，零闪烁
        let mem_dc = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, self.width, self.height);
        let old_bmp = SelectObject(mem_dc, bmp);

        let full = RECT {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        };
        let bg_brush = CreateSolidBrush(GDI_RAISED);
        FillRect(mem_dc, &full, bg_brush);
        let _ = DeleteObject(bg_brush);

        // 1px 深色边框（#2A2C30）
        let border_brush = CreateSolidBrush(GDI_LINE);
        FrameRect(mem_dc, &full, border_brush);
        let _ = DeleteObject(border_brush);

        let font = create_menu_font(self.scale);
        let old_font = SelectObject(mem_dc, font);
        SetBkMode(mem_dc, TRANSPARENT);

        let pad = (5.0 * self.scale).round() as i32;
        let radius = (8.0 * self.scale).round() as i32;
        let text_left = if self.has_check_col {
            pad + (28.0 * self.scale).round() as i32
        } else {
            pad + (12.0 * self.scale).round() as i32
        };
        let text_right = self.width - pad - (12.0 * self.scale).round() as i32;

        for (i, item) in self.items.iter().enumerate() {
            let row = &self.rows[i];
            match item {
                MenuItemSpec::Separator => {
                    let mid_y = row.y + row.h / 2;
                    let sep_rc = RECT {
                        left: pad + (6.0 * self.scale).round() as i32,
                        top: mid_y,
                        right: self.width - pad - (6.0 * self.scale).round() as i32,
                        bottom: mid_y + 1,
                    };
                    let sep_brush = CreateSolidBrush(GDI_LINE);
                    FillRect(mem_dc, &sep_rc, sep_brush);
                    let _ = DeleteObject(sep_brush);
                }
                MenuItemSpec::Action {
                    label,
                    shortcut,
                    checked,
                    enabled,
                    ..
                } => {
                    if self.hovered == Some(i) && *enabled {
                        let hover_brush = CreateSolidBrush(GDI_HOVER);
                        let hover_pen = CreatePen(PS_SOLID, 1, GDI_HOVER);
                        let old_b = SelectObject(mem_dc, hover_brush);
                        let old_p = SelectObject(mem_dc, hover_pen);
                        let _ = RoundRect(
                            mem_dc,
                            pad,
                            row.y + 1,
                            self.width - pad,
                            row.y + row.h - 1,
                            radius,
                            radius,
                        );
                        SelectObject(mem_dc, old_b);
                        SelectObject(mem_dc, old_p);
                        let _ = DeleteObject(hover_brush);
                        let _ = DeleteObject(hover_pen);
                    }

                    if *checked {
                        let pen = CreatePen(
                            PS_SOLID,
                            (1.8 * self.scale).round().max(1.0) as i32,
                            if *enabled { GDI_ACCENT } else { GDI_TEXT_FAINT },
                        );
                        let old_p = SelectObject(mem_dc, pen);
                        let cx = pad + (14.0 * self.scale).round() as i32;
                        let cy = row.y + row.h / 2;
                        let d1 = (4.0 * self.scale).round() as i32;
                        let d2 = (1.0 * self.scale).round() as i32;
                        let d3 = (3.0 * self.scale).round() as i32;
                        let d4 = (5.0 * self.scale).round() as i32;
                        let _ = MoveToEx(mem_dc, cx - d1, cy, None);
                        let _ = LineTo(mem_dc, cx - d2, cy + d3);
                        let _ = LineTo(mem_dc, cx + d4, cy - d3);
                        SelectObject(mem_dc, old_p);
                        let _ = DeleteObject(pen);
                    }

                    SetTextColor(mem_dc, if *enabled { GDI_TEXT } else { GDI_TEXT_FAINT });
                    let mut lrc = RECT {
                        left: text_left,
                        top: row.y,
                        right: text_right,
                        bottom: row.y + row.h,
                    };
                    let mut wl: Vec<u16> = label.encode_utf16().collect();
                    DrawTextW(mem_dc, &mut wl, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

                    if let Some(sc) = shortcut {
                        SetTextColor(mem_dc, GDI_TEXT_FAINT);
                        let mut src = RECT {
                            left: text_left,
                            top: row.y,
                            right: text_right,
                            bottom: row.y + row.h,
                        };
                        let mut ws: Vec<u16> = sc.encode_utf16().collect();
                        DrawTextW(mem_dc, &mut ws, &mut src, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                    }
                }
                MenuItemSpec::Submenu { label, .. } => {
                    if self.hovered == Some(i) {
                        let hover_brush = CreateSolidBrush(GDI_HOVER);
                        let hover_pen = CreatePen(PS_SOLID, 1, GDI_HOVER);
                        let old_b = SelectObject(mem_dc, hover_brush);
                        let old_p = SelectObject(mem_dc, hover_pen);
                        let _ = RoundRect(
                            mem_dc,
                            pad,
                            row.y + 1,
                            self.width - pad,
                            row.y + row.h - 1,
                            radius,
                            radius,
                        );
                        SelectObject(mem_dc, old_b);
                        SelectObject(mem_dc, old_p);
                        let _ = DeleteObject(hover_brush);
                        let _ = DeleteObject(hover_pen);
                    }

                    SetTextColor(mem_dc, GDI_TEXT);
                    let mut lrc = RECT {
                        left: text_left,
                        top: row.y,
                        right: text_right - (12.0 * self.scale).round() as i32,
                        bottom: row.y + row.h,
                    };
                    let mut wl: Vec<u16> = label.encode_utf16().collect();
                    DrawTextW(mem_dc, &mut wl, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

                    // 右侧子菜单箭头 >
                    let pen = CreatePen(PS_SOLID, 1, GDI_TEXT_DIM);
                    let old_p = SelectObject(mem_dc, pen);
                    let ax = text_right - (2.0 * self.scale).round() as i32;
                    let ay = row.y + row.h / 2;
                    let d = (4.0 * self.scale).round() as i32;
                    let _ = MoveToEx(mem_dc, ax - d, ay - d, None);
                    let _ = LineTo(mem_dc, ax, ay);
                    let _ = LineTo(mem_dc, ax - d, ay + d);
                    SelectObject(mem_dc, old_p);
                    let _ = DeleteObject(pen);
                }
            }
        }

        let _ = BitBlt(hdc, 0, 0, self.width, self.height, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_font);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(font);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
    }
}

unsafe extern "system" fn popup_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupMenuState>;
    if !ptr.is_null() {
        if let Ok(mut state) = (*ptr).try_borrow_mut() {
            match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                state.paint(hdc);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                if !state.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    state.tracking = true;
                }
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let next = state.hit_row(y);
                if next != state.hovered {
                    state.hovered = next;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                state.tracking = false;
                if state.hovered.is_some() {
                    state.hovered = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(idx) = state.hit_row(y) {
                    state.activate_row(idx);
                } else {
                    state.done = true;
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    state.done = true;
                    return LRESULT(0);
                } else if vk == VK_DOWN.0 {
                    state.move_selection(1);
                    return LRESULT(0);
                } else if vk == VK_UP.0 {
                    state.move_selection(-1);
                    return LRESULT(0);
                } else if vk == VK_RETURN.0 {
                    if let Some(idx) = state.hovered {
                        state.activate_row(idx);
                    }
                    return LRESULT(0);
                }
            }
                WM_ACTIVATE => {
                    let active = (wparam.0 & 0xFFFF) as u32;
                    if active != 0 {
                        state.ever_activated = true;
                    } else if !state.in_submenu {
                        // Win11 托盘溢出区右键关闭面板时可能在弹出首 100ms 内瞬时抢焦，允许补救一次避免菜单一闪而逝
                        if state.opened_at.elapsed() < Duration::from_millis(120)
                            && state.refocus_attempts < 1
                        {
                            state.need_refocus = true;
                        } else {
                            state.done = true;
                        }
                    }
                    return LRESULT(0);
                }
                WM_TIMER => {
                    if wparam.0 == TIMER_MENU_WATCH && !state.in_submenu {
                        let fg = GetForegroundWindow();
                        if fg != hwnd {
                            if state.opened_at.elapsed() < Duration::from_millis(200)
                                && state.refocus_attempts < 1
                            {
                                state.need_refocus = true;
                            } else if state.ever_activated {
                                state.done = true;
                            } else {
                                // 极端情况下始终未能获得前台焦点：用户点击菜单外部时自动收起，绝不永久卡死内层模态循环
                                let ldown = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
                                let rdown = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
                                if (ldown || rdown) && cursor_outside_window(hwnd) {
                                    state.done = true;
                                }
                            }
                        } else {
                            state.ever_activated = true;
                        }
                        return LRESULT(0);
                    }
                }
                _ => {}
            }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn work_area_for_point(x: i32, y: i32, fallback_hwnd: HWND) -> RECT {
    let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !mon.is_invalid() && GetMonitorInfoW(mon, &mut info).as_bool() {
        return info.rcWork;
    }
    get_work_area(fallback_hwnd)
}
