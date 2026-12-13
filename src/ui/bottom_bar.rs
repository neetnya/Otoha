use crate::models::track::{format_seconds, Track};
use crate::ui::d2d::{D2DRenderer, TextAlign, TextWeight};
use crate::ui::icons;
use crate::ui::theme::{
    RectF, COLOR_ACCENT, COLOR_ACCENT_HOVER, COLOR_ACCENT_PRESSED, COLOR_ACTIVE, COLOR_DANGER,
    COLOR_HOVER, COLOR_PANEL, COLOR_PANEL_ALT, COLOR_RAISED, COLOR_TEXT, COLOR_TEXT_DIM,
    COLOR_TEXT_FAINT, COLOR_WHITE, PROGRESS_ROW_HEIGHT,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BottomBarAction {
    PlayPause,
    Prev,
    Next,
    CycleMode,
    ToggleMute,
    Seek(f64),
    VolumeDrag(f32),
    VolumeSet(f32),
    VolumeDelta(f32),
    OpenAudioProtection(f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    None,
    Progress,
    Mode,
    Prev,
    Play,
    Next,
    CeilingBadge,
    Mute,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    None,
    Progress,
    Volume,
}

pub struct BottomBar {
    pub bounds: RectF,
    is_playing: bool,
    mode: i32,
    volume: f32,
    muted: bool,
    device_ceiling_percent: i32,
    ceiling_active: bool,
    position: f64,
    duration: f64,
    has_track: bool,
    title: String,
    subtitle: String,
    current_track_path: Option<String>,

    hover: HoverTarget,
    pressed: HoverTarget,
    drag: DragMode,
    drag_ratio: f64,
    drag_volume: f32,

    // 布局缓存（供绘制与命中测试共用）
    time_w_cached: f32,
    rect_progress: RectF,
    rect_time: RectF,
    rect_left: RectF,
    rect_btn_mode: RectF,
    rect_btn_prev: RectF,
    rect_btn_play: RectF,
    rect_btn_next: RectF,
    rect_right: RectF,
    rect_ceiling_badge: RectF,
    rect_btn_mute: RectF,
    rect_volume: RectF,
    rect_vol_text: RectF,
}

impl BottomBar {
    pub fn new() -> Self {
        Self {
            bounds: RectF::default(),
            is_playing: false,
            mode: 0,
            volume: 0.8,
            muted: false,
            device_ceiling_percent: 100,
            ceiling_active: false,
            position: 0.0,
            duration: 0.0,
            has_track: false,
            title: "未播放".to_string(),
            subtitle: String::new(),
            current_track_path: None,
            hover: HoverTarget::None,
            pressed: HoverTarget::None,
            drag: DragMode::None,
            drag_ratio: 0.0,
            drag_volume: 0.8,
            time_w_cached: 64.0,
            rect_progress: RectF::default(),
            rect_time: RectF::default(),
            rect_left: RectF::default(),
            rect_btn_mode: RectF::default(),
            rect_btn_prev: RectF::default(),
            rect_btn_play: RectF::default(),
            rect_btn_next: RectF::default(),
            rect_right: RectF::default(),
            rect_ceiling_badge: RectF::default(),
            rect_btn_mute: RectF::default(),
            rect_volume: RectF::default(),
            rect_vol_text: RectF::default(),
        }
    }

    #[allow(dead_code)]
    pub fn is_dragging(&self) -> bool {
        self.drag != DragMode::None
    }

    pub fn cancel_interaction(&mut self) {
        self.drag = DragMode::None;
        self.pressed = HoverTarget::None;
    }

    pub fn set_playing(&mut self, playing: bool) {
        self.is_playing = playing;
    }

    pub fn set_mode(&mut self, mode: i32) {
        self.mode = mode;
    }

    pub fn set_volume(&mut self, volume: f32, muted: bool) {
        self.volume = volume.clamp(0.0, 1.0);
        self.muted = muted;
        if self.drag != DragMode::Volume {
            self.drag_volume = self.volume;
        }
    }

    pub fn set_device_ceiling(&mut self, percent: i32, active: bool) {
        let clamped = percent.clamp(1, 100);
        let size_changed = (self.device_ceiling_percent < 100) != (clamped < 100);
        self.device_ceiling_percent = clamped;
        self.ceiling_active = active && clamped < 100;
        if size_changed && self.bounds.w > 0.0 {
            let b = self.bounds;
            self.layout(b);
        }
    }

    pub fn on_right_click(&self, x: f32, y: f32) -> bool {
        self.rect_right.contains(x, y)
    }

    pub fn set_timeline(&mut self, position: f64, duration: f64, has_track: bool) {
        self.position = position;
        self.duration = duration;
        self.has_track = has_track;
        if !has_track && self.drag == DragMode::Progress {
            self.drag = DragMode::None;
        }
        if self.bounds.w > 0.0 && (self.time_width_needed() - self.time_w_cached).abs() > 0.5 {
            self.layout_progress_row();
        }
    }

    /// 按当前时长量级动态匹配时间标签宽度，避免常规曲目下进度条与时间之间出现大片多余空白。
    fn time_width_needed(&self) -> f32 {
        let max_sec = self.duration.max(self.position);
        if max_sec >= 3600.0 {
            100.0
        } else if max_sec >= 600.0 {
            76.0
        } else {
            64.0
        }
    }

    fn layout_progress_row(&mut self) {
        let time_w = self.time_width_needed();
        self.time_w_cached = time_w;
        self.rect_time = RectF::new(
            (self.bounds.right() - time_w - 16.0).max(self.bounds.x),
            self.bounds.y,
            time_w,
            PROGRESS_ROW_HEIGHT,
        );
        let prog_x = self.bounds.x + 16.0;
        let prog_w = (self.rect_time.x - prog_x - 10.0).max(0.0);
        self.rect_progress = RectF::new(prog_x, self.bounds.y, prog_w, PROGRESS_ROW_HEIGHT);
    }

    fn progress_ratio_for_x(&self, x: f32) -> f64 {
        let usable = self.rect_progress.w.max(1.0);
        ((x - self.rect_progress.x) / usable).clamp(0.0, 1.0) as f64
    }

    pub fn set_track(&mut self, track: Option<&Track>) {
        let next_path = track.map(|t| t.path.clone());
        let same = match (&self.current_track_path, &next_path) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.current_track_path = next_path;
            if self.drag == DragMode::Progress {
                self.drag = DragMode::None;
            }
        }

        match track {
            None => {
                self.title = "未播放".to_string();
                self.subtitle.clear();
            }
            Some(t) => {
                self.title = t.title.clone();
                let mut parts = Vec::new();
                if !t.artist.is_empty() {
                    parts.push(t.artist.as_str());
                }
                if !t.album.is_empty() {
                    parts.push(t.album.as_str());
                }
                self.subtitle = parts.join(" · ");
            }
        }
    }

    pub fn layout(&mut self, bounds: RectF) {
        self.bounds = bounds;

        // 顶部进度条行（14 DIP）
        self.layout_progress_row();

        // 下方控制行（1* / Auto / 1*，确保播放按钮永远正居中）
        let ctrl_y = bounds.y + PROGRESS_ROW_HEIGHT + 4.0;
        let ctrl_h = (bounds.h - PROGRESS_ROW_HEIGHT - 14.0).max(44.0);
        let ctrl_cy = ctrl_y + ctrl_h * 0.5;

        let center_w = 32.0 + 32.0 + 10.0 + 42.0 + 10.0 + 32.0; // Mode + Prev + Play + Next = 158
        let center_x = bounds.x + (bounds.w - center_w) * 0.5;

        self.rect_btn_mode = RectF::new(center_x, ctrl_cy - 16.0, 32.0, 32.0);
        self.rect_btn_prev = RectF::new(center_x + 32.0, ctrl_cy - 16.0, 32.0, 32.0);
        self.rect_btn_play = RectF::new(center_x + 74.0, ctrl_cy - 21.0, 42.0, 42.0);
        self.rect_btn_next = RectF::new(center_x + 126.0, ctrl_cy - 16.0, 32.0, 32.0);

        // 左侧曲目信息区
        let left_x = bounds.x + 16.0;
        let left_w = (center_x - left_x - 16.0).max(0.0);
        self.rect_left = RectF::new(left_x, ctrl_y, left_w, ctrl_h);

        // 右侧音量组：[护耳上限徽标(46)+6] + 喇叭(32) + 6 + 滑块(90) + 8 + 百分比(36)
        let base_right_w = 32.0 + 6.0 + 90.0 + 8.0 + 36.0;
        let show_badge = self.device_ceiling_percent < 100;
        let badge_w = 46.0;
        let badge_gap = 6.0;
        let base_right_x = (bounds.right() - 16.0 - base_right_w).max(center_x + center_w + 8.0);
        if show_badge && base_right_x - (badge_w + badge_gap) >= center_x + center_w + 6.0 {
            let bx = base_right_x - badge_w - badge_gap;
            self.rect_ceiling_badge = RectF::new(bx, ctrl_cy - 10.0, badge_w, 20.0);
            self.rect_right = RectF::new(bx, ctrl_y, base_right_w + badge_w + badge_gap, ctrl_h);
        } else {
            self.rect_ceiling_badge = RectF::default();
            self.rect_right = RectF::new(base_right_x, ctrl_y, base_right_w, ctrl_h);
        }
        self.rect_btn_mute = RectF::new(base_right_x, ctrl_cy - 16.0, 32.0, 32.0);
        self.rect_volume = RectF::new(base_right_x + 38.0, ctrl_cy - 9.0, 90.0, 18.0);
        self.rect_vol_text = RectF::new(base_right_x + 136.0, ctrl_cy - 10.0, 36.0, 20.0);
    }

    pub fn render(&self, d2d: &mut D2DRenderer) {
        d2d.fill_rect(self.bounds, COLOR_PANEL);
        // 顶部 1px 极淡分隔线，清晰区分左侧歌词区与底栏（两者均为 #191A1D）
        d2d.fill_rect(
            RectF::new(self.bounds.x, self.bounds.y, self.bounds.w, 1.0),
            crate::ui::theme::COLOR_LINE,
        );

        // 1) 进度条
        let track_x = self.rect_progress.x;
        let usable = self.rect_progress.w.max(0.0);
        let track_y = self.rect_progress.y + (self.rect_progress.h - 3.0) * 0.5;
        let track_color = if self.has_track {
            COLOR_RAISED
        } else {
            COLOR_PANEL_ALT
        };
        d2d.fill_rounded_rect(RectF::new(track_x, track_y, usable, 3.0), 1.5, track_color);

        let ratio = if self.drag == DragMode::Progress {
            self.drag_ratio
        } else if self.duration > 0.0 {
            (self.position / self.duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill_w = usable * ratio as f32;
        if fill_w > 0.5 {
            d2d.fill_rounded_rect(RectF::new(track_x, track_y, fill_w, 3.0), 1.5, COLOR_ACCENT);
        }
        if self.has_track && (self.hover == HoverTarget::Progress || self.drag == DragMode::Progress)
        {
            d2d.fill_ellipse(
                track_x + fill_w,
                track_y + 1.5,
                5.0,
                5.0,
                COLOR_ACCENT,
            );
        }

        // 时间文字
        let display_pos = if self.drag == DragMode::Progress {
            self.drag_ratio * self.duration
        } else {
            self.position
        };
        let time_str = format!(
            "{} / {}",
            format_time_opt(display_pos, self.has_track),
            format_time_opt(self.duration, self.has_track && self.duration > 0.0)
        );
        d2d.draw_text(
            &time_str,
            self.rect_time,
            11.5,
            TextWeight::Normal,
            TextAlign::Right,
            COLOR_TEXT_FAINT,
            false,
            false,
            true,
        );

        // 2) 左侧标题 + 副标题
        if self.rect_left.w > 10.0 {
            let cy = self.rect_left.y + self.rect_left.h * 0.5;
            if self.subtitle.is_empty() {
                d2d.draw_text(
                    &self.title,
                    RectF::new(self.rect_left.x, cy - 10.0, self.rect_left.w, 20.0),
                    13.0,
                    TextWeight::Normal,
                    TextAlign::Left,
                    COLOR_TEXT,
                    false,
                    true,
                    true,
                );
            } else {
                d2d.draw_text(
                    &self.title,
                    RectF::new(self.rect_left.x, cy - 17.0, self.rect_left.w, 18.0),
                    13.0,
                    TextWeight::Normal,
                    TextAlign::Left,
                    COLOR_TEXT,
                    false,
                    true,
                    true,
                );
                d2d.draw_text(
                    &self.subtitle,
                    RectF::new(self.rect_left.x, cy + 3.0, self.rect_left.w, 16.0),
                    11.0,
                    TextWeight::Normal,
                    TextAlign::Left,
                    COLOR_TEXT_FAINT,
                    false,
                    true,
                    true,
                );
            }
        }

        // 3) 中央控制按钮
        let mode_icon = match self.mode {
            1 => icons::MODE_REPEAT_LIST,
            2 => icons::MODE_REPEAT_ONE,
            _ => icons::MODE_SEQUENTIAL,
        };
        self.draw_ghost_button(d2d, self.rect_btn_mode, HoverTarget::Mode, mode_icon, COLOR_TEXT_DIM, 1.4);
        self.draw_ghost_button(d2d, self.rect_btn_prev, HoverTarget::Prev, icons::PREV, COLOR_TEXT_DIM, 1.5);

        // 圆形主播放按钮
        let play_bg = if self.pressed == HoverTarget::Play {
            COLOR_ACCENT_PRESSED
        } else if self.hover == HoverTarget::Play {
            COLOR_ACCENT_HOVER
        } else {
            COLOR_ACCENT
        };
        let pcx = self.rect_btn_play.x + self.rect_btn_play.w * 0.5;
        let pcy = self.rect_btn_play.y + self.rect_btn_play.h * 0.5;
        d2d.fill_ellipse(pcx, pcy, 21.0, 21.0, play_bg);
        let play_icon = if self.is_playing {
            icons::PAUSE
        } else {
            icons::PLAY
        };
        // 播放三角视觉微右移 1px 居中
        let icon_x = if self.is_playing { pcx - 7.5 } else { pcx - 6.5 };
        d2d.draw_svg_icon(
            play_icon,
            RectF::new(icon_x, pcy - 7.5, 15.0, 15.0),
            Some(COLOR_WHITE),
            None,
        );

        self.draw_ghost_button(d2d, self.rect_btn_next, HoverTarget::Next, icons::NEXT, COLOR_TEXT_DIM, 1.5);

        // 4) 右侧护耳上限徽标 + 音量控制（蓝色=待命保护，琥珀色=系统音量已超限、正在反向封顶）
        if self.device_ceiling_percent < 100 && self.rect_ceiling_badge.w > 1.0 {
            let (badge_bg, badge_border, badge_fg) = if self.ceiling_active {
                let bg = if self.pressed == HoverTarget::CeilingBadge {
                    crate::ui::theme::rgba(0x47, 0x35, 0x1D, 255)
                } else if self.hover == HoverTarget::CeilingBadge {
                    crate::ui::theme::rgba(0x3B, 0x2C, 0x18, 255)
                } else {
                    crate::ui::theme::rgba(0x30, 0x24, 0x15, 255)
                };
                (
                    bg,
                    crate::ui::theme::rgba(0x7A, 0x56, 0x24, 255),
                    crate::ui::theme::rgba(0xF5, 0xB0, 0x41, 255),
                )
            } else {
                let bg = if self.pressed == HoverTarget::CeilingBadge {
                    crate::ui::theme::rgba(0x28, 0x3D, 0x56, 255)
                } else if self.hover == HoverTarget::CeilingBadge {
                    crate::ui::theme::rgba(0x21, 0x32, 0x47, 255)
                } else {
                    crate::ui::theme::rgba(0x1B, 0x26, 0x34, 255)
                };
                (bg, crate::ui::theme::rgba(0x2F, 0x4D, 0x6E, 255), COLOR_ACCENT)
            };
            d2d.fill_rounded_rect(self.rect_ceiling_badge, 10.0, badge_bg);
            d2d.draw_rounded_rect(self.rect_ceiling_badge, 10.0, badge_border, 1.0);
            let badge_text = format!("限{}%", self.device_ceiling_percent);
            d2d.draw_text(
                &badge_text,
                self.rect_ceiling_badge,
                10.5,
                TextWeight::Normal,
                TextAlign::Center,
                badge_fg,
                false,
                false,
                true,
            );
        }

        let mute_icon = if self.muted {
            icons::VOLUME_MUTE
        } else {
            icons::VOLUME_HIGH
        };
        let mute_color = if self.muted {
            COLOR_DANGER
        } else {
            COLOR_TEXT_DIM
        };
        self.draw_ghost_button(d2d, self.rect_btn_mute, HoverTarget::Mute, mute_icon, mute_color, 1.4);

        let vol_val = if self.drag == DragMode::Volume {
            self.drag_volume
        } else {
            self.volume
        };
        let vy = self.rect_volume.y + (self.rect_volume.h - 3.0) * 0.5;
        let knob_r = 4.5;
        let track_x = self.rect_volume.x + knob_r;
        let v_usable = (self.rect_volume.w - knob_r * 2.0).max(1.0);
        let fill_w = v_usable * vol_val;
        d2d.fill_rounded_rect(
            RectF::new(track_x, vy, v_usable, 3.0),
            1.5,
            COLOR_RAISED,
        );
        if fill_w > 0.5 {
            d2d.fill_rounded_rect(
                RectF::new(track_x, vy, fill_w, 3.0),
                1.5,
                COLOR_TEXT_DIM,
            );
        }
        d2d.fill_ellipse(track_x + fill_w, vy + 1.5, knob_r, knob_r, COLOR_TEXT);

        let pct = format!("{}%", (vol_val * 100.0).round() as i32);
        d2d.draw_text(
            &pct,
            self.rect_vol_text,
            11.0,
            TextWeight::Normal,
            TextAlign::Left,
            COLOR_TEXT_FAINT,
            false,
            false,
            true,
        );
    }

    fn draw_ghost_button(
        &self,
        d2d: &mut D2DRenderer,
        rect: RectF,
        target: HoverTarget,
        icon: &'static str,
        base_color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        stroke: f32,
    ) {
        let is_hover = self.hover == target;
        let is_press = self.pressed == target;
        if is_press {
            d2d.fill_rounded_rect(rect, 16.0, COLOR_ACTIVE);
        } else if is_hover {
            d2d.fill_rounded_rect(rect, 16.0, COLOR_HOVER);
        }
        let icon_color = if is_hover && target != HoverTarget::Mute {
            COLOR_TEXT
        } else {
            base_color
        };
        let ir = RectF::new(
            rect.x + (rect.w - 14.0) * 0.5,
            rect.y + (rect.h - 14.0) * 0.5,
            14.0,
            14.0,
        );
        d2d.draw_svg_icon(icon, ir, None, Some((icon_color, stroke)));
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) -> (bool, Option<BottomBarAction>) {
        if self.drag == DragMode::Progress {
            self.drag_ratio = self.progress_ratio_for_x(x);
            return (true, None);
        }
        if self.drag == DragMode::Volume {
            let usable = (self.rect_volume.w - 10.0).max(1.0);
            let vol = ((x - (self.rect_volume.x + 5.0)) / usable).clamp(0.0, 1.0);
            let changed = (vol - self.drag_volume).abs() >= 0.002;
            self.drag_volume = vol;
            return (
                true,
                if changed {
                    Some(BottomBarAction::VolumeDrag(vol))
                } else {
                    None
                },
            );
        }

        let next = self.hit_test(x, y);
        if next != self.hover {
            self.hover = next;
            return (true, None);
        }
        (false, None)
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        if self.hover != HoverTarget::None {
            self.hover = HoverTarget::None;
            return true;
        }
        false
    }

    pub fn on_mouse_down(&mut self, x: f32, y: f32) -> (bool, Option<BottomBarAction>) {
        let target = self.hit_test(x, y);
        self.pressed = target;
        match target {
            HoverTarget::Progress if self.has_track && self.duration > 0.0 => {
                self.drag = DragMode::Progress;
                self.drag_ratio = self.progress_ratio_for_x(x);
                (true, None)
            }
            HoverTarget::Volume => {
                self.drag = DragMode::Volume;
                let usable = (self.rect_volume.w - 10.0).max(1.0);
                self.drag_volume = ((x - (self.rect_volume.x + 5.0)) / usable).clamp(0.0, 1.0);
                (true, Some(BottomBarAction::VolumeSet(self.drag_volume)))
            }
            HoverTarget::None => (false, None),
            _ => (true, None),
        }
    }

    pub fn on_mouse_up(&mut self, x: f32, y: f32) -> Option<BottomBarAction> {
        if self.drag == DragMode::Progress {
            self.drag = DragMode::None;
            self.pressed = HoverTarget::None;
            let ratio = self.progress_ratio_for_x(x);
            if self.duration > 0.0 {
                return Some(BottomBarAction::Seek(ratio * self.duration));
            }
            return None;
        }
        if self.drag == DragMode::Volume {
            self.drag = DragMode::None;
            self.pressed = HoverTarget::None;
            let usable = (self.rect_volume.w - 10.0).max(1.0);
            let vol = ((x - (self.rect_volume.x + 5.0)) / usable).clamp(0.0, 1.0);
            self.drag_volume = vol;
            return Some(BottomBarAction::VolumeSet(vol));
        }

        let pressed = self.pressed;
        self.pressed = HoverTarget::None;
        let released = self.hit_test(x, y);
        if pressed == released {
            match released {
                HoverTarget::Play => Some(BottomBarAction::PlayPause),
                HoverTarget::Prev => Some(BottomBarAction::Prev),
                HoverTarget::Next => Some(BottomBarAction::Next),
                HoverTarget::Mode => Some(BottomBarAction::CycleMode),
                HoverTarget::Mute => Some(BottomBarAction::ToggleMute),
                HoverTarget::CeilingBadge => Some(BottomBarAction::OpenAudioProtection(
                    self.rect_ceiling_badge.x,
                    self.rect_ceiling_badge.y,
                )),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn on_mouse_wheel(&self, x: f32, y: f32, delta: i16) -> Option<BottomBarAction> {
        if self.rect_right.contains(x, y) {
            let step = if delta > 0 { 0.05 } else { -0.05 };
            return Some(BottomBarAction::VolumeDelta(step));
        }
        None
    }

    pub fn wants_hand_cursor(&self, x: f32, y: f32) -> bool {
        self.hit_test(x, y) != HoverTarget::None
    }

    fn hit_test(&self, x: f32, y: f32) -> HoverTarget {
        if self.rect_progress.w > 0.0
            && x >= self.rect_progress.x - 5.0
            && x <= self.rect_progress.right() + 5.0
            && y >= self.rect_progress.y
            && y <= self.rect_progress.bottom()
        {
            HoverTarget::Progress
        } else if self.rect_btn_play.contains(x, y) {
            HoverTarget::Play
        } else if self.rect_btn_prev.contains(x, y) {
            HoverTarget::Prev
        } else if self.rect_btn_next.contains(x, y) {
            HoverTarget::Next
        } else if self.rect_btn_mode.contains(x, y) {
            HoverTarget::Mode
        } else if self.rect_ceiling_badge.w > 1.0 && self.rect_ceiling_badge.contains(x, y) {
            HoverTarget::CeilingBadge
        } else if self.rect_btn_mute.contains(x, y) {
            HoverTarget::Mute
        } else if self.rect_volume.contains(x, y) {
            HoverTarget::Volume
        } else {
            HoverTarget::None
        }
    }
}

fn format_time_opt(seconds: f64, allow_zero: bool) -> String {
    if !seconds.is_finite() || seconds < 0.0 || (!allow_zero && seconds <= 0.0) {
        return "--:--".to_string();
    }
    format_seconds(seconds)
}
