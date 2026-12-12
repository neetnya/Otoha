use std::time::{Duration, Instant};

use crate::lyrics::document::LyricsDocument;
use crate::ui::d2d::{D2DRenderer, TextAlign, TextWeight};
use crate::ui::theme::{RectF, COLOR_ACCENT, COLOR_PANEL, COLOR_TEXT, COLOR_TEXT_DIM, COLOR_TEXT_FAINT};

const H_PADDING: f32 = 28.0;
const LINE_MARGIN_Y: f32 = 7.0;
const ANIM_DURATION_SECS: f32 = 0.26;

#[derive(Debug, Clone)]
struct MeasuredLine {
    y: f32,
    h: f32,
}

/// 嵌入式歌词面板：当前行高亮放大（19pt SemiBold #4FA3FF）、立方缓动自动居中、点击跳转、手动滚动暂停跟随 3 秒。
pub struct LyricsPane {
    pub bounds: RectF,
    doc: Option<LyricsDocument>,
    current_index: Option<usize>,
    hovered_index: Option<usize>,

    lines_layout: Vec<MeasuredLine>,
    /// 缓存所有行的普通态行高，切行高亮时只测量新当前行 1 次，避免全量重测整首词
    normal_heights: Vec<f32>,
    content_height: f32,
    full_layout_dirty: bool,
    highlight_layout_dirty: bool,
    last_layout_width: f32,

    scroll_offset: f32,
    anim_from: f32,
    anim_to: f32,
    anim_start: Option<Instant>,

    user_scrolling_until: Option<Instant>,
}

impl LyricsPane {
    pub fn new() -> Self {
        Self {
            bounds: RectF::default(),
            doc: None,
            current_index: None,
            hovered_index: None,
            lines_layout: Vec::new(),
            normal_heights: Vec::new(),
            content_height: 0.0,
            full_layout_dirty: true,
            highlight_layout_dirty: true,
            last_layout_width: 0.0,
            scroll_offset: 0.0,
            anim_from: 0.0,
            anim_to: 0.0,
            anim_start: None,
            user_scrolling_until: None,
        }
    }

    pub fn set_bounds(&mut self, bounds: RectF) {
        if (self.bounds.w - bounds.w).abs() > 0.5 {
            self.full_layout_dirty = true;
            self.highlight_layout_dirty = true;
        } else if (self.bounds.h - bounds.h).abs() > 0.5 {
            self.highlight_layout_dirty = true;
        }
        self.bounds = bounds;
    }

    pub fn set_lyrics(&mut self, doc: Option<LyricsDocument>) {
        self.doc = doc;
        self.current_index = None;
        self.hovered_index = None;
        self.scroll_offset = 0.0;
        self.anim_start = None;
        self.user_scrolling_until = None;
        self.full_layout_dirty = true;
        self.highlight_layout_dirty = true;
    }

    #[allow(dead_code)]
    pub fn clear_highlight(&mut self) {
        if self.current_index.is_some() {
            self.current_index = None;
            self.highlight_layout_dirty = true;
        }
    }

    pub fn update_position(&mut self, seconds: f64) -> bool {
        let Some(ref doc) = self.doc else {
            return false;
        };
        if doc.is_empty() || !doc.is_synced {
            return false;
        }
        let next = doc.index_at(seconds);
        if next == self.current_index {
            return false;
        }
        self.current_index = next;
        self.highlight_layout_dirty = true;
        true
    }

    /// 由 120ms 播放定时器检查手动滚动 3 秒冷却是否到期，避免在等待期间 60fps 空转。
    pub fn check_scroll_resume(&mut self) -> bool {
        if let Some(until) = self.user_scrolling_until {
            if Instant::now() >= until {
                self.user_scrolling_until = None;
                if let Some(idx) = self.current_index {
                    self.start_center_animation(idx);
                    return true;
                }
            }
        }
        false
    }

    /// 动画步进（仅在 260ms 缓动滚动期间以 60fps 调用），返回是否需要重绘。
    pub fn tick_animation(&mut self) -> bool {
        let mut dirty = self.check_scroll_resume();

        if let Some(start) = self.anim_start {
            let t = (start.elapsed().as_secs_f32() / ANIM_DURATION_SECS).clamp(0.0, 1.0);
            // Cubic EaseOut: 1 - (1 - t)^3
            let eased = 1.0 - (1.0 - t).powi(3);
            self.scroll_offset = self.anim_from + (self.anim_to - self.anim_from) * eased;
            if t >= 1.0 {
                self.scroll_offset = self.anim_to;
                self.anim_start = None;
            }
            dirty = true;
        }

        dirty
    }

    pub fn is_animating(&self) -> bool {
        self.anim_start.is_some()
    }

    fn ensure_layout(&mut self, d2d: &mut D2DRenderer) {
        let width_changed = (self.last_layout_width - self.bounds.w).abs() >= 0.5;
        if !self.full_layout_dirty && !self.highlight_layout_dirty && !width_changed {
            return;
        }

        let Some(ref doc) = self.doc else {
            self.full_layout_dirty = false;
            self.highlight_layout_dirty = false;
            self.normal_heights.clear();
            self.lines_layout.clear();
            self.content_height = 0.0;
            return;
        };
        if doc.is_empty() {
            self.full_layout_dirty = false;
            self.highlight_layout_dirty = false;
            self.normal_heights.clear();
            self.lines_layout.clear();
            self.content_height = 0.0;
            return;
        }

        let text_w = (self.bounds.w - H_PADDING * 2.0).max(40.0);

        if self.full_layout_dirty || width_changed || self.normal_heights.len() != doc.lines.len() {
            self.last_layout_width = self.bounds.w;
            self.normal_heights.clear();
            self.normal_heights.reserve(doc.lines.len());
            for line in &doc.lines {
                let (_, h) = d2d.measure_text(&line.text, 15.0, TextWeight::Normal, text_w, true);
                self.normal_heights.push(h.max(24.0));
            }
            self.full_layout_dirty = false;
        }
        self.highlight_layout_dirty = false;

        let cur_h = self.current_index.and_then(|idx| {
            doc.lines.get(idx).map(|line| {
                let (_, h) = d2d.measure_text(&line.text, 19.0, TextWeight::SemiBold, text_w, true);
                h.max(28.0)
            })
        });

        let top_pad = if doc.is_synced {
            (self.bounds.h * 0.5 - 20.0).max(24.0)
        } else {
            24.0
        };
        let bottom_pad = if doc.is_synced { top_pad } else { 40.0 };

        self.lines_layout.clear();
        self.lines_layout.reserve(self.normal_heights.len());
        let mut y = top_pad;
        for (i, &nh) in self.normal_heights.iter().enumerate() {
            let line_h = if self.current_index == Some(i) {
                cur_h.unwrap_or(nh)
            } else {
                nh
            };
            y += LINE_MARGIN_Y;
            self.lines_layout.push(MeasuredLine { y, h: line_h });
            y += line_h + LINE_MARGIN_Y;
        }
        self.content_height = y + bottom_pad;

        let max_scroll = self.max_scroll();
        self.scroll_offset = self.scroll_offset.clamp(0.0, max_scroll);

        if doc.is_synced && self.user_scrolling_until.is_none() {
            if let Some(idx) = self.current_index {
                self.start_center_animation(idx);
            }
        }
    }

    fn start_center_animation(&mut self, index: usize) {
        let Some(m) = self.lines_layout.get(index) else {
            return;
        };
        let center_y = m.y + m.h * 0.5;
        let target = (center_y - self.bounds.h * 0.5).clamp(0.0, self.max_scroll());
        if (target - self.scroll_offset).abs() < 1.0 {
            self.scroll_offset = target;
            self.anim_start = None;
            return;
        }
        self.anim_from = self.scroll_offset;
        self.anim_to = target;
        self.anim_start = Some(Instant::now());
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height - self.bounds.h).max(0.0)
    }

    pub fn render(&mut self, d2d: &mut D2DRenderer) {
        if self.bounds.w <= 1.0 || self.bounds.h <= 1.0 {
            return;
        }

        d2d.fill_rect(self.bounds, COLOR_PANEL);
        self.ensure_layout(d2d);

        let Some(ref doc) = self.doc else {
            d2d.draw_text(
                "暂无歌词",
                self.bounds,
                13.0,
                TextWeight::Normal,
                TextAlign::Center,
                COLOR_TEXT_FAINT,
                false,
                false,
                true,
            );
            return;
        };
        if doc.is_empty() {
            d2d.draw_text(
                "暂无歌词",
                self.bounds,
                13.0,
                TextWeight::Normal,
                TextAlign::Center,
                COLOR_TEXT_FAINT,
                false,
                false,
                true,
            );
            return;
        }

        d2d.push_clip(self.bounds);

        let text_x = self.bounds.x + H_PADDING;
        let text_w = (self.bounds.w - H_PADDING * 2.0).max(40.0);
        let view_top = self.scroll_offset;
        let view_bottom = self.scroll_offset + self.bounds.h;

        for (i, line) in doc.lines.iter().enumerate() {
            let Some(m) = self.lines_layout.get(i) else {
                break;
            };
            if m.y + m.h < view_top {
                continue;
            }
            if m.y > view_bottom {
                break;
            }

            let is_cur = self.current_index == Some(i);
            let is_near = self
                .current_index
                .map(|c| c.abs_diff(i) == 1)
                .unwrap_or(false);
            let is_hover = doc.is_synced && self.hovered_index == Some(i);

            let (font_size, weight, color) = if is_cur {
                (19.0, TextWeight::SemiBold, COLOR_ACCENT)
            } else if is_hover {
                (15.0, TextWeight::Normal, COLOR_TEXT)
            } else if is_near {
                (15.0, TextWeight::Normal, crate::ui::theme::rgb(0xB4, 0xB9, 0xBF))
            } else {
                (15.0, TextWeight::Normal, COLOR_TEXT_DIM)
            };

            let draw_rect = RectF::new(text_x, self.bounds.y + m.y - self.scroll_offset, text_w, m.h);
            d2d.draw_text(
                &line.text,
                draw_rect,
                font_size,
                weight,
                TextAlign::Center,
                color,
                true,
                false,
                true,
            );
        }

        d2d.pop_clip();
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let next = self.hit_line(x, y);
        if next != self.hovered_index {
            self.hovered_index = next;
            return true;
        }
        false
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        if self.hovered_index.is_some() {
            self.hovered_index = None;
            return true;
        }
        false
    }

    /// 点击某句同步歌词返回对应时间戳（秒）。
    pub fn on_click(&self, x: f32, y: f32) -> Option<f64> {
        let doc = self.doc.as_ref()?;
        if !doc.is_synced {
            return None;
        }
        let idx = self.hit_line(x, y)?;
        doc.lines.get(idx).map(|l| l.time)
    }

    pub fn on_mouse_wheel(&mut self, delta: i16) -> bool {
        if self.max_scroll() <= 0.0 {
            return false;
        }
        self.anim_start = None;
        let step = -(delta as f32 / 120.0) * 56.0;
        self.scroll_offset = (self.scroll_offset + step).clamp(0.0, self.max_scroll());
        self.user_scrolling_until = Some(Instant::now() + Duration::from_secs(3));
        true
    }

    pub fn wants_hand_cursor(&self, x: f32, y: f32) -> bool {
        self.doc.as_ref().map(|d| d.is_synced).unwrap_or(false) && self.hit_line(x, y).is_some()
    }

    fn hit_line(&self, x: f32, y: f32) -> Option<usize> {
        if !self.bounds.contains(x, y) {
            return None;
        }
        let content_y = y - self.bounds.y + self.scroll_offset;
        for (i, m) in self.lines_layout.iter().enumerate() {
            if content_y >= m.y - LINE_MARGIN_Y && content_y <= m.y + m.h + LINE_MARGIN_Y {
                return Some(i);
            }
        }
        None
    }
}
