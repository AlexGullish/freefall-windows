//! GDI+ painting for the drawing layer. Every shape, pill, badge, card and the
//! answer card is drawn into a 32bpp premultiplied ARGB bitmap that
//! `UpdateLayeredWindow` shows; the geometry and sizes come from the
//! OS-neutral `crate::drawlayer`, ported from Swift `DrawLayer.swift`.
//!
//! Coordinates are global physical pixels; each helper subtracts the dirty
//! region's origin `(ox, oy)` to reach bitmap pixels.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::time::Instant;

use freefall_client_core::draw::{DrawItem, DrawShape};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::GdiPlus::{
    CombineModeReplace, CompositingQualityHighQuality, DashCapRound, DashStyleCustom, FillModeWinding,
    FlushIntentionSync, FontStyleBold, FontStyleRegular, GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics,
    GpImage, GpPath, GpPen, GpSolidFill, GpStringFormat, GdipAddPathArc, GdipAddPathLine2, GdipClosePathFigure,
    GdipCreateBitmapFromScan0, GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteFont, GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath,
    GdipDeletePen, GdipDeleteStringFormat, GdipDisposeImage, GdipDrawEllipse, GdipDrawLine, GdipDrawPath, GdipDrawString,
    GdipFillEllipse, GdipFillPath, GdipFlush, GdipGetFontHeight, GdipGetImageGraphicsContext,
    GdipGraphicsClear, GdipMeasureString, GdipResetClip, GdipSetClipRectI, GdipSetCompositingQuality,
    GdipSetPenDashArray, GdipSetPenDashCap197819, GdipSetPenDashStyle, GdipSetPenLineCap197819, GdipSetPenLineJoin,
    GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdipSetStringFormatFlags, GdipSetTextRenderingHint,
    GdipStringFormatGetGenericTypographic, LineCapRound, LineJoinRound, Ok as GpOk, PixelOffsetModeHighQuality,
    PointF, RectF, SmoothingModeAntiAlias, StringFormatFlagsNoWrap, TextRenderingHintAntiAliasGridFit, UnitPixel,
};
use windows::core::PCWSTR;

use crate::drawlayer::{
    self, ApproxMeasure, AnswerBlock, FontKind, Layout, Measure, BADGE, BADGE_FONT, CARD_FONT, CARD_HEADER,
    LABEL_FONT, MARK, MARK_SPAN, TEXT_FONT,
};

// ---------------------------------------------------------------- colours

pub fn rgba(c: [u8; 4], alpha: f64) -> u32 {
    let a = ((c[3] as f64) * alpha.clamp(0.0, 1.0)).round().clamp(0.0, 255.0) as u32;
    (a << 24) | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32)
}

pub fn rgb(r: u8, g: u8, b: u8, alpha: f64) -> u32 {
    rgba([r, g, b, 255], alpha)
}

pub const WHITE: [u8; 4] = [255, 255, 255, 255];
pub const BLACK: [u8; 4] = [0, 0, 0, 255];

fn canopy(dark: bool) -> [u8; 4] {
    if dark {
        [0xFF, 0x72, 0x46, 255]
    } else {
        [0xFF, 0x62, 0x33, 255]
    }
}

fn item_color(dark: bool, item: &DrawItem) -> [u8; 4] {
    match item.spec.color.as_deref() {
        Some(_) => drawlayer::color_rgba(item.spec.color.as_deref()),
        None => canopy(dark),
    }
}

// ------------------------------------------------------------------ fonts

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FontId {
    Label = 0,
    Text = 1,
    Card = 2,
    Answer = 3,
    Badge = 4,
    Mono = 5,
    Heading = 6,
    Heading1 = 7,
    Caption = 8,
    Mark = 9,
    Small = 10,
}

impl FontId {
    fn of(kind: FontKind) -> FontId {
        match kind {
            FontKind::Label => FontId::Label,
            FontKind::Text => FontId::Text,
            FontKind::Card => FontId::Card,
            FontKind::Answer => FontId::Answer,
            FontKind::Badge => FontId::Badge,
            FontKind::Mono => FontId::Mono,
        }
    }
}

const FONT_COUNT: usize = 11;

struct Fonts {
    family_ui: *mut GpFontFamily,
    family_mono: *mut GpFontFamily,
    fonts: [*mut GpFont; FONT_COUNT],
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                if !f.is_null() {
                    let _ = GdipDeleteFont(f);
                }
            }
            if !self.family_ui.is_null() {
                let _ = GdipDeleteFontFamily(self.family_ui);
            }
            if !self.family_mono.is_null() {
                let _ = GdipDeleteFontFamily(self.family_mono);
            }
        }
    }
}

fn make_family(name: &str) -> *mut GpFontFamily {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut family: *mut GpFontFamily = null_mut();
    unsafe {
        if GdipCreateFontFamilyFromName(PCWSTR(wide.as_ptr()), null_mut(), &mut family) == GpOk {
            family
        } else {
            null_mut()
        }
    }
}

fn make_font(family: *mut GpFontFamily, size: f32, bold: bool) -> *mut GpFont {
    if family.is_null() {
        return null_mut();
    }
    let mut font: *mut GpFont = null_mut();
    let style = if bold { FontStyleBold.0 } else { FontStyleRegular.0 };
    unsafe {
        if GdipCreateFont(family, size, style, UnitPixel, &mut font) == GpOk {
            font
        } else {
            null_mut()
        }
    }
}

impl Fonts {
    fn new() -> Fonts {
        let family_ui = make_family("Segoe UI");
        let family_mono = make_family("Consolas");
        let mut fonts = [null_mut(); FONT_COUNT];
        fonts[FontId::Label as usize] = make_font(family_ui, LABEL_FONT, true);
        fonts[FontId::Text as usize] = make_font(family_ui, TEXT_FONT, true);
        fonts[FontId::Card as usize] = make_font(family_ui, CARD_FONT, false);
        fonts[FontId::Answer as usize] = make_font(family_ui, 13.0, false);
        fonts[FontId::Badge as usize] = make_font(family_ui, BADGE_FONT, true);
        fonts[FontId::Mono as usize] = make_font(family_mono, 12.0, false);
        fonts[FontId::Heading as usize] = make_font(family_ui, 13.5, true);
        fonts[FontId::Heading1 as usize] = make_font(family_ui, 15.0, true);
        fonts[FontId::Caption as usize] = make_font(family_ui, 11.0, true);
        fonts[FontId::Mark as usize] = make_font(family_ui, 9.5, true);
        fonts[FontId::Small as usize] = make_font(family_ui, 11.0, true);
        Fonts {
            family_ui,
            family_mono,
            fonts,
        }
    }

    fn font(&self, id: FontId) -> *const GpFont {
        self.fonts[id as usize]
    }
}

// --------------------------------------------------------------- renderer

type CacheKey = (String, u8, i32);

/// GDI+ fonts, a scratch graphics for measuring, and a small measurement
/// cache so a 60 Hz animation does not re-measure the same words.
pub struct Renderer {
    pub dark: bool,
    fonts: Fonts,
    measure_g: *mut GpGraphics,
    measure_bmp: *mut GpBitmap,
    typographic: *mut GpStringFormat,
    line_h: [f32; FONT_COUNT],
    cache: RefCell<HashMap<CacheKey, (f64, f64)>>,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            if !self.typographic.is_null() {
                let _ = GdipDeleteStringFormat(self.typographic);
            }
            if !self.measure_g.is_null() {
                let _ = GdipDeleteGraphics(self.measure_g);
            }
            if !self.measure_bmp.is_null() {
                let _ = GdipDisposeImage(self.measure_bmp as *mut GpImage);
            }
        }
    }
}

impl Renderer {
    pub fn new(dark: bool) -> Result<Renderer, String> {
        let fonts = Fonts::new();
        if fonts.font(FontId::Label).is_null() || fonts.font(FontId::Card).is_null() {
            return Err("drawing overlay: no Segoe UI font".into());
        }
        let mut bmp: *mut GpBitmap = null_mut();
        let mut g: *mut GpGraphics = null_mut();
        let mut fmt: *mut GpStringFormat = null_mut();
        unsafe {
            // PixelFormat32bppPARGB = 0xE200B.
            if GdipCreateBitmapFromScan0(1, 1, 4, 0xE200B, None, &mut bmp) != GpOk {
                return Err("drawing overlay: no GDI+ bitmap".into());
            }
            if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g) != GpOk {
                let _ = GdipDisposeImage(bmp as *mut GpImage);
                return Err("drawing overlay: no GDI+ graphics".into());
            }
            if GdipStringFormatGetGenericTypographic(&mut fmt) != GpOk {
                let _ = GdipDeleteGraphics(g);
                let _ = GdipDisposeImage(bmp as *mut GpImage);
                return Err("drawing overlay: no GDI+ string format".into());
            }
            let _ = GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap.0);
            let _ = GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
            let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        }
        let mut line_h = [0f32; FONT_COUNT];
        for id in 0..FONT_COUNT {
            let mut h = 0f32;
            unsafe {
                if !fonts.fonts[id].is_null() {
                    let _ = GdipGetFontHeight(fonts.fonts[id], g, &mut h);
                }
            }
            line_h[id] = if h > 0.0 { h } else { 16.0 };
        }
        Ok(Renderer {
            dark,
            fonts,
            measure_g: g,
            measure_bmp: bmp,
            typographic: fmt,
            line_h,
            cache: RefCell::new(HashMap::new()),
        })
    }

    fn line_height(&self, id: FontId) -> f32 {
        self.line_h[id as usize]
    }

    /// Width and height of one unwrapped line.
    fn raw_width(&self, text: &str, font: FontId) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let key: CacheKey = (text.to_string(), font as u8, 0);
        if let Some((w, _)) = self.cache.borrow().get(&key) {
            return *w;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let rect = RectF {
            X: 0.0,
            Y: 0.0,
            Width: 100000.0,
            Height: 100000.0,
        };
        let mut bounds = RectF::default();
        unsafe {
            let _ = GdipMeasureString(
                self.measure_g,
                PCWSTR(wide.as_ptr()),
                wide.len() as i32,
                self.fonts.font(font),
                &rect,
                self.typographic,
                &mut bounds,
                null_mut(),
                null_mut(),
            );
        }
        let w = bounds.Width.max(0.0) as f64;
        let mut c = self.cache.borrow_mut();
        if c.len() > 4096 {
            c.clear();
        }
        c.insert(key, (w, 0.0));
        w
    }

    fn space_width(&self, font: FontId) -> f64 {
        self.raw_width(" ", font)
    }

    /// Greedy word wrap to `max_width`, one entry per drawn line.
    fn wrap_lines(&self, text: &str, font: FontId, max_width: f64) -> Vec<String> {
        let mut out = Vec::new();
        let space = self.space_width(font);
        for raw in text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
            if raw.is_empty() {
                out.push(String::new());
                continue;
            }
            let mut current = String::new();
            let mut cur_w = 0.0f64;
            let mut had_word = false;
            for word in raw.split(' ').filter(|w| !w.is_empty()) {
                let ww = self.raw_width(word, font);
                if !had_word {
                    current.push_str(word);
                    cur_w = ww;
                    had_word = true;
                } else if cur_w + space + ww <= max_width {
                    current.push(' ');
                    current.push_str(word);
                    cur_w += space + ww;
                } else {
                    out.push(std::mem::take(&mut current));
                    current.push_str(word);
                    cur_w = ww;
                }
            }
            if !current.is_empty() || !had_word {
                out.push(current);
            }
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    }

    fn measure_size(&self, text: &str, font: FontId, max_width: f64) -> (f64, f64) {
        let key: CacheKey = (text.to_string(), font as u8, max_width.round() as i32);
        if let Some(v) = self.cache.borrow().get(&key) {
            return *v;
        }
        let lines = self.wrap_lines(text, font, max_width);
        let mut widest = 0.0f64;
        for l in &lines {
            widest = widest.max(self.raw_width(l, font));
        }
        let h = lines.len() as f64 * self.line_h[font as usize] as f64;
        let v = (widest.min(max_width).ceil(), h.ceil());
        let mut c = self.cache.borrow_mut();
        if c.len() > 4096 {
            c.clear();
        }
        c.insert(key, v);
        v
    }

    fn draw_line(&self, g: *mut GpGraphics, text: &str, font: FontId, x: f32, y: f32, color: u32, align: Align) {
        if text.is_empty() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let w = self.raw_width(text, font) as f32;
        let x = match align {
            Align::Near => x,
            Align::Center => x - w / 2.0,
        };
        let rect = RectF {
            X: x,
            Y: y,
            Width: w + 8.0,
            Height: self.line_h[font as usize] + 4.0,
        };
        let b = solid(color);
        if b.is_null() {
            return;
        }
        unsafe {
            let _ = GdipDrawString(
                g,
                PCWSTR(wide.as_ptr()),
                wide.len() as i32,
                self.fonts.font(font),
                &rect,
                self.typographic,
                b,
            );
            let _ = GdipDeleteBrush(b);
        }
    }

    /// Draws wrapped text starting at `(x, y)`; returns its height.
    fn draw_paragraph(
        &self,
        g: *mut GpGraphics,
        text: &str,
        font: FontId,
        x: f32,
        y: f32,
        width: f32,
        color: u32,
    ) -> f32 {
        let lines = self.wrap_lines(text, font, width as f64);
        let lh = self.line_h[font as usize];
        for (i, line) in lines.iter().enumerate() {
            self.draw_line(g, line, font, x, y + i as f32 * lh, color, Align::Near);
        }
        lines.len() as f32 * lh
    }
}

#[derive(Clone, Copy)]
enum Align {
    Near,
    Center,
}

struct GdiMeasure<'a> {
    r: &'a Renderer,
}

impl Measure for GdiMeasure<'_> {
    fn size(&self, text: &str, font: FontKind, max_width: f64) -> (f64, f64) {
        self.r.measure_size(text, FontId::of(font), max_width)
    }
}

pub fn measure_of(r: &Renderer) -> impl Measure + '_ {
    GdiMeasure { r }
}

// --------------------------------------------------------------- GDI+ bits

fn solid(color: u32) -> *mut GpBrush {
    let mut b: *mut GpSolidFill = null_mut();
    unsafe {
        if GdipCreateSolidFill(color, &mut b) == GpOk {
            b as *mut GpBrush
        } else {
            null_mut()
        }
    }
}

fn pen(color: u32, width: f32, dash: Option<&[f32]>) -> *mut GpPen {
    let mut p: *mut GpPen = null_mut();
    unsafe {
        if GdipCreatePen1(color, width.max(0.5), UnitPixel, &mut p) != GpOk {
            return null_mut();
        }
        let _ = GdipSetPenLineCap197819(p, LineCapRound, LineCapRound, DashCapRound);
        let _ = GdipSetPenLineJoin(p, LineJoinRound);
        if let Some(d) = dash {
            let _ = GdipSetPenDashStyle(p, DashStyleCustom);
            let _ = GdipSetPenDashCap197819(p, DashCapRound);
            let _ = GdipSetPenDashArray(p, d.as_ptr(), d.len() as i32);
        }
    }
    p
}

fn round_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> *mut GpPath {
    let mut p: *mut GpPath = null_mut();
    let r = radius.min(w.min(h) / 2.0).max(0.0);
    unsafe {
        if GdipCreatePath(FillModeWinding, &mut p) != GpOk {
            return null_mut();
        }
        if r <= 0.0 {
            let pts = [
                PointF { X: x, Y: y },
                PointF { X: x + w, Y: y },
                PointF { X: x + w, Y: y + h },
                PointF { X: x, Y: y + h },
            ];
            let _ = GdipAddPathLine2(p, pts.as_ptr(), 4);
            let _ = GdipClosePathFigure(p);
            return p;
        }
        let d = r * 2.0;
        let _ = GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
        let _ = GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
        let _ = GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
        let _ = GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
        let _ = GdipClosePathFigure(p);
    }
    p
}

fn fill_round_rect(g: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
    let p = round_rect_path(x, y, w, h, radius);
    let b = solid(color);
    if !p.is_null() && !b.is_null() {
        unsafe {
            let _ = GdipFillPath(g, b, p);
            let _ = GdipDeleteBrush(b);
        }
    }
    if !p.is_null() {
        unsafe {
            let _ = GdipDeletePath(p);
        }
    }
}

fn stroke_round_rect(g: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32, width: f32) {
    let p = round_rect_path(x, y, w, h, radius);
    let pn = pen(color, width, None);
    if !p.is_null() && !pn.is_null() {
        unsafe {
            let _ = GdipDrawPath(g, pn, p);
            let _ = GdipDeletePen(pn);
        }
    }
    if !p.is_null() {
        unsafe {
            let _ = GdipDeletePath(p);
        }
    }
}

fn fill_ellipse(g: *mut GpGraphics, cx: f32, cy: f32, rx: f32, ry: f32, color: u32) {
    let b = solid(color);
    if b.is_null() {
        return;
    }
    unsafe {
        let _ = GdipFillEllipse(g, b, cx - rx, cy - ry, rx * 2.0, ry * 2.0);
        let _ = GdipDeleteBrush(b);
    }
}

fn stroke_ellipse(g: *mut GpGraphics, cx: f32, cy: f32, rx: f32, ry: f32, color: u32, width: f32) {
    let pn = pen(color, width, None);
    if pn.is_null() {
        return;
    }
    unsafe {
        let _ = GdipDrawEllipse(g, pn, cx - rx, cy - ry, rx * 2.0, ry * 2.0);
        let _ = GdipDeletePen(pn);
    }
}

fn path_from_points(pts: &[(f64, f64)], ox: f64, oy: f64, closed: bool) -> *mut GpPath {
    if pts.is_empty() {
        return null_mut();
    }
    let mut local: Vec<PointF> = pts
        .iter()
        .map(|(x, y)| PointF {
            X: (*x - ox) as f32,
            Y: (*y - oy) as f32,
        })
        .collect();
    if closed && local.len() > 2 {
        let first = local[0];
        let last = *local.last().unwrap();
        if (first.X - last.X).abs() > 0.01 || (first.Y - last.Y).abs() > 0.01 {
            local.push(first);
        }
    }
    let mut p: *mut GpPath = null_mut();
    unsafe {
        if GdipCreatePath(FillModeWinding, &mut p) != GpOk {
            return null_mut();
        }
        if local.len() == 1 {
            // A single dot: a tiny closed diamond the pen rounds.
            let q = local[0];
            let d = 0.05f32;
            let ring = [
                PointF { X: q.X - d, Y: q.Y },
                PointF { X: q.X, Y: q.Y - d },
                PointF { X: q.X + d, Y: q.Y },
                PointF { X: q.X, Y: q.Y + d },
            ];
            let _ = GdipAddPathLine2(p, ring.as_ptr(), ring.len() as i32);
        } else {
            let _ = GdipAddPathLine2(p, local.as_ptr(), local.len() as i32);
        }
        if closed {
            let _ = GdipClosePathFigure(p);
        }
    }
    p
}

fn stroke_path(g: *mut GpGraphics, p: *mut GpPath, color: u32, width: f32, dash: Option<&[f32]>) {
    if p.is_null() {
        return;
    }
    let pn = pen(color, width, dash);
    if pn.is_null() {
        return;
    }
    unsafe {
        let _ = GdipDrawPath(g, pn, p);
        let _ = GdipDeletePen(pn);
    }
}

fn fill_path(g: *mut GpGraphics, p: *mut GpPath, color: u32) {
    if p.is_null() {
        return;
    }
    let b = solid(color);
    if b.is_null() {
        return;
    }
    unsafe {
        let _ = GdipFillPath(g, b, p);
        let _ = GdipDeleteBrush(b);
    }
}

// ---------------------------------------------------------------- painting

/// Paints every drawing that touches `bounds` (one display, global points)
/// into `g`, shifted by `origin` (the dirty region's top-left).
#[allow(clippy::too_many_arguments)]
pub fn paint(
    r: &Renderer,
    g: *mut GpGraphics,
    items: &[DrawItem],
    layout: &Layout,
    hover: Option<usize>,
    bounds: [f64; 4],
    pointer: (f64, f64),
    origin: (f64, f64),
    now: Instant,
) {
    let m = measure_of(r);
    let (ox, oy) = origin;
    unsafe {
        let _ = GdipGraphicsClear(g, 0x00000000);
        let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let _ = GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
        let _ = GdipSetCompositingQuality(g, CompositingQualityHighQuality);
        let _ = GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
    }
    // Non-cards first, then connectors and cards on top (Swift DrawLayerContent).
    for (i, item) in items.iter().enumerate() {
        if drawlayer::is_card(item) || !drawlayer::touches(item, bounds, pointer) {
            continue;
        }
        draw_item(r, &m, g, item, bounds, hover == Some(i), ox, oy, now);
    }
    for (i, item) in items.iter().enumerate() {
        if !drawlayer::is_card(item) || !drawlayer::touches(item, bounds, pointer) {
            continue;
        }
        let Some(card) = layout.cards.get(&i).copied() else {
            continue;
        };
        if item.spec.element.is_some() || !item.spec.nums.is_empty() {
            connector(r, g, item, card, ox, oy, now);
        }
        let alpha = drawlayer::opacity(item, now);
        if alpha <= 0.001 {
            continue;
        }
        if item.spec.shape == DrawShape::Answer {
            draw_answer_card(r, &m, g, card, item, alpha, ox, oy);
        } else {
            draw_note_card(r, &m, g, card, item, alpha, ox, oy);
        }
    }
    unsafe {
        let _ = GdipFlush(g, FlushIntentionSync);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_item(
    r: &Renderer,
    m: &dyn Measure,
    g: *mut GpGraphics,
    item: &DrawItem,
    bounds: [f64; 4],
    hover: bool,
    ox: f64,
    oy: f64,
    now: Instant,
) {
    let alpha = drawlayer::opacity(item, now);
    if alpha <= 0.001 {
        return;
    }
    let k = drawlayer::progress(item, now);
    let color = item_color(r.dark, item);
    let w = drawlayer::line_width(&item.spec) as f32;
    match item.spec.shape {
        DrawShape::Step => {
            badge(r, m, g, item, k, bounds, ox, oy, alpha);
        }
        DrawShape::Label => {
            let text = item.spec.text.as_deref().unwrap_or("");
            pill(r, m, g, text, item.spec.icon.as_deref(), item.place.anchor, color, alpha, ox, oy);
        }
        DrawShape::Text => {
            let text = item.spec.text.as_deref().unwrap_or("");
            text_shape(r, g, text, item.place.anchor, color, alpha, ox, oy);
        }
        _ => {
            let Some(full) = drawlayer::item_path(item) else {
                if hover && !drawlayer::is_card(item) {
                    close_button(r, g, item, alpha, ox, oy);
                }
                return;
            };
            let closed = matches!(item.spec.shape, DrawShape::Box | DrawShape::Highlight | DrawShape::Circle | DrawShape::Ellipse);
            let pts = if k < 1.0 {
                drawlayer::trim_polyline(&full, k)
            } else {
                full.clone()
            };
            let p = path_from_points(&pts, ox, oy, closed && k >= 1.0);
            if item.spec.shape == DrawShape::Marker {
                stroke_path(g, p, rgba(color, 0.38 * alpha), w, None);
            } else {
                // Soft glow: concentric wide translucent strokes in place of a blur.
                stroke_path(g, p, rgba(color, 0.07 * alpha), w + 10.0, None);
                stroke_path(g, p, rgba(color, 0.12 * alpha), w + 6.5, None);
                stroke_path(g, p, rgba(color, 0.18 * alpha), w + 3.5, None);
                // Dark halo for light backgrounds, then the ink.
                stroke_path(g, p, rgba(BLACK, 0.28 * alpha), w + 2.5, None);
                stroke_path(g, p, rgba(color, alpha), w, None);
                if matches!(item.spec.shape, DrawShape::Box | DrawShape::Highlight) && k >= 1.0 {
                    let fillp = path_from_points(&full, ox, oy, true);
                    fill_path(g, fillp, rgba(color, 0.08 * alpha));
                    if !fillp.is_null() {
                        unsafe {
                            let _ = GdipDeletePath(fillp);
                        }
                    }
                }
                if item.spec.shape == DrawShape::Arrow
                    && k > 0.8
                    && let (Some(&a), Some(&b)) = (item.place.points.first(), item.place.points.last())
                {
                    let ha = alpha * ((k - 0.8) / 0.2).min(1.0);
                    arrow_head(r, g, a, b, item.spec.straight, w, color, ha, ox, oy);
                }
                if let Some(label) = item.spec.text.as_deref().filter(|t| !t.is_empty())
                    && k > 0.6
                {
                    let la = alpha * ((k - 0.6) / 0.4).min(1.0);
                    let at = drawlayer::label_anchor(item, drawlayer::label_size(label, None, m), Some(bounds));
                    pill(r, m, g, label, None, at, color, la, ox, oy);
                }
            }
            if !p.is_null() {
                unsafe {
                    let _ = GdipDeletePath(p);
                }
            }
        }
    }
    if hover && !drawlayer::is_card(item) {
        close_button(r, g, item, alpha, ox, oy);
    }
}

fn pill(
    r: &Renderer,
    m: &dyn Measure,
    g: *mut GpGraphics,
    text: &str,
    icon: Option<&str>,
    at: (f64, f64),
    color: [u8; 4],
    alpha: f64,
    ox: f64,
    oy: f64,
) {
    if text.is_empty() {
        return;
    }
    let rect = drawlayer::label_rect(text, icon, at, m);
    let (x, y, w, h) = ((rect[0] - ox) as f32, (rect[1] - oy) as f32, rect[2] as f32, rect[3] as f32);
    let radius = h / 2.0;
    // A soft shadow without a blur: two low-alpha copies under the pill.
    fill_round_rect(g, x, y + 3.0, w, h, radius, rgba(BLACK, 0.10 * alpha));
    fill_round_rect(g, x, y + 1.5, w, h, radius, rgba(BLACK, 0.12 * alpha));
    fill_round_rect(g, x, y, w, h, radius, rgba(color, alpha));
    stroke_round_rect(g, x, y, w, h, radius, rgba(WHITE, 0.85 * alpha), 1.0);
    let mid_y = y + h / 2.0;
    let mut cx = x + 8.0;
    mark(r, g, cx + (MARK as f32) / 2.0, mid_y, rgba(WHITE, alpha), rgba(color, alpha), ox, oy);
    cx += MARK_SPAN as f32 + 2.0;
    if icon.is_some() {
        // No SF Symbols on Windows: a small rounded glyph box in the reserved slot.
        let s = 12.0;
        let bx = cx + 1.0;
        let by = mid_y - s / 2.0;
        fill_round_rect(g, bx, by, s, s, 3.0, rgba(WHITE, 0.9 * alpha));
        fill_ellipse(g, bx + s / 2.0, by + s / 2.0, 2.2, 2.2, rgba(color, alpha));
        cx += 18.0;
    }
    let lh = r.line_height(FontId::Label);
    r.draw_line(
        g,
        text,
        FontId::Label,
        cx,
        mid_y - lh / 2.0,
        rgba(WHITE, alpha),
        Align::Near,
    );
}

fn mark(r: &Renderer, g: *mut GpGraphics, cx: f32, cy: f32, disc: u32, ink: u32, ox: f64, oy: f64) {
    let _ = (ox, oy);
    fill_ellipse(g, cx, cy, (MARK as f32) / 2.0, (MARK as f32) / 2.0, disc);
    let lh = r.line_height(FontId::Mark);
    r.draw_line(g, "F", FontId::Mark, cx, cy - lh / 2.0 - 0.5, ink, Align::Center);
}

fn text_shape(
    r: &Renderer,
    g: *mut GpGraphics,
    text: &str,
    at: (f64, f64),
    color: [u8; 4],
    alpha: f64,
    ox: f64,
    oy: f64,
) {
    let px = (at.0 - ox) as f32;
    let py = (at.1 - oy) as f32;
    mark(r, g, px + (MARK as f32) / 2.0, py, rgba(color, alpha), rgba(WHITE, alpha), ox, oy);
    let lh = r.line_height(FontId::Text);
    let ty = py - lh / 2.0;
    // Shadow then ink.
    r.draw_line(g, text, FontId::Text, px + MARK_SPAN as f32, ty + 1.0, rgba(BLACK, 0.45 * alpha), Align::Near);
    r.draw_line(g, text, FontId::Text, px + MARK_SPAN as f32, ty, rgba(color, alpha), Align::Near);
}

#[allow(clippy::too_many_arguments)]
fn badge(
    r: &Renderer,
    m: &dyn Measure,
    g: *mut GpGraphics,
    item: &DrawItem,
    k: f64,
    bounds: [f64; 4],
    ox: f64,
    oy: f64,
    alpha: f64,
) {
    let p = item.place.anchor;
    let s = if k < 0.7 {
        0.6 + 0.48 * k / 0.7
    } else {
        1.08 - 0.08 * (k - 0.7) / 0.3
    };
    let d = (BADGE * s) as f32;
    let cx = (p.0 - ox) as f32;
    let cy = (p.1 - oy) as f32;
    let color = item_color(r.dark, item);
    fill_ellipse(g, cx, cy + 3.0, d / 2.0, d / 2.0, rgba(BLACK, 0.12 * alpha));
    fill_ellipse(g, cx, cy + 1.5, d / 2.0, d / 2.0, rgba(BLACK, 0.12 * alpha));
    fill_ellipse(g, cx, cy, d / 2.0, d / 2.0, rgba(color, alpha));
    stroke_ellipse(g, cx, cy, d / 2.0, d / 2.0, rgba(WHITE, alpha), 2.0);
    let n = item.spec.step.unwrap_or(1).to_string();
    let lh = r.line_height(FontId::Badge);
    r.draw_line(g, &n, FontId::Badge, cx, cy - lh / 2.0, rgba(WHITE, alpha), Align::Center);
    if let Some(label) = item.spec.text.as_deref().filter(|t| !t.is_empty())
        && k > 0.5
    {
        let mut at = drawlayer::label_anchor(item, drawlayer::label_size(label, None, m), Some(bounds));
        if item.spec.icon.is_some() {
            at.0 += 9.0;
        }
        pill(r, m, g, label, item.spec.icon.as_deref(), at, color, alpha, ox, oy);
    }
}

#[allow(clippy::too_many_arguments)]
fn arrow_head(
    r: &Renderer,
    g: *mut GpGraphics,
    a: (f64, f64),
    b: (f64, f64),
    straight: bool,
    width: f32,
    color: [u8; 4],
    alpha: f64,
    ox: f64,
    oy: f64,
) {
    let control = drawlayer::arrow_control(a, b, straight);
    let angle = drawlayer::head_angle(a, b, control);
    let size = 11.0 + width as f64 * 1.6;
    let (l, rr) = drawlayer::head_corners(b, angle, size);
    let pts = [
        PointF { X: (b.0 - ox) as f32, Y: (b.1 - oy) as f32 },
        PointF { X: (l.0 - ox) as f32, Y: (l.1 - oy) as f32 },
        PointF { X: (rr.0 - ox) as f32, Y: (rr.1 - oy) as f32 },
    ];
    let mut p: *mut GpPath = null_mut();
    unsafe {
        if GdipCreatePath(FillModeWinding, &mut p) != GpOk {
            return;
        }
        let _ = GdipAddPathLine2(p, pts.as_ptr(), 3);
        let _ = GdipClosePathFigure(p);
    }
    stroke_path(g, p, rgba(BLACK, 0.28 * alpha), 2.5, None);
    fill_path(g, p, rgba(color, alpha));
    let _ = r;
    if !p.is_null() {
        unsafe {
            let _ = GdipDeletePath(p);
        }
    }
}

fn close_button(r: &Renderer, g: *mut GpGraphics, item: &DrawItem, alpha: f64, ox: f64, oy: f64) {
    let cr = drawlayer::close_rect(item);
    let (x, y, w, h) = ((cr[0] - ox) as f32, (cr[1] - oy) as f32, cr[2] as f32, cr[3] as f32);
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    let rad = w.min(h) / 2.0;
    let surface = if r.dark { [0x2A, 0x2D, 0x36, 255] } else { [0xFF, 0xFF, 0xFF, 255] };
    fill_ellipse(g, cx, cy + 2.0, rad, rad, rgba(BLACK, 0.10 * alpha));
    fill_ellipse(g, cx, cy, rad, rad, rgba(surface, 0.95 * alpha));
    stroke_ellipse(g, cx, cy, rad, rad, rgba(if r.dark { WHITE } else { BLACK }, 0.15 * alpha), 0.5);
    let ink = if r.dark { WHITE } else { [0x15, 0x17, 0x1C, 255] };
    let i = 5.5f32.min(rad * 0.6);
    let pn = pen(rgba(ink, 0.8 * alpha), 1.6, None);
    if !pn.is_null() {
        unsafe {
            let _ = GdipDrawLine(g, pn, x + i, y + i, x + w - i, y + h - i);
            let _ = GdipDrawLine(g, pn, x + w - i, y + i, x + i, y + h - i);
            let _ = GdipDeletePen(pn);
        }
    }
}

// ------------------------------------------------------------------ cards

fn card_shadow(g: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, radius: f32, alpha: f64) {
    fill_round_rect(g, x, y + 5.0, w, h, radius, rgba(BLACK, 0.10 * alpha));
    fill_round_rect(g, x, y + 2.0, w, h, radius, rgba(BLACK, 0.08 * alpha));
}

fn card_surface(r: &Renderer, g: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, radius: f32, alpha: f64) {
    let surface = if r.dark { [0x1D, 0x1F, 0x26, 255] } else { [255, 255, 255, 255] };
    let ink = if r.dark { [0xF3, 0xF4, 0xF7, 255] } else { [0x15, 0x17, 0x1C, 255] };
    card_shadow(g, x, y, w, h, radius, alpha);
    fill_round_rect(g, x, y, w, h, radius, rgba(surface, 0.97 * alpha));
    let hair = if r.dark { rgba(WHITE, 0.09 * alpha) } else { rgba(ink, 0.10 * alpha) };
    stroke_round_rect(g, x, y, w, h, radius, hair, 0.5);
}

fn ink_color(r: &Renderer) -> [u8; 4] {
    if r.dark { [0xF3, 0xF4, 0xF7, 255] } else { [0x15, 0x17, 0x1C, 255] }
}

fn ink2_color(r: &Renderer) -> [u8; 4] {
    if r.dark { [0xA4, 0xA9, 0xB5, 255] } else { [0x5A, 0x60, 0x6C, 255] }
}

fn sunken_color(r: &Renderer) -> [u8; 4] {
    if r.dark { [0x15, 0x17, 0x1C, 255] } else { [0xF2, 0xF3, 0xF5, 255] }
}

#[allow(clippy::too_many_arguments)]
fn draw_note_card(
    r: &Renderer,
    m: &dyn Measure,
    g: *mut GpGraphics,
    rect: [f64; 4],
    item: &DrawItem,
    alpha: f64,
    ox: f64,
    oy: f64,
) {
    let (x, y, w, h) = ((rect[0] - ox) as f32, (rect[1] - oy) as f32, rect[2] as f32, rect[3] as f32);
    card_surface(r, g, x, y, w, h, 10.0, alpha);
    let accent = item_color(r.dark, item);
    // Left accent bar.
    fill_round_rect(g, x + 4.0, y + 8.0, 3.0, (h - 16.0).max(0.0), 2.0, rgba(accent, alpha));
    // Header: icon and "Freefall".
    let icon_y = y + 11.0 + (CARD_HEADER as f32 - 4.0) / 2.0;
    fill_ellipse(g, x + 14.0 + 5.5, icon_y, 5.0, 5.0, rgba(accent, alpha));
    let cap_lh = r.line_height(FontId::Caption);
    r.draw_line(
        g,
        "Freefall",
        FontId::Caption,
        x + 14.0 + 11.0 + 5.0,
        icon_y - cap_lh / 2.0,
        rgba(ink2_color(r), alpha),
        Align::Near,
    );
    // Body text.
    let text = item.spec.text.as_deref().unwrap_or("");
    let body_x = x + 14.0;
    let body_y = y + 11.0 + (CARD_HEADER as f32 - 4.0) + 4.0;
    let body_w = w - 28.0;
    let _ = m;
    r.draw_paragraph(g, text, FontId::Card, body_x, body_y, body_w, rgba(ink_color(r), alpha));
}

#[allow(clippy::too_many_arguments)]
fn draw_answer_card(
    r: &Renderer,
    m: &dyn Measure,
    g: *mut GpGraphics,
    rect: [f64; 4],
    item: &DrawItem,
    alpha: f64,
    ox: f64,
    oy: f64,
) {
    let (x, y, w, h) = ((rect[0] - ox) as f32, (rect[1] - oy) as f32, rect[2] as f32, rect[3] as f32);
    card_surface(r, g, x, y, w, h, 14.0, alpha);
    let accent = item_color(r.dark, item);
    let ink = ink_color(r);
    let ink2 = ink2_color(r);
    // Header row: icon, "Freefall", Copy and close capsules.
    let header_mid = y + 10.0 + 11.0;
    fill_ellipse(g, x + 14.0 + 6.0, header_mid, 5.5, 5.5, rgba(accent, alpha));
    let cap_lh = r.line_height(FontId::Caption);
    r.draw_line(
        g,
        "Freefall",
        FontId::Caption,
        x + 14.0 + 12.0 + 6.0,
        header_mid - cap_lh / 2.0,
        rgba(ink2, alpha),
        Align::Near,
    );
    let copy = drawlayer::answer_copy_rect(rect);
    let close = drawlayer::answer_close_rect(rect);
    let (cpx, cpy, cpw, cph) = ((copy[0] - ox) as f32, (copy[1] - oy) as f32, copy[2] as f32, copy[3] as f32);
    fill_round_rect(g, cpx, cpy, cpw, cph, cph / 2.0, rgba(ink, 0.06 * alpha));
    r.draw_line(
        g,
        "Copy",
        FontId::Caption,
        cpx + cpw / 2.0,
        cpy + cph / 2.0 - cap_lh / 2.0,
        rgba(ink2, alpha),
        Align::Center,
    );
    let (clx, cly, clw, clh) = ((close[0] - ox) as f32, (close[1] - oy) as f32, close[2] as f32, close[3] as f32);
    fill_round_rect(g, clx, cly, clw, clh, clh / 2.0, rgba(ink, 0.06 * alpha));
    let pn = pen(rgba(ink2, 0.9 * alpha), 1.6, None);
    if !pn.is_null() {
        let i = 7.0f32;
        unsafe {
            let _ = GdipDrawLine(g, pn, clx + i, cly + i, clx + clw - i, cly + clh - i);
            let _ = GdipDrawLine(g, pn, clx + clw - i, cly + i, clx + i, cly + clh - i);
            let _ = GdipDeletePen(pn);
        }
    }
    // Body blocks, clipped to the card so a long answer never spills out.
    let text = item.spec.text.as_deref().unwrap_or("");
    let blocks = drawlayer::answer_blocks(text);
    let body_x = x + 14.0;
    let body_w = w - 28.0;
    let body_top = y + 10.0 + 22.0 + 4.0;
    let clip_bottom = y + h - 8.0;
    let clip = RECT {
        left: x as i32,
        top: body_top as i32,
        right: (x + w) as i32,
        bottom: clip_bottom.max(body_top + 1.0) as i32,
    };
    unsafe {
        let _ = GdipSetClipRectI(
            g,
            clip.left,
            clip.top,
            clip.right - clip.left,
            clip.bottom - clip.top,
            CombineModeReplace,
        );
    }
    let mut by = body_top;
    let gap = 8.0f32;
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            by += gap;
        }
        match block {
            AnswerBlock::Heading { level, text } => {
                let font = if *level == 1 { FontId::Heading1 } else { FontId::Heading };
                by += 2.0;
                let plain = drawlayer::plain_inline(text);
                let (_, bh) = r.measure_size(&plain, font, body_w as f64);
                r.draw_paragraph(g, &plain, font, body_x, by, body_w, rgba(ink, alpha));
                by += bh as f32;
            }
            AnswerBlock::Paragraph(t) => {
                let plain = drawlayer::plain_inline(t);
                let bh = r.draw_paragraph(g, &plain, FontId::Answer, body_x, by, body_w, rgba(ink, alpha));
                by += bh;
            }
            AnswerBlock::Bullet(t) => {
                let plain = drawlayer::plain_inline(t);
                let lh = r.line_height(FontId::Answer);
                fill_ellipse(g, body_x + 2.5, by + lh * 0.55, 2.5, 2.5, rgba(accent, alpha));
                let bh = r.draw_paragraph(
                    g,
                    &plain,
                    FontId::Answer,
                    body_x + 12.0,
                    by,
                    body_w - 12.0,
                    rgba(ink, alpha),
                );
                by += bh;
            }
            AnswerBlock::Numbered { n, text } => {
                let plain = drawlayer::plain_inline(text);
                fill_ellipse(g, body_x + 9.0, by + 9.0, 9.0, 9.0, rgba(accent, alpha));
                let small_lh = r.line_height(FontId::Small);
                let num = n.to_string();
                r.draw_line(
                    g,
                    &num,
                    FontId::Small,
                    body_x + 9.0,
                    by + 9.0 - small_lh / 2.0,
                    rgba(WHITE, alpha),
                    Align::Center,
                );
                let bh = r.draw_paragraph(
                    g,
                    &plain,
                    FontId::Answer,
                    body_x + 25.0,
                    by,
                    body_w - 25.0,
                    rgba(ink, alpha),
                );
                by += bh.max(18.0);
            }
            AnswerBlock::Code(t) => {
                let inner_w = body_w - 16.0;
                let (_, th) = r.measure_size(t, FontId::Mono, inner_w as f64);
                let box_h = th as f32 + 16.0;
                fill_round_rect(g, body_x, by, body_w, box_h, 6.0, rgba(sunken_color(r), alpha));
                r.draw_paragraph(g, t, FontId::Mono, body_x + 8.0, by + 8.0, inner_w, rgba(ink, alpha));
                by += box_h;
            }
            AnswerBlock::Rule => {
                let hair = if r.dark { rgba(WHITE, 0.09 * alpha) } else { rgba(ink, 0.10 * alpha) };
                let pn = pen(hair, 1.0, None);
                if !pn.is_null() {
                    unsafe {
                        let _ = GdipDrawLine(g, pn, body_x, by + 0.5, body_x + body_w, by + 0.5);
                        let _ = GdipDeletePen(pn);
                    }
                }
                by += 1.0;
            }
        }
    }
    unsafe {
        let _ = GdipResetClip(g);
    }
    let _ = m;
}

fn connector(r: &Renderer, g: *mut GpGraphics, item: &DrawItem, card: [f64; 4], ox: f64, oy: f64, now: Instant) {
    let target = if item.on_element {
        item.place.rect
    } else {
        [item.place.anchor.0, item.place.anchor.1, 0.0, 0.0]
    };
    let target_center = (target[0] + target[2] / 2.0, target[1] + target[3] / 2.0);
    let card_center = (card[0] + card[2] / 2.0, card[1] + card[3] / 2.0);
    let from = drawlayer::edge_point(card, target_center, card_center);
    let expanded = [target[0] - 4.0, target[1] - 4.0, target[2] + 8.0, target[3] + 8.0];
    let to = drawlayer::edge_point(expanded, from, target_center);
    let dist = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
    if dist <= 12.0 {
        return;
    }
    let alpha = drawlayer::opacity(item, now) * 0.8;
    let color = item_color(r.dark, item);
    let pn = pen(rgba(color, alpha), 1.5, Some(&[4.0 / 1.5, 4.0 / 1.5]));
    if !pn.is_null() {
        unsafe {
            let _ = GdipDrawLine(
                g,
                pn,
                (from.0 - ox) as f32,
                (from.1 - oy) as f32,
                (to.0 - ox) as f32,
                (to.1 - oy) as f32,
            );
            let _ = GdipDeletePen(pn);
        }
    }
    fill_ellipse(g, (to.0 - ox) as f32, (to.1 - oy) as f32, 3.0, 3.0, rgba(color, alpha));
}

/// Placeholder measurement used before GDI+ exists (tests).
pub fn _approx() -> ApproxMeasure {
    ApproxMeasure
}
