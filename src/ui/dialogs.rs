use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, InvalidateRect, ScreenToClient, SetBkColor,
    SetTextColor, ValidateRect, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_SWISS, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
    MoveWindow, PostQuitMessage, RegisterClassW, SendMessageW, SetCursor, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, ES_AUTOHSCROLL, GWLP_USERDATA, HMENU, HTCAPTION, HTCLIENT,
    IDC_ARROW, IDC_HAND, MSG, SW_SHOW, WINDOW_STYLE, WM_CLOSE, WM_CTLCOLOREDIT, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCACTIVATE, WM_NCHITTEST,
    WM_NCPAINT, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_POPUP,
    WS_VISIBLE,
};

use crate::native::win32::{dpi_scale_for_hwnd, from_wide, get_work_area, to_wide};
use crate::ui::d2d::{D2DRenderer, TextAlign, TextWeight};
use crate::ui::theme::{
    rgb, RectF, COLOR_ACCENT, COLOR_ACCENT_HOVER, COLOR_ACCENT_PRESSED, COLOR_ACTIVE,
    COLOR_DANGER, COLOR_HOVER, COLOR_PANEL_ALT, COLOR_RAISED, COLOR_TEXT, COLOR_TEXT_DIM,
    COLOR_WHITE, COLOR_WINDOW_BORDER, FONT_FAMILY_UI, GDI_PANEL_ALT, GDI_TEXT,
};

const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;

// 对话框图标路径（与原 WPF Dialogs.cs 一致）
const ICON_INFO: &str = "M9,2 A7,7 0 1 0 9.01,2 M9,8 V13 M9,5 V5.6";
const ICON_QUESTION: &str = "M9,2 A7,7 0 1 0 9.01,2 M7,7 A2,2 0 1 1 9,10 V11 M9,13 V13.6";
const ICON_ERROR: &str = "M9,3 L15,15 H3 Z M9,7 V11 M9,12.6 V13.4";

// ------------------------------------------------------------------
// 现代 Windows 文件 / 文件夹选择框（IFileOpenDialog）
// ------------------------------------------------------------------

pub fn pick_audio_files(owner: HWND) -> Vec<String> {
    unsafe {
        let Ok(dlg): Result<IFileOpenDialog, _> =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        else {
            return Vec::new();
        };

        let title = to_wide("导入文件");
        let _ = dlg.SetTitle(PCWSTR(title.as_ptr()));

        let n1 = to_wide("音频文件");
        let spec = crate::media::scanner::audio_filter_spec();
        let s1 = to_wide(&spec);
        let n2 = to_wide("所有文件");
        let s2 = to_wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n1.as_ptr()),
                pszSpec: PCWSTR(s1.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n2.as_ptr()),
                pszSpec: PCWSTR(s2.as_ptr()),
            },
        ];
        let _ = dlg.SetFileTypes(&filters);

        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(
                opts | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM,
            );
        }

        if dlg.Show(owner).is_err() {
            return Vec::new();
        }

        let Ok(results) = dlg.GetResults() else {
            return Vec::new();
        };
        let count = results.GetCount().unwrap_or(0);
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(item) = results.GetItemAt(i) {
                if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    if let Ok(s) = pwstr.to_string() {
                        paths.push(s);
                    }
                    CoTaskMemFree(Some(pwstr.0 as *const _));
                }
            }
        }
        paths
    }
}

pub fn pick_folder(owner: HWND) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide("导入文件夹");
        let _ = dlg.SetTitle(PCWSTR(title.as_ptr()));
        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        dlg.Show(owner).ok()?;
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        s
    }
}

// ------------------------------------------------------------------
// 纯 Direct2D/DirectWrite 自绘深色模态对话框（完全复刻原 WPF Dialogs.cs）
// ------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DialogKind {
    Info,
    Question,
    Error,
    Prompt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnId {
    Primary,
    Secondary,
    Cancel,
}

struct DialogButton {
    id: BtnId,
    label: String,
    primary: bool,
    rect: RectF,
}

enum DialogResult {
    Primary(String),
    Secondary,
    Cancelled,
}

struct ModalDialogState {
    hwnd: HWND,
    d2d: D2DRenderer,
    scale: f32,
    w_dip: f32,
    h_dip: f32,

    kind: DialogKind,
    title: String,
    message: String,
    has_input: bool,
    edit_hwnd: HWND,
    edit_box_rect: RectF,
    edit_bg_brush: HBRUSH,
    edit_font: HFONT,

    buttons: Vec<DialogButton>,
    hover_btn: Option<BtnId>,
    pressed_btn: Option<BtnId>,
    tracking: bool,

    done: bool,
    result: DialogResult,
}

pub fn show_info(owner: HWND, title: &str, message: &str) {
    let _ = run_dark_dialog(
        owner,
        DialogKind::Info,
        title,
        message,
        None,
        vec![(BtnId::Primary, "知道了", true)],
    );
}

pub fn show_error(owner: HWND, title: &str, message: &str) {
    let _ = run_dark_dialog(
        owner,
        DialogKind::Error,
        title,
        message,
        None,
        vec![(BtnId::Primary, "知道了", true)],
    );
}

pub fn prompt(owner: HWND, title: &str, label: &str, initial: &str) -> Option<String> {
    match run_dark_dialog(
        owner,
        DialogKind::Prompt,
        title,
        label,
        Some(initial),
        vec![
            (BtnId::Cancel, "取消", false),
            (BtnId::Primary, "确定", true),
        ],
    ) {
        DialogResult::Primary(text) => Some(text),
        _ => None,
    }
}

pub fn confirm(owner: HWND, title: &str, message: &str, confirm_text: &str) -> bool {
    matches!(
        run_dark_dialog(
            owner,
            DialogKind::Question,
            title,
            message,
            None,
            vec![
                (BtnId::Cancel, "取消", false),
                (BtnId::Primary, confirm_text, true),
            ],
        ),
        DialogResult::Primary(_)
    )
}

/// 两个操作按钮：点主按钮返回 Some(true)，点次按钮返回 Some(false)，按 Esc 返回 None。
pub fn choose(
    owner: HWND,
    title: &str,
    message: &str,
    primary_text: &str,
    secondary_text: &str,
) -> Option<bool> {
    match run_dark_dialog(
        owner,
        DialogKind::Question,
        title,
        message,
        None,
        vec![
            (BtnId::Secondary, secondary_text, false),
            (BtnId::Primary, primary_text, true),
        ],
    ) {
        DialogResult::Primary(_) => Some(true),
        DialogResult::Secondary => Some(false),
        DialogResult::Cancelled => None,
    }
}

fn run_dark_dialog(
    owner: HWND,
    kind: DialogKind,
    title: &str,
    message: &str,
    input_initial: Option<&str>,
    btn_specs: Vec<(BtnId, &str, bool)>,
) -> DialogResult {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = to_wide("OtohaDarkD2DDialog");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(dialog_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let scale = dpi_scale_for_hwnd(owner).max(1.0);
        let w_dip: f32 = if input_initial.is_some() { 390.0 } else { 410.0 };

        // 先创建临时尺寸，量完正文高度后再精确定位居中
        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            (w_dip * scale).round() as i32,
            (180.0 * scale).round() as i32,
            owner,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            return DialogResult::Cancelled;
        }

        // Win11 圆角 + 深色模式 + 禁用系统焦点变色外框
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let no_border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let Ok(mut d2d) = D2DRenderer::new(hwnd) else {
            let _ = DestroyWindow(hwnd);
            return DialogResult::Cancelled;
        };

        let pad_x = 22.0f32;
        let content_w = w_dip - pad_x * 2.0;
        let (_, msg_h) = d2d.measure_text(message, 12.5, TextWeight::Normal, content_w, true);
        let msg_h = msg_h.clamp(22.0, 220.0);

        // 计算精确总高度（与 WPF Dialogs.cs 留白比例一致）
        let title_block_h = 24.0; // 20 top + 标题行
        let mut cursor_y = 20.0 + title_block_h + 12.0 + msg_h;
        let mut edit_box_rect = RectF::default();
        if input_initial.is_some() {
            cursor_y += 12.0;
            edit_box_rect = RectF::new(pad_x, cursor_y, content_w, 32.0);
            cursor_y += 32.0;
        }
        cursor_y += 20.0;
        let btn_y = cursor_y;
        let btn_h = 30.0;
        let h_dip = (btn_y + btn_h + 18.0).max(166.0);

        // 从右向左排布圆角按钮
        let mut buttons = Vec::with_capacity(btn_specs.len());
        let mut right_edge = w_dip - pad_x;
        for &(id, label, primary) in btn_specs.iter().rev() {
            let (tw, _) = d2d.measure_text(label, 12.5, TextWeight::Normal, 300.0, false);
            let bw = (tw + 28.0).max(78.0);
            right_edge -= bw;
            buttons.push(DialogButton {
                id,
                label: label.to_string(),
                primary,
                rect: RectF::new(right_edge, btn_y, bw, btn_h),
            });
            right_edge -= 8.0;
        }
        buttons.reverse();

        // 计算居中物理坐标并调整窗口大小
        let px_w = (w_dip * scale).round() as i32;
        let px_h = (h_dip * scale).round() as i32;
        let (x, y) = center_on_owner_or_screen(owner, px_w, px_h);
        let _ = MoveWindow(hwnd, x, y, px_w, px_h, false);

        let edit_bg_brush = CreateSolidBrush(GDI_PANEL_ALT);
        let face = to_wide(FONT_FAMILY_UI);
        let edit_font = CreateFontW(
            -(13.5 * scale).round() as i32,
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

        let mut edit_hwnd = HWND::default();
        if let Some(init_text) = input_initial {
            let edit_cls = to_wide("EDIT");
            let w_init = to_wide(init_text);
            let ex = ((edit_box_rect.x + 8.0) * scale).round() as i32;
            let ey = ((edit_box_rect.y + 6.0) * scale).round() as i32;
            let ew = ((edit_box_rect.w - 16.0).max(20.0) * scale).round() as i32;
            let eh = ((edit_box_rect.h - 12.0).max(14.0) * scale).round() as i32;
            edit_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(edit_cls.as_ptr()),
                PCWSTR(w_init.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                ex,
                ey,
                ew,
                eh,
                hwnd,
                HMENU::default(),
                hinst,
                None,
            )
            .unwrap_or_default();
            SendMessageW(edit_hwnd, WM_SETFONT, WPARAM(edit_font.0 as usize), LPARAM(1));
        }

        let state = Box::new(RefCell::new(ModalDialogState {
            hwnd,
            d2d,
            scale,
            w_dip,
            h_dip,
            kind,
            title: title.to_string(),
            message: message.to_string(),
            has_input: input_initial.is_some(),
            edit_hwnd,
            edit_box_rect,
            edit_bg_brush,
            edit_font,
            buttons,
            hover_btn: None,
            pressed_btn: None,
            tracking: false,
            done: false,
            result: DialogResult::Cancelled,
        }));

        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            &*state as *const RefCell<ModalDialogState> as isize,
        );

        let has_valid_owner = !owner.0.is_null();
        if has_valid_owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);

        if !edit_hwnd.0.is_null() {
            let _ = SetFocus(edit_hwnd);
            SendMessageW(edit_hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
        } else {
            let _ = SetFocus(hwnd);
        }

        let mut msg = MSG::default();
        while !state.borrow().done {
            let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if ret <= 0 {
                if ret == 0 {
                    // 转发 WM_QUIT 给主消息循环，避免弹窗期间退出形成僵尸进程
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam.0 as u16;
                if vk == VK_RETURN.0 {
                    let mut st = state.borrow_mut();
                    let text = read_edit_text(st.edit_hwnd);
                    st.result = DialogResult::Primary(text);
                    st.done = true;
                    break;
                } else if vk == VK_ESCAPE.0 {
                    let mut st = state.borrow_mut();
                    st.result = DialogResult::Cancelled;
                    st.done = true;
                    break;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if has_valid_owner {
            let _ = EnableWindow(owner, true);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        let st = state.into_inner();
        let _ = DeleteObject(st.edit_bg_brush);
        let _ = DeleteObject(st.edit_font);

        st.result
    }
}

impl ModalDialogState {
    fn hit_button(&self, x: f32, y: f32) -> Option<BtnId> {
        self.buttons
            .iter()
            .find(|b| b.rect.contains(x, y))
            .map(|b| b.id)
    }

    fn render(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let px_w = (rc.right - rc.left).max(1) as u32;
        let px_h = (rc.bottom - rc.top).max(1) as u32;
        if self.d2d.ensure_target(px_w, px_h, 96.0 * self.scale).is_err() {
            return;
        }

        self.d2d.begin_draw();
        self.d2d.clear(COLOR_RAISED);

        // 标题行：图标 + 标题（#E6E8EA SemiBold 14pt）
        let pad_x = 22.0;
        let (icon_path, icon_color) = match self.kind {
            DialogKind::Error => (ICON_ERROR, COLOR_DANGER),
            DialogKind::Question => (ICON_QUESTION, COLOR_ACCENT),
            DialogKind::Info | DialogKind::Prompt => (ICON_INFO, COLOR_ACCENT),
        };
        let icon_rect = RectF::new(pad_x, 22.0, 18.0, 18.0);
        self.d2d
            .draw_svg_icon(icon_path, icon_rect, None, Some((icon_color, 1.7)));

        self.d2d.draw_text(
            &self.title,
            RectF::new(pad_x + 28.0, 18.0, self.w_dip - pad_x * 2.0 - 28.0, 26.0),
            14.0,
            TextWeight::SemiBold,
            TextAlign::Left,
            COLOR_TEXT,
            false,
            true,
            true,
        );

        // 正文（#9AA0A6，清晰柔和与主界面风格统一）
        let msg_top = 56.0;
        let msg_bottom = if self.has_input {
            self.edit_box_rect.y - 10.0
        } else {
            self.buttons
                .first()
                .map(|b| b.rect.y - 14.0)
                .unwrap_or(self.h_dip - 60.0)
        };
        self.d2d.draw_text(
            &self.message,
            RectF::new(pad_x, msg_top, self.w_dip - pad_x * 2.0, (msg_bottom - msg_top).max(20.0)),
            12.5,
            TextWeight::Normal,
            TextAlign::Left,
            COLOR_TEXT_DIM,
            true,
            false,
            false,
        );

        // Prompt 输入框圆角底板（#191A1D 深槽 + 细主题蓝边框）
        if self.has_input {
            self.d2d
                .fill_rounded_rect(self.edit_box_rect, 5.0, COLOR_PANEL_ALT);
            self.d2d
                .draw_rounded_rect(self.edit_box_rect, 5.0, COLOR_ACCENT, 1.0);
        }

        // 底部自绘圆角按钮
        for btn in &self.buttons {
            let is_hover = self.hover_btn == Some(btn.id);
            let is_press = self.pressed_btn == Some(btn.id);
            let bg = if btn.primary {
                if is_press {
                    COLOR_ACCENT_PRESSED
                } else if is_hover {
                    COLOR_ACCENT_HOVER
                } else {
                    COLOR_ACCENT
                }
            } else if is_press {
                COLOR_ACTIVE
            } else if is_hover {
                COLOR_HOVER
            } else {
                rgb(0x30, 0x33, 0x38)
            };
            let fg = if btn.primary { COLOR_WHITE } else { COLOR_TEXT };
            self.d2d.fill_rounded_rect(btn.rect, 5.0, bg);
            self.d2d.draw_text(
                &btn.label,
                btn.rect,
                12.5,
                TextWeight::Normal,
                TextAlign::Center,
                fg,
                false,
                false,
                true,
            );
        }

        // 外框 1px 细边（#34373C）
        self.d2d.draw_rect(
            RectF::new(0.5, 0.5, self.w_dip - 1.0, self.h_dip - 1.0),
            COLOR_WINDOW_BORDER,
            1.0,
        );

        if self.d2d.end_draw() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }
}

unsafe fn center_on_owner_or_screen(owner: HWND, w: i32, h: i32) -> (i32, i32) {
    if !owner.0.is_null() {
        let mut rc = RECT::default();
        if GetWindowRect(owner, &mut rc).is_ok() && (rc.right - rc.left) > 100 {
            return (
                rc.left + ((rc.right - rc.left) - w) / 2,
                rc.top + ((rc.bottom - rc.top) - h) / 2,
            );
        }
    }
    let wa = get_work_area(owner);
    (
        wa.left + ((wa.right - wa.left) - w) / 2,
        wa.top + ((wa.bottom - wa.top) - h) / 2,
    )
}

unsafe fn read_edit_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(hwnd, &mut buf);
    from_wide(&buf)
}

unsafe extern "system" fn dialog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<ModalDialogState>;
    if !ptr.is_null() {
        if let Ok(mut state) = (*ptr).try_borrow_mut() {
            match msg {
            WM_NCACTIVATE => return LRESULT(1),
            WM_NCPAINT => return LRESULT(0),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                state.render();
                let _ = ValidateRect(hwnd, None);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, GDI_TEXT);
                SetBkColor(hdc, GDI_PANEL_ALT);
                return LRESULT(state.edit_bg_brush.0 as isize);
            }
            WM_NCHITTEST => {
                let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut pt = POINT { x: sx, y: sy };
                let _ = ScreenToClient(hwnd, &mut pt);
                let x = pt.x as f32 / state.scale;
                let y = pt.y as f32 / state.scale;
                // 空白区域支持拖动弹窗
                if state.hit_button(x, y).is_none() && !state.edit_box_rect.contains(x, y) {
                    return LRESULT(HTCAPTION as isize);
                }
                return LRESULT(HTCLIENT as isize);
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                    let cur_id = if state.hover_btn.is_some() {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(c) = LoadCursorW(None, cur_id) {
                        SetCursor(c);
                    }
                    return LRESULT(1);
                }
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
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.scale;
                let next = state.hit_button(x, y);
                if next != state.hover_btn {
                    state.hover_btn = next;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                state.tracking = false;
                if state.hover_btn.is_some() {
                    state.hover_btn = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.scale;
                state.pressed_btn = state.hit_button(x, y);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.scale;
                let pressed = state.pressed_btn.take();
                let released = state.hit_button(x, y);
                if pressed.is_some() && pressed == released {
                    match pressed.unwrap() {
                        BtnId::Primary => {
                            let text = read_edit_text(state.edit_hwnd);
                            state.result = DialogResult::Primary(text);
                            state.done = true;
                        }
                        BtnId::Secondary => {
                            state.result = DialogResult::Secondary;
                            state.done = true;
                        }
                        BtnId::Cancel => {
                            state.result = DialogResult::Cancelled;
                            state.done = true;
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            WM_CLOSE => {
                state.result = DialogResult::Cancelled;
                state.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
