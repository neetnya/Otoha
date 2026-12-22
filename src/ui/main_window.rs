use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rand::seq::SliceRandom;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, GetMonitorInfoW,
    InvalidateRect, MonitorFromWindow, ScreenToClient, SetBkColor, SetTextColor, HBRUSH, HDC,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, GetWindowLongPtrW,
    GetWindowPlacement, IsIconic, IsZoomed, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DBLCLKS,
    EN_CHANGE, GWLP_USERDATA, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT,
    HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IDC_HAND, MINMAXINFO, SIZE_MINIMIZED,
    SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, WINDOWPLACEMENT, WM_CAPTURECHANGED, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_DESTROY, WM_DPICHANGED, WM_DROPFILES, WM_ENDSESSION, WM_ERASEBKGND, WM_GETMINMAXINFO,
    WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCPAINT, WM_NULL, WM_PAINT,
    WM_RBUTTONUP,
    WM_SETCURSOR, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_ACCEPTFILES,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use crate::audio::player::{PlayMode, Player};
use crate::audio::wasapi_out;
use crate::core::command_line::CommandLine;
use crate::core::config::Config;
use crate::core::log;
use crate::core::media_keys::{MediaKeys, ID_NEXT, ID_PLAY_PAUSE, ID_PREV, ID_STOP};
use crate::core::single_instance::{SingleInstance, SingleInstanceEvent};
use crate::lyrics::document::LyricsDocument;
use crate::lyrics::finder as lyrics_finder;
use crate::media::metadata_filler::MetadataFiller;
use crate::media::scanner;
use crate::models::group::Group;
use crate::models::sorter;
use crate::models::track::Track;
use crate::native::win32::{
    bring_to_front, delete_to_recycle_bin, dpi_scale_for_hwnd, from_wide,
    get_virtual_screen_rect, get_work_area, reveal_in_explorer, to_wide,
    WM_APP_AUDIO_DEVICE_CHANGED, WM_APP_DESKTOP_LYRICS_CMD, WM_APP_IMPORT_DONE,
    WM_APP_LYRICS_LOADED, WM_APP_METADATA_BATCH, WM_APP_METADATA_DONE, WM_APP_PLAYBACK_ENDED,
    WM_APP_PLAYBACK_FAILED, WM_APP_PLAYBACK_STARTED, WM_APP_SINGLE_INSTANCE, WM_APP_TRAY_CALLBACK,
};
use crate::ui::bottom_bar::{BottomBar, BottomBarAction};
use crate::ui::d2d::{D2DRenderer, TextAlign, TextWeight};
use crate::ui::desktop_lyrics::{
    DesktopLyricsWindow, DL_CMD_FONT_CUSTOM, DL_NOTIFY_HIDDEN, DL_NOTIFY_SHOW_MENU,
};
use crate::ui::dialogs;
use crate::ui::icons;
use crate::ui::lyrics_pane::LyricsPane;
use crate::ui::menu::{self, MenuItemSpec};
use crate::ui::theme::{
    RectF, BOTTOM_BAR_HEIGHT, CAPTION_BTN_HEIGHT, CAPTION_BTN_WIDTH, COLOR_ACTIVE,
    COLOR_CLOSE_HOVER, COLOR_CLOSE_PRESSED, COLOR_HOVER, COLOR_TEXT, COLOR_TEXT_DIM, COLOR_WHITE,
    COLOR_WINDOW, COLOR_WINDOW_BORDER, GDI_RAISED, GDI_TEXT, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
    TITLE_BAR_HEIGHT,
};
use crate::ui::track_list_pane::{TrackListAction, TrackListPane, ID_SEARCH_EDIT};
use crate::ui::tray::{
    TrayIcon, TRAY_CMD_DESKTOP_LYRICS, TRAY_CMD_EXIT, TRAY_CMD_LOCK_LYRICS, TRAY_CMD_MODE,
    TRAY_CMD_NEXT, TRAY_CMD_PLAY_PAUSE, TRAY_CMD_PREV, TRAY_CMD_SHOW,
};

const TIMER_PLAYBACK: usize = 1001;
const TIMER_ANIMATION: usize = 1002;
const TIMER_STATUS: usize = 1003;

// 上下文菜单命令段
const CMD_TRACK_PLAY: u32 = 6001;
const CMD_TRACK_REMOVE: u32 = 6002;
const CMD_TRACK_DELETE: u32 = 6003;
const CMD_TRACK_REVEAL: u32 = 6004;

const CMD_MORE_IMPORT_FILES: u32 = 6101;
const CMD_MORE_IMPORT_FOLDER: u32 = 6102;
const CMD_MORE_SHUFFLE: u32 = 6103;
const CMD_MORE_CLEAN_INVALID: u32 = 6104;
const CMD_MORE_NEW_GROUP: u32 = 6105;
const CMD_MORE_AUDIO_PROTECT: u32 = 6106;

const CMD_GROUP_NEW: u32 = 6201;
const CMD_GROUP_RENAME: u32 = 6202;
const CMD_GROUP_DELETE: u32 = 6203;
const CMD_GROUP_SELECT_BASE: u32 = 6300;

const CMD_SORT_BASE: u32 = 6500;
const CMD_SORT_SHUFFLE: u32 = 6599;

const CMD_PROTECT_LOCK_CURRENT: u32 = 6600;
const CMD_PROTECT_CEILING_100: u32 = 6608;
const CMD_PROTECT_CEILING_CUSTOM: u32 = 6609;
const CMD_PROTECT_DEFAULT_CEILING: u32 = 6610;
const CMD_PROTECT_LOG_CURVE: u32 = 6613;
const CMD_PROTECT_REF_LUFS: u32 = 6614;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptionBtn {
    None,
    Lyrics,
    Minimize,
    Maximize,
    Close,
}

enum ImportKind {
    AddToGroup {
        group_id: String,
        from_drop: bool,
    },
    NewGroup {
        group_name: String,
    },
    ExternalOpen {
        first_existing_path: Option<String>,
        first_existing_group: Option<String>,
        first_target_is_existing: bool,
    },
}

struct ImportResult {
    kind: ImportKind,
    tracks: Vec<Track>,
    skipped_unsupported: usize,
}

struct LyricsLoadResult {
    generation: u64,
    audio_path: String,
    doc: LyricsDocument,
}

/// 延迟至退出 `main_wnd_proc` 后再在安全外层循环执行的模态操作（杜绝重入 `&mut` UB 与 UAF）。
enum DeferredAction {
    OpenGroupMenu(i32, i32),
    OpenMoreMenu(i32, i32),
    OpenSortMenu(i32, i32),
    OpenTrackMenu {
        screen_x: i32,
        screen_y: i32,
        clicked_path: String,
        selected_paths: Vec<String>,
    },
    OpenAudioProtectionMenu(i32, i32),
    OpenTrayMenu(i32, i32),
    OpenDesktopLyricsMenu,
    ImportFiles,
    ImportFolder,
    NewGroup,
    RenameGroup,
    DeleteGroup,
    CleanInvalidFiles,
    DeleteTrackFiles(Vec<String>),
    ShowInfo(String, String),
    BringToFront,
    ToggleMaximize,
    RestoreWindow,
    HideToTray,
    ExitApplication,
}

pub struct MainWindow {
    hwnd: HWND,
    d2d: D2DRenderer,
    edit_bg_brush: HBRUSH,

    config: Config,
    player: Player,
    single_instance: Option<SingleInstance>,
    media_keys: Option<MediaKeys>,
    metadata_filler: MetadataFiller,
    tray: TrayIcon,
    desktop_lyrics: Option<Box<DesktopLyricsWindow>>,

    // UI 子面板
    lyrics_pane: LyricsPane,
    list_pane: TrackListPane,
    bottom_bar: BottomBar,

    // 视图与播放状态
    view: Vec<Track>,
    current_index: Option<usize>,
    consecutive_failures: usize,
    current_lyrics: Option<LyricsDocument>,
    current_lyrics_path: Option<String>,
    loading_lyrics_path: Option<String>,
    active_track_path: Option<String>,
    last_audio_device_id: Option<String>,
    lyrics_generation: u64,
    lyrics_user_collapsed: bool,

    last_known_position: f64,
    playback_ended: bool,
    last_progress_save: Instant,
    last_saved_track_path: Option<String>,
    last_saved_position: f64,

    // 异步回传队列（后台线程 -> 主窗口消息）
    pending_lyrics: Arc<Mutex<Option<LyricsLoadResult>>>,
    pending_imports: Arc<Mutex<Vec<ImportResult>>>,
    deferred_actions: VecDeque<DeferredAction>,
    tray_menu_open: bool,
    last_tray_menu_closed: Option<Instant>,
    status_timer_on: Cell<bool>,
    destroyed: bool,

    // 窗口交互状态
    client_w_dip: f32,
    client_h_dip: f32,
    dpi_scale: f32,
    caption_hover: CaptionBtn,
    caption_pressed: CaptionBtn,
    tracking_mouse: bool,
    releasing_capture: bool,
    want_hand_cursor: bool,
    really_exit: bool,

    // 标题栏按钮布局
    rect_title_bar: RectF,
    rect_btn_lyrics: RectF,
    rect_btn_min: RectF,
    rect_btn_max: RectF,
    rect_btn_close: RectF,
}

impl MainWindow {
    pub fn create_and_run(cli: CommandLine, single: SingleInstance) -> Result<(), String> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls_name = to_wide("OtohaMainWindow");
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(main_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let mut config = Config::load();
            config.ensure_group();

            let wa = get_work_area(HWND::default());
            let work_w = (wa.right - wa.left).max(800);
            let work_h = (wa.bottom - wa.top).max(600);
            let sys_dpi = windows::Win32::UI::HiDpi::GetDpiForSystem();
            let init_scale = if sys_dpi > 0 { sys_dpi as f64 / 96.0 } else { 1.0 };
            let init_w = ((config.window_width.max(600.0) * init_scale).round() as i32).min(work_w);
            let init_h = ((config.window_height.max(420.0) * init_scale).round() as i32).min(work_h);

            let (init_x, init_y) = resolve_initial_placement(&config, init_w, init_h, wa, init_scale);

            let title = to_wide("Otoha · 音羽");
            let hwnd = CreateWindowExW(
                WS_EX_ACCEPTFILES,
                PCWSTR(cls_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN,
                init_x,
                init_y,
                init_w,
                init_h,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("创建主窗口失败: {e}"))?;

            // 禁用 Win11 DWM 焦点变色外框与默认圆角裁切，完全由 Direct2D 绘制恒定 1px #34373C 边框
            let dark_mode: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_mode as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let no_border: u32 = 0xFFFFFFFE; // DWMWA_COLOR_NONE
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &no_border as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            let no_round = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &no_round as *const _ as *const _,
                std::mem::size_of_val(&no_round) as u32,
            );

            DragAcceptFiles(hwnd, true);

            let d2d = D2DRenderer::new(hwnd)?;
            let edit_bg_brush = CreateSolidBrush(GDI_RAISED);
            let dpi_scale = dpi_scale_for_hwnd(hwnd);

            let player = Player::new();
            player.bind_hwnd(hwnd);
            player.set_volume(config.volume_percent as f32 / 100.0);
            player.set_muted(config.muted);
            player.set_mode(PlayMode::from_i32(config.play_mode));
            player.sync_protection_config(
                config.device_ceilings.clone(),
                config.device_ceiling_dbs.clone(),
                config.default_new_device_ceiling,
                config.ceiling_ref_lufs,
                config.log_volume_curve,
            );

            single.bind_hwnd(hwnd);
            let media_keys = MediaKeys::register(hwnd);
            let metadata_filler = MetadataFiller::new(hwnd);
            let tray = TrayIcon::new(hwnd);
            let desktop_lyrics = DesktopLyricsWindow::create(hwnd).ok();

            let list_pane = TrackListPane::new(hwnd);
            let lyrics_pane = LyricsPane::new();
            let bottom_bar = BottomBar::new();

            let app = Rc::new(RefCell::new(Self {
                hwnd,
                d2d,
                edit_bg_brush,
                config,
                player,
                single_instance: Some(single),
                media_keys: Some(media_keys),
                metadata_filler,
                tray,
                desktop_lyrics,
                lyrics_pane,
                list_pane,
                bottom_bar,
                view: Vec::new(),
                current_index: None,
                consecutive_failures: 0,
                current_lyrics: None,
                current_lyrics_path: None,
                loading_lyrics_path: None,
                active_track_path: None,
                last_audio_device_id: None,
                lyrics_generation: 0,
                lyrics_user_collapsed: false,
                last_known_position: 0.0,
                playback_ended: false,
                last_progress_save: Instant::now(),
                last_saved_track_path: None,
                last_saved_position: -1.0,
                pending_lyrics: Arc::new(Mutex::new(None)),
                pending_imports: Arc::new(Mutex::new(Vec::new())),
                deferred_actions: VecDeque::new(),
                tray_menu_open: false,
                last_tray_menu_closed: None,
                status_timer_on: Cell::new(false),
                destroyed: false,
                client_w_dip: init_w as f32 / dpi_scale,
                client_h_dip: init_h as f32 / dpi_scale,
                dpi_scale,
                caption_hover: CaptionBtn::None,
                caption_pressed: CaptionBtn::None,
                tracking_mouse: false,
                releasing_capture: false,
                want_hand_cursor: false,
                really_exit: false,
                rect_title_bar: RectF::default(),
                rect_btn_lyrics: RectF::default(),
                rect_btn_min: RectF::default(),
                rect_btn_max: RectF::default(),
                rect_btn_close: RectF::default(),
            }));

            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                Rc::as_ptr(&app) as isize,
            );

            // 触发一次框架重算（应用 WM_NCCALCSIZE 去除原生边框）
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );

            let show_cmd = {
                let mut a = app.borrow_mut();
                a.initialize_state(&cli);
                if a.config.window_maximized {
                    SW_MAXIMIZE
                } else {
                    SW_SHOW
                }
            };
            let _ = ShowWindow(hwnd, show_cmd);
            {
                let mut a = app.borrow_mut();
                a.relayout();
                a.invalidate();
            }

            // Win32 标准消息循环（正确处理 GetMessageW <= 0，并在无借用外层循环统一执行模态菜单/弹窗）
            let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
            loop {
                drain_deferred_actions(&app);
                let ret = windows::Win32::UI::WindowsAndMessaging::GetMessageW(
                    &mut msg,
                    HWND::default(),
                    0,
                    0,
                )
                .0;
                if ret <= 0 {
                    break;
                }
                let search_hwnd = app.borrow().list_pane.search_hwnd();
                if msg.message == WM_KEYDOWN && msg.hwnd == search_hwnd {
                    let vk = msg.wParam.0 as u16;
                    let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                    if vk == VK_ESCAPE.0 || ctrl {
                        if app.borrow_mut().handle_key_down(vk) {
                            continue;
                        }
                    }
                }
                let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
            }

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(app);
            Ok(())
        }
    }

    fn initialize_state(&mut self, cli: &CommandLine) {
        self.apply_current_group(false);
        self.queue_missing_metadata();
        self.restore_group_progress(true);

        if !cli.files.is_empty() {
            self.open_external_files(&cli.files);
        }

        self.bottom_bar.set_mode(self.player.mode() as i32);
        self.bottom_bar.set_device_ceiling(
            self.player.active_ceiling_percent(),
            self.player.is_actively_capping(),
        );
        if let Some(dev) = self.player.current_device() {
            self.last_audio_device_id = Some(dev.id.clone());
            self.config.device_names.insert(dev.id, dev.name);
        }
        self.update_volume_ui();
        self.sync_desktop_lyrics();
        self.update_tray_state();
        self.sync_timers();
    }

    fn invalidate(&self) {
        unsafe {
            if self.list_pane.has_status() && !self.status_timer_on.get() {
                SetTimer(self.hwnd, TIMER_STATUS, 250, None);
                self.status_timer_on.set(true);
            }
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn client_to_screen_dip(&self, x: f32, y: f32) -> (i32, i32) {
        let mut pt = POINT {
            x: (x * self.dpi_scale).round() as i32,
            y: (y * self.dpi_scale).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut pt);
        }
        (pt.x, pt.y)
    }

    fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    fn relayout(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let px_w = (rc.right - rc.left).max(1) as u32;
        let px_h = (rc.bottom - rc.top).max(1) as u32;
        self.dpi_scale = dpi_scale_for_hwnd(self.hwnd).max(1.0);
        self.client_w_dip = px_w as f32 / self.dpi_scale;
        self.client_h_dip = px_h as f32 / self.dpi_scale;
        self.d2d.resize(px_w, px_h);

        // 标题栏（44 DIP）；最大化时按钮贴顶铺满，便于甩鼠标到右上角关闭
        self.rect_title_bar = RectF::new(0.0, 0.0, self.client_w_dip, TITLE_BAR_HEIGHT);
        let maximized = self.is_maximized();
        let (btn_y, btn_h) = if maximized {
            (0.0, TITLE_BAR_HEIGHT)
        } else {
            (2.0, (CAPTION_BTN_HEIGHT + 6.0).min(TITLE_BAR_HEIGHT - 4.0))
        };
        let mut rx = self.client_w_dip - if maximized { 0.0 } else { 2.0 };
        rx -= CAPTION_BTN_WIDTH;
        self.rect_btn_close = RectF::new(rx, btn_y, CAPTION_BTN_WIDTH, btn_h);
        rx -= CAPTION_BTN_WIDTH;
        self.rect_btn_max = RectF::new(rx, btn_y, CAPTION_BTN_WIDTH, btn_h);
        rx -= CAPTION_BTN_WIDTH;
        self.rect_btn_min = RectF::new(rx, btn_y, CAPTION_BTN_WIDTH, btn_h);
        rx -= CAPTION_BTN_WIDTH;
        self.rect_btn_lyrics = RectF::new(rx, btn_y, CAPTION_BTN_WIDTH, btn_h);

        // 底部播放条（84 DIP）
        let body_y = TITLE_BAR_HEIGHT;
        let body_h = (self.client_h_dip - TITLE_BAR_HEIGHT - BOTTOM_BAR_HEIGHT).max(0.0);
        let bottom_rect = RectF::new(
            0.0,
            body_y + body_h,
            self.client_w_dip,
            BOTTOM_BAR_HEIGHT,
        );
        self.bottom_bar.layout(bottom_rect);

        // 主体：左歌词 / 右列表，固定 50/50（隐藏歌词时列表占满）
        let show_lyrics = self.config.show_lyrics_pane;
        let show_list = self.config.show_list_pane || !show_lyrics;

        if show_lyrics && show_list {
            let half = (self.client_w_dip * 0.5).floor();
            self.lyrics_pane
                .set_bounds(RectF::new(0.0, body_y, half, body_h));
            self.list_pane.layout(
                RectF::new(half, body_y, (self.client_w_dip - half).max(0.0), body_h),
                self.dpi_scale,
            );
            self.list_pane.set_visible(true);
        } else if show_lyrics {
            self.lyrics_pane
                .set_bounds(RectF::new(0.0, body_y, self.client_w_dip, body_h));
            self.list_pane.set_visible(false);
        } else {
            self.lyrics_pane.set_bounds(RectF::default());
            self.list_pane.layout(
                RectF::new(0.0, body_y, self.client_w_dip, body_h),
                self.dpi_scale,
            );
            self.list_pane.set_visible(true);
        }
    }

    fn render(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let px_w = (rc.right - rc.left).max(1) as u32;
        let px_h = (rc.bottom - rc.top).max(1) as u32;
        let dpi = 96.0 * self.dpi_scale;

        if self.d2d.ensure_target(px_w, px_h, dpi).is_err() {
            return;
        }

        self.d2d.begin_draw();
        self.d2d.clear(COLOR_WINDOW);

        // 1) 自绘标题栏
        self.render_title_bar();

        // 2) 左右主体区
        if self.config.show_lyrics_pane {
            self.lyrics_pane.render(&mut self.d2d);
        }
        if self.config.show_list_pane || !self.config.show_lyrics_pane {
            self.list_pane.render(&mut self.d2d);
        }

        // 3) 底部播放区
        self.bottom_bar.render(&mut self.d2d);

        // 4) 非最大化时画 1px 细边框（#34373C）
        if !self.is_maximized() {
            self.d2d.draw_rect(
                RectF::new(0.5, 0.5, self.client_w_dip - 1.0, self.client_h_dip - 1.0),
                COLOR_WINDOW_BORDER,
                1.0,
            );
        }

        if self.d2d.end_draw() {
            self.invalidate();
        }
    }

    fn render_title_bar(&mut self) {
        self.d2d.fill_rect(self.rect_title_bar, COLOR_WINDOW);

        // 左侧标题
        self.d2d.draw_text(
            "Otoha · 音羽",
            RectF::new(14.0, 0.0, 160.0, TITLE_BAR_HEIGHT),
            12.5,
            TextWeight::Normal,
            TextAlign::Left,
            COLOR_TEXT_DIM,
            false,
            false,
            true,
        );

        let max_icon = if self.is_maximized() {
            icons::RESTORE
        } else {
            icons::MAXIMIZE
        };

        self.draw_caption_button(self.rect_btn_lyrics, CaptionBtn::Lyrics, icons::LYRIC, false);
        self.draw_caption_button(self.rect_btn_min, CaptionBtn::Minimize, icons::MINIMIZE, false);
        self.draw_caption_button(self.rect_btn_max, CaptionBtn::Maximize, max_icon, false);
        self.draw_caption_button(self.rect_btn_close, CaptionBtn::Close, icons::CLOSE, true);
    }

    fn draw_caption_button(
        &mut self,
        rect: RectF,
        btn: CaptionBtn,
        icon: &'static str,
        is_close: bool,
    ) {
        let hover = self.caption_hover == btn;
        let press = self.caption_pressed == btn;

        if press {
            let bg = if is_close {
                COLOR_CLOSE_PRESSED
            } else {
                COLOR_ACTIVE
            };
            self.d2d.fill_rounded_rect(rect, 4.0, bg);
        } else if hover {
            let bg = if is_close {
                COLOR_CLOSE_HOVER
            } else {
                COLOR_HOVER
            };
            self.d2d.fill_rounded_rect(rect, 4.0, bg);
        }

        let fg = if is_close && (hover || press) {
            COLOR_WHITE
        } else if hover {
            COLOR_TEXT
        } else {
            COLOR_TEXT_DIM
        };

        let ir = RectF::new(
            rect.x + (rect.w - 12.0) * 0.5,
            rect.y + (rect.h - 12.0) * 0.5,
            12.0,
            12.0,
        );
        self.d2d.draw_svg_icon(icon, ir, None, Some((fg, 1.5)));
    }

    fn hit_caption_btn(&self, x: f32, y: f32) -> CaptionBtn {
        if self.rect_btn_close.contains(x, y) {
            CaptionBtn::Close
        } else if self.rect_btn_max.contains(x, y) {
            CaptionBtn::Maximize
        } else if self.rect_btn_min.contains(x, y) {
            CaptionBtn::Minimize
        } else if self.rect_btn_lyrics.contains(x, y) {
            CaptionBtn::Lyrics
        } else {
            CaptionBtn::None
        }
    }

    // ------------------------------------------------------------------
    // 分组与列表管理
    // ------------------------------------------------------------------

    fn apply_current_group(&mut self, restore_progress: bool) {
        self.config.ensure_group();
        self.last_known_position = 0.0;
        self.playback_ended = false;
        self.consecutive_failures = 0;

        self.list_pane.clear_search();
        self.rebuild_view();
        if restore_progress {
            self.restore_group_progress(false);
        }
    }

    fn rebuild_view(&mut self) {
        if let Some(group) = self.config.current_group() {
            self.view = sorter::sort(group, &self.config.sort_mode);
            self.list_pane.set_group_info(group);
        } else {
            self.view.clear();
        }
        self.list_pane
            .set_tracks(self.view.clone(), &self.config.sort_mode);
        let cur_path = self.player.current_path();
        self.current_index = cur_path
            .as_deref()
            .and_then(|p| self.index_of_path(p));
        self.list_pane.set_playing_path(cur_path);
        self.invalidate();
    }

    fn index_of_path(&self, path: &str) -> Option<usize> {
        self.view
            .iter()
            .position(|t| t.path.eq_ignore_ascii_case(path))
    }

    fn switch_group(&mut self, group_id: &str) {
        if self.config.current_group_id.as_deref() == Some(group_id) {
            return;
        }
        self.save_group_progress();
        if self.config.find_group_index(group_id).is_none() {
            return;
        }
        self.config.current_group_id = Some(group_id.to_string());
        self.apply_current_group(true);
        self.save_config();
    }

    fn defer(&mut self, action: DeferredAction) {
        // 托盘菜单打开期间或队列中已有 OpenTrayMenu 时直接丢弃，避免连点右键后菜单滞后弹到主窗口上
        if matches!(action, DeferredAction::OpenTrayMenu(_, _))
            && (self.tray_menu_open
                || self
                    .deferred_actions
                    .iter()
                    .any(|a| matches!(a, DeferredAction::OpenTrayMenu(_, _))))
        {
            return;
        }
        self.deferred_actions.push_back(action);
        // 主动投递 WM_NULL 队列消息，确保即使 defer 由非排队 Sent Message（如跨进程托盘回调）
        // 在 GetMessageW 内部触发、且停止播放时无 WM_TIMER 兜底，也能立刻唤醒主循环消费队列
        if !self.destroyed && !self.hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn apply_new_group(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let g = Group::new(trimmed);
        let id = g.id.clone();
        self.config.groups.push(g);
        self.config.current_group_id = Some(id);
        self.apply_current_group(false);
        self.save_config();
    }

    fn apply_rename_group(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(g) = self.config.current_group_mut() {
            g.name = trimmed.to_string();
        }
        if let Some(g) = self.config.current_group() {
            self.list_pane.set_group_info(g);
        }
        self.save_config();
        self.invalidate();
    }

    fn apply_delete_group_by_id(&mut self, group_id: &str) {
        if self.config.groups.len() <= 1 {
            return;
        }
        let Some(idx) = self.config.find_group_index(group_id) else {
            return;
        };
        let was_current = self.config.current_group_id.as_deref() == Some(group_id);
        self.config.groups.remove(idx);
        if was_current {
            self.stop_playback_and_clear_ui(false);
            self.config.current_group_id = Some(self.config.groups[0].id.clone());
            self.apply_current_group(true);
        }
        self.save_config();
    }

    fn shuffle_group(&mut self) {
        let Some(group) = self.config.current_group_mut() else {
            return;
        };
        if group.tracks.is_empty() {
            return;
        }
        let mut paths: Vec<String> = group.tracks.iter().map(|t| t.path.clone()).collect();
        let mut rng = rand::thread_rng();
        paths.shuffle(&mut rng);
        group.shuffled_order = Some(paths);

        self.rebuild_view();
        self.save_config();
        self.list_pane.flash_status("已打乱顺序（顺序会被记住）");
        self.relayout();
        self.invalidate();
    }

    fn remove_tracks(&mut self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let remove_set: HashSet<String> = paths.iter().map(|p| p.to_lowercase()).collect();
        let cur_playing_removed = self
            .player
            .current_path()
            .map(|p| remove_set.contains(&p.to_lowercase()))
            .unwrap_or(false);

        if let Some(group) = self.config.current_group_mut() {
            group
                .tracks
                .retain(|t| !remove_set.contains(&t.path.to_lowercase()));
            if let Some(ref mut order) = group.shuffled_order {
                order.retain(|p| !remove_set.contains(&p.to_lowercase()));
            }
            if let Some(ref lp) = group.last_track_path {
                if remove_set.contains(&lp.to_lowercase()) {
                    group.last_track_path = None;
                    group.last_position_seconds = 0.0;
                }
            }
        }

        if cur_playing_removed {
            self.stop_playback_and_clear_ui(true);
        }

        self.rebuild_view();
        self.save_config();
        self.list_pane
            .flash_status(format!("已从列表移除 {} 首", paths.len()));
        self.relayout();
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // 导入与后台扫描
    // ------------------------------------------------------------------

    fn import_files(&mut self) {
        self.defer(DeferredAction::ImportFiles);
    }

    fn import_folder(&mut self) {
        self.defer(DeferredAction::ImportFolder);
    }

    fn import_paths_async(&mut self, paths: Vec<String>, from_drop: bool) {
        if paths.is_empty() {
            return;
        }
        let group_id = self
            .config
            .current_group_id
            .clone()
            .unwrap_or_default();
        self.spawn_import_scan(paths, ImportKind::AddToGroup { group_id, from_drop });
    }

    fn spawn_import_scan(&mut self, paths: Vec<String>, kind: ImportKind) {
        self.list_pane.flash_status("正在扫描…");
        self.relayout();
        self.invalidate();

        let pending = Arc::clone(&self.pending_imports);
        let raw_hwnd = self.hwnd.0 as isize;
        thread::spawn(move || {
            let mut counter = 0;
            let scan = scanner::from_files(&paths, &mut counter);
            if let Ok(mut q) = pending.lock() {
                q.push(ImportResult {
                    kind,
                    tracks: scan.tracks,
                    skipped_unsupported: scan.skipped_unsupported,
                });
            }
            unsafe {
                let _ = PostMessageW(HWND(raw_hwnd as *mut _), WM_APP_IMPORT_DONE, None, None);
            }
        });
    }

    fn on_import_done(&mut self) {
        let results: Vec<ImportResult> = self
            .pending_imports
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();

        for mut res in results {
            match res.kind {
                ImportKind::NewGroup { group_name } => {
                    if res.tracks.is_empty() {
                        let msg = if res.skipped_unsupported > 0 {
                            format!(
                                "这个文件夹里没有找到支持的音频文件（跳过了 {} 个不支持的文件）。",
                                res.skipped_unsupported
                            )
                        } else {
                            "这个文件夹里没有找到支持的音频文件。".to_string()
                        };
                        self.defer(DeferredAction::ShowInfo("没有找到音频".to_string(), msg));
                        self.list_pane.flash_status("");
                        continue;
                    }
                    let count = res.tracks.len();
                    let next_order = self.next_added_order();
                    for (i, t) in res.tracks.iter_mut().enumerate() {
                        t.added_order = next_order + i as i32;
                    }
                    let meta_paths: Vec<String> = res.tracks.iter().map(|t| t.path.clone()).collect();
                    let mut g = Group::new(group_name);
                    g.tracks = res.tracks;
                    let gid = g.id.clone();
                    self.config.groups.push(g);
                    self.config.current_group_id = Some(gid);
                    self.apply_current_group(false);
                    self.metadata_filler.enqueue(meta_paths);
                    self.save_config();
                    let status = if res.skipped_unsupported > 0 {
                        format!("已导入 {count} 首（跳过 {} 个不支持的文件）", res.skipped_unsupported)
                    } else {
                        format!("已导入 {count} 首")
                    };
                    self.list_pane.flash_status(status);
                }
                ImportKind::AddToGroup {
                    group_id,
                    from_drop,
                } => {
                    if res.tracks.is_empty() {
                        let base_tip = if from_drop {
                            "拖进来的内容里没有支持的音频文件"
                        } else {
                            "所选内容里没有支持的音频文件"
                        };
                        let tip = if res.skipped_unsupported > 0 {
                            format!("{base_tip}（跳过了 {} 个不支持的文件）。", res.skipped_unsupported)
                        } else {
                            format!("{base_tip}。")
                        };
                        self.defer(DeferredAction::ShowInfo("没有找到音频".to_string(), tip));
                        self.list_pane.flash_status("");
                        continue;
                    }
                    let meta_paths = self.add_tracks_to_group(&group_id, res.tracks);
                    let added_count = meta_paths.len();
                    self.metadata_filler.enqueue(meta_paths);
                    self.save_config();
                    if added_count > 0 {
                        let status = if res.skipped_unsupported > 0 {
                            format!(
                                "已导入 {added_count} 首（跳过 {} 个不支持的文件）",
                                res.skipped_unsupported
                            )
                        } else {
                            format!("已导入 {added_count} 首")
                        };
                        self.list_pane.flash_status(status);
                    } else if res.skipped_unsupported > 0 {
                        self.list_pane.flash_status(format!(
                            "所选曲目已在当前分组中（跳过 {} 个不支持的文件）",
                            res.skipped_unsupported
                        ));
                    } else {
                        self.list_pane.flash_status("所选曲目已在当前分组中");
                    }
                }
                ImportKind::ExternalOpen {
                    first_existing_path,
                    first_existing_group,
                    first_target_is_existing,
                } => {
                    if res.skipped_unsupported > 0 {
                        self.list_pane.flash_status(format!(
                            "跳过 {} 个不支持的文件",
                            res.skipped_unsupported
                        ));
                    } else {
                        self.list_pane.flash_status("");
                    }
                    if res.tracks.is_empty() {
                        if let Some(p) = first_existing_path {
                            if let Some(gid) = first_existing_group {
                                self.switch_group(&gid);
                            }
                            self.play_path(&p, false);
                        }
                        continue;
                    }

                    let first_new_path = res.tracks[0].path.clone();
                    let open_gid = match self.config.find_group_index_by_name("打开的文件") {
                        Some(idx) => self.config.groups[idx].id.clone(),
                        None => {
                            let g = Group::new("打开的文件");
                            let id = g.id.clone();
                            self.config.groups.push(g);
                            id
                        }
                    };
                    let meta_paths = self.add_tracks_to_group(&open_gid, res.tracks);
                    self.metadata_filler.enqueue(meta_paths);

                    if first_target_is_existing {
                        if let Some(p) = first_existing_path {
                            if let Some(gid) = first_existing_group {
                                self.switch_group(&gid);
                            }
                            self.play_path(&p, false);
                        }
                    } else {
                        self.switch_group(&open_gid);
                        self.play_path(&first_new_path, false);
                    }
                    self.save_config();
                }
            }
        }
        self.relayout();
        self.invalidate();
    }

    fn add_tracks_to_group(&mut self, group_id: &str, mut tracks: Vec<Track>) -> Vec<String> {
        let Some(g_idx) = self.config.find_group_index(group_id) else {
            return Vec::new();
        };
        let mut next_order = self.next_added_order();
        let existing: HashSet<String> = self.config.groups[g_idx]
            .tracks
            .iter()
            .map(|t| t.path.to_lowercase())
            .collect();

        let mut added_paths = Vec::new();
        let mut seen = existing;
        for mut t in tracks.drain(..) {
            if t.path.is_empty() {
                continue;
            }
            let key = t.path.to_lowercase();
            if seen.insert(key) {
                t.added_order = next_order;
                next_order += 1;
                added_paths.push(t.path.clone());
                self.config.groups[g_idx].tracks.push(t);
            }
        }

        if !added_paths.is_empty() {
            // 重新导入新曲目后恢复有序
            self.config.groups[g_idx].shuffled_order = None;
            if self.config.current_group_id.as_deref() == Some(group_id) {
                self.rebuild_view();
            }
        }
        added_paths
    }

    fn next_added_order(&self) -> i32 {
        self.config
            .groups
            .iter()
            .flat_map(|g| g.tracks.iter())
            .map(|t| t.added_order)
            .max()
            .unwrap_or(0)
            + 1
    }

    fn open_external_files(&mut self, files: &[String]) {
        if files.is_empty() {
            return;
        }
        let mut first_existing_path = None;
        let mut first_existing_group = None;
        let mut first_target_is_existing = false;
        let mut first_resolved = false;
        let mut to_scan = Vec::new();

        for path in files {
            if path.trim().is_empty() {
                continue;
            }
            let found = self
                .config
                .groups
                .iter()
                .find(|g| g.contains_path(path))
                .map(|g| g.id.clone());

            if let Some(gid) = found {
                if !first_resolved {
                    first_resolved = true;
                    first_target_is_existing = true;
                }
                if first_existing_path.is_none() {
                    first_existing_path = Some(path.clone());
                    first_existing_group = Some(gid);
                }
            } else {
                if !first_resolved {
                    first_resolved = true;
                    first_target_is_existing = false;
                }
                to_scan.push(path.clone());
            }
        }

        if to_scan.is_empty() {
            if let Some(p) = first_existing_path {
                if let Some(gid) = first_existing_group {
                    self.switch_group(&gid);
                }
                self.play_path(&p, false);
            }
            return;
        }

        self.spawn_import_scan(
            to_scan,
            ImportKind::ExternalOpen {
                first_existing_path,
                first_existing_group,
                first_target_is_existing,
            },
        );
    }

    fn queue_missing_metadata(&self) {
        let mut paths = Vec::new();
        for g in &self.config.groups {
            for t in &g.tracks {
                if !t.metadata_loaded || (!t.loudness_lufs_analyzed && t.loudness_lufs.is_none()) {
                    paths.push(t.path.clone());
                }
            }
        }
        if !paths.is_empty() {
            self.metadata_filler.enqueue(paths);
        }
    }

    fn on_metadata_batch(&mut self) {
        let batch = self.metadata_filler.drain_completed();
        if batch.is_empty() {
            return;
        }
        // 使用 HashMap 将 O(B × N) 三重扫描降为 O(B + N)，大曲库后台补全不掉帧
        let mut by_path: HashMap<String, (f64, i32, Option<f32>)> =
            HashMap::with_capacity(batch.len());
        let mut list_updates: HashMap<String, (f64, i32)> = HashMap::with_capacity(batch.len());
        for item in &batch {
            let key = item.path.to_lowercase();
            by_path.insert(key.clone(), (item.duration, item.has_lyrics, item.loudness_lufs));
            list_updates.insert(key, (item.duration, item.has_lyrics));
        }

        for g in &mut self.config.groups {
            for t in &mut g.tracks {
                if let Some(&(duration, has_lyrics, lufs)) = by_path.get(&t.path.to_lowercase()) {
                    t.duration = duration;
                    t.has_lyrics = has_lyrics;
                    if lufs.is_some() {
                        t.loudness_lufs = lufs;
                    }
                    t.loudness_lufs_analyzed = true;
                    t.metadata_loaded = true;
                }
            }
        }
        for t in &mut self.view {
            if let Some(&(duration, has_lyrics, lufs)) = by_path.get(&t.path.to_lowercase()) {
                t.duration = duration;
                t.has_lyrics = has_lyrics;
                if lufs.is_some() {
                    t.loudness_lufs = lufs;
                }
                t.loudness_lufs_analyzed = true;
                t.metadata_loaded = true;
            }
        }
        if let Some(ref active) = self.active_track_path {
            if let Some(&(_, _, Some(lufs))) = by_path.get(&active.to_lowercase()) {
                self.player.set_track_lufs(Some(lufs));
            }
        }
        self.list_pane.update_track_metadata_batch(&list_updates);
        self.invalidate();
    }

    fn on_metadata_done(&mut self) {
        self.on_metadata_batch();
        if self.config.sort_mode == sorter::DURATION || self.config.sort_mode == sorter::DURATION_DESC
        {
            self.rebuild_view();
        }
        self.config.save_async();
    }

    // ------------------------------------------------------------------
    // 播放控制
    // ------------------------------------------------------------------

    fn track_lufs(&self, path: &str) -> Option<f32> {
        if let Some(t) = self.view.iter().find(|t| t.path.eq_ignore_ascii_case(path)) {
            if t.loudness_lufs.is_some() {
                return t.loudness_lufs;
            }
        }
        for g in &self.config.groups {
            if let Some(t) = g.tracks.iter().find(|t| t.path.eq_ignore_ascii_case(path)) {
                if t.loudness_lufs.is_some() {
                    return t.loudness_lufs;
                }
            }
        }
        None
    }

    fn play_path(&mut self, path: &str, is_auto_advance: bool) {
        if !is_auto_advance {
            self.consecutive_failures = 0;
        }
        if !Path::new(path).exists() {
            self.list_pane.flash_status(format!("文件不存在: {path}"));
            self.relayout();
            self.invalidate();
            return;
        }
        if let Some(idx) = self.index_of_path(path) {
            self.current_index = Some(idx);
        }
        self.active_track_path = Some(path.to_string());
        self.last_known_position = 0.0;
        self.playback_ended = false;

        // 切歌瞬间立即清空旧歌词与桌面歌词并提前开始异步读新歌词，消除切歌延迟与残留
        self.current_lyrics = None;
        self.current_lyrics_path = None;
        self.lyrics_pane.set_lyrics(None);
        if let Some(ref mut dl) = self.desktop_lyrics {
            dl.set_lyrics(None, 0.0);
        }
        self.list_pane.set_playing_path(Some(path.to_string()));
        self.load_lyrics_async(path);
        let lufs = self.track_lufs(path);
        self.player.play(path.to_string(), 0.0, lufs);
        self.invalidate();
    }

    fn on_playback_started(&mut self) {
        let Some(path) = self.player.current_path() else {
            return;
        };
        self.consecutive_failures = 0;
        self.active_track_path = Some(path.clone());
        self.current_index = self.index_of_path(&path);
        self.playback_ended = false;
        self.list_pane.set_playing_path(Some(path.clone()));

        let already_loaded = self
            .current_lyrics_path
            .as_deref()
            .map(|p| p.eq_ignore_ascii_case(&path))
            .unwrap_or(false);
        let already_loading = self
            .loading_lyrics_path
            .as_deref()
            .map(|p| p.eq_ignore_ascii_case(&path))
            .unwrap_or(false);
        if !already_loaded && !already_loading {
            self.load_lyrics_async(&path);
        } else if already_loaded {
            if let Some(ref mut dl) = self.desktop_lyrics {
                let pos = self.player.position_seconds();
                dl.set_playing(true, pos);
                dl.set_lyrics(self.current_lyrics.clone(), pos);
            }
        }

        self.update_bottom_bar();
        self.update_tray_state();
        self.sync_timers();
        self.invalidate();
    }

    fn on_playback_ended(&mut self) {
        self.playback_ended = true;
        self.save_group_progress();
        self.config.save_async();

        if self.view.is_empty() {
            self.sync_timers();
            return;
        }
        if self.player.mode() == PlayMode::RepeatOne {
            if let Some(path) = self.resolve_repeat_one_path() {
                self.play_path(&path, true);
            }
            return;
        }
        self.play_next(false);
    }

    fn on_playback_failed(&mut self) {
        let message = self
            .player
            .take_last_error()
            .unwrap_or_else(|| "音频播放失败".to_string());

        self.consecutive_failures += 1;
        let limit = self.view.len().min(5);
        if self.view.len() <= 1 || limit == 0 || self.consecutive_failures >= limit {
            self.list_pane
                .flash_status(format!("连续播放失败，已停止自动切歌：{message}"));
            self.update_bottom_bar();
            self.sync_timers();
            self.relayout();
            self.invalidate();
            return;
        }

        self.list_pane.flash_status(message);
        self.play_next_internal(false, true);
    }

    fn toggle_play_pause(&mut self) {
        if !self.player.has_track() {
            if let Some(idx) = self.current_index {
                if let Some(t) = self.view.get(idx) {
                    let p = t.path.clone();
                    self.play_path(&p, false);
                    return;
                }
            }
            if let Some(first) = self.view.first() {
                let p = first.path.clone();
                self.play_path(&p, false);
            }
            return;
        }

        let will_play = !self.player.is_playing();
        self.player.toggle_play_pause();
        self.bottom_bar.set_playing(will_play);
        let pos = self.player.position_seconds();
        if let Some(ref mut dl) = self.desktop_lyrics {
            if self.config.desktop_lyrics_visible {
                dl.set_playing(will_play, pos);
            }
        }
        self.update_tray_state_with(will_play);
        self.sync_timers();
        self.invalidate();
    }

    fn resolve_repeat_one_path(&self) -> Option<String> {
        if let Some(cur) = self.player.current_path() {
            if self.index_of_path(&cur).is_some() {
                return Some(cur);
            }
        }
        let idx = self.current_index.unwrap_or(0).min(self.view.len().saturating_sub(1));
        self.view.get(idx).map(|t| t.path.clone())
    }

    fn play_next(&mut self, from_user: bool) {
        self.play_next_internal(from_user, false);
    }

    fn play_next_internal(&mut self, from_user: bool, skip_repeat_one: bool) {
        if self.view.is_empty() {
            return;
        }
        if from_user {
            self.consecutive_failures = 0;
        }
        if self.player.mode() == PlayMode::RepeatOne && !from_user && !skip_repeat_one {
            if let Some(p) = self.resolve_repeat_one_path() {
                self.play_path(&p, true);
            }
            return;
        }

        let len = self.view.len();
        let mut next = match self.current_index {
            Some(i) => i + 1,
            None => 0,
        };
        if next >= len {
            if self.player.mode() == PlayMode::Sequential {
                self.stop_playback_and_clear_ui(false);
                return;
            }
            next = 0;
        }

        for _ in 0..len {
            if Path::new(&self.view[next].path).exists() {
                let p = self.view[next].path.clone();
                self.play_path(&p, !from_user);
                return;
            }
            next += 1;
            if next >= len {
                if self.player.mode() == PlayMode::Sequential {
                    self.stop_playback_and_clear_ui(false);
                    return;
                }
                next = 0;
            }
        }
        self.stop_playback_and_clear_ui(false);
    }

    fn play_previous(&mut self) {
        if self.view.is_empty() {
            return;
        }
        self.consecutive_failures = 0;
        let len = self.view.len();
        let mut prev = match self.current_index {
            Some(i) if i > 0 => i - 1,
            _ => {
                if self.player.mode() == PlayMode::Sequential {
                    0
                } else {
                    len - 1
                }
            }
        };

        for _ in 0..len {
            if Path::new(&self.view[prev].path).exists() {
                let p = self.view[prev].path.clone();
                self.play_path(&p, false);
                return;
            }
            if prev == 0 {
                if self.player.mode() == PlayMode::Sequential {
                    self.stop_playback_and_clear_ui(false);
                    return;
                }
                prev = len - 1;
            } else {
                prev -= 1;
            }
        }
        self.stop_playback_and_clear_ui(false);
    }

    fn stop_playback_and_clear_ui(&mut self, clear_group_progress: bool) {
        self.stop_playback_inner(clear_group_progress, false);
    }

    fn stop_playback_sync_and_clear_ui(&mut self, clear_group_progress: bool) {
        self.stop_playback_inner(clear_group_progress, true);
    }

    fn stop_playback_inner(&mut self, clear_group_progress: bool, sync_wait: bool) {
        if sync_wait {
            self.player.stop_sync();
        } else {
            self.player.stop();
        }
        self.active_track_path = None;
        self.loading_lyrics_path = None;
        self.lyrics_generation = self.lyrics_generation.wrapping_add(1);
        self.current_index = None;
        self.last_known_position = 0.0;
        self.playback_ended = false;
        self.current_lyrics = None;
        self.current_lyrics_path = None;

        if clear_group_progress {
            if let Some(g) = self.config.current_group_mut() {
                g.last_track_path = None;
                g.last_position_seconds = 0.0;
            }
        }

        self.list_pane.set_playing_path(None);
        self.lyrics_pane.set_lyrics(None);
        if let Some(ref mut dl) = self.desktop_lyrics {
            dl.set_playing(false, 0.0);
            dl.set_lyrics(None, 0.0);
        }
        if !self.lyrics_user_collapsed && self.config.show_lyrics_pane {
            self.config.show_lyrics_pane = false;
            self.relayout();
        }
        self.update_bottom_bar();
        self.update_tray_state();
        self.sync_timers();
        self.invalidate();
    }

    fn cycle_mode(&mut self) {
        let next = ((self.player.mode() as i32) + 1) % 3;
        self.player.set_mode(PlayMode::from_i32(next));
        self.config.play_mode = next;
        self.bottom_bar.set_mode(next);
        self.save_config();
        self.invalidate();
    }

    fn seek_to(&mut self, seconds: f64) {
        if !self.player.has_track() {
            return;
        }
        let clamped = seconds.max(0.0);
        self.player.seek(clamped);
        self.last_known_position = clamped;
        self.playback_ended = is_at_end(clamped, self.player.duration_seconds());
        self.lyrics_pane.update_position(clamped);
        if let Some(ref mut dl) = self.desktop_lyrics {
            if self.config.desktop_lyrics_visible && self.player.is_playing() {
                dl.update_position(clamped);
            }
        }
        self.bottom_bar
            .set_timeline(clamped, self.player.duration_seconds(), true);
        self.sync_timers();
        self.invalidate();
    }

    fn nudge_volume(&mut self, delta: f32) {
        let next = (self.config.volume_percent + (delta * 100.0).round() as i32).clamp(0, 100);
        if next == self.config.volume_percent && !self.config.muted {
            return;
        }
        self.config.volume_percent = next;
        self.config.muted = false;
        self.player.set_volume(next as f32 / 100.0);
        self.player.set_muted(false);
        self.update_volume_ui();
        self.config.save_async();
        self.invalidate();
    }

    fn toggle_mute(&mut self) {
        self.config.muted = !self.config.muted;
        self.player.set_muted(self.config.muted);
        self.update_volume_ui();
        self.save_config();
        self.invalidate();
    }

    fn update_volume_ui(&mut self) {
        self.bottom_bar
            .set_volume(self.config.volume_percent as f32 / 100.0, self.config.muted);
    }

    fn update_bottom_bar(&mut self) {
        let track = self.current_index.and_then(|i| self.view.get(i));
        self.bottom_bar.set_track(track);
        self.bottom_bar.set_playing(self.player.is_playing());
        self.bottom_bar.set_timeline(
            self.player.position_seconds(),
            self.player.duration_seconds(),
            self.player.has_track(),
        );
    }

    // ------------------------------------------------------------------
    // 歌词与桌面歌词
    // ------------------------------------------------------------------

    fn track_duration(&self, path: &str) -> f64 {
        if let Some(t) = self.view.iter().find(|t| t.path.eq_ignore_ascii_case(path)) {
            if t.duration.is_finite() && t.duration > 0.0 {
                return t.duration;
            }
        }
        for g in &self.config.groups {
            if let Some(t) = g.tracks.iter().find(|t| t.path.eq_ignore_ascii_case(path)) {
                if t.duration.is_finite() && t.duration > 0.0 {
                    return t.duration;
                }
            }
        }
        0.0
    }

    fn load_lyrics_async(&mut self, path: &str) {
        self.lyrics_generation = self.lyrics_generation.wrapping_add(1);
        let gen = self.lyrics_generation;
        self.loading_lyrics_path = Some(path.to_string());
        let audio_path = path.to_string();
        // 使用目标曲目自身的时长而非上一首残留的 player.duration_seconds()
        let duration = self.track_duration(path);
        let slot = Arc::clone(&self.pending_lyrics);
        let raw_hwnd = self.hwnd.0 as isize;

        thread::spawn(move || {
            let doc = lyrics_finder::find(&audio_path, duration);
            if let Ok(mut g) = slot.lock() {
                // 单调代次保护：慢完成的旧曲歌词绝不覆写已到位的新曲歌词
                let should_write = g.as_ref().map(|old| gen >= old.generation).unwrap_or(true);
                if should_write {
                    *g = Some(LyricsLoadResult {
                        generation: gen,
                        audio_path,
                        doc,
                    });
                }
            }
            unsafe {
                let _ = PostMessageW(HWND(raw_hwnd as *mut _), WM_APP_LYRICS_LOADED, None, None);
            }
        });
    }

    fn on_lyrics_loaded(&mut self) {
        let Some(res) = self.pending_lyrics.lock().ok().and_then(|mut g| g.take()) else {
            return;
        };
        if res.generation != self.lyrics_generation {
            return;
        }
        if self
            .active_track_path
            .as_deref()
            .map(|p| !p.eq_ignore_ascii_case(&res.audio_path))
            .unwrap_or(true)
        {
            return;
        }

        let has_lyrics = !res.doc.is_empty();
        let pos = self.player.position_seconds();
        let is_playing = self.player.is_playing();

        self.loading_lyrics_path = None;
        self.current_lyrics_path = Some(res.audio_path);
        self.current_lyrics = Some(res.doc.clone());

        // 先自动切换字幕版块显隐并完成 relayout，再设置歌词与定位高亮，保证布局尺寸准确
        if !self.lyrics_user_collapsed && self.config.show_lyrics_pane != has_lyrics {
            self.config.show_lyrics_pane = has_lyrics;
            self.relayout();
            let search = self.list_pane.search_hwnd();
            if !search.0.is_null() {
                unsafe {
                    let _ = InvalidateRect(search, None, false);
                }
            }
            self.config.save_async();
        }

        self.lyrics_pane.set_lyrics(Some(res.doc.clone()));
        self.lyrics_pane.update_position(pos);

        if let Some(ref mut dl) = self.desktop_lyrics {
            dl.set_playing(is_playing, pos);
            dl.set_lyrics(Some(res.doc), pos);
        }

        self.sync_timers();
        self.invalidate();
    }

    fn toggle_lyrics_pane(&mut self) {
        self.config.show_lyrics_pane = !self.config.show_lyrics_pane;
        self.lyrics_user_collapsed = !self.config.show_lyrics_pane;
        self.relayout();
        self.save_config();
        self.invalidate();
    }

    fn toggle_desktop_lyrics(&mut self) {
        self.config.desktop_lyrics_visible = !self.config.desktop_lyrics_visible;
        self.sync_desktop_lyrics();
        self.save_config();
    }

    fn sync_desktop_lyrics(&mut self) {
        if let Some(ref mut dl) = self.desktop_lyrics {
            if self.config.desktop_lyrics_visible {
                dl.apply_config(&self.config);
                dl.show();
                let pos = self.player.position_seconds();
                let is_playing = self.player.is_playing();
                if self.player.has_track() {
                    dl.set_playing(is_playing, pos);
                    dl.set_lyrics(self.current_lyrics.clone(), pos);
                } else {
                    dl.set_playing(false, 0.0);
                    dl.set_lyrics(None, 0.0);
                }
            } else {
                dl.hide();
            }
        }
        self.update_tray_state();
    }

    fn on_desktop_lyrics_notify(&mut self, kind: usize) {
        if kind == DL_NOTIFY_SHOW_MENU {
            self.defer(DeferredAction::OpenDesktopLyricsMenu);
            return;
        }
        if let Some(ref dl) = self.desktop_lyrics {
            self.config.desktop_lyrics_left = Some(dl.left);
            self.config.desktop_lyrics_top = Some(dl.top);
            self.config.desktop_lyrics_height = dl.height;
            self.config.desktop_lyrics_font_scale = dl.font_scale;
            self.config.desktop_lyrics_locked = dl.is_locked();
        }
        if kind == DL_NOTIFY_HIDDEN {
            self.config.desktop_lyrics_visible = false;
        }
        self.config.save_async();
        self.update_tray_state();
    }

    // ------------------------------------------------------------------
    // 定时器与进度记忆
    // ------------------------------------------------------------------

    fn sync_timers(&self) {
        unsafe {
            if self.player.is_playing() {
                SetTimer(self.hwnd, TIMER_PLAYBACK, 120, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_PLAYBACK);
            }
            if self.lyrics_pane.is_animating() {
                SetTimer(self.hwnd, TIMER_ANIMATION, 16, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_ANIMATION);
            }
        }
    }

    fn on_playback_tick(&mut self) {
        let _ = self.list_pane.tick_status();

        if !self.player.has_track() || !self.player.is_playing() {
            self.update_bottom_bar();
            if let Some(ref mut dl) = self.desktop_lyrics {
                if self.config.desktop_lyrics_visible {
                    dl.set_playing(false, 0.0);
                }
            }
            self.sync_timers();
            self.invalidate();
            return;
        }

        let pos = self.player.position_seconds();
        let dur = self.player.duration_seconds();
        if pos > 0.05 {
            self.last_known_position = pos;
            self.playback_ended = is_at_end(pos, dur);
        }

        self.bottom_bar.set_timeline(pos, dur, true);
        self.bottom_bar.set_playing(true);
        let mut need_timer_sync = self.lyrics_pane.check_scroll_resume();
        need_timer_sync |= self.lyrics_pane.update_position(pos);
        if need_timer_sync {
            self.sync_timers();
        }
        if let Some(ref mut dl) = self.desktop_lyrics {
            if self.config.desktop_lyrics_visible {
                if !dl.is_playing() {
                    dl.set_playing(true, pos);
                } else {
                    dl.update_position(pos);
                }
            }
        }

        // 每 5 秒落盘一次当前分组进度
        if self.last_progress_save.elapsed() >= Duration::from_secs(5) {
            self.last_progress_save = Instant::now();
            if self.save_group_progress() {
                self.config.save_async();
            }
        }

        self.invalidate();
    }

    fn save_group_progress(&mut self) -> bool {
        let Some(path) = self.player.current_path() else {
            return false;
        };
        let belongs = self
            .config
            .current_group()
            .map(|g| g.contains_path(&path))
            .unwrap_or(false);
        if !belongs {
            return false;
        }

        let dur = self.player.duration_seconds();
        let live = self.player.position_seconds();
        let ended = self.playback_ended || is_at_end(live, dur);
        let pos = if ended {
            0.0
        } else if live > 0.05 {
            live
        } else {
            self.last_known_position
        }
        .max(0.0);

        let changed = self
            .last_saved_track_path
            .as_deref()
            .map(|p| !p.eq_ignore_ascii_case(&path))
            .unwrap_or(true)
            || (self.last_saved_position - pos).abs() >= 0.5;

        if let Some(g) = self.config.current_group_mut() {
            g.last_track_path = Some(path.clone());
            g.last_position_seconds = pos;
        }
        if changed {
            self.last_saved_track_path = Some(path);
            self.last_saved_position = pos;
        }
        changed
    }

    fn restore_group_progress(&mut self, scroll_to_playing: bool) {
        let Some((last_path, last_pos)) = self.config.current_group().and_then(|g| {
            g.last_track_path
                .clone()
                .map(|p| (p, g.last_position_seconds))
        }) else {
            return;
        };

        if !Path::new(&last_path).exists() {
            if let Some(g) = self.config.current_group_mut() {
                g.last_track_path = None;
                g.last_position_seconds = 0.0;
            }
            return;
        }

        self.active_track_path = Some(last_path.clone());
        let lufs = self.track_lufs(&last_path);
        self.player.load(last_path.clone(), last_pos, lufs);
        self.current_index = self.index_of_path(&last_path);
        self.last_known_position = last_pos;
        self.playback_ended = false;
        self.last_saved_track_path = Some(last_path.clone());
        self.last_saved_position = last_pos;
        self.list_pane.set_playing_path(Some(last_path.clone()));
        self.load_lyrics_async(&last_path);

        let track = self.current_index.and_then(|i| self.view.get(i));
        let dur = track.map(|t| t.duration).unwrap_or(0.0);
        self.bottom_bar.set_track(track);
        self.bottom_bar.set_playing(false);
        self.bottom_bar.set_timeline(last_pos, dur, true);

        if scroll_to_playing {
            self.list_pane.scroll_to_playing();
        }
    }

    fn save_window_placement(&mut self) {
        unsafe {
            // 最小化时不覆写窗口位置与最大化状态，防止保存 (-32000, -32000) 哨兵坐标
            if IsIconic(self.hwnd).as_bool() {
                return;
            }
            let max = self.is_maximized();
            self.config.window_maximized = max;
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(self.hwnd, &mut wp).is_ok() {
                let rc = wp.rcNormalPosition;
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if w >= 400 && h >= 300 {
                    let s = self.dpi_scale.max(1.0) as f64;
                    self.config.window_left = Some(rc.left as f64 / s);
                    self.config.window_top = Some(rc.top as f64 / s);
                    self.config.window_width = w as f64 / s;
                    self.config.window_height = h as f64 / s;
                }
            }
        }
    }

    fn save_config(&mut self) {
        self.save_group_progress();
        self.config.save();
    }

    fn update_tray_state(&mut self) {
        self.update_tray_state_with(self.player.is_playing());
    }

    fn update_tray_state_with(&mut self, playing: bool) {
        let track_name = self.player.current_path().and_then(|p| {
            Path::new(&p)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        });
        let (mk_ok, mk_detail) = match &self.media_keys {
            Some(mk) => (mk.is_available, mk.failure_reason.as_deref()),
            None => (false, Some("未注册")),
        };
        self.tray
            .update_state(playing, track_name.as_deref(), mk_ok, mk_detail);
    }

    /// 退出前保存状态与配置；绝不在持有 `RefCell` 借用时同步调用 `DestroyWindow`，
    /// 否则 `WM_DESTROY` 重入 `main_wnd_proc` 会因 `try_borrow_mut()` 失败而被吞掉导致 `PostQuitMessage(0)` 未执行。
    fn prepare_exit(&mut self) -> HWND {
        self.really_exit = true;
        self.save_window_placement();
        self.save_config();
        self.hwnd
    }

    fn prepare_hide_to_tray(&mut self) -> (HWND, bool) {
        self.save_window_placement();
        let tray_ok = self.tray.ensure_added(self.player.is_playing());
        self.save_config();
        (self.hwnd, tray_ok)
    }

    // ------------------------------------------------------------------
    // 上下文菜单分发
    // ------------------------------------------------------------------

    fn handle_track_list_action(&mut self, action: TrackListAction) {
        match action {
            TrackListAction::ActivateTrack(path) => self.play_path(&path, false),
            TrackListAction::OpenGroupMenu(sx, sy) => {
                self.defer(DeferredAction::OpenGroupMenu(sx, sy));
            }
            TrackListAction::OpenMoreMenu(sx, sy) => {
                self.defer(DeferredAction::OpenMoreMenu(sx, sy));
            }
            TrackListAction::OpenSortMenu(sx, sy) => {
                self.defer(DeferredAction::OpenSortMenu(sx, sy));
            }
            TrackListAction::OpenTrackMenu {
                screen_x,
                screen_y,
                clicked_path,
                selected_paths,
            } => {
                self.defer(DeferredAction::OpenTrackMenu {
                    screen_x,
                    screen_y,
                    clicked_path,
                    selected_paths,
                });
            }
        }
    }

    fn handle_bottom_bar_action(&mut self, action: BottomBarAction) {
        match action {
            BottomBarAction::PlayPause => self.toggle_play_pause(),
            BottomBarAction::Prev => self.play_previous(),
            BottomBarAction::Next => self.play_next(true),
            BottomBarAction::CycleMode => self.cycle_mode(),
            BottomBarAction::ToggleMute => self.toggle_mute(),
            BottomBarAction::Seek(sec) => self.seek_to(sec),
            BottomBarAction::VolumeDrag(v) => {
                self.config.volume_percent = (v * 100.0).round() as i32;
                self.config.muted = false;
                self.player.set_volume(v);
                self.player.set_muted(false);
                self.update_volume_ui();
                self.invalidate();
            }
            BottomBarAction::VolumeSet(v) => {
                self.config.volume_percent = (v * 100.0).round() as i32;
                self.config.muted = false;
                self.player.set_volume(v);
                self.player.set_muted(false);
                self.update_volume_ui();
                self.config.save_async();
                self.invalidate();
            }
            BottomBarAction::VolumeDelta(d) => self.nudge_volume(d),
            BottomBarAction::OpenAudioProtection(x, y) => {
                let (sx, sy) = self.client_to_screen_dip(x, y);
                self.defer(DeferredAction::OpenAudioProtectionMenu(sx, sy));
            }
        }
    }

    fn sync_audio_protection(&mut self) {
        self.player.sync_protection_config(
            self.config.device_ceilings.clone(),
            self.config.device_ceiling_dbs.clone(),
            self.config.default_new_device_ceiling,
            self.config.ceiling_ref_lufs,
            self.config.log_volume_curve,
        );
        self.bottom_bar.set_device_ceiling(
            self.player.active_ceiling_percent(),
            self.player.is_actively_capping(),
        );
    }

    fn on_audio_device_changed(&mut self) {
        let ceiling = self.player.active_ceiling_percent();
        self.bottom_bar
            .set_device_ceiling(ceiling, self.player.is_actively_capping());

        if let Some(dev) = self.player.current_device() {
            let switched = self
                .last_audio_device_id
                .as_deref()
                .map(|id| id != dev.id)
                .unwrap_or(false);
            self.last_audio_device_id = Some(dev.id.clone());

            let name_changed = self
                .config
                .device_names
                .get(&dev.id)
                .map(|n| n != &dev.name)
                .unwrap_or(true);
            if name_changed {
                self.config.device_names.insert(dev.id.clone(), dev.name.clone());
                self.config.save_async();
            }

            if switched {
                let short_name = truncate_chars(&dev.name, 20);
                let msg = if ceiling < 100 {
                    format!("已切换输出：{short_name}（系统音量封顶 {ceiling}%）")
                } else {
                    format!("已切换输出：{short_name}（不限上限）")
                };
                self.list_pane.flash_status(msg);
                self.relayout();
            }
        }
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Win32 消息路由
    // ------------------------------------------------------------------

    unsafe fn handle_msg(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if self.tray.taskbar_created_msg != 0 && msg == self.tray.taskbar_created_msg {
            self.tray.restore(self.player.is_playing(), "Otoha · 音羽");
            self.update_tray_state();
            return Some(LRESULT(0));
        }

        match msg {
            WM_NCACTIVATE => {
                // 阻止 DefWindowProcW 在焦点获得/失去时重绘系统经典边框
                return Some(LRESULT(1));
            }
            WM_NCPAINT => {
                return Some(LRESULT(0));
            }
            WM_NCCALCSIZE => {
                // 无边框自绘窗口：返回 0 让客户区铺满整个窗口
                if wparam.0 != 0 {
                    return Some(LRESULT(0));
                }
            }
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !mon.is_invalid() && GetMonitorInfoW(mon, &mut info).as_bool() {
                    let work = info.rcWork;
                    let mr = info.rcMonitor;
                    mmi.ptMaxPosition.x = work.left - mr.left;
                    mmi.ptMaxPosition.y = work.top - mr.top;
                    mmi.ptMaxSize.x = work.right - work.left;
                    mmi.ptMaxSize.y = work.bottom - work.top;
                    mmi.ptMaxTrackSize.x = work.right - work.left;
                    mmi.ptMaxTrackSize.y = work.bottom - work.top;
                }
                mmi.ptMinTrackSize.x = (MIN_WINDOW_WIDTH * self.dpi_scale).round() as i32;
                mmi.ptMinTrackSize.y = (MIN_WINDOW_HEIGHT * self.dpi_scale).round() as i32;
                return Some(LRESULT(0));
            }
            WM_NCHITTEST => {
                let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut pt = POINT { x: sx, y: sy };
                let _ = ScreenToClient(self.hwnd, &mut pt);
                let x = pt.x as f32 / self.dpi_scale;
                let y = pt.y as f32 / self.dpi_scale;

                if y < TITLE_BAR_HEIGHT && self.hit_caption_btn(x, y) != CaptionBtn::None {
                    return Some(LRESULT(HTCLIENT as isize));
                }

                if !self.is_maximized() {
                    let border = 6.0;
                    let left = x < border;
                    let right = x >= self.client_w_dip - border;
                    let top = y < border;
                    let bottom = y >= self.client_h_dip - border;
                    if top && left {
                        return Some(LRESULT(HTTOPLEFT as isize));
                    }
                    if top && right {
                        return Some(LRESULT(HTTOPRIGHT as isize));
                    }
                    if bottom && left {
                        return Some(LRESULT(HTBOTTOMLEFT as isize));
                    }
                    if bottom && right {
                        return Some(LRESULT(HTBOTTOMRIGHT as isize));
                    }
                    if left {
                        return Some(LRESULT(HTLEFT as isize));
                    }
                    if right {
                        return Some(LRESULT(HTRIGHT as isize));
                    }
                    if top {
                        return Some(LRESULT(HTTOP as isize));
                    }
                    if bottom {
                        return Some(LRESULT(HTBOTTOM as isize));
                    }
                }

                // 标题栏非按钮区域支持系统原生拖拽、双击最大化与贴边分屏
                if y < TITLE_BAR_HEIGHT && self.hit_caption_btn(x, y) == CaptionBtn::None {
                    return Some(LRESULT(HTCAPTION as isize));
                }
                return Some(LRESULT(HTCLIENT as isize));
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(self.hwnd, &mut ps);
                self.render();
                let _ = EndPaint(self.hwnd, &ps);
                return Some(LRESULT(0));
            }
            WM_SIZE => {
                if wparam.0 == SIZE_MINIMIZED as usize {
                    return Some(LRESULT(0));
                }
                self.relayout();
                self.render();
                let search = self.list_pane.search_hwnd();
                if !search.0.is_null() {
                    let _ = InvalidateRect(search, None, false);
                }
                return Some(LRESULT(0));
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam.0 & 0xFFFF) as f32;
                self.dpi_scale = (new_dpi / 96.0).max(1.0);
                self.d2d.set_dpi(new_dpi);
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER,
                );
                self.relayout();
                self.invalidate();
                return Some(LRESULT(0));
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, GDI_TEXT);
                SetBkColor(hdc, GDI_RAISED);
                return Some(LRESULT(self.edit_bg_brush.0 as isize));
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if id == ID_SEARCH_EDIT && code == EN_CHANGE {
                    self.list_pane.on_search_edit_changed();
                    self.invalidate();
                    return Some(LRESULT(0));
                }
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                    let id = if self.want_hand_cursor {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(cur) = LoadCursorW(None, id) {
                        SetCursor(cur);
                    }
                    return Some(LRESULT(1));
                }
            }
            WM_MOUSEMOVE => {
                if !self.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    self.tracking_mouse = true;
                }
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / self.dpi_scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / self.dpi_scale;

                let mut dirty = false;
                let next_cap = self.hit_caption_btn(x, y);
                if next_cap != self.caption_hover {
                    self.caption_hover = next_cap;
                    dirty = true;
                }
                let (bb_dirty, bb_act) = self.bottom_bar.on_mouse_move(x, y);
                dirty |= bb_dirty;
                if let Some(act) = bb_act {
                    self.handle_bottom_bar_action(act);
                }
                dirty |= self.list_pane.on_mouse_move(x, y);
                if self.config.show_lyrics_pane {
                    dirty |= self.lyrics_pane.on_mouse_move(x, y);
                }

                self.want_hand_cursor = self.bottom_bar.wants_hand_cursor(x, y)
                    || self.list_pane.wants_hand_cursor(x, y)
                    || (self.config.show_lyrics_pane && self.lyrics_pane.wants_hand_cursor(x, y));
                if let Ok(cur) = LoadCursorW(
                    None,
                    if self.want_hand_cursor {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    },
                ) {
                    SetCursor(cur);
                }

                if dirty {
                    self.invalidate();
                }
                return Some(LRESULT(0));
            }
            WM_MOUSELEAVE => {
                self.tracking_mouse = false;
                let mut dirty = false;
                if self.caption_hover != CaptionBtn::None {
                    self.caption_hover = CaptionBtn::None;
                    dirty = true;
                }
                dirty |= self.bottom_bar.on_mouse_leave();
                dirty |= self.list_pane.on_mouse_leave();
                dirty |= self.lyrics_pane.on_mouse_leave();
                if dirty {
                    self.invalidate();
                }
                return Some(LRESULT(0));
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / self.dpi_scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / self.dpi_scale;
                self.handle_lbutton_down(x, y);
                return Some(LRESULT(0));
            }
            WM_LBUTTONUP => {
                if GetCapture() == self.hwnd {
                    self.releasing_capture = true;
                    let _ = ReleaseCapture();
                    self.releasing_capture = false;
                }
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / self.dpi_scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / self.dpi_scale;

                if self.caption_pressed != CaptionBtn::None {
                    let pressed = self.caption_pressed;
                    self.caption_pressed = CaptionBtn::None;
                    if pressed == self.hit_caption_btn(x, y) {
                        match pressed {
                            CaptionBtn::Lyrics => self.toggle_lyrics_pane(),
                            CaptionBtn::Minimize => {
                                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
                            }
                            CaptionBtn::Maximize => {
                                self.defer(DeferredAction::ToggleMaximize);
                            }
                            CaptionBtn::Close => {
                                // 点关闭最小化到托盘继续播放（延迟到释放 RefCell 借用后再隐藏/最小化）
                                self.defer(DeferredAction::HideToTray);
                            }
                            CaptionBtn::None => {}
                        }
                    }
                    self.invalidate();
                    return Some(LRESULT(0));
                }

                if let Some(act) = self.bottom_bar.on_mouse_up(x, y) {
                    self.handle_bottom_bar_action(act);
                    self.invalidate();
                    return Some(LRESULT(0));
                }

                let hwnd = self.hwnd;
                let scale = self.dpi_scale;
                let action = self.list_pane.on_mouse_up(x, y, |cx, cy| {
                    let mut pt = POINT {
                        x: (cx * scale).round() as i32,
                        y: (cy * scale).round() as i32,
                    };
                    let _ = ClientToScreen(hwnd, &mut pt);
                    (pt.x, pt.y)
                });
                if let Some(act) = action {
                    self.handle_track_list_action(act);
                }
                self.invalidate();
                return Some(LRESULT(0));
            }
            WM_CAPTURECHANGED => {
                if !self.releasing_capture {
                    self.caption_pressed = CaptionBtn::None;
                    self.bottom_bar.cancel_interaction();
                    self.list_pane.cancel_interaction();
                    self.invalidate();
                }
                return Some(LRESULT(0));
            }
            WM_LBUTTONDBLCLK => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / self.dpi_scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / self.dpi_scale;
                if let Some(act) = self.list_pane.on_double_click(x, y) {
                    self.handle_track_list_action(act);
                } else {
                    // 非列表行上的快速连续点击（如连点下一首/播放暂停/模式/标题栏按钮）按普通按下处理，不丢点击！
                    self.handle_lbutton_down(x, y);
                }
                return Some(LRESULT(0));
            }
            WM_RBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / self.dpi_scale;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / self.dpi_scale;
                let (sx, sy) = self.client_to_screen_dip(x, y);
                if self.bottom_bar.on_right_click(x, y) {
                    self.defer(DeferredAction::OpenAudioProtectionMenu(sx, sy));
                    return Some(LRESULT(0));
                }
                if let Some(act) = self.list_pane.on_right_click(x, y, sx, sy) {
                    self.invalidate();
                    self.handle_track_list_action(act);
                }
                return Some(LRESULT(0));
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = ScreenToClient(self.hwnd, &mut pt);
                let x = pt.x as f32 / self.dpi_scale;
                let y = pt.y as f32 / self.dpi_scale;

                if let Some(act) = self.bottom_bar.on_mouse_wheel(x, y, delta) {
                    self.handle_bottom_bar_action(act);
                    return Some(LRESULT(0));
                }
                if self.config.show_lyrics_pane && self.lyrics_pane.bounds.contains(x, y) {
                    if self.lyrics_pane.on_mouse_wheel(delta) {
                        self.sync_timers();
                        self.invalidate();
                    }
                    return Some(LRESULT(0));
                }
                if self.list_pane.bounds.contains(x, y) && self.list_pane.on_mouse_wheel(delta) {
                    self.invalidate();
                    return Some(LRESULT(0));
                }
                return Some(LRESULT(0));
            }
            WM_DROPFILES => {
                let hdrop = HDROP(wparam.0 as *mut _);
                let count = DragQueryFileW(hdrop, u32::MAX, None);
                let mut paths = Vec::with_capacity(count as usize);
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, None);
                    if len > 0 {
                        let mut buf = vec![0u16; len as usize + 1];
                        DragQueryFileW(hdrop, i, Some(&mut buf));
                        paths.push(from_wide(&buf));
                    }
                }
                DragFinish(hdrop);
                self.import_paths_async(paths, true);
                return Some(LRESULT(0));
            }
            WM_KEYDOWN => {
                if self.handle_key_down(wparam.0 as u16) {
                    return Some(LRESULT(0));
                }
            }
            WM_HOTKEY => {
                match wparam.0 as i32 {
                    ID_PLAY_PAUSE => self.toggle_play_pause(),
                    ID_NEXT => self.play_next(true),
                    ID_PREV => self.play_previous(),
                    ID_STOP => self.stop_playback_and_clear_ui(false),
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            WM_TIMER => {
                if wparam.0 == TIMER_PLAYBACK {
                    self.on_playback_tick();
                } else if wparam.0 == TIMER_ANIMATION {
                    if self.lyrics_pane.tick_animation() {
                        self.invalidate();
                    }
                    if !self.lyrics_pane.is_animating() {
                        let _ = KillTimer(self.hwnd, TIMER_ANIMATION);
                    }
                } else if wparam.0 == TIMER_STATUS {
                    if self.list_pane.tick_status() {
                        self.invalidate();
                    }
                    if !self.list_pane.has_status() {
                        let _ = KillTimer(self.hwnd, TIMER_STATUS);
                        self.status_timer_on.set(false);
                    }
                }
                return Some(LRESULT(0));
            }
            WM_APP_TRAY_CALLBACK => {
                let ev = (lparam.0 & 0xFFFF) as u32;
                if ev == WM_LBUTTONUP {
                    self.defer(DeferredAction::BringToFront);
                } else if ev == WM_RBUTTONUP {
                    let just_closed = self
                        .last_tray_menu_closed
                        .map(|t| t.elapsed() < Duration::from_millis(180))
                        .unwrap_or(false);
                    if !self.tray_menu_open && !just_closed {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        self.defer(DeferredAction::OpenTrayMenu(pt.x, pt.y));
                    }
                }
                return Some(LRESULT(0));
            }
            WM_APP_PLAYBACK_STARTED => {
                if wparam.0 as u64 == self.player.current_generation() {
                    self.on_playback_started();
                }
                return Some(LRESULT(0));
            }
            WM_APP_PLAYBACK_ENDED => {
                if wparam.0 as u64 == self.player.current_generation() {
                    self.on_playback_ended();
                }
                return Some(LRESULT(0));
            }
            WM_APP_PLAYBACK_FAILED => {
                if wparam.0 as u64 == self.player.current_generation() {
                    self.on_playback_failed();
                }
                return Some(LRESULT(0));
            }
            WM_APP_AUDIO_DEVICE_CHANGED => {
                self.on_audio_device_changed();
                return Some(LRESULT(0));
            }
            WM_APP_METADATA_BATCH => {
                self.on_metadata_batch();
                return Some(LRESULT(0));
            }
            WM_APP_METADATA_DONE => {
                self.on_metadata_done();
                return Some(LRESULT(0));
            }
            WM_APP_LYRICS_LOADED => {
                self.on_lyrics_loaded();
                return Some(LRESULT(0));
            }
            WM_APP_IMPORT_DONE => {
                self.on_import_done();
                return Some(LRESULT(0));
            }
            WM_APP_DESKTOP_LYRICS_CMD => {
                self.on_desktop_lyrics_notify(wparam.0);
                return Some(LRESULT(0));
            }
            WM_APP_SINGLE_INSTANCE => {
                let events = self
                    .single_instance
                    .as_ref()
                    .map(|s| s.drain_events())
                    .unwrap_or_default();
                for ev in events {
                    match ev {
                        SingleInstanceEvent::Activate => self.defer(DeferredAction::BringToFront),
                        SingleInstanceEvent::OpenFiles(files) => {
                            self.open_external_files(&files);
                            self.defer(DeferredAction::BringToFront);
                        }
                    }
                }
                return Some(LRESULT(0));
            }
            WM_CLOSE => {
                if !self.really_exit {
                    self.defer(DeferredAction::HideToTray);
                    return Some(LRESULT(0));
                }
            }
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    self.save_window_placement();
                    self.save_config();
                    crate::core::config::flush_async_saves();
                }
                return Some(LRESULT(0));
            }
            WM_DESTROY => {
                self.destroyed = true;
                self.deferred_actions.clear();
                let _ = KillTimer(self.hwnd, TIMER_PLAYBACK);
                let _ = KillTimer(self.hwnd, TIMER_ANIMATION);
                let _ = KillTimer(self.hwnd, TIMER_STATUS);
                self.status_timer_on.set(false);
                self.metadata_filler.cancel();
                self.media_keys = None;
                self.desktop_lyrics = None;
                self.single_instance = None;
                let _ = DeleteObject(self.edit_bg_brush);
                PostQuitMessage(0);
                return Some(LRESULT(0));
            }
            _ => {}
        }
        None
    }

    unsafe fn handle_lbutton_down(&mut self, x: f32, y: f32) {
        // 点击搜索框外时将焦点收回到主窗口，保证空格/方向键生效
        let _ = SetFocus(self.hwnd);

        let cap = self.hit_caption_btn(x, y);
        if cap != CaptionBtn::None {
            self.caption_pressed = cap;
            SetCapture(self.hwnd);
            self.invalidate();
            return;
        }

        let (bb_consumed, bb_action) = self.bottom_bar.on_mouse_down(x, y);
        if bb_consumed {
            SetCapture(self.hwnd);
            if let Some(act) = bb_action {
                self.handle_bottom_bar_action(act);
            }
            self.invalidate();
            return;
        }

        let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
        let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
        if self.list_pane.on_mouse_down(x, y, ctrl, shift) {
            if self.list_pane.is_dragging() {
                SetCapture(self.hwnd);
            }
            self.invalidate();
            return;
        }

        if self.config.show_lyrics_pane {
            if let Some(sec) = self.lyrics_pane.on_click(x, y) {
                self.seek_to(sec);
            }
        }
    }

    unsafe fn handle_key_down(&mut self, vk: u16) -> bool {
        let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
        let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
        let alt = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;

        // 组合快捷键（任何时候生效）
        if ctrl && shift && !alt && vk == b'O' as u16 {
            self.import_folder();
            return true;
        }
        if ctrl && !shift && !alt && vk == b'O' as u16 {
            self.import_files();
            return true;
        }
        if ctrl && !shift && !alt && vk == b'F' as u16 {
            self.list_pane.focus_search();
            return true;
        }
        if ctrl && alt && !shift && vk == b'L' as u16 {
            self.toggle_lyrics_pane();
            return true;
        }
        if ctrl && alt && !shift && vk == b'D' as u16 {
            self.toggle_desktop_lyrics();
            return true;
        }
        if ctrl && alt && !shift && vk == b'M' as u16 {
            self.toggle_mute();
            return true;
        }

        if vk == VK_ESCAPE.0 {
            if self.list_pane.is_search_focused() {
                self.list_pane.clear_search();
                let _ = SetFocus(self.hwnd);
                self.invalidate();
                return true;
            }
            if self.is_maximized() {
                self.defer(DeferredAction::RestoreWindow);
                return true;
            }
        }

        // 搜索框聚焦时不拦截单键
        if self.list_pane.is_search_focused() {
            return false;
        }

        if ctrl && !shift && !alt && vk == b'A' as u16 {
            self.list_pane.select_all();
            self.invalidate();
            return true;
        }

        if !ctrl && !shift && !alt {
            match vk {
                v if v == VK_SPACE.0 => {
                    self.toggle_play_pause();
                    return true;
                }
                v if v == VK_LEFT.0 => {
                    self.seek_to(self.player.position_seconds() - 5.0);
                    return true;
                }
                v if v == VK_RIGHT.0 => {
                    self.seek_to(self.player.position_seconds() + 5.0);
                    return true;
                }
                v if v == VK_UP.0 => {
                    self.nudge_volume(0.05);
                    return true;
                }
                v if v == VK_DOWN.0 => {
                    self.nudge_volume(-0.05);
                    return true;
                }
                v if v == VK_DELETE.0 => {
                    let selected = self.list_pane.selected_paths();
                    if !selected.is_empty() {
                        self.remove_tracks(&selected);
                    }
                    return true;
                }
                v if v == VK_RETURN.0 => {
                    if let Some(p) = self.list_pane.first_selected_path() {
                        self.play_path(&p, false);
                    }
                    return true;
                }
                _ => {}
            }
        }

        false
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn is_at_end(position: f64, duration: f64) -> bool {
    duration > 0.0 && position >= duration - 0.6
}

fn resolve_initial_placement(
    config: &Config,
    w: i32,
    h: i32,
    wa: RECT,
    scale: f64,
) -> (i32, i32) {
    if let (Some(l), Some(t)) = (config.window_left, config.window_top) {
        let v = get_virtual_screen_rect();
        let lx = (l * scale).round() as i32;
        let ty = (t * scale).round() as i32;
        if lx >= v.left - 200 && lx < v.right - 60 && ty >= v.top - 20 && ty < v.bottom - 60 {
            return (lx, ty);
        }
    }
    let x = wa.left + ((wa.right - wa.left) - w) / 2;
    let y = wa.top + ((wa.bottom - wa.top) - h) / 2;
    (x, y)
}

/// 在主消息循环外层、无任何 `MainWindow` 借用时统一执行所有模态菜单/弹窗/文件选择框，
/// 彻底杜绝窗口过程重入 `&mut` 别名 UB、弹窗期间状态撕裂与 UAF。
fn drain_deferred_actions(app: &Rc<RefCell<MainWindow>>) {
    loop {
        let next = {
            let mut a = app.borrow_mut();
            if a.destroyed {
                return;
            }
            a.deferred_actions.pop_front()
        };
        let Some(action) = next else {
            return;
        };

        match action {
            DeferredAction::OpenGroupMenu(sx, sy) => {
                let (hwnd, group_ids, items) = {
                    let a = app.borrow();
                    let cur_id = a.config.current_group_id.clone().unwrap_or_default();
                    let ids: Vec<String> = a.config.groups.iter().map(|g| g.id.clone()).collect();
                    let mut items: Vec<MenuItemSpec> = a
                        .config
                        .groups
                        .iter()
                        .enumerate()
                        .map(|(i, g)| {
                            MenuItemSpec::action_checked(
                                CMD_GROUP_SELECT_BASE + i as u32,
                                format!("{}  ({})", g.name, g.tracks.len()),
                                g.id == cur_id,
                            )
                        })
                        .collect();
                    items.push(MenuItemSpec::Separator);
                    items.push(MenuItemSpec::action(CMD_GROUP_NEW, "新建分组…"));
                    items.push(MenuItemSpec::action(CMD_GROUP_RENAME, "重命名分组…"));
                    items.push(MenuItemSpec::action(CMD_GROUP_DELETE, "删除分组…"));
                    (a.hwnd, ids, items)
                };
                if let Some(cmd) = menu::show_popup_menu(hwnd, sx, sy, &items) {
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    match cmd {
                        CMD_GROUP_NEW => a.defer(DeferredAction::NewGroup),
                        CMD_GROUP_RENAME => a.defer(DeferredAction::RenameGroup),
                        CMD_GROUP_DELETE => a.defer(DeferredAction::DeleteGroup),
                        c if c >= CMD_GROUP_SELECT_BASE => {
                            let idx = (c - CMD_GROUP_SELECT_BASE) as usize;
                            if let Some(id) = group_ids.get(idx) {
                                a.switch_group(id);
                            }
                        }
                        _ => {}
                    }
                }
            }
            DeferredAction::OpenMoreMenu(sx, sy) => {
                let hwnd = app.borrow().hwnd;
                let items = vec![
                    MenuItemSpec::action_shortcut(CMD_MORE_IMPORT_FILES, "导入文件…", "Ctrl+O"),
                    MenuItemSpec::action_shortcut(
                        CMD_MORE_IMPORT_FOLDER,
                        "导入文件夹…",
                        "Ctrl+Shift+O",
                    ),
                    MenuItemSpec::Separator,
                    MenuItemSpec::action(CMD_MORE_SHUFFLE, "打乱顺序"),
                    MenuItemSpec::action(CMD_MORE_AUDIO_PROTECT, "护耳与音量上限…"),
                    MenuItemSpec::Separator,
                    MenuItemSpec::action(CMD_MORE_CLEAN_INVALID, "清理失效文件…"),
                    MenuItemSpec::Separator,
                    MenuItemSpec::action(CMD_MORE_NEW_GROUP, "新建分组…"),
                ];
                if let Some(cmd) = menu::show_popup_menu(hwnd, sx, sy, &items) {
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    match cmd {
                        CMD_MORE_IMPORT_FILES => a.defer(DeferredAction::ImportFiles),
                        CMD_MORE_IMPORT_FOLDER => a.defer(DeferredAction::ImportFolder),
                        CMD_MORE_SHUFFLE => a.shuffle_group(),
                        CMD_MORE_AUDIO_PROTECT => {
                            a.defer(DeferredAction::OpenAudioProtectionMenu(sx, sy))
                        }
                        CMD_MORE_CLEAN_INVALID => a.defer(DeferredAction::CleanInvalidFiles),
                        CMD_MORE_NEW_GROUP => a.defer(DeferredAction::NewGroup),
                        _ => {}
                    }
                }
            }
            DeferredAction::OpenSortMenu(sx, sy) => {
                let (hwnd, items) = {
                    let a = app.borrow();
                    let is_shuffled = a
                        .config
                        .current_group()
                        .map(|g| g.is_shuffled())
                        .unwrap_or(false);
                    let mut items: Vec<MenuItemSpec> = sorter::ALL_MODES
                        .iter()
                        .enumerate()
                        .map(|(i, &m)| {
                            MenuItemSpec::action_checked(
                                CMD_SORT_BASE + i as u32,
                                sorter::display_name(m),
                                !is_shuffled && a.config.sort_mode == m,
                            )
                        })
                        .collect();
                    items.push(MenuItemSpec::Separator);
                    items.push(MenuItemSpec::action_checked(
                        CMD_SORT_SHUFFLE,
                        "打乱顺序",
                        is_shuffled,
                    ));
                    (a.hwnd, items)
                };
                if let Some(cmd) = menu::show_popup_menu(hwnd, sx, sy, &items) {
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    if cmd == CMD_SORT_SHUFFLE {
                        a.shuffle_group();
                    } else if cmd >= CMD_SORT_BASE {
                        let idx = (cmd - CMD_SORT_BASE) as usize;
                        if let Some(&mode) = sorter::ALL_MODES.get(idx) {
                            a.config.sort_mode = mode.to_string();
                            if let Some(g) = a.config.current_group_mut() {
                                g.shuffled_order = None;
                            }
                            a.rebuild_view();
                            a.save_config();
                        }
                    }
                }
            }
            DeferredAction::OpenTrackMenu {
                screen_x,
                screen_y,
                clicked_path,
                selected_paths,
            } => {
                let hwnd = app.borrow().hwnd;
                let count = selected_paths.len().max(1);
                let remove_label = if count > 1 {
                    format!("从列表移除 {count} 首")
                } else {
                    "从列表移除".to_string()
                };
                let delete_label = if count > 1 {
                    format!("删除这 {count} 个文件")
                } else {
                    "删除此文件".to_string()
                };
                let items = vec![
                    MenuItemSpec::action(CMD_TRACK_PLAY, "播放"),
                    MenuItemSpec::action(CMD_TRACK_REMOVE, remove_label),
                    MenuItemSpec::action(CMD_TRACK_DELETE, delete_label),
                    MenuItemSpec::Separator,
                    MenuItemSpec::action(CMD_TRACK_REVEAL, "在资源管理器中显示"),
                ];
                if let Some(cmd) = menu::show_popup_menu(hwnd, screen_x, screen_y, &items) {
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    match cmd {
                        CMD_TRACK_PLAY => a.play_path(&clicked_path, false),
                        CMD_TRACK_REMOVE => a.remove_tracks(&selected_paths),
                        CMD_TRACK_DELETE => a.defer(DeferredAction::DeleteTrackFiles(selected_paths)),
                        CMD_TRACK_REVEAL => reveal_in_explorer(&clicked_path),
                        _ => {}
                    }
                }
            }
            DeferredAction::OpenAudioProtectionMenu(sx, sy) => {
                run_audio_protection_menu_deferred(app, sx, sy);
            }
            DeferredAction::OpenTrayMenu(sx, sy) => {
                let (hwnd, locked, items) = {
                    let mut a = app.borrow_mut();
                    a.tray_menu_open = true;
                    a.deferred_actions
                        .retain(|act| !matches!(act, DeferredAction::OpenTrayMenu(_, _)));
                    let locked = a
                        .desktop_lyrics
                        .as_ref()
                        .map(|d| d.is_locked())
                        .unwrap_or(a.config.desktop_lyrics_locked);
                    let items = TrayIcon::build_context_menu_items(
                        a.player.is_playing(),
                        a.player.mode(),
                        a.config.desktop_lyrics_visible,
                        locked,
                    );
                    (a.hwnd, locked, items)
                };
                let selected_cmd = menu::show_popup_menu(hwnd, sx, sy, &items);
                {
                    let mut a = app.borrow_mut();
                    a.tray_menu_open = false;
                    a.last_tray_menu_closed = Some(Instant::now());
                    a.deferred_actions
                        .retain(|act| !matches!(act, DeferredAction::OpenTrayMenu(_, _)));
                    if a.destroyed {
                        return;
                    }
                }
                if let Some(cmd) = selected_cmd {
                    let mut follow_up: Option<DeferredAction> = None;
                    {
                        let mut a = app.borrow_mut();
                        if a.destroyed {
                            return;
                        }
                        match cmd {
                            TRAY_CMD_SHOW => follow_up = Some(DeferredAction::BringToFront),
                            TRAY_CMD_PLAY_PAUSE => a.toggle_play_pause(),
                            TRAY_CMD_PREV => a.play_previous(),
                            TRAY_CMD_NEXT => a.play_next(true),
                            TRAY_CMD_MODE => a.cycle_mode(),
                            TRAY_CMD_DESKTOP_LYRICS => a.toggle_desktop_lyrics(),
                            TRAY_CMD_LOCK_LYRICS => {
                                let next_lock = !locked;
                                a.config.desktop_lyrics_locked = next_lock;
                                if let Some(ref mut dl) = a.desktop_lyrics {
                                    dl.set_locked(next_lock, false);
                                }
                                a.save_config();
                                a.update_tray_state();
                            }
                            TRAY_CMD_EXIT => follow_up = Some(DeferredAction::ExitApplication),
                            _ => {}
                        }
                    }
                    if let Some(next_act) = follow_up {
                        app.borrow_mut().defer(next_act);
                    }
                }
            }
            DeferredAction::OpenDesktopLyricsMenu => {
                let dl_info = {
                    let a = app.borrow();
                    a.desktop_lyrics.as_ref().map(|dl| {
                        (
                            dl.hwnd(),
                            dl.font_scale,
                            dl.build_context_menu_items(),
                        )
                    })
                };
                let Some((dl_hwnd, font_scale, items)) = dl_info else {
                    continue;
                };
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                if let Some(cmd) = menu::show_popup_menu(dl_hwnd, pt.x, pt.y, &items) {
                    let custom_val = if cmd == DL_CMD_FONT_CUSTOM {
                        let init = format!("{}", (font_scale * 100.0).round() as i32);
                        dialogs::prompt(
                            HWND::default(),
                            "字体大小",
                            "输入百分比（50 ~ 300）：",
                            &init,
                        )
                    } else {
                        None
                    };
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    if let Some(ref mut dl) = a.desktop_lyrics {
                        dl.apply_menu_command(cmd, custom_val.as_deref());
                    }
                }
            }
            DeferredAction::ImportFiles => {
                let hwnd = app.borrow().hwnd;
                let files = dialogs::pick_audio_files(hwnd);
                if !files.is_empty() {
                    let mut a = app.borrow_mut();
                    if !a.destroyed {
                        a.import_paths_async(files, false);
                    }
                }
            }
            DeferredAction::ImportFolder => {
                let hwnd = app.borrow().hwnd;
                let Some(folder) = dialogs::pick_folder(hwnd) else {
                    continue;
                };
                let folder_name = Path::new(&folder)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.clone());
                let cur_group_name = app
                    .borrow()
                    .config
                    .current_group()
                    .map(|g| g.name.clone());
                let create_new = if let Some(cur_name) = cur_group_name {
                    match dialogs::choose(
                        hwnd,
                        "导入文件夹",
                        &format!("把「{folder_name}」作为新分组，还是并入当前分组「{cur_name}」？"),
                        "新建分组",
                        "并入当前分组",
                    ) {
                        Some(v) => v,
                        None => continue,
                    }
                } else {
                    true
                };
                let mut a = app.borrow_mut();
                if a.destroyed {
                    return;
                }
                let kind = if create_new {
                    ImportKind::NewGroup {
                        group_name: if folder_name.is_empty() {
                            "新分组".to_string()
                        } else {
                            folder_name
                        },
                    }
                } else {
                    ImportKind::AddToGroup {
                        group_id: a.config.current_group_id.clone().unwrap_or_default(),
                        from_drop: false,
                    }
                };
                a.spawn_import_scan(vec![folder], kind);
            }
            DeferredAction::NewGroup => {
                let hwnd = app.borrow().hwnd;
                if let Some(name) = dialogs::prompt(hwnd, "新建分组", "分组名称：", "新分组") {
                    let mut a = app.borrow_mut();
                    if !a.destroyed {
                        a.apply_new_group(&name);
                    }
                }
            }
            DeferredAction::RenameGroup => {
                let (hwnd, cur_name) = {
                    let a = app.borrow();
                    let name = a
                        .config
                        .current_group()
                        .map(|g| g.name.clone())
                        .unwrap_or_default();
                    (a.hwnd, name)
                };
                if let Some(name) = dialogs::prompt(hwnd, "重命名分组", "新的分组名称：", &cur_name)
                {
                    let mut a = app.borrow_mut();
                    if !a.destroyed {
                        a.apply_rename_group(&name);
                    }
                }
            }
            DeferredAction::DeleteGroup => {
                let (hwnd, can_delete, target_id, target_name) = {
                    let a = app.borrow();
                    let can = a.config.groups.len() > 1;
                    let idx = a.config.current_group_index();
                    let (id, name) = a
                        .config
                        .groups
                        .get(idx)
                        .map(|g| (g.id.clone(), g.name.clone()))
                        .unwrap_or_default();
                    (a.hwnd, can, id, name)
                };
                if !can_delete {
                    dialogs::show_info(hwnd, "无法删除", "至少要保留一个分组。");
                    continue;
                }
                if dialogs::confirm(
                    hwnd,
                    "删除分组",
                    &format!(
                        "确定删除分组「{target_name}」吗？\n（只从列表里移除，不会删除你的音乐文件）"
                    ),
                    "删除",
                ) {
                    let mut a = app.borrow_mut();
                    if !a.destroyed {
                        a.apply_delete_group_by_id(&target_id);
                    }
                }
            }
            DeferredAction::CleanInvalidFiles => {
                let (hwnd, invalid) = {
                    let a = app.borrow();
                    let list: Vec<String> = a
                        .config
                        .current_group()
                        .map(|g| {
                            g.tracks
                                .iter()
                                .filter(|t| t.path.is_empty() || !Path::new(&t.path).exists())
                                .map(|t| t.path.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    (a.hwnd, list)
                };
                if invalid.is_empty() {
                    let mut a = app.borrow_mut();
                    if !a.destroyed {
                        a.list_pane.flash_status("没有失效的文件");
                        a.relayout();
                        a.invalidate();
                    }
                    continue;
                }
                if dialogs::confirm(
                    hwnd,
                    "清理失效文件",
                    &format!(
                        "当前分组有 {} 首文件已不存在，是否从列表移除？\n（不会删除任何磁盘文件）",
                        invalid.len()
                    ),
                    "清理",
                ) {
                    let mut a = app.borrow_mut();
                    if !a.destroyed {
                        let count = invalid.len();
                        a.remove_tracks(&invalid);
                        a.list_pane.flash_status(format!("已清理 {count} 首失效文件"));
                        a.relayout();
                        a.invalidate();
                    }
                }
            }
            DeferredAction::DeleteTrackFiles(paths) => {
                if paths.is_empty() {
                    continue;
                }
                let hwnd = app.borrow().hwnd;
                if paths.len() > 1
                    && !dialogs::confirm(
                        hwnd,
                        "删除文件",
                        &format!("将这 {} 首送进回收站？\n（可从回收站还原）", paths.len()),
                        "删除",
                    )
                {
                    continue;
                }

                let mut ok_paths = Vec::new();
                let mut missing_paths = Vec::new();

                for path in &paths {
                    let is_playing = {
                        let a = app.borrow();
                        if a.destroyed {
                            return;
                        }
                        a.player
                            .current_path()
                            .map(|p| p.eq_ignore_ascii_case(path))
                            .unwrap_or(false)
                    };

                    if !Path::new(path).exists() {
                        if is_playing {
                            app.borrow_mut().stop_playback_and_clear_ui(true);
                        }
                        missing_paths.push(path.clone());
                        continue;
                    }

                    if is_playing {
                        // 同步握手确保音频线程彻底释放文件句柄后再送回收站
                        app.borrow_mut().stop_playback_sync_and_clear_ui(true);
                    }

                    let res = delete_to_recycle_bin(path);
                    if res != 0 {
                        let name = Path::new(path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.clone());
                        log::warn(&format!("送回收站失败: {name} (code {res})"));
                        dialogs::show_error(
                            hwnd,
                            "删除失败",
                            &format!("无法将文件送进回收站：{name}"),
                        );
                        continue;
                    }
                    ok_paths.push(path.clone());
                }

                let mut a = app.borrow_mut();
                if a.destroyed {
                    return;
                }
                let all_removed: Vec<String> = ok_paths
                    .iter()
                    .chain(missing_paths.iter())
                    .cloned()
                    .collect();
                if !all_removed.is_empty() {
                    a.remove_tracks(&all_removed);
                }

                if !ok_paths.is_empty() && !missing_paths.is_empty() {
                    a.list_pane.flash_status(format!(
                        "已送进回收站 {} 首，移除失效 {} 首",
                        ok_paths.len(),
                        missing_paths.len()
                    ));
                } else if !ok_paths.is_empty() {
                    a.list_pane
                        .flash_status(format!("已送进回收站 {} 首", ok_paths.len()));
                } else if !missing_paths.is_empty() {
                    a.list_pane
                        .flash_status(format!("已移除 {} 首失效项", missing_paths.len()));
                }
                a.relayout();
                a.invalidate();
            }
            DeferredAction::ShowInfo(title, msg) => {
                let hwnd = app.borrow().hwnd;
                dialogs::show_info(hwnd, &title, &msg);
            }
            DeferredAction::BringToFront => {
                let hwnd = app.borrow().hwnd;
                bring_to_front(hwnd);
            }
            DeferredAction::ToggleMaximize => {
                let (hwnd, cmd) = {
                    let a = app.borrow();
                    (
                        a.hwnd,
                        if a.is_maximized() {
                            SW_RESTORE
                        } else {
                            SW_MAXIMIZE
                        },
                    )
                };
                unsafe {
                    let _ = ShowWindow(hwnd, cmd);
                }
            }
            DeferredAction::RestoreWindow => {
                let hwnd = app.borrow().hwnd;
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            DeferredAction::HideToTray => {
                let (hwnd, tray_ok) = {
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    a.prepare_hide_to_tray()
                };
                unsafe {
                    let _ = ShowWindow(hwnd, if tray_ok { SW_HIDE } else { SW_MINIMIZE });
                }
            }
            DeferredAction::ExitApplication => {
                let hwnd = {
                    let mut a = app.borrow_mut();
                    if a.destroyed {
                        return;
                    }
                    a.prepare_exit()
                };
                // 必须在释放 RefCell<MainWindow> 借用后同步销毁窗口，确保 WM_DESTROY 正常执行清理与 PostQuitMessage(0)
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return;
            }
        }
    }
}

fn run_audio_protection_menu_deferred(app: &Rc<RefCell<MainWindow>>, sx: i32, sy: i32) {
    let (hwnd, dev, dev_name, win_pct, win_db, active_ceiling, default_ceiling, ref_lufs, items) = {
        let a = app.borrow();
        let dev = a
            .player
            .current_device()
            .or_else(wasapi_out::default_device_info);
        let live_vol = wasapi_out::default_device_volume();
        if let Some(v) = live_vol {
            a.player.refresh_windows_volume(v);
        }
        let win_pct = live_vol
            .map(|v| (v.scalar * 100.0).round().clamp(0.0, 100.0) as i32)
            .or_else(|| a.player.windows_volume_percent());
        let win_db = live_vol
            .map(|v| v.db)
            .or_else(|| a.player.windows_volume_db());

        let dev_name = dev
            .as_ref()
            .map(|d| truncate_chars(&d.name, 20))
            .unwrap_or_else(|| "默认输出设备".to_string());
        let active_ceiling = dev
            .as_ref()
            .and_then(|d| a.config.device_ceilings.get(&d.id).copied())
            .unwrap_or(a.config.default_new_device_ceiling)
            .clamp(1, 100);

        let status_right = match win_pct {
            Some(w) if a.player.is_actively_capping() => format!(
                "系统 {w}% (抵消 {:.1}dB)",
                a.player.active_compensation_db()
            ),
            Some(w) => format!("系统 {w}%"),
            None => {
                if active_ceiling < 100 {
                    format!("封顶 {active_ceiling}%")
                } else {
                    "不限".to_string()
                }
            }
        };

        let mut items = Vec::new();
        items.push(MenuItemSpec::Action {
            id: 0,
            label: format!("设备：{dev_name}"),
            shortcut: Some(status_right),
            checked: false,
            enabled: false,
        });
        if let Some(w) = win_pct {
            let lock_pct = w.clamp(1, 100);
            items.push(MenuItemSpec::action(
                CMD_PROTECT_LOCK_CURRENT,
                format!("以当前系统音量封顶（{lock_pct}%）"),
            ));
        }
        items.push(MenuItemSpec::Separator);
        items.push(MenuItemSpec::action_checked(
            CMD_PROTECT_CEILING_100,
            "不限制（100%）",
            active_ceiling >= 100,
        ));
        let custom_label = if active_ceiling < 100 {
            format!("自定义上限（当前 {active_ceiling}%）…")
        } else {
            "自定义上限…".to_string()
        };
        items.push(MenuItemSpec::action_checked(
            CMD_PROTECT_CEILING_CUSTOM,
            custom_label,
            active_ceiling < 100,
        ));
        items.push(MenuItemSpec::Separator);
        items.push(MenuItemSpec::action(
            CMD_PROTECT_DEFAULT_CEILING,
            format!("新设备默认上限（当前 {}%）…", a.config.default_new_device_ceiling),
        ));
        items.push(MenuItemSpec::action(
            CMD_PROTECT_REF_LUFS,
            format!("上限基准响度（当前 {:.1} LUFS）…", a.config.ceiling_ref_lufs),
        ));
        items.push(MenuItemSpec::Separator);
        items.push(MenuItemSpec::action_checked(
            CMD_PROTECT_LOG_CURVE,
            "听感对数音量曲线",
            a.config.log_volume_curve,
        ));

        (
            a.hwnd,
            dev,
            dev_name,
            win_pct,
            win_db,
            active_ceiling,
            a.config.default_new_device_ceiling,
            a.config.ceiling_ref_lufs,
            items,
        )
    };

    let Some(cmd) = menu::show_popup_menu(hwnd, sx, sy, &items) else {
        return;
    };

    let mut new_device_ceiling: Option<(i32, Option<f32>)> = None;

    if cmd == CMD_PROTECT_LOCK_CURRENT {
        if let Some(w) = win_pct {
            // 系统音量为 0% 时不把 0% 对应的 min_db 错当成 1% 的标定 dB
            let calibrated = if w >= 1 { win_db } else { None };
            new_device_ceiling = Some((w.clamp(1, 100), calibrated));
        }
    } else if cmd == CMD_PROTECT_CEILING_100 {
        new_device_ceiling = Some((100, None));
    } else if cmd == CMD_PROTECT_CEILING_CUSTOM {
        let prompt_msg = format!(
            "为「{dev_name}」设置最大入耳上限（1 ~ 100，按 {ref_lufs:.1} LUFS × X% 计算）：\n轻歌可拉高系统音量直到触及此天花板；达到后继续调高系统音量不会更响。"
        );
        let Some(val) = dialogs::prompt(
            hwnd,
            "自定义设备音量上限",
            &prompt_msg,
            &active_ceiling.to_string(),
        ) else {
            return;
        };
        match val.trim().trim_end_matches('%').parse::<i32>() {
            Ok(n) if (1..=100).contains(&n) => {
                let calibrated = if win_pct == Some(n) { win_db } else { None };
                new_device_ceiling = Some((n, calibrated));
            }
            _ => {
                dialogs::show_info(hwnd, "输入无效", "请输入 1 到 100 之间的整数。");
                return;
            }
        }
    }

    if let Some((pct, calibrated_db)) = new_device_ceiling {
        let mut a = app.borrow_mut();
        if a.destroyed {
            return;
        }
        if let Some(ref d) = dev {
            a.config.device_ceilings.insert(d.id.clone(), pct);
            a.config.device_names.insert(d.id.clone(), d.name.clone());
            if let Some(db) = calibrated_db.filter(|v| v.is_finite()) {
                a.config.device_ceiling_dbs.insert(d.id.clone(), db);
            } else {
                a.config.device_ceiling_dbs.remove(&d.id);
            }
        } else {
            a.config.default_new_device_ceiling = pct;
        }
        a.sync_audio_protection();
        a.save_config();
        let tip = if pct < 100 {
            format!("「{dev_name}」已封顶在 {ref_lufs:.1} LUFS × 系统 {pct}%（超限自动反向抵消）")
        } else {
            format!("「{dev_name}」已解除音量上限")
        };
        a.list_pane.flash_status(tip);
        a.relayout();
        a.invalidate();
        return;
    }

    match cmd {
        CMD_PROTECT_DEFAULT_CEILING => {
            let prompt_msg = "插入未配置过的新耳机/音箱时默认使用的系统音量上限（1 ~ 100）：\n超过此值会自动反向抵消，推荐 6 ~ 15。";
            if let Some(val) = dialogs::prompt(
                hwnd,
                "新设备默认安全上限",
                prompt_msg,
                &default_ceiling.to_string(),
            ) {
                match val.trim().trim_end_matches('%').parse::<i32>() {
                    Ok(n) if (1..=100).contains(&n) => {
                        let mut a = app.borrow_mut();
                        if !a.destroyed {
                            a.config.default_new_device_ceiling = n;
                            a.sync_audio_protection();
                            a.save_config();
                            a.list_pane
                                .flash_status(format!("新设备默认上限已设为系统 {n}%"));
                            a.relayout();
                            a.invalidate();
                        }
                    }
                    _ => {
                        dialogs::show_info(hwnd, "输入无效", "请输入 1 到 100 之间的整数。");
                    }
                }
            }
        }
        CMD_PROTECT_REF_LUFS => {
            let prompt_msg = "设置上限公式「基准 LUFS × 上限% = 最大入耳响度」的基准响度（-40 ~ 0 LUFS）：\n默认 -14.0 LUFS（RG 2.0 标称基准为 -18.0 LUFS）；数值越大（越接近 0）上限越宽，越小越保守。";
            let initial = format!("{ref_lufs:.1}");
            if let Some(val) = dialogs::prompt(hwnd, "上限基准响度 (LUFS)", prompt_msg, &initial) {
                let trimmed = val.trim();
                let lower = trimmed.to_ascii_lowercase();
                let stripped = lower
                    .trim_end_matches("lufs")
                    .trim_end_matches("lkfs")
                    .trim_end_matches("lu")
                    .trim_end_matches("db")
                    .trim();
                match stripped.parse::<f32>() {
                    Ok(v) if v.is_finite() && (-40.0..=0.0).contains(&v) => {
                        let rounded = (v * 10.0).round() / 10.0;
                        let mut a = app.borrow_mut();
                        if !a.destroyed {
                            a.config.ceiling_ref_lufs = rounded;
                            a.sync_audio_protection();
                            a.save_config();
                            a.list_pane.flash_status(format!(
                                "上限基准响度已设为 {rounded:.1} LUFS（按 {rounded:.1} LUFS × 上限% 封顶）"
                            ));
                            a.relayout();
                            a.invalidate();
                        }
                    }
                    _ => {
                        dialogs::show_info(
                            hwnd,
                            "输入无效",
                            "请输入 -40 到 0 之间的数值（例如 -14 或 -18）。",
                        );
                    }
                }
            }
        }
        CMD_PROTECT_LOG_CURVE => {
            let mut a = app.borrow_mut();
            if !a.destroyed {
                a.config.log_volume_curve = !a.config.log_volume_curve;
                let msg = if a.config.log_volume_curve {
                    "已开启听感对数音量曲线"
                } else {
                    "已切换为线性音量曲线"
                };
                a.sync_audio_protection();
                a.save_config();
                a.list_pane.flash_status(msg);
                a.relayout();
                a.invalidate();
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<MainWindow>;
    if !ptr.is_null() {
        if let Ok(mut app) = (*ptr).try_borrow_mut() {
            if let Some(res) = app.handle_msg(msg, wparam, lparam) {
                return res;
            }
        } else if msg == WM_DESTROY {
            // 极端异常重入兜底：确保退出消息绝不会被静默吞掉
            PostQuitMessage(0);
            return LRESULT(0);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
