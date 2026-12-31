//! The drawing layer's geometry, layout and hit testing, OS-neutral so it is
//! tested on any OS (the Windows overlay only draws what this computes).
//! A port of Swift `DrawLayer.swift` (`DrawMetrics`, `DrawHitTest`,
//! `DrawGeometry` paths) with the same sizes, so a click lands on what is
//! drawn.

use std::collections::HashMap;
use std::time::Instant;

use freefall_client_core::draw::{DrawItem, DrawShape, DrawSpec, FADE_IN, FADE_OUT};

pub const LABEL_FONT: f32 = 12.5;
pub const TEXT_FONT: f32 = 15.0;
pub const CARD_FONT: f32 = 12.5;
pub const ANSWER_FONT: f32 = 13.0;
pub const BADGE_FONT: f32 = 13.0;
pub const BADGE: f64 = 26.0;
pub const CLOSE: f64 = 18.0;
pub const CARD_WIDTH: f64 = 260.0;
pub const ANSWER_WIDTH: f64 = 380.0;
pub const ANSWER_MAX_HEIGHT: f64 = 420.0;
pub const MARK: f64 = 14.0;
pub const MARK_SPAN: f64 = 18.0;
pub const CARD_HEADER: f64 = 20.0;

/// The palette a `color=` option or bare name resolves to (Swift `DrawColor`).
pub fn color_rgba(name: Option<&str>) -> [u8; 4] {
    let s = name.map(|s| s.to_ascii_lowercase());
    let named = |v: u32| -> [u8; 4] {
        [
            ((v >> 16) & 0xFF) as u8,
            ((v >> 8) & 0xFF) as u8,
            (v & 0xFF) as u8,
            255,
        ]
    };
    let Some(s) = s.as_deref() else {
        // Theme.Palette.canopy (light).
        return named(0xFF6233);
    };
    let v = match s {
        "red" => Some(0xFF3B30),
        "orange" => Some(0xFF9500),
        "yellow" => Some(0xFFCC00),
        "green" => Some(0x34C759),
        "mint" => Some(0x00C7BE),
        "teal" => Some(0x30B0C7),
        "cyan" => Some(0x32ADE6),
        "blue" => Some(0x007AFF),
        "indigo" => Some(0x5856D6),
        "purple" => Some(0xAF52DE),
        "pink" => Some(0xFF2D55),
        "brown" => Some(0xA2845E),
        "gray" => Some(0x8E8E93),
        "white" => Some(0xFFFFFF),
        "black" => Some(0x000000),
        _ => None,
    };
    if let Some(v) = v {
        return named(v);
    }
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6
            && let Ok(v) = u32::from_str_radix(hex, 16)
        {
            return named(v);
        }
        if hex.len() == 8
            && let Ok(v) = u32::from_str_radix(hex, 16)
        {
            let mut c = named(v >> 8);
            c[3] = (v & 0xFF) as u8;
            return c;
        }
    }
    named(0xFF6233)
}

pub fn line_width(spec: &DrawSpec) -> f64 {
    if let Some(w) = spec.width {
        return w as f64;
    }
    match spec.shape {
        DrawShape::Marker => 16.0,
        DrawShape::Arrow | DrawShape::Stroke | DrawShape::Pen => 3.5,
        _ => 3.0,
    }
}

/// 0...1 fade in/out (`DrawItem.opacity(at:)`).
pub fn opacity(item: &DrawItem, now: Instant) -> f64 {
    let t = now.saturating_duration_since(item.start).as_secs_f64();
    let in_k = (t / FADE_IN).clamp(0.0, 1.0);
    let out_k = match item.until {
        None => 1.0,
        Some(until) => {
            let left = until.saturating_duration_since(now).as_secs_f64() + FADE_OUT;
            (left / FADE_OUT).clamp(0.0, 1.0)
        }
    };
    in_k * out_k
}

/// 0...1 draw-on progress (`DrawItem.progress(at:)`): linear for ink, an
/// ease-out for the rest.
pub fn progress(item: &DrawItem, now: Instant) -> f64 {
    if item.draw_time <= 0.0 {
        return 1.0;
    }
    let u = (now.saturating_duration_since(item.start).as_secs_f64() / item.draw_time).clamp(0.0, 1.0);
    if item.spec.shape.is_ink() || item.spec.shape == DrawShape::Stroke {
        u
    } else {
        1.0 - (1.0 - u).powi(3)
    }
}

/// True while any drawing is still fading, drawing in or fading out, so the
/// overlay knows to re-render on its next tick.
pub fn animating(items: &[DrawItem], now: Instant) -> bool {
    items.iter().any(|it| {
        let age = now.saturating_duration_since(it.start).as_secs_f64();
        if age < FADE_IN || age < it.draw_time {
            return true;
        }
        match it.until {
            Some(until) => now < until + std::time::Duration::from_secs_f64(FADE_OUT),
            None => false,
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontKind {
    Label,
    Text,
    Card,
    Answer,
    Badge,
    Mono,
}

/// Measures text the way the renderer will draw it.
pub trait Measure {
    fn size(&self, text: &str, font: FontKind, max_width: f64) -> (f64, f64);
}

/// A rough measurement for tests and for a platform without a font backend.
pub struct ApproxMeasure;

impl Measure for ApproxMeasure {
    fn size(&self, text: &str, font: FontKind, max_width: f64) -> (f64, f64) {
        let em = match font {
            FontKind::Label | FontKind::Card => 12.5,
            FontKind::Text => 15.0,
            FontKind::Answer => 13.0,
            FontKind::Badge => 13.0,
            FontKind::Mono => 12.0,
        };
        let char_w = em * 0.56;
        let line_h = em * 1.25;
        let mut lines = 0.0f64;
        let mut widest = 0.0f64;
        for raw in text.replace("\r\n", "\n").split('\n') {
            let mut col = 0.0;
            let mut n = 0.0;
            if raw.is_empty() {
                lines += 1.0;
                continue;
            }
            for word in raw.split(' ') {
                let w = word.chars().count() as f64 * char_w;
                if col > 0.0 && col + char_w + w > max_width {
                    widest = widest.max(col);
                    lines += 1.0;
                    col = w;
                    n = 1.0;
                } else {
                    col += if n > 0.0 { char_w + w } else { w };
                    n += word.chars().count() as f64;
                }
            }
            widest = widest.max(col);
            lines += 1.0;
        }
        (widest.min(max_width).ceil(), (lines.max(1.0) * line_h).ceil())
    }
}

pub fn label_size(text: &str, icon: Option<&str>, m: &dyn Measure) -> (f64, f64) {
    let t = m.size(text, FontKind::Label, 280.0);
    let w = t.0 + 20.0 + MARK_SPAN + if icon.is_some() { 18.0 } else { 0.0 };
    let h = 22.0f64.max(t.1 + 8.0);
    (w, h)
}

pub fn label_rect(text: &str, icon: Option<&str>, at: (f64, f64), m: &dyn Measure) -> [f64; 4] {
    let (w, h) = label_size(text, icon, m);
    [at.0 - w / 2.0, at.1, w, h]
}

/// Where a shape's label pill goes (`DrawMetrics.labelAnchor`).
pub fn label_anchor(item: &DrawItem, label_size: (f64, f64), bounds: Option<[f64; 4]>) -> (f64, f64) {
    let p = &item.place;
    let (w, h) = label_size;
    match item.spec.shape {
        DrawShape::Arrow | DrawShape::Line => {
            let a = p.points.first().copied().unwrap_or(p.anchor);
            let b = p.points.last().copied().unwrap_or(p.anchor);
            let up = a.1 <= b.1;
            (a.0, if up { a.1 - h - 8.0 } else { a.1 + 8.0 })
        }
        DrawShape::Step => {
            let left = (p.anchor.0 - BADGE / 2.0 - 6.0 - w / 2.0, p.anchor.1 - h / 2.0);
            if bounds.is_none_or(|b| left.0 - w / 2.0 >= b[0] + 8.0) {
                left
            } else {
                (p.anchor.0 + BADGE / 2.0 + 6.0 + w / 2.0, p.anchor.1 - h / 2.0)
            }
        }
        _ => {
            let [x, y, rw, rh] = p.rect;
            let side = (x + rw + 10.0 + w / 2.0, y + rh / 2.0 - h / 2.0);
            if bounds.is_none_or(|b| side.0 + w / 2.0 <= b[0] + b[2] - 8.0) {
                return side;
            }
            let below = (x + rw / 2.0, y + rh + 8.0);
            if let Some(b) = bounds
                && below.1 + h + 8.0 > b[1] + b[3]
            {
                return (x + rw / 2.0, y - h - 8.0);
            }
            below
        }
    }
}

pub fn card_size(text: &str, m: &dyn Measure) -> (f64, f64) {
    let extra = 36.0;
    let t = m.size(text, FontKind::Card, CARD_WIDTH - extra);
    ((CARD_WIDTH + 20.0).min(120.0f64.max(t.0 + extra)), t.1 + 22.0 + CARD_HEADER)
}

pub fn answer_estimate(text: &str, m: &dyn Measure) -> (f64, f64) {
    let t = m.size(text, FontKind::Answer, ANSWER_WIDTH - 28.0);
    let newlines = text.chars().filter(|c| *c == '\n').count() as f64;
    (ANSWER_WIDTH, ANSWER_MAX_HEIGHT.min(t.1 + 60.0 + 8.0 * newlines))
}

fn rect_contains([x, y, w, h]: [f64; 4], p: (f64, f64)) -> bool {
    p.0 >= x && p.0 <= x + w && p.1 >= y && p.1 <= y + h
}

/// Keep a `size` box near `anchor` inside `bounds` (Swift
/// `OverlayGeometry.placeCard`).
pub fn place_card(
    size: (f64, f64),
    near: Option<[f64; 4]>,
    pointer: (f64, f64),
    bounds: [f64; 4],
    margin: f64,
    top_inset: f64,
) -> [f64; 4] {
    let area = [
        bounds[0] + margin,
        bounds[1] + top_inset,
        bounds[2] - 2.0 * margin,
        bounds[3] - top_inset - margin,
    ];
    let mut r = if let Some(a) = near {
        let right = [a[0] + a[2] + 14.0, a[1], size.0, size.1];
        let left = [a[0] - 14.0 - size.0, a[1], size.0, size.1];
        let below = [a[0], a[1] + a[3] + 14.0, size.0, size.1];
        [right, left, below]
            .into_iter()
            .find(|c| {
                rect_contains(area, (c[0], c[1])) && rect_contains(area, (c[0] + c[2], c[1]))
            })
            .unwrap_or(right)
    } else {
        let _ = pointer;
        [area[0] + area[2] - size.0, area[1], size.0, size.1]
    };
    r[0] = r[0].clamp(area[0], (area[0] + area[2] - size.0).max(area[0]));
    let max_y = (area[1] + area[3] - size.1).max(area[1]);
    r[1] = r[1].clamp(area[1], max_y);
    r
}

pub fn card_rect(
    item: &DrawItem,
    bounds: [f64; 4],
    pointer: (f64, f64),
    m: &dyn Measure,
) -> [f64; 4] {
    let text = item.spec.text.as_deref().unwrap_or("");
    if item.spec.shape == DrawShape::Answer {
        let size = answer_estimate(text, m);
        let target = if item.spec.nums.is_empty() && item.spec.element.is_none() {
            None
        } else if item.on_element {
            Some(item.place.rect)
        } else {
            Some([item.place.anchor.0, item.place.anchor.1, 0.0, 0.0])
        };
        return place_card(size, target, pointer, bounds, 16.0, 40.0);
    }
    let size = card_size(text, m);
    let a = item.place.anchor;
    place_card(
        size,
        Some([a.0 - 1.0, a.1 - 1.0, 2.0, 2.0]),
        pointer,
        bounds,
        8.0,
        8.0,
    )
}

pub fn close_rect(item: &DrawItem) -> [f64; 4] {
    let p = &item.place;
    let corner = match item.spec.shape {
        DrawShape::Arrow | DrawShape::Line => p.points.first().copied().unwrap_or(p.anchor),
        DrawShape::Step | DrawShape::Label | DrawShape::Text => (p.anchor.0 + 14.0, p.anchor.1 - 14.0),
        _ => (p.rect[0] + p.rect[2], p.rect[1]),
    };
    [
        corner.0 - CLOSE / 2.0,
        corner.1 - CLOSE / 2.0,
        CLOSE,
        CLOSE,
    ]
}

pub fn is_card(item: &DrawItem) -> bool {
    matches!(item.spec.shape, DrawShape::Card | DrawShape::Answer)
}

/// The answer card's Copy and close capsules in its header (Swift
/// `AnswerCard`: 22 pt high, 14 pt from the card edge, top 10 pt).
pub fn answer_close_rect(card: [f64; 4]) -> [f64; 4] {
    [card[0] + card[2] - 14.0 - 22.0, card[1] + 10.0, 22.0, 22.0]
}

pub fn answer_copy_rect(card: [f64; 4]) -> [f64; 4] {
    let close = answer_close_rect(card);
    [close[0] - 6.0 - 54.0, card[1] + 10.0, 54.0, 22.0]
}

fn inset([x, y, w, h]: [f64; 4], dx: f64, dy: f64) -> [f64; 4] {
    [x - dx, y - dy, w + 2.0 * dx, h + 2.0 * dy]
}

fn point_in([x, y, w, h]: [f64; 4], p: (f64, f64)) -> bool {
    p.0 >= x && p.0 <= x + w && p.1 >= y && p.1 <= y + h
}

fn inset_contains(r: [f64; 4], dx: f64, p: (f64, f64)) -> bool {
    point_in(inset(r, dx, dx), p)
}

// ------------------------------------------------------------------- paths

/// Flattened path points of a shape in global points (Swift `DrawItem.path`),
/// ready to trim, stroke and hit-test. Closed shapes repeat the first point.
pub fn item_path(item: &DrawItem) -> Option<Vec<(f64, f64)>> {
    let p = &item.place;
    match item.spec.shape {
        DrawShape::Box | DrawShape::Highlight => {
            let [x, y, w, h] = p.rect;
            let r = 8.0f64.min(w.min(h) / 3.0).max(0.0);
            let mut out = Vec::new();
            let corners = [
                (x + w - r, y + r, -std::f64::consts::FRAC_PI_2), // top-right, start at top edge
                (x + w - r, y + h - r, 0.0),
                (x + r, y + h - r, std::f64::consts::FRAC_PI_2),
                (x + r, y + r, std::f64::consts::PI),
            ];
            out.push((x + r, y));
            out.push((x + w - r, y));
            for (cx, cy, start) in corners {
                for i in 1..=8 {
                    let a = start + std::f64::consts::FRAC_PI_2 * (i as f64 / 8.0);
                    out.push((cx + r * a.cos(), cy + r * a.sin()));
                }
            }
            out.push((x + r, y));
            Some(out)
        }
        DrawShape::Circle | DrawShape::Ellipse => {
            let [x, y, w, h] = p.rect;
            let (cx, cy, rx, ry) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
            let n = 72;
            let mut out = Vec::with_capacity(n + 1);
            for i in 0..=n {
                let a = -std::f64::consts::FRAC_PI_2 + 2.0 * std::f64::consts::PI * (i as f64 / n as f64);
                out.push((cx + rx * a.cos(), cy + ry * a.sin()));
            }
            Some(out)
        }
        DrawShape::Line => {
            let a = *p.points.first()?;
            let b = *p.points.last()?;
            Some(vec![a, b])
        }
        DrawShape::Arrow => {
            let a = *p.points.first()?;
            let b = *p.points.last()?;
            if let Some(c) = arrow_control(a, b, item.spec.straight) {
                let mut out = Vec::with_capacity(25);
                for i in 0..=24 {
                    let t = i as f64 / 24.0;
                    let u = 1.0 - t;
                    out.push((
                        u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
                        u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
                    ));
                }
                Some(out)
            } else {
                Some(vec![a, b])
            }
        }
        DrawShape::Stroke | DrawShape::Pen | DrawShape::Marker => {
            let pts = &p.points;
            let first = *pts.first()?;
            if pts.len() < 2 {
                return Some(vec![first]);
            }
            let mut out = vec![first];
            for i in 0..pts.len() - 1 {
                let p0 = pts[i.saturating_sub(1)];
                let p1 = pts[i];
                let p2 = pts[i + 1];
                let p3 = pts[(i + 2).min(pts.len() - 1)];
                let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
                let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
                for step in 1..=10 {
                    let t = step as f64 / 10.0;
                    let u = 1.0 - t;
                    out.push((
                        u * u * u * p1.0 + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * p2.0,
                        u * u * u * p1.1 + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * p2.1,
                    ));
                }
            }
            Some(out)
        }
        _ => None,
    }
}

pub fn polyline_length(pts: &[(f64, f64)]) -> f64 {
    pts.windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .sum()
}

/// The first `k` (0...1) of a polyline by length (`Path.trimmedPath`).
pub fn trim_polyline(pts: &[(f64, f64)], k: f64) -> Vec<(f64, f64)> {
    let Some(&first) = pts.first() else {
        return Vec::new();
    };
    if k >= 1.0 || pts.len() < 2 {
        return pts.to_vec();
    }
    if k <= 0.0 {
        return vec![first];
    }
    let total = polyline_length(pts);
    if total <= 0.0 {
        return vec![first];
    }
    let mut left = k * total;
    let mut out = vec![first];
    for w in pts.windows(2) {
        let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        if left <= d {
            let f = if d == 0.0 { 0.0 } else { left / d };
            out.push((w[0].0 + (w[1].0 - w[0].0) * f, w[0].1 + (w[1].1 - w[0].1) * f));
            return out;
        }
        out.push(w[1]);
        left -= d;
    }
    out
}

/// Distance from `p` to a polyline, for the hit band.
pub fn distance_to_polyline(p: (f64, f64), pts: &[(f64, f64)]) -> f64 {
    let mut best = f64::INFINITY;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 == 0.0 {
            0.0
        } else {
            (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
        };
        let q = (a.0 + dx * t, a.1 + dy * t);
        best = best.min(((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt());
    }
    if pts.len() == 1 {
        best = ((p.0 - pts[0].0).powi(2) + (p.1 - pts[0].1).powi(2)).sqrt();
    }
    best
}

pub fn arrow_control(a: (f64, f64), b: (f64, f64), straight: bool) -> Option<(f64, f64)> {
    if straight {
        return None;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let d = (dx * dx + dy * dy).sqrt();
    if d <= 1.0 {
        return None;
    }
    let mut n = (-dy / d, dx / d);
    if n.1 > 0.0 || (n.1 == 0.0 && n.0 > 0.0) {
        n = (-n.0, -n.1);
    }
    let bend = (d * 0.2).min(80.0);
    Some(((a.0 + b.0) / 2.0 + n.0 * bend, (a.1 + b.1) / 2.0 + n.1 * bend))
}

pub fn head_angle(a: (f64, f64), b: (f64, f64), control: Option<(f64, f64)>) -> f64 {
    let from = control.unwrap_or(a);
    (b.1 - from.1).atan2(b.0 - from.0)
}

pub fn head_corners(tip: (f64, f64), angle: f64, size: f64) -> ((f64, f64), (f64, f64)) {
    let spread = std::f64::consts::PI / 7.0;
    (
        (
            tip.0 - (angle - spread).cos() * size,
            tip.1 - (angle - spread).sin() * size,
        ),
        (
            tip.0 - (angle + spread).cos() * size,
            tip.1 - (angle + spread).sin() * size,
        ),
    )
}

pub fn edge_point(r: [f64; 4], from: (f64, f64), center: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (from.0 - center.0, from.1 - center.1);
    if dx == 0.0 && dy == 0.0 {
        return center;
    }
    let tx = if dx == 0.0 {
        f64::INFINITY
    } else {
        (r[2] / 2.0) / dx.abs()
    };
    let ty = if dy == 0.0 {
        f64::INFINITY
    } else {
        (r[3] / 2.0) / dy.abs()
    };
    let t = tx.min(ty).min(1.0);
    (center.0 + dx * t, center.1 + dy * t)
}

// ------------------------------------------------------------------ layout

/// Where the cards and labels of one display's drawings land, for clicks.
#[derive(Debug, Default, Clone)]
pub struct Layout {
    /// Card and answer frames (global points), by item index in the snapshot.
    pub cards: HashMap<usize, [f64; 4]>,
    /// Pills, badges and text rectangles that take a click (global points).
    pub solids: HashMap<usize, Vec<[f64; 4]>>,
    /// Label pills for shapes that carry a label.
    pub labels: HashMap<usize, [f64; 4]>,
}

/// Whether a drawing belongs to the display `bounds` (Swift `touches`).
pub fn touches(item: &DrawItem, bounds: [f64; 4], pointer: (f64, f64)) -> bool {
    if is_card(item) {
        let p = if item.spec.shape == DrawShape::Answer
            && item.spec.nums.is_empty()
            && item.spec.element.is_none()
        {
            pointer
        } else {
            item.place.anchor
        };
        return point_in(bounds, p);
    }
    let r = inset(item.place.rect, 40.0, 40.0);
    let overlap = r[0] < bounds[0] + bounds[2]
        && bounds[0] < r[0] + r[2]
        && r[1] < bounds[1] + bounds[3]
        && bounds[1] < r[1] + r[3];
    overlap || point_in(bounds, item.place.anchor)
}

pub fn layout(
    items: &[DrawItem],
    bounds: [f64; 4],
    pointer: (f64, f64),
    m: &dyn Measure,
) -> Layout {
    let mut out = Layout::default();
    for (i, it) in items.iter().enumerate() {
        if is_card(it) {
            out.cards.insert(i, card_rect(it, bounds, pointer, m));
            continue;
        }
        let mut solids = Vec::new();
        let a = it.place.anchor;
        match it.spec.shape {
            DrawShape::Step => {
                solids.push([a.0 - 13.0, a.1 - 13.0, 26.0, 26.0]);
                if let Some(text) = it.spec.text.as_deref().filter(|t| !t.is_empty()) {
                    // Swift `labelAnchor` always sizes with no icon; the icon
                    // then widens the pill around that anchor.
                    let mut at = label_anchor(it, label_size(text, None, m), Some(bounds));
                    if it.spec.icon.is_some() {
                        at.0 += 9.0;
                    }
                    let r = label_rect(text, it.spec.icon.as_deref(), at, m);
                    solids.push(r);
                    out.labels.insert(i, r);
                }
            }
            DrawShape::Label => {
                let text = it.spec.text.as_deref().unwrap_or("");
                let r = label_rect(text, it.spec.icon.as_deref(), a, m);
                solids.push(r);
                out.labels.insert(i, r);
            }
            DrawShape::Text => {
                let text = it.spec.text.as_deref().unwrap_or("");
                let s = m.size(text, FontKind::Text, 1000.0);
                solids.push([a.0, a.1 - s.1 / 2.0, s.0 + MARK_SPAN, s.1]);
            }
            _ => {
                if let Some(text) = it.spec.text.as_deref().filter(|t| !t.is_empty()) {
                    let r = label_rect(text, None, label_anchor(it, label_size(text, None, m), Some(bounds)), m);
                    solids.push(r);
                    out.labels.insert(i, r);
                }
            }
        }
        if !solids.is_empty() {
            out.solids.insert(i, solids);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    Shape(usize),
    Close(usize),
    Card(usize),
}

impl Hit {
    pub fn index(&self) -> usize {
        match self {
            Hit::Shape(i) | Hit::Close(i) | Hit::Card(i) => *i,
        }
    }
}

/// What is under `p` (Swift `DrawHitTest.hit`): cards whole, shapes only
/// their outline band, label, badge or close button.
pub fn hit_test(
    p: (f64, f64),
    items: &[DrawItem],
    layout: &Layout,
    hover: Option<usize>,
    now: Instant,
) -> Option<Hit> {
    if let Some(h) = hover
        && let Some(it) = items.get(h)
        && !is_card(it)
        && inset_contains(close_rect(it), -3.0, p)
    {
        return Some(Hit::Close(h));
    }
    for (i, it) in items.iter().enumerate().rev() {
        if opacity(it, now) <= 0.3 {
            continue;
        }
        if is_card(it) {
            if let Some(r) = layout.cards.get(&i)
                && point_in(*r, p)
            {
                return Some(Hit::Card(i));
            }
            continue;
        }
        if let Some(solids) = layout.solids.get(&i)
            && solids.iter().any(|r| point_in(*r, p))
        {
            return Some(Hit::Shape(i));
        }
        if let Some(path) = item_path(it) {
            let band = 12.0f64.max(line_width(&it.spec) + 8.0);
            if distance_to_polyline(p, &path) <= band / 2.0 {
                return Some(Hit::Shape(i));
            }
        }
    }
    None
}

// ------------------------------------------------------------- answer card

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerBlock {
    Heading { level: usize, text: String },
    Paragraph(String),
    Bullet(String),
    Numbered { n: u32, text: String },
    Code(String),
    Rule,
}

/// The answer card's Markdown subset (Swift `AnswerBlock.parse`).
pub fn answer_blocks(text: &str) -> Vec<AnswerBlock> {
    let mut out = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut code: Option<Vec<String>> = None;
    let flush = |para: &mut Vec<String>, out: &mut Vec<AnswerBlock>| {
        if !para.is_empty() {
            out.push(AnswerBlock::Paragraph(para.join(" ")));
            para.clear();
        }
    };
    for raw in text.replace("\r\n", "\n").split('\n').map(|s| s.to_string()).collect::<Vec<_>>() {
        let line = raw.trim().to_string();
        if line.starts_with("```") {
            if let Some(c) = code.take() {
                out.push(AnswerBlock::Code(c.join("\n")));
            } else {
                flush(&mut para, &mut out);
                code = Some(Vec::new());
            }
            continue;
        }
        if let Some(c) = code.as_mut() {
            c.push(raw.clone());
            continue;
        }
        if line.is_empty() {
            flush(&mut para, &mut out);
            continue;
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if (1..=3).contains(&hashes)
            && line.chars().nth(hashes).is_some_and(|c| c.is_whitespace())
        {
            flush(&mut para, &mut out);
            out.push(AnswerBlock::Heading {
                level: hashes,
                text: line[hashes..].trim_start().to_string(),
            });
            continue;
        }
        if line == "---" || line == "***" {
            flush(&mut para, &mut out);
            out.push(AnswerBlock::Rule);
            continue;
        }
        let first = line.chars().next().unwrap_or(' ');
        if matches!(first, '-' | '*' | '•')
            && line.chars().nth(1).is_some_and(|c| c.is_whitespace())
        {
            flush(&mut para, &mut out);
            out.push(AnswerBlock::Bullet(line[first.len_utf8()..].trim_start().to_string()));
            continue;
        }
        let digits: String = line.chars().take_while(|c| c.is_ascii_digit()).collect();
        let rest = &line[digits.len()..];
        if !digits.is_empty()
            && digits.len() <= 3
            && rest.len() >= 2
            && matches!(rest.chars().next(), Some('.' | ')'))
            && rest.chars().nth(1).is_some_and(|c| c.is_whitespace())
        {
            flush(&mut para, &mut out);
            out.push(AnswerBlock::Numbered {
                n: digits.parse().unwrap_or(1),
                text: rest[2..].trim_start().to_string(),
            });
            continue;
        }
        para.push(line);
    }
    if let Some(c) = code {
        out.push(AnswerBlock::Code(c.join("\n")));
    }
    flush(&mut para, &mut out);
    out
}

/// Inline markdown stripped to plain words for the card: `**bold**`,
/// `*italic*`, `` `code` `` and links become their text, never live links.
pub fn plain_inline(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' | '`' | '#' => {}
            '[' => {
                // [text](url) -> text
                let mut label = String::new();
                let mut depth = 1;
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n == '[' {
                        depth += 1;
                    } else if n == ']' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    label.push(n);
                }
                if chars.peek() == Some(&'(') {
                    let mut pd = 1;
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if n == '(' {
                            pd += 1;
                        } else if n == ')' {
                            pd -= 1;
                            if pd == 0 {
                                break;
                            }
                        }
                    }
                }
                out.push_str(&label);
            }
            '<' => {
                let mut tag = String::new();
                let mut closed = false;
                for n in chars.by_ref() {
                    if n == '>' {
                        closed = true;
                        break;
                    }
                    tag.push(n);
                }
                if closed && (tag.starts_with("http://") || tag.starts_with("https://")) {
                    out.push_str(&tag);
                } else if closed {
                    out.push('<');
                    out.push_str(&tag);
                    out.push('>');
                } else {
                    out.push('<');
                    out.push_str(&tag);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::draw::{DrawPlacement, DrawSpec};

    fn item(shape: DrawShape, rect: [f64; 4], anchor: (f64, f64)) -> DrawItem {
        let mut spec = DrawSpec::new(shape);
        if matches!(shape, DrawShape::Card | DrawShape::Answer | DrawShape::Label | DrawShape::Text) {
            spec.text = Some("hello".into());
        }
        DrawItem {
            spec,
            place: DrawPlacement {
                rect,
                points: vec![(rect[0], rect[1]), (rect[0] + rect[2], rect[1] + rect[3])],
                anchor,
            },
            // Started a second ago so fade-in is complete (opacity 1).
            start: Instant::now() - std::time::Duration::from_secs(1),
            until: None,
            draw_time: 0.45,
            window: None,
            on_element: false,
        }
    }

    #[test]
    fn colors_match_the_swift_palette_and_default_to_canopy() {
        assert_eq!(color_rgba(None), [0xFF, 0x62, 0x33, 255]);
        assert_eq!(color_rgba(Some("red")), [0xFF, 0x3B, 0x30, 255]);
        assert_eq!(color_rgba(Some("#00ff0080")), [0, 255, 0, 0x80]);
        assert_eq!(color_rgba(Some("blue")), [0, 0x7A, 0xFF, 255]);
    }

    #[test]
    fn widths_follow_the_spec_and_shape_defaults() {
        let mut s = DrawSpec::new(DrawShape::Marker);
        assert_eq!(line_width(&s), 16.0);
        s.shape = DrawShape::Arrow;
        assert_eq!(line_width(&s), 3.5);
        s.shape = DrawShape::Box;
        assert_eq!(line_width(&s), 3.0);
        s.width = Some(9);
        assert_eq!(line_width(&s), 9.0);
    }

    #[test]
    fn a_box_outline_hits_only_its_band_and_not_its_inside() {
        let it = item(DrawShape::Box, [100.0, 100.0, 200.0, 100.0], (200.0, 200.0));
        let items = vec![it];
        let m = ApproxMeasure;
        let lay = layout(&items, [0.0, 0.0, 1000.0, 800.0], (0.0, 0.0), &m);
        let now = Instant::now();
        assert_eq!(hit_test((100.0, 150.0), &items, &lay, None, now), Some(Hit::Shape(0)));
        assert_eq!(hit_test((200.0, 150.0), &items, &lay, None, now), None, "inside a box stays click-through");
        assert_eq!(hit_test((400.0, 150.0), &items, &lay, None, now), None);
    }

    #[test]
    fn cards_take_the_whole_card_and_hover_reveals_the_close_button() {
        let it = item(DrawShape::Card, [0.0, 0.0, 0.0, 0.0], (300.0, 200.0));
        let items = vec![it];
        let m = ApproxMeasure;
        let bounds = [0.0, 0.0, 1000.0, 800.0];
        let lay = layout(&items, bounds, (0.0, 0.0), &m);
        let r = lay.cards[&0];
        let now = Instant::now();
        assert_eq!(hit_test((r[0] + 5.0, r[1] + 5.0), &items, &lay, None, now), Some(Hit::Card(0)));
        // A free answer sits top-right of the display, with a 16 pt margin.
        let ans = item(DrawShape::Answer, [0.0, 0.0, 0.0, 0.0], (0.0, 0.0));
        let lay = layout(&[ans], bounds, (0.0, 0.0), &m);
        let r = lay.cards[&0];
        assert!((r[0] + r[2] - (1000.0 - 16.0)).abs() < 1e-6, "{r:?}");
        assert!((r[1] - 40.0).abs() < 1e-6, "{r:?}");
    }

    #[test]
    fn a_shape_close_button_takes_the_click_while_hovered() {
        let it = item(DrawShape::Box, [100.0, 100.0, 200.0, 100.0], (200.0, 200.0));
        let items = vec![it];
        let m = ApproxMeasure;
        let lay = layout(&items, [0.0, 0.0, 1000.0, 800.0], (0.0, 0.0), &m);
        let now = Instant::now();
        let close = close_rect(&items[0]);
        let p = (close[0] + close[2] / 2.0, close[1] + close[3] / 2.0);
        assert_eq!(hit_test(p, &items, &lay, Some(0), now), Some(Hit::Close(0)));
    }

    #[test]
    fn answer_header_buttons_sit_inside_the_top_right_of_the_card() {
        let card = [100.0, 40.0, 380.0, 200.0];
        let close = answer_close_rect(card);
        let copy = answer_copy_rect(card);
        assert_eq!(close, [444.0, 50.0, 22.0, 22.0]);
        assert_eq!(copy, [384.0, 50.0, 54.0, 22.0]);
        assert!(copy[0] > card[0] && copy[0] + copy[2] < close[0]);
    }

    #[test]
    fn trimmed_paths_keep_the_first_fraction_and_arrows_bend_up() {
        let pts = vec![(0.0, 0.0), (10.0, 0.0), (20.0, 0.0)];
        let half = trim_polyline(&pts, 0.5);
        assert_eq!(half, vec![(0.0, 0.0), (10.0, 0.0)]);
        let c = arrow_control((0.0, 0.0), (100.0, 0.0), false).unwrap();
        assert!(c.1 < 0.0, "the curve bends up the screen: {c:?}");
        assert_eq!(arrow_control((0.0, 0.0), (100.0, 0.0), true), None);
    }

    #[test]
    fn answer_blocks_parse_headings_lists_code_and_rules() {
        let b = answer_blocks("## Title\n\none\nline\n\n- item\n1. step\n---\n```\ncode\n```");
        assert_eq!(b[0], AnswerBlock::Heading { level: 2, text: "Title".into() });
        assert_eq!(b[1], AnswerBlock::Paragraph("one line".into()));
        assert_eq!(b[2], AnswerBlock::Bullet("item".into()));
        assert_eq!(b[3], AnswerBlock::Numbered { n: 1, text: "step".into() });
        assert_eq!(b[4], AnswerBlock::Rule);
        assert_eq!(b[5], AnswerBlock::Code("code".into()));
        assert_eq!(plain_inline("**bold** and `code` and [link](https://x)"), "bold and code and link");
    }
}
