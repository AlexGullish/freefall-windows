//! Drawing lines (`x-draw` in protocol/freefall-protocol.v1.json): the shapes,
//! ink and the answer card that the brain draws on the screen. A port of the
//! Swift `Draw.swift` and the Python `freefall/draw.py`, the same grammar
//! everywhere; they never post input.
//!
//! ```text
//! box X Y W H ["label"] | box #N          circle X Y R | circle #N
//! ellipse X Y W H | ellipse #N            line X1 Y1 X2 Y2
//! arrow X1 Y1 X2 Y2 ["label"] | arrow #N  stroke X1 Y1 X2 Y2 ...
//! step K X Y ["label"] | step K #N        label X Y "text" | label #N "text"
//! card X Y "text" | card #N "text"        text X Y "text"
//! pen X Y DX DY ...    marker X Y DX DY ...
//! erase @id | erase X Y W H               clear
//! answer "markdown" | answer #N "..." | answer X Y "..."
//! ```
//!
//! Options after the geometry and text, in any order: `@id` (or `id=name`)
//! names a drawing so a later line with the same id replaces it and `erase @id`
//! removes it; `color=NAME` or `color=#RRGGBB[AA]` (a bare colour name works
//! too); `keep` (stays until erased or cleared instead of fading after a few
//! seconds); `icon=star.fill` (an SF Symbol on labels, cards and steps);
//! `width=N` (1-24 pt, lines and ink); `speed=N|slow|normal|fast` (ink pace in
//! points per second); `straight` (an arrow without its curve).

use crate::lines::unquote;
use std::fmt;

/// Verbs the model writes. `highlight` stays its own verb (an older client
/// draws it); `box` is the same shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawShape {
    Box,
    Highlight,
    Circle,
    Ellipse,
    Line,
    Arrow,
    Stroke,
    Step,
    Label,
    Card,
    Text,
    Pen,
    Marker,
    Erase,
    Answer,
}

impl DrawShape {
    pub fn from_verb(verb: &str) -> Option<DrawShape> {
        Some(match verb {
            "box" => DrawShape::Box,
            "highlight" => DrawShape::Highlight,
            "circle" => DrawShape::Circle,
            "ellipse" => DrawShape::Ellipse,
            "line" => DrawShape::Line,
            "arrow" => DrawShape::Arrow,
            "stroke" => DrawShape::Stroke,
            "step" => DrawShape::Step,
            "label" => DrawShape::Label,
            "card" => DrawShape::Card,
            "text" => DrawShape::Text,
            "pen" => DrawShape::Pen,
            "marker" => DrawShape::Marker,
            "erase" => DrawShape::Erase,
            "answer" => DrawShape::Answer,
            _ => return None,
        })
    }

    /// The verb the brain uses for the shape (its name on the wire).
    pub fn verb(self) -> &'static str {
        match self {
            DrawShape::Box => "box",
            DrawShape::Highlight => "highlight",
            DrawShape::Circle => "circle",
            DrawShape::Ellipse => "ellipse",
            DrawShape::Line => "line",
            DrawShape::Arrow => "arrow",
            DrawShape::Stroke => "stroke",
            DrawShape::Step => "step",
            DrawShape::Label => "label",
            DrawShape::Card => "card",
            DrawShape::Text => "text",
            DrawShape::Pen => "pen",
            DrawShape::Marker => "marker",
            DrawShape::Erase => "erase",
            DrawShape::Answer => "answer",
        }
    }

    /// Shapes that also take `#N` (an element of the turn's table).
    pub fn takes_element(self) -> bool {
        matches!(
            self,
            DrawShape::Box
                | DrawShape::Highlight
                | DrawShape::Circle
                | DrawShape::Ellipse
                | DrawShape::Arrow
                | DrawShape::Step
                | DrawShape::Label
                | DrawShape::Card
                | DrawShape::Answer
        )
    }

    /// Shapes that may carry a short quoted label after the geometry.
    pub fn takes_label(self) -> bool {
        matches!(
            self,
            DrawShape::Box | DrawShape::Highlight | DrawShape::Circle | DrawShape::Ellipse | DrawShape::Arrow
                | DrawShape::Step
        )
    }

    /// Shapes whose text is the point of the line (`label`/`card`/`text`/`answer`).
    pub fn needs_text(self) -> bool {
        matches!(self, DrawShape::Label | DrawShape::Card | DrawShape::Text | DrawShape::Answer)
    }

    pub fn takes_width(self) -> bool {
        matches!(
            self,
            DrawShape::Line
                | DrawShape::Arrow
                | DrawShape::Stroke
                | DrawShape::Pen
                | DrawShape::Marker
                | DrawShape::Box
                | DrawShape::Highlight
                | DrawShape::Circle
                | DrawShape::Ellipse
        )
    }

    pub fn takes_icon(self) -> bool {
        matches!(self, DrawShape::Label | DrawShape::Card | DrawShape::Step | DrawShape::Answer)
    }

    /// Ink drawn at a pace, with the companion moving along it.
    pub fn paced(self) -> bool {
        matches!(self, DrawShape::Stroke | DrawShape::Pen | DrawShape::Marker)
    }

    pub fn is_ink(self) -> bool {
        matches!(self, DrawShape::Pen | DrawShape::Marker)
    }
}

/// One parsed draw line (Swift `DrawSpec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawSpec {
    pub shape: DrawShape,
    /// Frame pixels as written: box/ellipse/erase X Y W H, circle X Y R,
    /// line/arrow X1 Y1 X2 Y2, stroke X1 Y1 ..., pen/marker X Y DX DY ...,
    /// step/label/card/text/answer X Y. Empty with `element` or for `answer "..."`.
    pub nums: Vec<i64>,
    pub element: Option<u32>,
    /// K of `step K ...`.
    pub step: Option<u32>,
    /// The label, or the text of label, card, text and answer.
    pub text: Option<String>,
    pub id: Option<String>,
    pub color: Option<String>,
    pub keep: bool,
    pub icon: Option<String>,
    pub width: Option<i64>,
    pub speed: Option<i64>,
    pub straight: bool,
}

impl DrawSpec {
    pub fn new(shape: DrawShape) -> DrawSpec {
        DrawSpec {
            shape,
            nums: Vec::new(),
            element: None,
            step: None,
            text: None,
            id: None,
            color: None,
            keep: false,
            icon: None,
            width: None,
            speed: None,
            straight: false,
        }
    }
}

/// Other names the brain accepts for a draw verb and sends on unchanged.
pub fn de_alias(verb: &str) -> Option<&'static str> {
    Some(match verb {
        "rect" | "rectangle" => "box",
        "oval" => "ellipse",
        "polyline" => "stroke",
        "highlighter" => "marker",
        "badge" => "step",
        "eraser" => "erase",
        "callout" => "card",
        _ => return None,
    })
}

/// Whether a verb is a draw verb (a shape, an alias or `clear`), before it is
/// lowercased and de-aliased. The parser in [`crate::lines`] asks before it
/// tries any other verb, so a draw line never falls through to another
/// grammar. `clear` is the one legacy ink verb: the client clears both ink
/// and drawings when it arrives.
pub fn is_draw_verb(verb: &str) -> bool {
    let v = verb.to_ascii_lowercase();
    v == "clear" || DrawShape::from_verb(&v).is_some() || de_alias(&v).is_some()
}
pub const MAX_LABEL: usize = 120;
pub const MAX_TEXT: usize = 120;
pub const MAX_CARD: usize = 600;
pub const MAX_ANSWER: usize = 4000;
pub const MAX_STROKE_POINTS: usize = 48;
pub const MAX_INK_MOVES: usize = 64;
pub const MAX_STEP: i64 = 99;
pub const MAX_WIDTH: i64 = 24;
pub const SPEED_PRESETS: [(&str, i64); 3] = [("slow", 300), ("normal", 700), ("fast", 1600)];
pub const MIN_SPEED: i64 = 50;
pub const MAX_SPEED: i64 = 4000;
/// Drawings on screen at once (the oldest one not kept goes first) and kept ones.
pub const MAX_ON_SCREEN: usize = 24;
pub const MAX_KEPT: usize = 8;
/// Seconds a drawing stays before it fades (unless kept).
pub const LIFE: f64 = 6.0;
pub const COLORS: [&str; 15] = [
    "red", "orange", "yellow", "green", "mint", "teal", "cyan", "blue", "indigo", "purple", "pink", "brown", "gray",
    "white", "black",
];
/// Icons a drawing may not wear: they would pass a mark off as the system's.
pub const REFUSED_ICONS: [&str; 2] = ["apple.logo", "applelogo"];
/// A colour's alpha (#RRGGBBAA) is at least this: no near-invisible marks.
pub const MIN_ALPHA: u32 = 0x40;
/// The highest element id a table names (`lines::element_id`'s range too).
pub const MAX_ELEMENT_ID: u32 = 100_000;
fn tokens(rest: &str) -> Result<Vec<&str>, String> {
    let b = rest.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t' || b[i] == b',' || b[i] == b'\n') {
            i += 1;
        }
        if i >= b.len() {
            return Ok(out);
        }
        if b[i] == b'"' || b[i] == b'\'' {
            let quote = b[i];
            let start = i;
            i += 1;
            let mut closed = false;
            while i < b.len() {
                if b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated quoted string".into());
            }
            out.push(&rest[start..i]);
        } else {
            let start = i;
            while i < b.len() && !matches!(b[i], b' ' | b'\t' | b'\n' | b',' | b'"' | b'\'') {
                i += 1;
            }
            out.push(&rest[start..i]);
        }
    }
}

fn quoted(t: &str) -> bool {
    t.len() >= 2 && (t.starts_with('"') || t.starts_with('\'')) && t.ends_with(t.chars().next().unwrap())
}

fn number(t: &str) -> Option<i64> {
    let unsigned = t.strip_prefix('-').unwrap_or(t);
    let (whole, part) = unsigned.split_once('.').unwrap_or((unsigned, "0"));
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v: f64 = t.parse().ok()?;
    if !(-(2f64.powi(31))..=(2f64.powi(31) - 1.0)).contains(&v) {
        return None;
    }
    Some(v.round_ties_even() as i64)
}

fn element_ref(t: &str) -> Option<u32> {
    let digits = t.strip_prefix('#')?;
    (1..=6).contains(&digits.len()).then_some(()).filter(|_| digits.bytes().all(|b| b.is_ascii_digit()))?;
    digits.parse::<u32>().ok()
}
/// No control characters but the tab (card and answer also allow newlines).
fn printable(s: &str, newlines: bool) -> bool {
    s.chars().all(|c| c == '\t' || (!c.is_control() && c != '\n') || (newlines && c == '\n'))
}

/// Text that asks the user for a credential: Freefall never asks on screen.
pub fn asks_for_secret(s: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"\b(?:enter|type|give|send|share|tell|provide|paste|input|write|re-?enter|confirm|submit|say|read out|what(?:'s| is))\b[^.\n]{0,30}?\b(?:password|passcode|passphrase|pin|(?:verification|security|one[- ]time|2fa|login|sms|authentication) code)s?\b",
        )
        .expect("asks_for_secret pattern")
    });
    re.is_match(&s.to_lowercase())
}

/// `[text](url)` becomes `text` and `<scheme:...>` its plain address.
pub fn strip_links(s: &str) -> String {
    static MD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static AUTO: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let md = MD.get_or_init(|| regex::Regex::new(r"\[([^\]\n]*)\]\(([^)\n]*)\)").expect("md link pattern"));
    let auto = AUTO.get_or_init(|| regex::Regex::new(r"<([a-zA-Z][a-zA-Z0-9+.-]*:[^>\s]*)>").expect("auto pattern"));
    auto.replace_all(&md.replace_all(s, "$1"), "$1").into_owned()
}

/// Is a colour hex (`#RRGGBB` or `#RRGGBBAA`)?
fn is_hex_color(c: &str) -> bool {
    let hex = |s: &str| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit());
    match c.strip_prefix('#') {
        Some(rest) if hex(rest) => true,
        Some(rest) if rest.len() == 8 && rest.bytes().all(|b| b.is_ascii_hexdigit()) => true,
        _ => false,
    }
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 24 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_icon(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.')
}

/// The text of a label, card, text or answer line, after the checks
/// (mirror of `draw._text`). `Err` is the refusal.
fn draw_text(raw: &str, shape: DrawShape) -> Result<String, String> {
    let verb = shape.verb();
    let t = unquote(raw)?;
    if matches!(shape, DrawShape::Card | DrawShape::Answer) {
        let limit = if shape == DrawShape::Card { MAX_CARD } else { MAX_ANSWER };
        let s = t.trim();
        if s.is_empty() {
            return Err(format!("{verb} needs text"));
        }
        if s.chars().count() > limit {
            return Err(format!("{verb} text longer than {limit} chars"));
        }
        if !printable(s, true) {
            return Err(format!("{verb} text has control characters"));
        }
        let plain = strip_links(s);
        if asks_for_secret(&plain) {
            return Err(format!("{verb} text asks for a password or code: Freefall never asks for one on screen"));
        }
        return Ok(plain);
    }
    let s: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let limit = if shape == DrawShape::Text { MAX_TEXT } else { MAX_LABEL };
    if shape.needs_text() && s.is_empty() {
        return Err(format!("{verb} needs text"));
    }
    if s.chars().count() > limit || !printable(&s, false) {
        return Err(format!("{verb} text must be 1-{limit} printable chars on one line"));
    }
    if asks_for_secret(&s) {
        return Err(format!("{verb} text asks for a password or code: Freefall never asks for one on screen"));
    }
    Ok(s)
}
/// The options after the geometry and text (mirror of `draw._options`).
fn options(spec: &mut DrawSpec, opts: &[&str]) -> Result<(), String> {
    let verb = spec.shape.verb();
    for o in opts {
        let (key, eq, value) = match o.split_once('=') {
            Some((k, v)) => (k.to_ascii_lowercase(), true, v),
            None => (o.to_ascii_lowercase(), false, ""),
        };
        let key = key.as_str();
        if o.starts_with('@') || key == "id" && eq {
            let name = o.strip_prefix('@').unwrap_or(value);
            if !is_id(name) {
                return Err(format!("bad id '{o}': 1-24 letters, digits, - or _"));
            }
            spec.id = Some(name.into());
        } else if key == "keep" && !eq {
            spec.keep = true;
        } else if key == "straight" && !eq && spec.shape == DrawShape::Arrow {
            spec.straight = true;
        } else if (matches!(key, "color" | "colour") && eq) || (!eq && COLORS.contains(&key)) {
            let c = if eq { value } else { key };
            if COLORS.contains(&c.to_ascii_lowercase().as_str()) {
                spec.color = Some(c.to_ascii_lowercase());
            } else if is_hex_color(c) {
                if c.len() == 9 {
                    let a = u32::from_str_radix(&c[7..], 16).unwrap_or(0);
                    if a < MIN_ALPHA {
                        return Err(format!(
                            "color '{}' is nearly invisible: alpha at least {:02x}",
                            c, MIN_ALPHA
                        ));
                    }
                }
                spec.color = Some(c.to_ascii_lowercase());
            } else {
                return Err(format!("unknown color '{}': use a name (red, orange, yellow, green, mint, teal...) or #RRGGBB", c));
            }
        } else if key == "icon" && eq && spec.shape.takes_icon() {
            if !is_icon(value) {
                return Err(format!("bad icon '{}': an SF Symbol name like star.fill", value));
            }
            if REFUSED_ICONS.contains(&value) {
                return Err(format!("icon '{}' is not allowed: a drawing never wears the system's marks", value));
            }
            spec.icon = Some(value.into());
        } else if key == "width" && eq && spec.shape.takes_width() {
            match number(value) {
                Some(w) if (1..=MAX_WIDTH).contains(&w) => spec.width = Some(w),
                _ => return Err(format!("width must be 1-{MAX_WIDTH}")),
            }
        } else if key == "speed" && eq && spec.shape.paced() {
            let s = SPEED_PRESETS
                .iter()
                .find(|(name, _)| *name == value.to_ascii_lowercase())
                .map(|(_, v)| *v)
                .or_else(|| number(value));
            match s {
                Some(s) if (MIN_SPEED..=MAX_SPEED).contains(&s) => spec.speed = Some(s),
                _ => return Err(format!("speed must be slow, normal, fast or {MIN_SPEED}-{MAX_SPEED}")),
            }
        } else {
            return Err(format!("unknown {verb} option '{o}'"));
        }
    }
    Ok(())
}

fn needs(shape: DrawShape) -> &'static str {
    match shape {
        DrawShape::Box => "box needs X Y W H or #N",
        DrawShape::Highlight => "highlight needs X Y W H",
        DrawShape::Ellipse => "ellipse needs X Y W H or #N",
        DrawShape::Circle => "circle needs X Y R",
        DrawShape::Line => "line needs X1 Y1 X2 Y2",
        DrawShape::Arrow => "arrow needs X1 Y1 X2 Y2",
        DrawShape::Label => "label needs X Y \"text\" or #N \"text\"",
        DrawShape::Card => "card needs X Y \"text\" or #N \"text\"",
        DrawShape::Text => "text needs X Y \"text\"",
        DrawShape::Stroke => "stroke needs 2-48 points: X1 Y1 X2 Y2 ...",
        DrawShape::Pen => "pen needs X Y then moves DX DY",
        DrawShape::Marker => "marker needs X Y then moves DX DY",
        DrawShape::Step => "step needs K X Y or K #N",
        DrawShape::Erase => "erase needs @id or X Y W H",
        DrawShape::Answer => "answer needs \"text\" (answer \"...\", answer #N \"...\", answer X Y \"...\")",
    }
}

/// How many numbers each shape takes, when it is a fixed count.
fn num_count(shape: DrawShape) -> Option<usize> {
    Some(match shape {
        DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse => 4,
        DrawShape::Circle => 3,
        DrawShape::Line | DrawShape::Arrow => 4,
        DrawShape::Label | DrawShape::Card | DrawShape::Text => 2,
        _ => return None,
    })
}
/// One draw line: `Ok(Some(spec))` a command, `Ok(None)` prose (not a draw
/// line), `Err(reason)` a rejected draw line.
///
/// `verb` is lowercased and de-aliased; `verb_word` is the word as the model
/// wrote it (a capitalised word means prose like `Label the field`). `size`
/// is the frame the line was written for (for the bounds checks) and
/// `in_bounds` says whether a point is inside the screenshot.
pub fn parse(
    verb: &str,
    verb_word: &str,
    rest: &str,
    size: Option<(i64, i64)>,
    mut in_bounds: impl FnMut(i64, i64) -> bool,
) -> Result<Option<DrawSpec>, String> {
    let prose = verb_word.chars().next().is_some_and(char::is_uppercase);
    if verb == "clear" {
        return Ok(None);
    }
    let Some(shape) = DrawShape::from_verb(verb) else {
        return Ok(None);
    };
    let mut toks: Vec<String> = match tokens(rest) {
        Ok(t) => t.into_iter().map(String::from).collect(),
        Err(e) => {
            let body = rest.trim_start_matches(':').trim();
            if shape != DrawShape::Answer || prose || body.is_empty() {
                return if prose { Ok(None) } else { Err(e) };
            }
            if body.starts_with(['"', '\'', '#']) || body.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return if prose { Ok(None) } else { Err(e) };
            }
            vec![body.to_string()]
        }
    };
    if shape == DrawShape::Answer
        && let Some(first) = toks.first_mut()
        && let Some(stripped) = first.strip_prefix(':')
    {
        if stripped.is_empty() {
            toks.remove(0);
        } else {
            *first = stripped.to_string();
        }
    }
    let first = toks.first().cloned().unwrap_or_default();
    let mut starts = !first.is_empty()
        && (number(&first).is_some()
            || element_ref(&first).is_some()
            || quoted(&first)
            || (shape == DrawShape::Erase && first.starts_with('@')));
    if shape == DrawShape::Answer && !toks.is_empty() && !starts && !prose {
        // `answer The menu is at the top` (lowercase verb): the rest is the text.
        let body = rest.trim_start_matches(':').trim().replace('"', "\\\"");
        toks = vec![format!("\"{body}\"")];
        starts = true;
    }
    if !starts {
        return Ok(None);
    }
    let mut spec = DrawSpec::new(shape);
    let mut i = 0;
    let mut nums: Vec<i64> = Vec::new();
    if shape == DrawShape::Step {
        let Some(k) = number(&first) else {
            return if prose { Ok(None) } else { Err(needs(shape).into()) };
        };
        if !(1..=MAX_STEP).contains(&k) {
            return if prose { Ok(None) } else { Err(format!("step number must be 1-{MAX_STEP}")) };
        }
        spec.step = Some(k as u32);
        i = 1;
    }
    if i < toks.len() {
        if let Some(n) = element_ref(&toks[i]) {
            if !shape.takes_element() {
                return if prose { Ok(None) } else { Err(format!("{verb} takes coordinates, not #N")) };
            }
            if n == 0 || n > MAX_ELEMENT_ID {
                return if prose { Ok(None) } else { Err(format!("no element #{n} in the table")) };
            }
            spec.element = Some(n);
            i += 1;
        } else {
            while i < toks.len() {
                match number(&toks[i]) {
                    Some(v) => {
                        nums.push(v);
                        i += 1;
                    }
                    None => break,
                }
            }
        }
    }
    if i < toks.len() && quoted(&toks[i]) {
        if !(shape.takes_label() || shape.needs_text()) {
            return if prose { Ok(None) } else { Err(format!("{verb} takes no text")) };
        }
        match draw_text(&toks[i], shape) {
            Ok(t) => spec.text = Some(t),
            Err(e) => return if prose { Ok(None) } else { Err(e) },
        }
        i += 1;
    }
    let rest_opts: Vec<&str> = toks[i..].iter().map(String::as_str).collect();
    if let Err(e) = options(&mut spec, &rest_opts) {
        return if prose { Ok(None) } else { Err(e) };
    }
    if shape.needs_text() && spec.text.is_none() {
        return if prose { Ok(None) } else { Err(needs(shape).into()) };
    }
    if spec.element.is_none() {
        if let Err(e) = geometry(&mut spec, &nums, size, &mut in_bounds) {
            return if prose { Ok(None) } else { Err(e) };
        }
    }
    if spec.text.as_deref() == Some("") {
        spec.text = None;
    }
    Ok(Some(spec))
}
/// Check the geometry of a draw line against the frame (mirror of the tail of
/// Python `draw.parse` and Swift `DrawParser.geometry`).
fn geometry(
    spec: &mut DrawSpec,
    nums: &[i64],
    size: Option<(i64, i64)>,
    in_bounds: &mut impl FnMut(i64, i64) -> bool,
) -> Result<(), String> {
    let shape = spec.shape;
    let verb = shape.verb();
    let n = nums.len();
    if let Some(count) = num_count(shape) {
        if n != count {
            return Err(needs(shape).into());
        }
    } else {
        match shape {
            DrawShape::Step => {
                if n != 2 {
                    return Err(needs(shape).into());
                }
            }
            DrawShape::Stroke => {
                if n % 2 != 0 || !(4..=2 * MAX_STROKE_POINTS).contains(&n) {
                    return Err(needs(shape).into());
                }
            }
            DrawShape::Pen | DrawShape::Marker => {
                if n % 2 != 0 || !(4..=2 + 2 * MAX_INK_MOVES).contains(&n) {
                    return Err(format!("{verb} needs X Y then 1-{MAX_INK_MOVES} moves DX DY"));
                }
            }
            DrawShape::Erase => {
                if n == 0 && spec.id.is_some() && spec.color.is_none() && !spec.keep && spec.icon.is_none() {
                    // `erase @id`
                } else if n != 4 || spec.id.is_some() || spec.color.is_some() || spec.keep {
                    return Err(needs(shape).into());
                }
            }
            DrawShape::Answer => {
                if n != 0 && n != 2 {
                    return Err(needs(shape).into());
                }
            }
            _ => {}
        }
    }
    match shape {
        DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse => {
            let [x, y, w, h] = [nums[0], nums[1], nums[2], nums[3]];
            if !in_bounds(x, y) {
                return Err(format!("{verb} corner {x},{y} outside screenshot"));
            }
            if w <= 0 || h <= 0 {
                return Err(format!("{verb} needs positive W H"));
            }
            if let Some((sw, sh)) = size {
                if x + w > sw || y + h > sh {
                    return Err(format!("{verb} {x},{y} {w}x{h} runs outside screenshot"));
                }
            }
        }
        DrawShape::Erase if n == 4 => {
            let [x, y, w, h] = [nums[0], nums[1], nums[2], nums[3]];
            if !in_bounds(x, y) {
                return Err(format!("{verb} corner {x},{y} outside screenshot"));
            }
            if w <= 0 || h <= 0 {
                return Err(format!("{verb} needs positive W H"));
            }
            if let Some((sw, sh)) = size {
                if x + w > sw || y + h > sh {
                    return Err(format!("{verb} {x},{y} {w}x{h} runs outside screenshot"));
                }
            }
        }
        DrawShape::Circle => {
            let [x, y, r] = [nums[0], nums[1], nums[2]];
            if !in_bounds(x, y) {
                return Err(format!("circle centre {x},{y} outside screenshot"));
            }
            if r <= 0 {
                return Err("circle needs a positive R".into());
            }
            if let Some((sw, sh)) = size {
                if r > sw.max(sh) {
                    return Err("circle R larger than the screenshot".into());
                }
            }
        }
        DrawShape::Line | DrawShape::Arrow => {
            let [x1, y1, x2, y2] = [nums[0], nums[1], nums[2], nums[3]];
            if !(in_bounds(x1, y1) && in_bounds(x2, y2)) {
                return Err(format!("{verb} point outside screenshot"));
            }
            if (x1, y1) == (x2, y2) {
                return Err(format!("{verb} needs two different points"));
            }
        }
        DrawShape::Stroke => {
            for j in (0..n).step_by(2) {
                if !in_bounds(nums[j], nums[j + 1]) {
                    return Err("stroke point outside screenshot".into());
                }
            }
        }
        DrawShape::Pen | DrawShape::Marker => {
            let (mut cx, mut cy) = (nums[0], nums[1]);
            if !in_bounds(cx, cy) {
                return Err(format!("{verb} start {cx},{cy} outside screenshot"));
            }
            for j in (2..n).step_by(2) {
                cx += nums[j];
                cy += nums[j + 1];
                if !in_bounds(cx, cy) {
                    return Err(format!("{verb} runs outside screenshot at {cx},{cy}"));
                }
            }
        }
        _ => {
            if n == 2 && !in_bounds(nums[0], nums[1]) {
                return Err(format!("{verb} {},{} outside screenshot", nums[0], nums[1]));
            }
        }
    }
    spec.nums = nums.to_vec();
    Ok(())
}

/// The canonical text of a draw line (what the client acknowledges and what
/// the brain formats back). Mirrors Python `draw.format_line`.
impl fmt::Display for DrawSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.shape.verb())?;
        if let Some(k) = self.step {
            write!(f, " {k}")?;
        }
        if let Some(n) = self.element {
            write!(f, " #{n}")?;
        } else if !(self.shape == DrawShape::Erase && self.nums.is_empty()) {
            for v in &self.nums {
                write!(f, " {v}")?;
            }
        }
        if let Some(t) = &self.text {
            write!(f, " \"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))?;
        }
        if let Some(id) = &self.id {
            write!(f, " @{id}")?;
        }
        if let Some(c) = &self.color {
            write!(f, " color={c}")?;
        }
        if let Some(i) = &self.icon {
            write!(f, " icon={i}")?;
        }
        if let Some(w) = self.width {
            write!(f, " width={w}")?;
        }
        if let Some(s) = self.speed {
            write!(f, " speed={s}")?;
        }
        if self.straight {
            write!(f, " straight")?;
        }
        if self.keep {
            write!(f, " keep")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(verb: &str, rest: &str) -> DrawSpec {
        let verb = de_alias(verb).unwrap_or(verb);
        parse(verb, verb, rest, Some((1280, 800)), |x, y| (0..1280).contains(&x) && (0..800).contains(&y))
            .unwrap()
            .unwrap_or_else(|| panic!("{verb} {rest} parsed as prose"))
    }

    fn err(verb: &str, rest: &str) -> String {
        let verb = de_alias(verb).unwrap_or(verb);
        parse(verb, verb, rest, Some((1280, 800)), |x, y| (0..1280).contains(&x) && (0..800).contains(&y))
            .expect_err("should reject")
    }

    #[test]
    fn parses_shapes_and_options_like_the_brain() {
        let b = ok("box", "10 20 100 50 \"Apply\" @b1 color=red width=4 keep");
        assert_eq!(b.shape, DrawShape::Box);
        assert_eq!(b.nums, vec![10, 20, 100, 50]);
        assert_eq!(b.text.as_deref(), Some("Apply"));
        assert_eq!(b.id.as_deref(), Some("b1"));
        assert_eq!(b.color.as_deref(), Some("red"));
        assert_eq!(b.width, Some(4));
        assert!(b.keep);
        assert_eq!(ok("circle", "100 100 40").nums, vec![100, 100, 40]);
        assert_eq!(ok("ellipse", "10 20 100 50 color=#ff000080").color.as_deref(), Some("#ff000080"));
        assert_eq!(ok("line", "0 0 100 100 width=24").width, Some(24));
        assert_eq!(ok("arrow", "0 0 100 100 \"go\" straight").straight, true);
        assert_eq!(ok("stroke", "0 0 10 10 20 0 speed=fast").speed, Some(1600));
        assert_eq!(ok("step", "3 50 60 \"third\"").step, Some(3));
        assert_eq!(ok("label", "50 60 \"Note\"").text.as_deref(), Some("Note"));
        assert_eq!(ok("card", "50 60 \"# Title\"").text.as_deref(), Some("# Title"));
        assert_eq!(ok("text", "50 60 \"Hi\"").text.as_deref(), Some("Hi"));
        assert_eq!(ok("pen", "10 10 5 5 -5 0").nums, vec![10, 10, 5, 5, -5, 0]);
        assert_eq!(ok("marker", "10 10 5 5 width=12").width, Some(12));
        let e = ok("erase", "@b1");
        assert_eq!(e.shape, DrawShape::Erase);
        assert_eq!(e.id.as_deref(), Some("b1"));
        assert!(e.nums.is_empty());
        assert_eq!(ok("erase", "1 2 30 40").nums, vec![1, 2, 30, 40]);
        assert_eq!(ok("answer", "\"The menu is at the top\"").text.as_deref(), Some("The menu is at the top"));
        assert_eq!(ok("answer", "The menu is at the top").text.as_deref(), Some("The menu is at the top"));
        assert_eq!(ok("box", "#4 \"Apply\"").element, Some(4));
        assert_eq!(ok("rect", "1 2 3 4").shape, DrawShape::Box);
        assert_eq!(ok("badge", "2 10 20").shape, DrawShape::Step);
    }

    #[test]
    fn rejects_bad_draw_lines_like_the_brain() {
        for (verb, rest) in [
            ("box", "1 2 3"),
            ("box", "1 2 0 3"),
            ("box", "1200 2 200 10"),
            ("circle", "10 10 0"),
            ("line", "5 5 5 5"),
            ("stroke", "0 0 1"),
            ("step", "0 10 10"),
            ("step", "100 10 10"),
            ("label", "10 10 \"\""),
            ("text", "10 10"),
            ("box", "10 10 20 20 \"\" \"bad\""),
            ("box", "10 10 20 20 @toolong-id-0123456789abcdef"),
            ("box", "10 10 20 20 color=chartreuse"),
            ("box", "10 10 20 20 color=#ff000010"),
            ("box", "10 10 20 20 width=25"),
            ("stroke", "0 0 1 1 speed=10"),
            ("line", "10 10 20 20 speed=fast"),
            ("label", "10 10 \"Enter your password\""),
            ("card", "10 10 \"Enter your password\""),
            ("label", "10 10 \"x\" icon=apple.logo"),
            ("box", "10 10 20 20 icon=star.fill"),
            ("erase", "@a 1 2 3 4"),
            ("answer", "\"\""),
            ("box", "1 2 3 4 keep extra"),
        ] {
            assert!(parse(verb, verb, rest, Some((1280, 800)), |x, y| (0..1280).contains(&x) && (0..800).contains(&y)).is_err(), "{verb} {rest}");
        }
        let _ = err("box", "1 2 3");
    }

    #[test]
    fn prose_is_not_a_draw_line() {
        let r = parse("label", "Label", "the field", Some((1280, 800)), |_, _| true).unwrap();
        assert!(r.is_none());
        let r = parse("answer", "Answer", "the menu is at the top", Some((1280, 800)), |_, _| true).unwrap();
        assert!(r.is_none());
        let r = parse("step", "Step", "1: open it", Some((1280, 800)), |_, _| true).unwrap();
        assert!(r.is_none());
    }

    #[test]
    fn strips_links_and_refuses_secret_prompts() {
        assert_eq!(strip_links("see [the docs](https://example.com) and <https://a.b>"), "see the docs and https://a.b");
        assert!(asks_for_secret("Enter your password"));
        assert!(asks_for_secret("What's your verification code?"));
        assert!(!asks_for_secret("Click the Apply button"));
        let c = ok("card", "10 10 \"Read [docs](https://example.com)\"");
        assert_eq!(c.text.as_deref(), Some("Read docs"));
    }
}

// ------------------------------------------------------------------ placement

/// Where a drawing lands, in global points (the Swift `DrawPlacement`).
#[derive(Debug, Clone, PartialEq)]
pub struct DrawPlacement {
    /// Bounds of the shape (`[x, y, width, height]`).
    pub rect: [f64; 4],
    /// Line and arrow ends, stroke and ink points (absolute).
    pub points: Vec<(f64, f64)>,
    /// Where text, badges and cards attach.
    pub anchor: (f64, f64),
}

impl DrawPlacement {
    pub fn offset_by(&self, dx: f64, dy: f64) -> DrawPlacement {
        DrawPlacement {
            rect: [self.rect[0] + dx, self.rect[1] + dy, self.rect[2], self.rect[3]],
            points: self.points.iter().map(|&(x, y)| (x + dx, y + dy)).collect(),
            anchor: (self.anchor.0 + dx, self.anchor.1 + dy),
        }
    }
}

fn bounding(pts: &[(f64, f64)]) -> [f64; 4] {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (pts[0].0, pts[0].1, pts[0].0, pts[0].1);
    for &(x, y) in &pts[1..] {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    [min_x, min_y, max_x - min_x, max_y - min_y]
}

/// How long a polyline takes to draw at `speed` points per second (Swift
/// `Polyline.duration`): 0.2 to 6 seconds.
pub fn polyline_duration(points: &[(f64, f64)], speed: f64) -> f64 {
    let mut len = 0.0;
    for w in points.windows(2) {
        len += ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
    }
    (len / speed.max(1.0)).clamp(0.2, 6.0)
}

/// Where `spec` lands on the frame `mapping` (Swift `DrawGeometry.place`,
/// without an element). `None` for a free `answer` or a shape whose numbers
/// do not fit the mapping.
pub fn place(spec: &DrawSpec, mapping: &crate::plan::Mapping) -> Option<DrawPlacement> {
    let n = &spec.nums;
    if spec.shape == DrawShape::Answer && n.is_empty() {
        return None; // the client picks the place
    }
    let g = |x: i64, y: i64| mapping.to_global(x, y).ok();
    let sx = mapping.region[2] / f64::from(mapping.frame[0]);
    let sy = mapping.region[3] / f64::from(mapping.frame[1]);
    let len = |dx: i64, dy: i64| (dx as f64 * sx, dy as f64 * sy);
    match spec.shape {
        DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse | DrawShape::Erase => {
            if n.len() != 4 {
                return None;
            }
            let a = g(n[0], n[1])?;
            let (w, h) = len(n[2], n[3]);
            let (half_w, half_h) = len(1, 1);
            let rect = [a.0 - half_w / 2.0, a.1 - half_h / 2.0, w, h];
            Some(DrawPlacement {
                rect,
                points: Vec::new(),
                anchor: (rect[0] + rect[2] / 2.0, rect[1] + rect[3]),
            })
        }
        DrawShape::Circle => {
            if n.len() != 3 {
                return None;
            }
            let c = g(n[0], n[1])?;
            let r = n[2] as f64 * mapping.region[2] / f64::from(mapping.frame[0]);
            Some(DrawPlacement {
                rect: [c.0 - r, c.1 - r, 2.0 * r, 2.0 * r],
                points: Vec::new(),
                anchor: (c.0, c.1 + r),
            })
        }
        DrawShape::Line | DrawShape::Arrow => {
            if n.len() != 4 {
                return None;
            }
            let a = g(n[0], n[1])?;
            let b = g(n[2], n[3])?;
            Some(DrawPlacement {
                rect: bounding(&[a, b]),
                points: vec![a, b],
                anchor: a,
            })
        }
        DrawShape::Stroke => {
            if n.len() < 4 || n.len() % 2 != 0 {
                return None;
            }
            let mut pts = Vec::new();
            for j in (0..n.len()).step_by(2) {
                pts.push(g(n[j], n[j + 1])?);
            }
            let rect = bounding(&pts);
            Some(DrawPlacement {
                rect,
                points: pts,
                anchor: (rect[0] + rect[2] / 2.0, rect[1] + rect[3]),
            })
        }
        DrawShape::Pen | DrawShape::Marker => {
            if n.len() < 4 || n.len() % 2 != 0 {
                return None;
            }
            let (mut x, mut y) = (n[0], n[1]);
            let mut pts = vec![g(x, y)?];
            for j in (2..n.len()).step_by(2) {
                x += n[j];
                y += n[j + 1];
                pts.push(g(x, y)?);
            }
            let rect = bounding(&pts);
            Some(DrawPlacement {
                rect,
                points: pts,
                anchor: (rect[0] + rect[2] / 2.0, rect[1] + rect[3]),
            })
        }
        DrawShape::Step | DrawShape::Label | DrawShape::Card | DrawShape::Text | DrawShape::Answer => {
            if n.len() != 2 {
                return None;
            }
            let p = g(n[0], n[1])?;
            Some(DrawPlacement {
                rect: [p.0 - 13.0, p.1 - 13.0, 26.0, 26.0],
                points: Vec::new(),
                anchor: p,
            })
        }
    }
}

fn inset([x, y, w, h]: [f64; 4], dx: f64, dy: f64) -> [f64; 4] {
    [x - dx, y - dy, w + 2.0 * dx, h + 2.0 * dy]
}

/// Where the segment from `p` to the centre enters `r`.
fn edge_point(r: [f64; 4], from: (f64, f64), center: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (from.0 - center.0, from.1 - center.1);
    if dx == 0.0 && dy == 0.0 {
        return center;
    }
    let tx = if dx == 0.0 { f64::INFINITY } else { (r[2] / 2.0) / dx.abs() };
    let ty = if dy == 0.0 { f64::INFINITY } else { (r[3] / 2.0) / dy.abs() };
    let t = tx.min(ty).min(1.0);
    (center.0 + dx * t, center.1 + dy * t)
}

fn rect_contains([x, y, w, h]: [f64; 4], p: (f64, f64)) -> bool {
    p.0 >= x && p.0 <= x + w && p.1 >= y && p.1 <= y + h
}

/// Where `spec` lands on an element's frame `el` (global points), for `#N`
/// lines (Swift `DrawGeometry.placeOnElement`). `bounds` is the display the
/// drawing lands on, for choosing an arrow's start corner.
pub fn place_on_element(spec: &DrawSpec, el: [f64; 4], bounds: Option<[f64; 4]>) -> Option<DrawPlacement> {
    let [x, y, w, h] = el;
    let c = (x + w / 2.0, y + h / 2.0);
    let anchor = (x + w / 2.0, y + h);
    match spec.shape {
        DrawShape::Box | DrawShape::Highlight => Some(DrawPlacement {
            rect: inset(el, 4.0, 4.0),
            points: Vec::new(),
            anchor,
        }),
        DrawShape::Ellipse => Some(DrawPlacement {
            rect: inset(el, 10.0, 8.0),
            points: Vec::new(),
            anchor,
        }),
        DrawShape::Circle => {
            let r = (w * w + h * h).sqrt() / 2.0 + 4.0;
            Some(DrawPlacement {
                rect: [c.0 - r, c.1 - r, 2.0 * r, 2.0 * r],
                points: Vec::new(),
                anchor,
            })
        }
        DrawShape::Arrow => {
            let reach = 90.0;
            let dirs = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
            let mut start = (x - reach, y - reach * 0.6);
            for (dx, dy) in dirs {
                let s = (
                    (if dx < 0.0 { x } else { x + w }) + dx * reach,
                    (if dy < 0.0 { y } else { y + h }) + dy * reach * 0.6,
                );
                if bounds.is_none_or(|b| rect_contains(inset(b, 12.0, 12.0), s)) {
                    start = s;
                    break;
                }
            }
            let end = edge_point(inset(el, 6.0, 6.0), start, c);
            Some(DrawPlacement {
                rect: bounding(&[start, end]),
                points: vec![start, end],
                anchor: start,
            })
        }
        DrawShape::Step => {
            let p = (x - 4.0, y + h / 2.0);
            Some(DrawPlacement {
                rect: [p.0 - 13.0, p.1 - 13.0, 26.0, 26.0],
                points: Vec::new(),
                anchor: p,
            })
        }
        DrawShape::Label => Some(DrawPlacement {
            rect: el,
            points: Vec::new(),
            anchor: (x + w / 2.0, y + h + 6.0),
        }),
        DrawShape::Card | DrawShape::Answer => Some(DrawPlacement {
            rect: el,
            points: Vec::new(),
            anchor: (x + w + 12.0, y),
        }),
        _ => None,
    }
}

// ------------------------------------------------------------------ the board

/// Seconds a drawing fades in and out (Swift `DrawItem.fadeIn`/`fadeOut`).
pub const FADE_IN: f64 = 0.15;
pub const FADE_OUT: f64 = 0.8;

#[derive(Debug, Clone)]
pub struct DrawItem {
    pub spec: DrawSpec,
    pub place: DrawPlacement,
    /// When the drawing started.
    pub start: std::time::Instant,
    /// When it starts fading; `None` when kept (or an answer card).
    pub until: Option<std::time::Instant>,
    /// Draw-on time (ink: its pace; shapes: a short stroke-in).
    pub draw_time: f64,
    pub window: Option<u64>,
    pub on_element: bool,
}

impl DrawItem {
    pub fn keep(&self) -> bool {
        self.until.is_none()
    }
    pub fn name(&self) -> Option<&str> {
        self.spec.id.as_deref()
    }
    pub fn gone(&self, at: std::time::Instant) -> bool {
        self.until.is_some_and(|u| at > u + std::time::Duration::from_secs_f64(FADE_OUT))
    }
}

/// Every drawing on screen, with the limits (Swift `DrawBoard`).
#[derive(Debug, Default)]
pub struct DrawBoard {
    pub items: Vec<DrawItem>,
    pub max_on_screen: usize,
    pub max_kept: usize,
}

impl DrawBoard {
    pub fn new() -> DrawBoard {
        DrawBoard {
            items: Vec::new(),
            max_on_screen: MAX_ON_SCREEN,
            max_kept: MAX_KEPT,
        }
    }

    pub fn kept(&self) -> usize {
        self.items.iter().filter(|i| i.keep()).count()
    }

    /// Add a drawing, or replace the one with the same `@id`. Returns the
    /// names of drawings it pushed out (the oldest ones not kept). `Err` is
    /// the refusal (`draw_limit: ...`).
    pub fn add(&mut self, item: DrawItem) -> Result<Vec<String>, String> {
        if let Some(name) = item.name()
            && let Some(i) = self.items.iter().position(|it| it.name() == Some(name))
        {
            let was_kept = self.items[i].keep();
            if item.keep() && !was_kept && self.kept() >= self.max_kept {
                return Err(format!("draw_limit: at most {} kept drawings", self.max_kept));
            }
            self.items[i] = item;
            return Ok(Vec::new());
        }
        if item.keep() && self.kept() >= self.max_kept {
            return Err(format!(
                "draw_limit: at most {} kept drawings; erase some first",
                self.max_kept
            ));
        }
        let mut evicted = Vec::new();
        while self.items.len() >= self.max_on_screen {
            match self.items.iter().position(|i| !i.keep()) {
                Some(i) => {
                    let gone = self.items.remove(i);
                    if let Some(n) = gone.spec.id {
                        evicted.push(n);
                    }
                }
                None => return Err(format!("draw_limit: {} drawings on screen; clear first", self.max_on_screen)),
            }
        }
        self.items.push(item);
        Ok(evicted)
    }

    pub fn erase(&mut self, name: &str) -> Option<DrawItem> {
        let i = self.items.iter().position(|it| it.name() == Some(name))?;
        Some(self.items.remove(i))
    }

    /// The drawing named `name` goes (menu "Erase this drawing").
    pub fn dismiss(&mut self, name: &str) -> Option<DrawItem> {
        self.erase(name)
    }

    /// Every drawing on `window` goes (the window closed or minimized).
    pub fn dismiss_window(&mut self, window: u64) -> Vec<DrawItem> {
        let hit: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.window == Some(window))
            .map(|(i, _)| i)
            .collect();
        let mut out = Vec::new();
        for i in hit.into_iter().rev() {
            out.push(self.items.remove(i));
        }
        out
    }

    /// A window moved by (dx, dy): its drawings move with it (not drawings
    /// that follow an accessibility element).
    pub fn move_window(&mut self, window: u64, dx: f64, dy: f64) -> Vec<String> {
        let mut moved = Vec::new();
        for it in &mut self.items {
            if it.window == Some(window) && !it.on_element {
                it.place = it.place.offset_by(dx, dy);
                if let Some(n) = it.name() {
                    moved.push(n.to_string());
                }
            }
        }
        moved
    }

    /// The eraser: every drawing whose bounds touch `rect` goes.
    pub fn erase_touching(&mut self, rect: [f64; 4]) -> Vec<DrawItem> {
        let touches = |it: &DrawItem| {
            let [x, y, w, h] = it.place.rect;
            let grown = [x - 2.0, y - 2.0, w + 4.0, h + 4.0];
            intersects(grown, rect)
                || (it.place.anchor.0 >= rect[0]
                    && it.place.anchor.0 <= rect[0] + rect[2]
                    && it.place.anchor.1 >= rect[1]
                    && it.place.anchor.1 <= rect[1] + rect[3])
        };
        let hit: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| touches(it))
            .map(|(i, _)| i)
            .collect();
        let mut out = Vec::new();
        for i in hit.into_iter().rev() {
            out.push(self.items.remove(i));
        }
        out
    }

    pub fn clear(&mut self) -> Vec<DrawItem> {
        std::mem::take(&mut self.items)
    }

    pub fn expire(&mut self, at: std::time::Instant) {
        if self.items.iter().any(|it| it.gone(at)) {
            self.items.retain(|it| !it.gone(at));
        }
    }
}

pub fn intersects(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// True when the drawing's ink would cover part of a password field (Swift
/// `SecureFields.covers`).
pub fn covers_secure_field(place: &DrawPlacement, shape: DrawShape, fields: &[[f64; 4]]) -> bool {
    if fields.is_empty() {
        return false;
    }
    let r = match shape {
        DrawShape::Step | DrawShape::Label | DrawShape::Text | DrawShape::Card | DrawShape::Answer => {
            let a = [place.anchor.0 - 14.0, place.anchor.1 - 14.0, 28.0, 28.0];
            let [x, y, w, h] = place.rect;
            let min_x = a[0].min(x);
            let min_y = a[1].min(y);
            let max_x = (a[0] + a[2]).max(x + w);
            let max_y = (a[1] + a[3]).max(y + h);
            [min_x, min_y, max_x - min_x, max_y - min_y]
        }
        _ => inset(place.rect, 4.0, 4.0),
    };
    fields.iter().any(|&f| intersects(f, r))
}
