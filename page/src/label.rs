//! Bound labels: the text that belongs to a shape or an arrow (`sh.l`).
//!
//! A label is laid out from the item it belongs to, so it moves, resizes and restyles with it.
//! Inside a shape it sits centred in the shape's inscribed area (the part of the box the outline
//! leaves free: an ellipse's inner rectangle, a cylinder below its cap, a triangle's lower
//! part), wrapped to the area's width and shrunk, down to a floor, until it fits. On an arrow it
//! sits at the middle of the line, set off to one side, on a halo that hides what lies under it.
//!
//! Everything here is plain geometry in board px. Measuring text is the caller's: `measure`
//! gives the width of a string in a 100 px font, which is all the layout needs (widths scale
//! with size), so a label costs one measurement per word however far it shrinks.

use crate::geom::{self, Op};
use crate::shape::{Align, BoxKind, Style, DOC_WAVE, HEX_CUT, PARA_SKEW};

/// The width of `s` in the 100 px measuring font where no canvas is at hand (the SVG export, the
/// lints, a scene nobody gave a measure): 0.55 em a character. The one shared estimate.
pub fn approx_width(s: &str) -> f64 {
    s.chars().count() as f64 * 55.0
}

type MeasureFn = std::rc::Rc<dyn Fn(bool, bool, &str) -> f64>;

/// How a host measures label text (bold, italic, a line, in the 100 px measuring font). A scene
/// places and nudges arrow labels with it, so the ghost a drag shows is where the drawing,
/// which measures with the canvas, will put the label. None: [`approx_width`].
#[derive(Clone, Default)]
pub struct Measurer(Option<MeasureFn>);

impl Measurer {
    pub fn new(f: impl Fn(bool, bool, &str) -> f64 + 'static) -> Self {
        Measurer(Some(std::rc::Rc::new(f)))
    }

    pub fn width(&self, bold: bool, italic: bool, s: &str) -> f64 {
        match &self.0 {
            Some(f) => f(bold, italic, s),
            None => approx_width(s),
        }
    }
}

impl std::fmt::Debug for Measurer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Measurer(host)"
        } else {
            "Measurer(approx)"
        })
    }
}

/// The font size labels start at, board units.
pub const DEFAULT_SIZE: f64 = 0.018;
/// A frame's title and an arrow's label start at these.
pub const FRAME_SIZE: f64 = 0.018;
pub const EDGE_SIZE: f64 = 0.015;
/// A frame title's inset from the frame's edge, board px.
const FRAME_PAD: f64 = 4.0;
/// The smallest a label shrinks to, board units.
pub const FLOOR: f64 = 0.007;
/// The widest an arrow's label grows before it wraps, board units.
pub const EDGE_WIDTH: f64 = 0.16;
/// The steepest piece of a line (rise over run) that still widens its label, and how wide it
/// may make it, board units.
const SLOPE: f64 = 0.35;
const SLOPED_WIDTH: f64 = 0.3;
/// The halo behind an arrow's label, around the text, board px.
const HALO: f64 = 3.0;
/// The gap between an arrow's label and the line, board px.
const GAP: f64 = 3.0;

/// A label ready to draw: the font, colour and alignment, each line at its anchor point (x is
/// the left, the middle or the right of the line by `align`; y its vertical middle), and the
/// halo rectangle to clear first (arrows only).
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub font: String,
    pub colour: String,
    pub align: Align,
    pub lines: Vec<(String, f64, f64)>,
    pub halo: Option<[f64; 4]>,
    /// The box of the whole label, board px: x0, y0, x1, y1.
    pub bounds: [f64; 4],
    pub size: f64,
    /// What the label still overlaps (arrow labels: `shape <name>`, `frame border <name>`,
    /// `line <id>`), after it was moved off them as far as it could be. Empty: clear.
    pub overlaps: Vec<String>,
    /// The text did not fit and ends in an ellipsis.
    pub cut: bool,
    /// A token is wider than the room it was wrapped to (it is kept whole, so it overflows).
    pub over: bool,
}

impl Placed {
    /// The path that clears the halo, as ops (empty without one).
    pub fn halo_ops(&self) -> Vec<Op> {
        let Some([x0, y0, x1, y1]) = self.halo else {
            return vec![];
        };
        vec![
            Op::Begin,
            Op::MoveTo(x0, y0),
            Op::LineTo(x1, y0),
            Op::LineTo(x1, y1),
            Op::LineTo(x0, y1),
            Op::Close,
            Op::FillColor(0xff_ffff),
        ]
    }
}

/// The room a label has inside a shape, board px: x0, y0, x1, y1, as a share of the box
/// `bb` (board px). The inscribed area of each kind.
pub fn area(kind: BoxKind, bb: [f64; 4]) -> [f64; 4] {
    let [x0, y0, x1, y1] = bb;
    let (w, h) = (x1 - x0, y1 - y0);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let inset = |fx: f64, fy: f64| {
        [
            cx - w * fx / 2.0,
            cy - h * fy / 2.0,
            cx + w * fx / 2.0,
            cy + h * fy / 2.0,
        ]
    };
    let r = match kind {
        BoxKind::Rect => inset(0.92, 0.88),
        BoxKind::Ellipse => inset(
            std::f64::consts::FRAC_1_SQRT_2 * 0.96,
            std::f64::consts::FRAC_1_SQRT_2 * 0.96,
        ),
        BoxKind::Diamond => inset(0.5, 0.5),
        BoxKind::Hex => inset(1.0 - 2.0 * HEX_CUT - 0.04, 0.88),
        BoxKind::Para => inset(1.0 - 2.0 * PARA_SKEW - 0.04, 0.88),
        BoxKind::Doc => [
            x0 + w * 0.04,
            y0 + h * 0.04,
            x1 - w * 0.04,
            y1 - h * (DOC_WAVE * 2.0 + 0.04),
        ],
        BoxKind::Cyl => {
            // below the cap (an ellipse of 15% of the height, twice over), above the bottom curve
            let ry = (h * 0.15).min(w / 2.0);
            [
                x0 + w * 0.05,
                y0 + 2.0 * ry + h * 0.02,
                x1 - w * 0.05,
                y1 - ry - h * 0.02,
            ]
        }
        BoxKind::Tri => {
            // the lower part: at half the height the triangle is half as wide as its base
            [cx - w * 0.25, y0 + h * 0.5, cx + w * 0.25, y1 - h * 0.05]
        }
        // a title sits top-left inside, at a fixed size: the whole frame is its room (it wraps
        // and ends in an ellipsis rather than shrinking with the frame)
        BoxKind::Frame => {
            let p = FRAME_PAD;
            [x0 + p, y0 + p, x1 - p, y1 - p]
        }
    };
    // a hair of padding all round, so text never touches the outline
    let pad = (w.min(h) * 0.04).max(1.5);
    [
        r[0] + pad,
        r[1] + pad,
        (r[2] - pad).max(r[0] + pad),
        (r[3] - pad).max(r[1] + pad),
    ]
}

/// The words of `para`, with a number kept to its unit ("12 ms") and a short bracketed word
/// ("(ms)") to the word before it, so a wrap never splits them.
fn glue(para: &str) -> Vec<String> {
    let words: Vec<&str> = para.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        // a bracketed group of two or three words ("(see the notes)") is one token
        if w.starts_with('(') && !w.contains(')') {
            if let Some(n) = (1..=2).find(|&n| words.get(i + n).is_some_and(|x| x.contains(')'))) {
                let end = words[i + n];
                if end.ends_with(')') && words[i + 1..i + n].iter().all(|x| !x.contains(')')) {
                    let g = words[i..=i + n].join(" ");
                    i += n + 1;
                    out.push(g);
                    continue;
                }
            }
        }
        let unit = w.chars().count() <= 4
            && w.chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '%')
            && w.chars().all(|c| c.is_alphabetic() || c == '%' || c == '/');
        let short_bracket =
            w.chars().count() <= 5 && w.starts_with('(') && w.ends_with(')') && w.len() > 2;
        let after_number = out
            .last()
            .is_some_and(|p| p.chars().last().is_some_and(|c| c.is_ascii_digit()));
        match out.last_mut() {
            Some(p) if (unit && after_number) || short_bracket => {
                p.push(' ');
                p.push_str(w);
            }
            _ => out.push(w.to_string()),
        }
        i += 1;
    }
    out
}

/// Words of `text` broken into lines no wider than `max_w` (px) at `size` px. A word wider
/// than a line keeps a line of its own, whole. Paragraphs (newlines) stay apart.
fn wrap(text: &str, size: f64, max_w: f64, m: &mut dyn FnMut(&str) -> f64) -> Vec<(String, f64)> {
    let space = m(" ") * size / 100.0;
    let mut out: Vec<(String, f64)> = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut lw = 0.0;
        let flush = |line: &mut String, lw: &mut f64, out: &mut Vec<(String, f64)>| {
            if !line.is_empty() {
                out.push((std::mem::take(line), *lw));
                *lw = 0.0;
            }
        };
        let mut any = false;
        for word in glue(para) {
            let word = word.as_str();
            any = true;
            let ww = m(word) * size / 100.0;
            if ww > max_w {
                // wider than any line: it keeps its own line whole (never cut inside a token);
                // the label then overflows and `label_overflow` says so
                flush(&mut line, &mut lw, &mut out);
                line = word.to_string();
                lw = ww;
                continue;
            }
            if line.is_empty() {
                line = word.to_string();
                lw = ww;
            } else if lw + space + ww <= max_w {
                line.push(' ');
                line.push_str(word);
                lw += space + ww;
            } else {
                flush(&mut line, &mut lw, &mut out);
                line = word.to_string();
                lw = ww;
            }
        }
        if any {
            flush(&mut line, &mut lw, &mut out);
        } else {
            out.push((String::new(), 0.0));
        }
    }
    out
}

/// `lines` of a wrapped `text` evened out: the narrowest wrap that takes no more lines, so no
/// word is left alone under a long line.
fn balance(
    text: &str,
    size: f64,
    max_w: f64,
    lines: Vec<(String, f64)>,
    m: &mut dyn FnMut(&str) -> f64,
) -> Vec<(String, f64)> {
    // a line already over the width, or a cut one, stays as it is
    if lines.len() < 2
        || lines.iter().any(|l| l.1 > max_w + 1e-6)
        || lines.last().is_some_and(|l| l.0.ends_with('…'))
    {
        return lines;
    }
    let (mut lo, mut hi) = (0.0, max_w);
    let mut best = lines;
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        let t = wrap(text, size, mid, m);
        if t.len() <= best.len() && t.iter().all(|l| l.1 <= mid + 1e-6) {
            (best, hi) = (t, mid);
        } else {
            lo = mid;
        }
    }
    best
}

/// The text fitted to `aw` by `ah` px: the size it ended at and its lines with their widths.
/// It starts at `base` px and shrinks by a tenth at a time to `floor` px; at the floor what
/// still does not fit loses its last lines, ending in an ellipsis.
fn fit(
    text: &str,
    base: f64,
    floor: f64,
    aw: f64,
    ah: f64,
    m: &mut dyn FnMut(&str) -> f64,
) -> (f64, Vec<(String, f64)>) {
    let mut size = base.max(floor);
    loop {
        let lines = wrap(text, size, aw, m);
        let h = lines.len() as f64 * size * geom::LINE_HEIGHT;
        let wide = lines.iter().any(|l| l.1 > aw + 1e-6);
        if (h <= ah + 1e-6 && !wide) || size <= floor + 1e-9 {
            if h <= ah + 1e-6 {
                return (size, lines);
            }
            // at the floor and still too tall: keep the lines that fit, mark the cut
            let keep = ((ah / (size * geom::LINE_HEIGHT)).floor() as usize).max(1);
            let mut lines = lines;
            if lines.len() > keep {
                lines.truncate(keep);
                if let Some(last) = lines.last_mut() {
                    let mut t = last.0.clone();
                    while !t.is_empty() && (m(&format!("{t}…")) * size / 100.0) > aw {
                        t.pop();
                    }
                    last.0 = format!("{t}…");
                    last.1 = m(&last.0) * size / 100.0;
                }
            }
            return (size, lines);
        }
        size = (size * 0.9).max(floor);
    }
}

fn font(size: f64, b: bool, i: bool) -> String {
    format!(
        "{}{}px {}",
        geom::font_style(b, i),
        crate::json::num_to_string(size),
        geom::FONT
    )
}

/// The label of a shape of `kind` in box `bb` (board px), or `None` if it has none (or the
/// box is too small to hold any text at all). `ink` is the outline colour, which the text
/// takes when the style names none.
pub fn in_box(
    kind: BoxKind,
    bb: [f64; 4],
    st: &Style,
    ink: &str,
    bw: f64,
    m: &mut dyn FnMut(&str) -> f64,
) -> Option<Placed> {
    let text = st.l.as_deref().filter(|t| !t.trim().is_empty())?;
    let a = area(kind, bb);
    let (aw, ah) = (a[2] - a[0], a[3] - a[1]);
    if aw < 4.0 || ah < 4.0 {
        return None;
    }
    let base = st.fs.unwrap_or(if kind == BoxKind::Frame {
        FRAME_SIZE
    } else {
        DEFAULT_SIZE
    }) * bw;
    // a frame's title keeps its size: it never shrinks with the frame
    let floor = if kind == BoxKind::Frame {
        base
    } else {
        FLOOR * bw
    };
    let boldm = &mut |s: &str| m(s) * if st.b { 1.06 } else { 1.0 };
    // wrapped text keeps its size and every line, and breaks by the shared estimate, not by
    // the host's font: the live page, the PNG and the SVG break it in the same places
    let (size, lines) = if st.wr {
        let k = if st.b { 1.06 } else { 1.0 };
        (base, wrap(text, base, aw, &mut |s| approx_width(s) * k))
    } else {
        fit(text, base, floor.min(base), aw, ah, boldm)
    };
    let lh = size * geom::LINE_HEIGHT;
    let align = st.ta.unwrap_or(if kind == BoxKind::Frame {
        Align::Left
    } else {
        Align::Center
    });
    let total = lines.len() as f64 * lh;
    // a frame's title hugs the top; everything else is centred in its area
    let top = if kind == BoxKind::Frame {
        a[1]
    } else {
        a[1] + (ah - total) / 2.0
    };
    let x = match align {
        Align::Left => a[0],
        Align::Center => (a[0] + a[2]) / 2.0,
        Align::Right => a[2],
    };
    let wmax = lines.iter().map(|l| l.1).fold(0.0, f64::max);
    // for wrapped text: the shape is too short for its lines
    let cut = if st.wr {
        total > ah + 1e-6
    } else {
        lines.last().is_some_and(|l| l.0.ends_with('…')) && !text.ends_with('…')
    };
    let over = wmax > aw + 1e-6;
    let placed: Vec<(String, f64, f64)> = lines
        .into_iter()
        .enumerate()
        .map(|(k, (t, _))| (t, x, top + (k as f64 + 0.5) * lh))
        .collect();
    let (bx0, bx1) = match align {
        Align::Left => (x, x + wmax),
        Align::Center => (x - wmax / 2.0, x + wmax / 2.0),
        Align::Right => (x - wmax, x),
    };
    Some(Placed {
        font: font(size, st.b, st.i),
        colour: st.tc.clone().unwrap_or_else(|| ink.to_string()),
        align,
        lines: placed,
        halo: None,
        bounds: [bx0, top, bx1, top + total],
        size,
        overlaps: Vec::new(),
        cut,
        over,
    })
}

/// The height (board px) the box `bb` needs to hold its wrapped label: at least its own.
pub fn grown_height(kind: BoxKind, bb: [f64; 4], st: &Style, bw: f64) -> f64 {
    let [x0, y0, x1, y1] = bb;
    let mut h = y1 - y0;
    // the room is not a plain share of the height (a triangle, a cylinder), so close in on it
    for _ in 0..64 {
        let b = [x0, y0, x1, y0 + h];
        let Some(p) = in_box(kind, b, st, "#000000", bw, &mut |s| approx_width(s)) else {
            break;
        };
        let a = area(kind, b);
        let short = (p.bounds[3] - p.bounds[1]) - (a[3] - a[1]);
        if short <= 1e-6 {
            break;
        }
        h += short + 0.5;
    }
    h
}

/// What an arrow's label must stay off, in board px: shapes (solid), frames (their borders only:
/// a label inside one is fine) and the other lines, as polylines.
#[derive(Clone, Debug, Default)]
pub struct Obstacles {
    pub solid: Vec<([f64; 4], String)>,
    pub frames: Vec<([f64; 4], String)>,
    pub lines: Vec<(Vec<(f64, f64)>, String)>,
    /// The labels of the arrows placed before this one (their text boxes, board px, with the
    /// id of the arrow): a label keeps off those too.
    pub labels: Vec<([f64; 4], String)>,
    /// The stroke width of the arrow the label belongs to, board px: the label clears half of
    /// it as well as the gap (a heavy line otherwise reaches under its own label).
    pub own_w: f64,
}

fn rects_meet(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Whether the segment `p`-`q` passes through the rectangle `r` (touching an edge counts).
pub fn seg_meets_rect(p: (f64, f64), q: (f64, f64), r: &[f64; 4]) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let d = (q.0 - p.0, q.1 - p.1);
    for (pk, qk) in [
        (-d.0, p.0 - r[0]),
        (d.0, r[2] - p.0),
        (-d.1, p.1 - r[1]),
        (d.1, r[3] - p.1),
    ] {
        if pk.abs() < 1e-12 {
            if qk < 0.0 {
                return false;
            }
        } else {
            let t = qk / pk;
            if pk < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

impl Obstacles {
    /// What the rectangle `r` meets, by name.
    pub fn hits(&self, r: &[f64; 4]) -> Vec<String> {
        let mut n = Vec::new();
        for (s, name) in &self.solid {
            if rects_meet(r, s) {
                n.push(format!("shape {name}"));
            }
        }
        for (f, name) in &self.frames {
            let inner = [f[0] + 3.0, f[1] + 3.0, f[2] - 3.0, f[3] - 3.0];
            let inside =
                r[0] >= inner[0] && r[1] >= inner[1] && r[2] <= inner[2] && r[3] <= inner[3];
            if rects_meet(r, f) && !inside {
                n.push(format!("frame border {name}"));
            }
        }
        for (l, id) in &self.lines {
            if l.windows(2).any(|w| seg_meets_rect(w[0], w[1], r)) {
                n.push(format!("line {id}"));
            }
        }
        for (b, id) in &self.labels {
            if rects_meet(r, b) {
                n.push(format!("label {id}"));
            }
        }
        n
    }
}

/// The point at fraction `f` of the way along the polyline `pts` (board px), and the direction
/// of the piece it falls on.
fn along(pts: &[(f64, f64)], f: f64) -> Option<((f64, f64), (f64, f64))> {
    let len = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
    let total: f64 = pts.windows(2).map(|w| len(w[0], w[1])).sum();
    if total <= 0.0 {
        return None;
    }
    let mut left = total * f;
    for w in pts.windows(2) {
        let l = len(w[0], w[1]);
        if l <= 0.0 {
            continue;
        }
        if left <= l {
            let u = left / l;
            return Some((
                (
                    w[0].0 + (w[1].0 - w[0].0) * u,
                    w[0].1 + (w[1].1 - w[0].1) * u,
                ),
                ((w[1].0 - w[0].0) / l, (w[1].1 - w[0].1) / l),
            ));
        }
        left -= l;
    }
    None
}

/// The widest an arrow's label may be (board px), and where along the route (as a fraction of
/// its length) the middle of the run it was widened for lies. `lw` (a share of the board width)
/// sets the width outright; otherwise it is the usual column, or the longest horizontal run
/// less the label's halo, when that is wider (never past 0.6 of the board). A gently sloped
/// piece widens it too, up to `SLOPED_WIDTH`.
fn widest(route: &[(f64, f64)], st: &Style, bw: f64) -> (f64, Option<f64>) {
    let usual = EDGE_WIDTH * bw;
    let total: f64 = route
        .windows(2)
        .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
        .sum();
    // the longest run that is level (or nearly: a label reads beside a slight slope), and how
    // far along the route its middle is. Pieces that carry on the same way are one run, however
    // many bend nodes cut it up.
    let mut best: Option<(f64, f64)> = None;
    let mut before = 0.0;
    // the run so far: which way it goes, its length, where it began
    let mut run: Option<(f64, f64, f64)> = None;
    for w in route.windows(2) {
        let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
        let l = dx.hypot(dy);
        if l <= 0.0 {
            continue;
        }
        run = (dy.abs() <= 0.1 * l).then(|| match run {
            Some((way, len, from)) if way == dx.signum() => (way, len + l, from),
            _ => (dx.signum(), l, before),
        });
        if let Some((_, len, from)) = run {
            if best.is_none_or(|b| len > b.0) {
                best = Some((len, from + len / 2.0));
            }
        }
        before += l;
    }
    let mid = |b: (f64, f64)| (total > 0.0).then_some(b.1 / total);
    let widened = match (st.lw, best) {
        (Some(lw), b) => {
            let cap = lw * bw;
            (cap, b.filter(|b| cap > usual && b.0 > usual).and_then(mid))
        }
        (None, Some(b)) => {
            // `clamp` panics when its bounds are NaN or crossed, so keep them sane by hand
            let want = b.0 - 2.0 * (HALO + GAP);
            let cap = if want.is_nan() {
                usual
            } else {
                want.max(usual).min((0.6 * bw).max(usual))
            };
            (cap, (cap > usual).then(|| mid(b)).flatten())
        }
        (None, None) => (usual, None),
    };
    if st.lw.is_some() {
        return widened;
    }
    // A-270 94: a gently sloped piece has room beside it too. It widens the label by less than
    // a level run does, so that the label does not stand far off the slope.
    let mut before = 0.0;
    let mut out = widened;
    for w in route.windows(2) {
        let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
        let l = dx.hypot(dy);
        let want = (dx.abs() - 2.0 * (HALO + GAP)).min(SLOPED_WIDTH * bw);
        if dy.abs() <= SLOPE * dx.abs() && want > out.0 {
            out = (want, mid((l, before + l / 2.0)));
        }
        before += l;
    }
    out
}

/// The label of an arrow whose route (ends and bend nodes, board px) is `route`. It starts at
/// the middle of the line, off to its upper side; if that overlaps a shape, a frame's border or
/// another line (`obs`), other places along the line and the other side are tried, and the one
/// that overlaps least is kept (`overlaps` says how much is left).
pub fn on_line(
    route: &[(f64, f64)],
    st: &Style,
    ink: &str,
    bw: f64,
    m: &mut dyn FnMut(&str) -> f64,
    obs: &Obstacles,
) -> Option<Placed> {
    let text = st.l.as_deref().filter(|t| !t.trim().is_empty())?;
    let base = st.fs.unwrap_or(EDGE_SIZE) * bw;
    let floor = (FLOOR * bw).min(base);
    let boldm = &mut |s: &str| m(s) * if st.b { 1.06 } else { 1.0 };
    // How wide the label may grow before it wraps: `lw` when the style gives it, else the usual
    // narrow column, widened on a long horizontal run up to the length of that run. A widened
    // label is first tried at the middle of the run it was widened for.
    let (cap, run_mid) = widest(route, st, bw);
    let (size, lines) = fit(
        text,
        base,
        floor,
        cap,
        6.0 * base * geom::LINE_HEIGHT,
        boldm,
    );
    // A-270 94: one line when it fits, else lines of about one length
    let lines = balance(text, size, cap, lines, boldm);
    let lh = size * geom::LINE_HEIGHT;
    let (w, h) = (
        lines.iter().map(|l| l.1).fold(0.0, f64::max),
        lines.len() as f64 * lh,
    );
    let cut = lines.last().is_some_and(|l| l.0.ends_with('…')) && !text.ends_with('…');
    let over = w > cap + 1e-6;
    // the arrow's own route is an obstacle too: a bend of an elbow can pass the label's spot
    let absolute = st.ax.is_some() || st.ay.is_some();
    let manual = st.lx.is_some() || st.ly.is_some() || absolute;
    let mut obs = obs.clone();
    if !manual {
        obs.lines.push((route.to_vec(), "own".to_string()));
    }
    // where the label starts: `lt` along the route when the style says so, else the run it was
    // widened for, else the middle; the rest of the places follow, nearest the start first
    let first = st.lt.or(run_mid);
    let mut tries: Vec<f64> = first.into_iter().collect();
    tries.extend([0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8, 0.1, 0.9, 0.05, 0.95]);
    if manual {
        // a label the person or the agent placed by hand keeps to its spot: the first place
        // and the nudge, no search
        tries.truncate(1);
    }
    let mut best: Option<(Vec<String>, f64, f64)> = None;
    'search: for f in tries {
        let Some(((mx, my), (dx, dy))) = along(route, f) else {
            continue;
        };
        // off the line, to its upper side (to the right of a line that runs up or down); the
        // other side is the second choice
        let (mut nx, mut ny) = (dy, -dx);
        if dy.abs() > dx.abs() {
            if nx < 0.0 {
                (nx, ny) = (-nx, -ny);
            }
        } else if ny > 0.0 {
            (nx, ny) = (-nx, -ny);
        }
        let off = nx.abs() * (w / 2.0) + ny.abs() * (h / 2.0) + GAP + HALO + obs.own_w / 2.0;
        // close to the line on either side first, then a little further out on either side
        for (side, extra) in [(1.0, 0.0), (-1.0, 0.0), (1.0, 8.0), (-1.0, 8.0)] {
            let o = off + extra;
            let (mut cx, mut cy) = (mx + side * nx * o, my + side * ny * o);
            if manual {
                cx += st.lx.unwrap_or(0.0) * bw;
                cy += st.ly.unwrap_or(0.0) * bw;
            }
            // an absolute place wins over the line-relative home: the centre is exactly there
            if let Some(x) = st.ax {
                cx = x * bw;
            }
            if let Some(y) = st.ay {
                cy = y * bw;
            }
            let r = [
                cx - w / 2.0 - HALO,
                cy - h / 2.0 - HALO,
                cx + w / 2.0 + HALO,
                cy + h / 2.0 + HALO,
            ];
            let n = obs.hits(&r);
            let none = n.is_empty();
            if best.as_ref().is_none_or(|b| n.len() < b.0.len()) {
                best = Some((n, cx, cy));
            }
            if none || manual {
                break 'search;
            }
        }
    }
    let (overlaps, cx, cy) = best?;
    let top = cy - h / 2.0;
    let align = st.ta.unwrap_or(Align::Center);
    let x = match align {
        Align::Left => cx - w / 2.0,
        Align::Center => cx,
        Align::Right => cx + w / 2.0,
    };
    let placed: Vec<(String, f64, f64)> = lines
        .into_iter()
        .enumerate()
        .map(|(k, (t, _))| (t, x, top + (k as f64 + 0.5) * lh))
        .collect();
    let b = [cx - w / 2.0, top, cx + w / 2.0, top + h];
    Some(Placed {
        font: font(size, st.b, st.i),
        colour: st.tc.clone().unwrap_or_else(|| ink.to_string()),
        align,
        lines: placed,
        halo: Some([b[0] - HALO, b[1] - HALO, b[2] + HALO, b[3] + HALO]),
        bounds: b,
        size,
        overlaps,
        cut,
        over,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.55 em per character, as the SVG export measures.
    fn m(s: &str) -> f64 {
        approx_width(s)
    }

    fn st(l: &str) -> Style {
        Style {
            l: Some(l.into()),
            ..Style::default()
        }
    }

    const KINDS: [BoxKind; 9] = [
        BoxKind::Rect,
        BoxKind::Ellipse,
        BoxKind::Tri,
        BoxKind::Cyl,
        BoxKind::Diamond,
        BoxKind::Hex,
        BoxKind::Para,
        BoxKind::Doc,
        BoxKind::Frame,
    ];

    #[test]
    fn a_label_stays_inside_its_shapes_area_for_every_kind_and_length() {
        let bb = [100.0, 50.0, 300.0, 170.0];
        for k in KINDS {
            let a = area(k, bb);
            for t in [
                "OK",
                "Authentication service",
                "a very long label that has to wrap over several lines and shrink to fit the shape it is in",
                "supercalifragilisticexpialidocious_and_more_without_any_spaces_at_all",
            ] {
                let p = in_box(k, bb, &st(t), "#1f2937", 1000.0, &mut m).unwrap();
                let [x0, y0, x1, y1] = p.bounds;
                // a token wider than the room is never cut: it overflows and says so (70)
                assert!(
                    p.over || (x0 >= a[0] - 1e-6 && x1 <= a[2] + 1e-6),
                    "{k:?} {t}: x {x0}..{x1} vs {a:?}"
                );
                assert!(y0 >= a[1] - 1e-6 && y1 <= a[3] + 1e-6, "{k:?} {t}: y {y0}..{y1} vs {a:?}");
                // and the area is inside the box
                assert!(a[0] >= bb[0] && a[2] <= bb[2] && a[1] >= bb[1] && a[3] <= bb[3]);
            }
        }
    }

    #[test]
    fn a_centred_label_is_centred_in_its_area_both_ways() {
        let bb = [0.0, 0.0, 200.0, 100.0];
        let p = in_box(BoxKind::Rect, bb, &st("Hi"), "#000000", 1000.0, &mut m).unwrap();
        let a = area(BoxKind::Rect, bb);
        let (cx, cy) = ((a[0] + a[2]) / 2.0, (a[1] + a[3]) / 2.0);
        assert!(
            (p.lines[0].1 - cx).abs() < 1e-6,
            "x {} vs {cx}",
            p.lines[0].1
        );
        assert!(
            (p.lines[0].2 - cy).abs() < 1e-6,
            "y {} vs {cy}",
            p.lines[0].2
        );
        assert_eq!(p.align, Align::Center);
    }

    #[test]
    fn a_number_stays_with_its_unit_and_a_short_bracket_with_its_word() {
        assert_eq!(glue("takes 12 ms (ms) now"), ["takes", "12 ms (ms)", "now"]);
        assert_eq!(glue("a 5 %"), ["a", "5 %"]);
        assert_eq!(glue("wait for ms"), ["wait", "for", "ms"]);
        let mut m = |s: &str| s.chars().count() as f64 * 10.0;
        // each char 1 px wide at size 10: a line holds 7 chars; "12 ms" never splits
        let lines = wrap("abcd 12 ms", 10.0, 7.0, &mut m);
        let text: Vec<&str> = lines.iter().map(|l| l.0.as_str()).collect();
        assert_eq!(text, ["abcd", "12 ms"]);
    }

    #[test]
    fn a_wrap_never_cuts_inside_a_token_and_a_short_bracket_group_stays_together() {
        let lines = |t: &str, w: f64| -> Vec<String> {
            wrap(t, 10.0, w, &mut |s: &str| m(s))
                .into_iter()
                .map(|l| l.0)
                .collect()
        };
        // a token wider than the line stays whole on a line of its own
        let l = lines("see unbreakable_identifier_here now", 60.0);
        assert!(
            l.contains(&"unbreakable_identifier_here".to_string()),
            "{l:?}"
        );
        // a bracket group of up to three words is one token
        let l = lines("sent over the wire (see the notes) today", 100.0);
        assert!(l.iter().any(|x| x.contains("(see the notes)")), "{l:?}");
        // and a label with such a token reports the overflow
        let p = in_box(
            BoxKind::Rect,
            [0.0, 0.0, 60.0, 40.0],
            &st("unbreakable_identifier_here_and_more"),
            "#000000",
            1000.0,
            &mut m,
        )
        .unwrap();
        assert!(p.over);
        assert!(
            p.lines.iter().all(|l| !l.0.is_empty()) && p.lines.len() == 1,
            "{:?}",
            p.lines
        );
    }

    #[test]
    fn it_shrinks_to_fit_but_never_below_the_floor() {
        let bb = [0.0, 0.0, 120.0, 60.0];
        let long = "word ".repeat(40);
        let p = in_box(BoxKind::Rect, bb, &st(&long), "#000000", 1000.0, &mut m).unwrap();
        assert!(p.size < DEFAULT_SIZE * 1000.0);
        assert!(p.size >= FLOOR * 1000.0 - 1e-9);
        // so long that even the floor cannot hold it: cut with an ellipsis, still inside
        let huge = "word ".repeat(400);
        let p = in_box(BoxKind::Rect, bb, &st(&huge), "#000000", 1000.0, &mut m).unwrap();
        assert!(p.lines.last().unwrap().0.ends_with('…'));
        assert!(p.bounds[3] <= area(BoxKind::Rect, bb)[3] + 1e-6);
    }

    #[test]
    fn a_frames_title_hugs_the_top_left_and_a_cylinders_text_sits_below_its_cap() {
        let bb = [0.0, 0.0, 400.0, 300.0];
        let f = in_box(
            BoxKind::Frame,
            bb,
            &st("Backend"),
            "#000000",
            1000.0,
            &mut m,
        )
        .unwrap();
        assert_eq!(f.align, Align::Left);
        assert!(f.lines[0].2 < 60.0 && f.lines[0].1 < 40.0);
        let c = in_box(
            BoxKind::Cyl,
            [0.0, 0.0, 200.0, 200.0],
            &st("DB"),
            "#000000",
            1000.0,
            &mut m,
        )
        .unwrap();
        assert!(
            c.lines[0].2 > 2.0 * 0.15 * 200.0,
            "below the cap: {}",
            c.lines[0].2
        );
    }

    #[test]
    fn size_colour_bold_and_align_come_from_the_style() {
        let s = Style {
            l: Some("x".into()),
            fs: Some(0.03),
            tc: Some("#2563eb".into()),
            b: true,
            ta: Some(Align::Right),
            ..Style::default()
        };
        let p = in_box(
            BoxKind::Rect,
            [0.0, 0.0, 300.0, 200.0],
            &s,
            "#000000",
            1000.0,
            &mut m,
        )
        .unwrap();
        assert_eq!(p.colour, "#2563eb");
        assert!(
            p.font.starts_with("700 ") && p.font.contains("30px"),
            "{}",
            p.font
        );
        assert_eq!(p.align, Align::Right);
    }

    #[test]
    fn a_heavy_line_pushes_its_label_off_by_half_its_stroke() {
        let line = [(0.0, 100.0), (400.0, 100.0)];
        let at = |w: f64| {
            let o = Obstacles {
                own_w: w,
                ..Default::default()
            };
            on_line(&line, &st("sql"), "#000000", 1000.0, &mut m, &o)
                .unwrap()
                .bounds
        };
        let (thin, heavy) = (at(0.0), at(12.0));
        assert!(
            (thin[3] - heavy[3] - 6.0).abs() < 1e-6,
            "{thin:?} {heavy:?}"
        );
        // the label's lower edge clears the stroke's upper edge
        assert!(heavy[3] < 100.0 - 6.0);
    }

    #[test]
    fn an_arrows_label_is_off_the_line_on_a_halo() {
        // a horizontal line: the label rides above it
        let p = on_line(
            &[(0.0, 100.0), (400.0, 100.0)],
            &st("sql"),
            "#000000",
            1000.0,
            &mut m,
            &Obstacles::default(),
        )
        .unwrap();
        assert!(p.bounds[3] < 100.0, "above the line: {:?}", p.bounds);
        let h = p.halo.unwrap();
        assert!(h[0] < p.bounds[0] && h[2] > p.bounds[2]);
        assert!(((p.bounds[0] + p.bounds[2]) / 2.0 - 200.0).abs() < 1e-6);
        // a vertical one: to the right of it
        let v = on_line(
            &[(100.0, 0.0), (100.0, 400.0)],
            &st("sql"),
            "#000000",
            1000.0,
            &mut m,
            &Obstacles::default(),
        )
        .unwrap();
        assert!(v.bounds[0] > 100.0, "right of the line: {:?}", v.bounds);
        // a bent one is labelled at the middle of its length
        let b = on_line(
            &[(0.0, 0.0), (100.0, 0.0), (100.0, 300.0)],
            &st("x"),
            "#000000",
            1000.0,
            &mut m,
            &Obstacles::default(),
        )
        .unwrap();
        assert!(b.bounds[1] > 40.0, "{:?}", b.bounds);
    }

    #[test]
    fn a_long_level_run_lets_the_label_widen_before_it_wraps_and_label_max_width_sets_it() {
        let text = "validates the token then forwards the request";
        let wide = |route: &[(f64, f64)], lw: Option<f64>| {
            let s = Style { lw, ..st(text) };
            on_line(route, &s, "#000000", 1000.0, &mut m, &Obstacles::default()).unwrap()
        };
        let short = wide(&[(0.0, 0.0), (180.0, 0.0)], None);
        let long = wide(&[(0.0, 0.0), (900.0, 0.0)], None);
        assert!(
            short.lines.len() > 1,
            "the usual column wraps it: {:?}",
            short.lines
        );
        assert!(long.lines.len() < short.lines.len(), "{:?}", long.lines);
        // the widened label is centred on its run
        let mid = (long.bounds[0] + long.bounds[2]) / 2.0;
        assert!((mid - 450.0).abs() < 1.0, "{mid}");
        // a steep line is not widened, whatever its length
        let steep = wide(&[(0.0, 0.0), (0.0, 900.0)], None);
        assert_eq!(steep.lines.len(), short.lines.len());
        // label_max_width: a narrow cap wraps more, a wide one wraps less, on any line
        let narrow = wide(&[(0.0, 0.0), (900.0, 0.0)], Some(0.08));
        assert!(narrow.lines.len() > long.lines.len(), "{:?}", narrow.lines);
        let broad = wide(&[(0.0, 0.0), (0.0, 900.0)], Some(0.6));
        assert!(broad.lines.len() < steep.lines.len(), "{:?}", broad.lines);
        // and it never grows past the segment it sits on
        let tight = wide(&[(0.0, 0.0), (120.0, 0.0)], None);
        assert!(
            tight.bounds[2] - tight.bounds[0] <= 160.0 + 1e-6,
            "{:?}",
            tight.bounds
        );
    }

    #[test]
    fn a_wrapped_arrow_label_is_balanced() {
        let mut m = |s: &str| s.len() as f64 * 50.0;
        let text = "aaaa bbbb cccc dd";
        let greedy = wrap(text, 10.0, 75.0, &mut m);
        assert_eq!(greedy[1].0, "dd", "{greedy:?}");
        let even = balance(text, 10.0, 75.0, greedy, &mut m);
        let words: Vec<&str> = even.iter().map(|l| l.0.as_str()).collect();
        assert_eq!(words, ["aaaa bbbb", "cccc dd"]);
    }

    #[test]
    fn no_label_no_placement() {
        assert!(in_box(
            BoxKind::Rect,
            [0.0, 0.0, 100.0, 100.0],
            &Style::default(),
            "#000000",
            1000.0,
            &mut m
        )
        .is_none());
        assert!(on_line(
            &[(0.0, 0.0), (10.0, 0.0)],
            &st("  "),
            "#000000",
            1000.0,
            &mut m,
            &Obstacles::default()
        )
        .is_none());
    }

    #[test]
    fn an_arrow_label_moves_off_what_it_would_cover() {
        let line = [(0.0, 100.0), (400.0, 100.0)];
        let clear = on_line(
            &line,
            &st("sql"),
            "#000000",
            1000.0,
            &mut m,
            &Obstacles::default(),
        )
        .unwrap();
        assert!(clear.overlaps.is_empty());
        // a frame border runs through the middle: the label slides along the line
        let obs = Obstacles {
            frames: vec![([190.0, 0.0, 210.0, 300.0], "f".into())],
            ..Obstacles::default()
        };
        let p = on_line(&line, &st("sql"), "#000000", 1000.0, &mut m, &obs).unwrap();
        assert!(p.overlaps.is_empty(), "{:?}", p.bounds);
        assert!(
            (p.bounds[0] + p.bounds[2]) / 2.0 > 210.0 || (p.bounds[0] + p.bounds[2]) / 2.0 < 190.0
        );
        // a shape covering the whole line cannot be avoided: the overlap is reported
        let obs = Obstacles {
            solid: vec![([-10.0, -500.0, 500.0, 500.0], "big".into())],
            ..Obstacles::default()
        };
        assert_eq!(
            on_line(&line, &st("sql"), "#000000", 1000.0, &mut m, &obs)
                .unwrap()
                .overlaps,
            ["shape big"]
        );
    }

    /// Item 5: the placer keeps off other arrows' labels and lines, scores the least-bad spot
    /// when none is clear, and a hand nudge (`lx`, `ly`) or a start (`lt`) is respected.
    #[test]
    fn the_placer_keeps_off_other_labels_and_lines_and_respects_a_nudge() {
        let line = [(0.0, 100.0), (400.0, 100.0)];
        let ink = "#000000";
        let free = on_line(
            &line,
            &st("sql"),
            ink,
            1000.0,
            &mut m,
            &Obstacles::default(),
        )
        .unwrap();
        // another arrow's label sits where this one would: it goes elsewhere
        let obs = Obstacles {
            labels: vec![(free.bounds, "other".into())],
            ..Obstacles::default()
        };
        let p = on_line(&line, &st("sql"), ink, 1000.0, &mut m, &obs).unwrap();
        assert!(p.overlaps.is_empty(), "{:?}", p.overlaps);
        assert_ne!(p.bounds, free.bounds);
        // a line parallel above and below, close by: the label picks a clear spot along the line
        let obs = Obstacles {
            lines: vec![
                (vec![(150.0, 70.0), (250.0, 70.0)], "up".into()),
                (vec![(150.0, 130.0), (250.0, 130.0)], "down".into()),
            ],
            ..Obstacles::default()
        };
        let p = on_line(&line, &st("sql"), ink, 1000.0, &mut m, &obs).unwrap();
        assert!(p.overlaps.is_empty(), "{:?}", p.overlaps);
        // boxed in on every side along the whole line: the least-bad spot, and it says so
        let obs = Obstacles {
            lines: vec![
                (vec![(-50.0, 50.0), (450.0, 50.0)], "a".into()),
                (vec![(-50.0, 150.0), (450.0, 150.0)], "b".into()),
            ],
            solid: vec![
                ([-50.0, 60.0, 450.0, 92.0], "s".into()),
                ([-50.0, 108.0, 450.0, 140.0], "t".into()),
            ],
            ..Obstacles::default()
        };
        let p = on_line(&line, &st("sql"), ink, 1000.0, &mut m, &obs).unwrap();
        assert!(!p.overlaps.is_empty());
        // a nudge moves the label from where it starts, and the placer leaves it there
        let mut s = st("sql");
        s.lx = Some(0.0);
        s.ly = Some(0.0);
        let home = on_line(&line, &s, ink, 1000.0, &mut m, &Obstacles::default()).unwrap();
        s.lx = Some(0.05);
        s.ly = Some(-0.02);
        let nudged = on_line(&line, &s, ink, 1000.0, &mut m, &obs).unwrap();
        assert!((nudged.bounds[0] - home.bounds[0] - 50.0).abs() < 1e-6);
        assert!((nudged.bounds[1] - home.bounds[1] + 20.0).abs() < 1e-6);
        // an absolute place puts the label centre exactly there, whatever the line does
        let mut s = st("sql");
        s.ax = Some(0.3);
        s.ay = Some(0.1);
        let at = on_line(&line, &s, ink, 1000.0, &mut m, &obs).unwrap();
        let c = [
            (at.bounds[0] + at.bounds[2]) / 2.0,
            (at.bounds[1] + at.bounds[3]) / 2.0,
        ];
        assert!((c[0] - 300.0).abs() < 1e-6 && (c[1] - 100.0).abs() < 1e-6);
        // lt starts the label along the route
        let mut s = st("sql");
        s.lt = Some(0.8);
        let p = on_line(&line, &s, ink, 1000.0, &mut m, &Obstacles::default()).unwrap();
        let cx = (p.bounds[0] + p.bounds[2]) / 2.0;
        assert!((cx - 320.0).abs() < 1e-6, "{cx}");
    }

    #[test]
    fn a_frame_title_keeps_its_size_however_small_the_frame() {
        let mut s = st("Build");
        s.fs = None;
        let big = in_box(
            BoxKind::Frame,
            [0.0, 0.0, 600.0, 400.0],
            &s,
            "#000000",
            1000.0,
            &mut m,
        )
        .unwrap();
        let small = in_box(
            BoxKind::Frame,
            [0.0, 0.0, 300.0, 40.0],
            &s,
            "#000000",
            1000.0,
            &mut m,
        )
        .unwrap();
        assert_eq!(big.size, small.size);
        assert!(small.bounds[0] < 20.0 && small.bounds[1] < 20.0, "top-left");
    }

    #[test]
    fn a_level_run_cut_into_pieces_still_gives_its_whole_width() {
        let st = Style::default();
        let cut = [(0.0, 0.0), (100.0, 0.0), (200.0, 4.0), (300.0, 4.0)];
        let (cap, mid) = widest(&cut, &st, 1000.0);
        assert!(cap > 250.0, "{cap}");
        assert!(mid.is_some_and(|m| (m - 0.5).abs() < 0.05), "{mid:?}");
    }

    #[test]
    fn a_gently_sloped_run_widens_the_label_and_a_steep_one_does_not() {
        let st = Style::default();
        let (cap, mid) = widest(&[(0.0, 0.0), (500.0, 125.0)], &st, 1000.0);
        assert!((cap - 300.0).abs() < 1e-9, "{cap}");
        assert!(mid.is_some_and(|m| (m - 0.5).abs() < 0.01), "{mid:?}");
        let (cap, _) = widest(&[(0.0, 0.0), (500.0, 500.0)], &st, 1000.0);
        assert!((cap - 160.0).abs() < 1e-9, "{cap}");
    }

    #[test]
    fn the_widest_run_never_panics_on_odd_widths() {
        let route = [(0.0, 0.0), (400.0, 0.0)];
        let st = Style::default();
        // a board width that is zero, negative or NaN must not make `clamp` panic
        for bw in [0.0, -5.0, f64::NAN, 1000.0] {
            let (cap, _) = widest(&route, &st, bw);
            assert!(cap.is_nan() || cap.is_finite());
        }
        // a long level run widens the label, but never past 0.6 of the board
        let (cap, _) = widest(&[(0.0, 0.0), (5000.0, 0.0)], &st, 1000.0);
        assert!((cap - 600.0).abs() < 1e-9, "{cap}");
    }
}
