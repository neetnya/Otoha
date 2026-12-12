use std::collections::HashMap;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1PathGeometry,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::native::win32::to_wide;
use crate::ui::theme::{RectF, FONT_FAMILY_UI};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(dead_code)]
pub enum TextWeight {
    Normal,
    SemiBold,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u32,
    weight: TextWeight,
    align: TextAlign,
    wrap: bool,
    ellipsis: bool,
    v_center: bool,
}

/// 封装 Direct2D / DirectWrite 工厂、主窗口 HwndRenderTarget、文本格式缓存与 SVG 路径几何缓存。
pub struct D2DRenderer {
    pub d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
    pub round_stroke: ID2D1StrokeStyle,
    hwnd: HWND,
    target: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    text_formats: HashMap<TextFormatKey, IDWriteTextFormat>,
    path_cache: HashMap<&'static str, (ID2D1PathGeometry, D2D_RECT_F)>,
    utf16_scratch: Vec<u16>,
}

impl D2DRenderer {
    pub fn new(hwnd: HWND) -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory 失败: {e}"))?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory 失败: {e}"))?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                ..Default::default()
            };
            let round_stroke = d2d_factory
                .CreateStrokeStyle(&stroke_props, None)
                .map_err(|e| format!("CreateStrokeStyle 失败: {e}"))?;

            Ok(Self {
                d2d_factory,
                dwrite_factory,
                round_stroke,
                hwnd,
                target: None,
                brush: None,
                text_formats: HashMap::new(),
                path_cache: HashMap::new(),
                utf16_scratch: Vec::with_capacity(256),
            })
        }
    }

    pub fn ensure_target(&mut self, width_px: u32, height_px: u32, dpi: f32) -> Result<(), String> {
        if self.target.is_none() {
            unsafe {
                let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    ..Default::default()
                };
                let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: D2D_SIZE_U {
                        width: width_px.max(1),
                        height: height_px.max(1),
                    },
                    presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                };
                let rt = self
                    .d2d_factory
                    .CreateHwndRenderTarget(&rt_props, &hwnd_props)
                    .map_err(|e| format!("CreateHwndRenderTarget 失败: {e}"))?;
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);

                let brush = rt
                    .CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)
                    .map_err(|e| format!("CreateSolidColorBrush 失败: {e}"))?;

                self.target = Some(rt);
                self.brush = Some(brush);
            }
        }
        Ok(())
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32) {
        if let Some(ref rt) = self.target {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U {
                    width: width_px.max(1),
                    height: height_px.max(1),
                });
            }
        }
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        if let Some(ref rt) = self.target {
            unsafe {
                rt.SetDpi(dpi, dpi);
            }
        }
    }

    pub fn discard_target(&mut self) {
        self.brush = None;
        self.target = None;
    }

    pub fn begin_draw(&self) {
        if let Some(ref rt) = self.target {
            unsafe {
                rt.BeginDraw();
                rt.SetTransform(&identity_matrix());
            }
        }
    }

    /// 结束绘制；如果设备丢失（D2DERR_RECREATE_TARGET）返回 true 提示重建。
    pub fn end_draw(&mut self) -> bool {
        if let Some(ref rt) = self.target {
            let res = unsafe { rt.EndDraw(None, None) };
            if res.is_err() {
                self.discard_target();
                return true;
            }
        }
        false
    }

    pub fn clear(&self, color: D2D1_COLOR_F) {
        if let Some(ref rt) = self.target {
            unsafe {
                rt.Clear(Some(&color));
            }
        }
    }

    pub fn push_clip(&self, rect: RectF) {
        if let Some(ref rt) = self.target {
            unsafe {
                rt.PushAxisAlignedClip(&rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        }
    }

    pub fn pop_clip(&self) {
        if let Some(ref rt) = self.target {
            unsafe {
                rt.PopAxisAlignedClip();
            }
        }
    }

    fn set_brush_color(&self, color: D2D1_COLOR_F) -> Option<&ID2D1SolidColorBrush> {
        let brush = self.brush.as_ref()?;
        unsafe {
            brush.SetColor(&color);
        }
        Some(brush)
    }

    pub fn fill_rect(&self, rect: RectF, color: D2D1_COLOR_F) {
        if let (Some(rt), Some(brush)) = (&self.target, self.set_brush_color(color)) {
            unsafe {
                rt.FillRectangle(&rect.to_d2d(), brush);
            }
        }
    }

    pub fn draw_rect(&self, rect: RectF, color: D2D1_COLOR_F, stroke_width: f32) {
        if let (Some(rt), Some(brush)) = (&self.target, self.set_brush_color(color)) {
            unsafe {
                rt.DrawRectangle(&rect.to_d2d(), brush, stroke_width, None);
            }
        }
    }

    pub fn fill_rounded_rect(&self, rect: RectF, radius: f32, color: D2D1_COLOR_F) {
        if let (Some(rt), Some(brush)) = (&self.target, self.set_brush_color(color)) {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect.to_d2d(),
                radiusX: radius,
                radiusY: radius,
            };
            unsafe {
                rt.FillRoundedRectangle(&rr, brush);
            }
        }
    }

    pub fn draw_rounded_rect(
        &self,
        rect: RectF,
        radius: f32,
        color: D2D1_COLOR_F,
        stroke_width: f32,
    ) {
        if let (Some(rt), Some(brush)) = (&self.target, self.set_brush_color(color)) {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect.to_d2d(),
                radiusX: radius,
                radiusY: radius,
            };
            unsafe {
                rt.DrawRoundedRectangle(&rr, brush, stroke_width, None);
            }
        }
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, color: D2D1_COLOR_F) {
        if let (Some(rt), Some(brush)) = (&self.target, self.set_brush_color(color)) {
            let e = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            unsafe {
                rt.FillEllipse(&e, brush);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        text: &str,
        rect: RectF,
        font_size: f32,
        weight: TextWeight,
        align: TextAlign,
        color: D2D1_COLOR_F,
        wrap: bool,
        ellipsis: bool,
        v_center: bool,
    ) {
        if text.is_empty() || rect.w <= 0.5 || rect.h <= 0.5 {
            return;
        }
        let fmt = self.get_text_format(font_size, weight, align, wrap, ellipsis, v_center);
        self.utf16_scratch.clear();
        self.utf16_scratch.extend(text.encode_utf16());
        let brush = self.set_brush_color(color);
        if let (Some(rt), Some(brush)) = (&self.target, brush) {
            unsafe {
                rt.DrawText(
                    &self.utf16_scratch,
                    &fmt,
                    &rect.to_d2d(),
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }

    pub fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: TextWeight,
        max_width: f32,
        wrap: bool,
    ) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, font_size * 1.4);
        }
        let fmt = self.get_text_format(font_size, weight, TextAlign::Left, wrap, false, false);
        self.utf16_scratch.clear();
        self.utf16_scratch.extend(text.encode_utf16());
        unsafe {
            let Ok(layout): Result<IDWriteTextLayout, _> = self.dwrite_factory.CreateTextLayout(
                &self.utf16_scratch,
                &fmt,
                max_width.max(1.0),
                10_000.0,
            ) else {
                return (0.0, font_size * 1.4);
            };
            let mut metrics = Default::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                (metrics.widthIncludingTrailingWhitespace, metrics.height)
            } else {
                (0.0, font_size * 1.4)
            }
        }
    }

    pub fn get_text_format(
        &mut self,
        font_size: f32,
        weight: TextWeight,
        align: TextAlign,
        wrap: bool,
        ellipsis: bool,
        v_center: bool,
    ) -> IDWriteTextFormat {
        let key = TextFormatKey {
            size_tenths: (font_size * 10.0).round() as u32,
            weight,
            align,
            wrap,
            ellipsis,
            v_center,
        };
        if let Some(existing) = self.text_formats.get(&key) {
            return existing.clone();
        }

        let family = to_wide(FONT_FAMILY_UI);
        let locale = to_wide("zh-CN");
        let dw_weight: DWRITE_FONT_WEIGHT = match weight {
            TextWeight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
            TextWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            TextWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };
        let dw_align: DWRITE_TEXT_ALIGNMENT = match align {
            TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        let dw_para: DWRITE_PARAGRAPH_ALIGNMENT = if v_center {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        };

        unsafe {
            let fmt = self
                .dwrite_factory
                .CreateTextFormat(
                    PCWSTR(family.as_ptr()),
                    None,
                    dw_weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font_size,
                    PCWSTR(locale.as_ptr()),
                )
                .expect("CreateTextFormat failed");
            let _ = fmt.SetTextAlignment(dw_align);
            let _ = fmt.SetParagraphAlignment(dw_para);
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });

            if ellipsis {
                if let Ok(sign) = self.dwrite_factory.CreateEllipsisTrimmingSign(&fmt) {
                    let trim = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trim, &sign);
                }
            }

            self.text_formats.insert(key, fmt.clone());
            fmt
        }
    }

    /// 按 Uniform 缩放将 SVG 路径数据绘制到指定矩形内（居中对齐）。
    pub fn draw_svg_icon(
        &mut self,
        path_data: &'static str,
        bounds: RectF,
        fill: Option<D2D1_COLOR_F>,
        stroke: Option<(D2D1_COLOR_F, f32)>,
    ) {
        let stroke_w = stroke.map(|(_, t)| t).unwrap_or(0.0);
        let (geom, raw_rect) = match self.get_or_parse_path(path_data, stroke_w) {
            Some(v) => v,
            None => return,
        };

        let gw = (raw_rect.right - raw_rect.left).max(0.01);
        let gh = (raw_rect.bottom - raw_rect.top).max(0.01);
        let scale = (bounds.w / gw).min(bounds.h / gh);
        let cx_src = (raw_rect.left + raw_rect.right) * 0.5;
        let cy_src = (raw_rect.top + raw_rect.bottom) * 0.5;
        let cx_dst = bounds.x + bounds.w * 0.5;
        let cy_dst = bounds.y + bounds.h * 0.5;
        let offset_x = cx_dst - cx_src * scale;
        let offset_y = cy_dst - cy_src * scale;

        let transform = Matrix3x2 {
            M11: scale,
            M12: 0.0,
            M21: 0.0,
            M22: scale,
            M31: offset_x,
            M32: offset_y,
        };

        let Some(rt) = self.target.as_ref() else {
            return;
        };

        unsafe {
            rt.SetTransform(&transform);
            if let Some(fc) = fill {
                if let Some(brush) = self.set_brush_color(fc) {
                    rt.FillGeometry(&geom, brush, None);
                }
            }
            if let Some((sc, thickness)) = stroke {
                if let Some(brush) = self.set_brush_color(sc) {
                    // 线条粗细按缩放反算，确保图标在不同大小下线宽一致
                    rt.DrawGeometry(
                        &geom,
                        brush,
                        (thickness / scale).max(0.5),
                        &self.round_stroke,
                    );
                }
            }
            rt.SetTransform(&identity_matrix());
        }
    }

    fn get_or_parse_path(
        &mut self,
        data: &'static str,
        stroke_width: f32,
    ) -> Option<(ID2D1PathGeometry, D2D_RECT_F)> {
        if let Some(cached) = self.path_cache.get(data) {
            return Some((cached.0.clone(), cached.1));
        }
        let geom = build_path_geometry(&self.d2d_factory, data)?;
        let bounds = unsafe {
            let b = if stroke_width > 0.0 {
                geom.GetWidenedBounds(stroke_width, &self.round_stroke, None, 0.25)
                    .or_else(|_| geom.GetBounds(None))
                    .ok()?
            } else {
                geom.GetBounds(None).ok()?
            };
            if !b.left.is_finite() || !b.right.is_finite() || b.right < b.left {
                return None;
            }
            b
        };
        self.path_cache.insert(data, (geom.clone(), bounds));
        Some((geom, bounds))
    }
}

pub fn identity_matrix() -> Matrix3x2 {
    Matrix3x2::identity()
}

/// 轻量 SVG 路径解析器（支持 M / L / H / V / A / Z，覆盖 Icons 中的全部 21 个矢量图标）。
pub fn build_path_geometry(factory: &ID2D1Factory, data: &str) -> Option<ID2D1PathGeometry> {
    unsafe {
        let geom = factory.CreatePathGeometry().ok()?;
        let sink = geom.Open().ok()?;

        let tokens = tokenize_svg(data);
        let mut i = 0usize;
        let mut cmd = ' ';
        let mut cur_x = 0.0f32;
        let mut cur_y = 0.0f32;
        let mut in_figure = false;

        while i < tokens.len() {
            let tok = tokens[i].as_str();
            if tok.len() == 1 && tok.as_bytes()[0].is_ascii_alphabetic() {
                cmd = tok.chars().next().unwrap();
                i += 1;
                if cmd == 'Z' || cmd == 'z' {
                    if in_figure {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        in_figure = false;
                    }
                    continue;
                }
            }

            match cmd {
                'M' => {
                    if in_figure {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                    let x = next_f32(&tokens, &mut i)?;
                    let y = next_f32(&tokens, &mut i)?;
                    cur_x = x;
                    cur_y = y;
                    // Direct2D 中 D2D1_FIGURE_BEGIN_HOLLOW 会导致 GetBounds 返回空/反转矩形，
                    // 统一使用 FILLED（仅在 fill.is_some() 时才调用 FillGeometry，不影响纯描边图标）。
                    sink.BeginFigure(D2D_POINT_2F { x, y }, D2D1_FIGURE_BEGIN_FILLED);
                    in_figure = true;
                    cmd = 'L';
                }
                'L' => {
                    let x = next_f32(&tokens, &mut i)?;
                    let y = next_f32(&tokens, &mut i)?;
                    cur_x = x;
                    cur_y = y;
                    sink.AddLine(D2D_POINT_2F { x, y });
                }
                'H' => {
                    let x = next_f32(&tokens, &mut i)?;
                    cur_x = x;
                    sink.AddLine(D2D_POINT_2F { x: cur_x, y: cur_y });
                }
                'V' => {
                    let y = next_f32(&tokens, &mut i)?;
                    cur_y = y;
                    sink.AddLine(D2D_POINT_2F { x: cur_x, y: cur_y });
                }
                'A' => {
                    let rx = next_f32(&tokens, &mut i)?;
                    let ry = next_f32(&tokens, &mut i)?;
                    let rot = next_f32(&tokens, &mut i)?;
                    let large = next_f32(&tokens, &mut i)? != 0.0;
                    let sweep = next_f32(&tokens, &mut i)? != 0.0;
                    let x = next_f32(&tokens, &mut i)?;
                    let y = next_f32(&tokens, &mut i)?;
                    cur_x = x;
                    cur_y = y;
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: D2D_POINT_2F { x, y },
                        size: D2D_SIZE_F {
                            width: rx,
                            height: ry,
                        },
                        rotationAngle: rot,
                        sweepDirection: if sweep {
                            D2D1_SWEEP_DIRECTION_CLOCKWISE
                        } else {
                            D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                        },
                        arcSize: if large {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    });
                }
                _ => {
                    i += 1;
                }
            }
        }

        if in_figure {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close().ok()?;
        let _ = Interface::as_raw(&geom);
        Some(geom)
    }
}

fn next_f32(tokens: &[String], idx: &mut usize) -> Option<f32> {
    if *idx >= tokens.len() {
        return None;
    }
    let val = tokens[*idx].parse::<f32>().ok()?;
    *idx += 1;
    Some(val)
}

fn tokenize_svg(data: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();

    for ch in data.chars() {
        if ch.is_ascii_alphabetic() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(ch.to_string());
        } else if ch == ',' || ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else if ch == '-' && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur.push(ch);
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
