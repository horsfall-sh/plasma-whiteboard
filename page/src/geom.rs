//! Shapes: line widths, bounding boxes, the curves strokes are drawn along, the finger
//! smoothing, colours and pings. Nothing here touches a canvas: a stroke's outline comes back
//! as a list of [`Op`]s for the render module to replay, so the drawing rules of app.js
//! (`dot`, `seg`, `drawFull`, `drawText`, `bbox`, `curveThrough`, `steady`, `hueHex`,
//! `onPing`) are tested on the host.

use crate::view::js_round;

/// The simplification tolerance: about a third of a pixel on a 1300 px page.
pub const EPS: f64 = 0.00025;
pub const ERASER_SCALE: f64 = 6.0;
/// The eraser that reaches into shapes: it erases everything drawn under it (handwriting,
/// shapes, arrows and text). Every eraser mark made before v0.3.2 carries this colour.
pub const ERASER_COLOR: &str = "#ffffff";
/// The eraser from v0.3.2 on: it erases handwriting only.
pub const ERASER_INK: &str = "#fffffe";
/// Font size of a text item = its width times this.
pub const TEXT_SCALE: f64 = 5.0;
pub const LINE_HEIGHT: f64 = 1.25;
pub const FONT: &str = "-apple-system, \"Segoe UI\", Roboto, Helvetica, Arial, sans-serif";
/// Turns sharper than about 70 degrees are corners.
pub const CORNER_COS: f64 = 0.35;
/// A ping with no layer colour.
pub const PING_COLOR: &str = "#e67e22";

/// What an eraser stroke erases. Neither kind can reach the grid: an eraser removes what was
/// drawn and never paints, and the grid is not drawn on a canvas at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Erase {
    /// Handwriting only.
    Ink,
    /// Handwriting and the diagram under it: shapes, arrows and text.
    All,
}

/// The eraser a freehand stroke of colour `c` is, if any. A stroke says it is an eraser by
/// its colour alone, because a stroke in progress carries a colour and nothing else (`b` and
/// `e` have no `sh`). The match ignores case, since the relay accepts hex colours in either.
/// Only freehand strokes are asked: a white shape or white text is drawn
/// ([`crate::proto::Item::eraser`]).
pub fn eraser(c: &str) -> Option<Erase> {
    if c.eq_ignore_ascii_case(ERASER_INK) {
        Some(Erase::Ink)
    } else if c.eq_ignore_ascii_case(ERASER_COLOR) {
        Some(Erase::All)
    } else {
        None
    }
}

/// `r5`: round to 5 decimals so points stay short on the wire.
pub fn r5(v: f64) -> f64 {
    js_round(v * 1e5) / 1e5
}

/// `simplify`: Ramer-Douglas-Peucker through smooth/ (in f32, as the page passed it), then
/// each value rounded with `r5`. Two points or fewer come back unchanged.
pub fn simplify(pts: &[f64], eps: f64) -> Vec<f64> {
    let n = pts.len() / 3;
    if n <= 2 {
        return pts.to_vec();
    }
    let mut buf: Vec<f32> = pts[..n * 3].iter().map(|&v| v as f32).collect();
    let m = wb_smooth::simplify(&mut buf, eps as f32);
    buf[..m * 3].iter().map(|&v| r5(v as f64)).collect()
}

/// `lineW`: a stroke's width in px at pressure `p`, board width `bw`.
pub fn line_w(w: f64, bw: f64, p: f64) -> f64 {
    0.6f64.max(w * bw * (0.4 + 1.2 * p))
}

/// One drawing step on a 2D context, in board px (board units times `bw`).
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    LineWidth(f64),
    Begin,
    MoveTo(f64, f64),
    Quad(f64, f64, f64, f64),
    Bezier(f64, f64, f64, f64, f64, f64),
    Stroke,
    /// A filled disc: centre and radius.
    Disc(f64, f64, f64),
    /// Shapes and lines (A-166).
    LineTo(f64, f64),
    Close,
    Fill,
    /// A whole ellipse path: centre and radii.
    Ellipse(f64, f64, f64, f64),
    /// `globalAlpha`, for ghosts on the live canvas.
    Alpha(f64),
    /// Fill the path with this colour (0xrrggbb), not the item's: a bucket fill.
    FillColor(u32),
    /// `setLineDash([dash, gap])` in board px; (0, 0) is solid again.
    Dash(f64, f64),
    /// A soft drop shadow under what is drawn next (shape shadows).
    Shadow(bool),
    /// Fill the path with a linear gradient over a box `[x0, y0, x1, y1]` (board px): colours
    /// `from` and `to` (0xrrggbb), `angle` in degrees clockwise from 12 o'clock, the way the
    /// colour runs, and `hard` (0 smooth to 1 a hard edge in the middle).
    Gradient {
        from: u32,
        to: u32,
        angle: f64,
        hard: f64,
        bb: [f64; 4],
    },
}

/// The ends of a gradient's line across `bb` and where its two colours finish: the line runs
/// through the centre along `angle` (0 = up, clockwise) and reaches the corners' projection.
pub fn gradient_line(angle: f64, bb: [f64; 4]) -> ((f64, f64), (f64, f64)) {
    let (w, h) = (bb[2] - bb[0], bb[3] - bb[1]);
    let (cx, cy) = (bb[0] + w / 2.0, bb[1] + h / 2.0);
    let a = angle.to_radians();
    let (dx, dy) = (a.sin(), -a.cos());
    let half = (w * dx.abs() + h * dy.abs()) / 2.0;
    (
        (cx - dx * half, cy - dy * half),
        (cx + dx * half, cy + dy * half),
    )
}

/// The two stop positions of a gradient with hardness `hard`: the first colour holds to the
/// first, the second from the other.
pub fn gradient_stops(hard: f64) -> (f64, f64) {
    let p = 0.5 * hard.clamp(0.0, 1.0);
    (p, 1.0 - p)
}

/// `dot`: a one-point stroke.
pub fn dot(pts: &[f64], w: f64, bw: f64) -> Op {
    if pts.len() < 3 {
        return Op::Disc(0.0, 0.0, 0.0);
    }
    Op::Disc(pts[0] * bw, pts[1] * bw, line_w(w, bw, pts[2]) / 2.0)
}

/// `seg`: the live-canvas piece that ends at the midpoint between points i-1 and i.
pub fn seg(pts: &[f64], w: f64, bw: f64, i: usize) -> Vec<Op> {
    if i == 0 || pts.len() < i * 3 + 3 {
        return vec![];
    }
    let (j, k) = ((i - 1) * 3, i * 3);
    let (x1, y1, x2, y2) = (pts[j] * bw, pts[j + 1] * bw, pts[k] * bw, pts[k + 1] * bw);
    let mut ops = vec![
        Op::LineWidth(line_w(w, bw, (pts[j + 2] + pts[k + 2]) / 2.0)),
        Op::Begin,
    ];
    if i == 1 {
        ops.push(Op::MoveTo(x1, y1));
    } else {
        ops.push(Op::MoveTo(
            (pts[j - 3] * bw + x1) / 2.0,
            (pts[j - 2] * bw + y1) / 2.0,
        ));
    }
    ops.push(Op::Quad(x1, y1, (x1 + x2) / 2.0, (y1 + y2) / 2.0));
    ops.push(Op::Stroke);
    ops
}

/// `drawFull` for a stroke (not text): a smooth curve through the points, each piece a cubic
/// whose tangents follow the neighbouring points (Catmull-Rom), held to a third of the shorter
/// neighbouring piece; sharp turns stay corners. Pieces of the same width share one path.
pub fn full(pts: &[f64], w: f64, bw: f64) -> Vec<Op> {
    let n = pts.len() / 3;
    if n == 0 {
        return vec![];
    }
    if n == 1 {
        return vec![dot(pts, w, bw)];
    }
    let p = pts;
    let mut ops = Vec::with_capacity(n + 4);
    let mut lw = line_w(w, bw, (p[2] + p[5]) / 2.0);
    ops.push(Op::LineWidth(lw));
    let (mut x1, mut y1) = (p[0] * bw, p[1] * bw);
    ops.push(Op::Begin);
    ops.push(Op::MoveTo(x1, y1));
    let (mut ux, mut uy, mut len_in) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n - 1 {
        let k = i * 3;
        let (x2, y2) = (p[k + 3] * bw, p[k + 4] * bw);
        let len = hypot(x2 - x1, y2 - y1);
        let (mut vx, mut vy, mut len_out) = (0.0, 0.0, 0.0);
        if i < n - 2 && len > 0.0 {
            let (x3, y3) = (p[k + 6] * bw, p[k + 7] * bw);
            len_out = hypot(x3 - x2, y3 - y2);
            if len_out > 0.0 {
                let cos = ((x2 - x1) * (x3 - x2) + (y2 - y1) * (y3 - y2)) / (len * len_out);
                if cos > CORNER_COS {
                    let d = or1(hypot(x3 - x1, y3 - y1));
                    vx = (x3 - x1) / d;
                    vy = (y3 - y1) / d;
                }
            }
        }
        let wi = line_w(w, bw, (p[k + 2] + p[k + 5]) / 2.0);
        if wi != lw {
            ops.push(Op::Stroke);
            lw = wi;
            ops.push(Op::LineWidth(lw));
            ops.push(Op::Begin);
            ops.push(Op::MoveTo(x1, y1));
        }
        let a = len.min(or_else(len_in, len)) / 3.0;
        let b = len.min(or_else(len_out, len)) / 3.0;
        ops.push(Op::Bezier(
            x1 + ux * a,
            y1 + uy * a,
            x2 - vx * b,
            y2 - vy * b,
            x2,
            y2,
        ));
        x1 = x2;
        y1 = y2;
        ux = vx;
        uy = vy;
        len_in = len;
    }
    ops.push(Op::Stroke);
    ops
}

/// `Math.hypot` of two numbers as V8 works it out (scale by the larger, Kahan-sum the
/// squares), which can differ in the last bit from libm's `hypot`. Points that a finger's
/// line is re-sampled at go on the wire, so they must be the same doubles.
pub fn hypot(a: f64, b: f64) -> f64 {
    let (a, b) = (a.abs(), b.abs());
    if a.is_infinite() || b.is_infinite() {
        return f64::INFINITY;
    }
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let max = a.max(b);
    if max == 0.0 {
        return 0.0;
    }
    let (mut sum, mut comp) = (0.0f64, 0.0f64);
    for v in [a, b] {
        let r = v / max;
        let s = r * r - comp;
        let p = sum + s;
        comp = (p - sum) - s;
        sum = p;
    }
    sum.sqrt() * max
}

/// JavaScript `x || 1` for a number.
fn or1(x: f64) -> f64 {
    or_else(x, 1.0)
}

/// JavaScript `x || y` for numbers: 0 and NaN are falsy.
fn or_else(x: f64, y: f64) -> f64 {
    if x == 0.0 || x.is_nan() {
        y
    } else {
        x
    }
}

/// `textLines`.
pub fn text_lines(txt: &str) -> std::str::Split<'_, char> {
    txt.split('\n')
}

/// `drawText`: the font, and each line's baseline point (textBaseline middle, align left).
/// The CSS font shorthand's style and weight for bold/italic text ("" for plain).
pub fn font_style(b: bool, i: bool) -> &'static str {
    match (b, i) {
        (false, false) => "",
        (true, false) => "700 ",
        (false, true) => "italic ",
        (true, true) => "italic 700 ",
    }
}

pub fn text_layout(
    txt: &str,
    pts: &[f64],
    w: f64,
    bw: f64,
    b: bool,
    i: bool,
) -> (String, Vec<(String, f64, f64)>) {
    let px = w * bw;
    let lh = px * LINE_HEIGHT;
    let (x, y) = (
        pts.first().copied().unwrap_or(0.0),
        pts.get(1).copied().unwrap_or(0.0),
    );
    let font = format!(
        "{}{}px {}",
        font_style(b, i),
        crate::json::num_to_string(px),
        FONT
    );
    let lines = text_lines(txt)
        .enumerate()
        .map(|(i, line)| (line.to_string(), x * bw, y * bw + (i as f64 + 0.5) * lh))
        .collect();
    (font, lines)
}

/// The font `bbox` measures text in: 100 px, then scaled.
pub fn measure_font(b: bool, i: bool) -> String {
    format!("{}100px {}", font_style(b, i), FONT)
}

/// `bbox`, in board units [x0, y0, x1, y1]. A text item's width comes from `measure`, the
/// width in px of a line drawn in [`measure_font`].
pub fn bbox(
    pts: &[f64],
    w: f64,
    txt: Option<&str>,
    mut measure: impl FnMut(&str) -> f64,
) -> [f64; 4] {
    let [x, y] = [pts.first(), pts.get(1)].map(|v| v.copied().unwrap_or(0.0));
    let (mut x0, mut x1, mut y0, mut y1) = (x, x, y, y);
    if let Some(t) = txt {
        let px = 100.0;
        let mut wmax = 0.0f64;
        let mut lines = 0usize;
        for line in text_lines(t) {
            wmax = wmax.max(measure(line));
            lines += 1;
        }
        x1 = x0 + (wmax / px) * w;
        y1 = y0 + lines as f64 * LINE_HEIGHT * w;
    } else {
        let mut k = 3;
        while k + 1 < pts.len() {
            if pts[k] < x0 {
                x0 = pts[k];
            } else if pts[k] > x1 {
                x1 = pts[k];
            }
            if pts[k + 1] < y0 {
                y0 = pts[k + 1];
            } else if pts[k + 1] > y1 {
                y1 = pts[k + 1];
            }
            k += 3;
        }
        x0 -= w;
        y0 -= w;
        x1 += w;
        y1 += w;
    }
    [x0, y0, x1, y1]
}

/// `curveThrough`: where samples are far apart (in screen px, `px` per board unit), fill in
/// along a centripetal Catmull-Rom spline. Pressure becomes 0.5 throughout.
pub fn curve_through(pts: &[f64], px: f64) -> Vec<f64> {
    let mut q: Vec<f64> = Vec::new();
    let mut i = 0;
    while i + 1 < pts.len() {
        let n = q.len();
        if n == 0 || q[n - 2] != pts[i] || q[n - 1] != pts[i + 1] {
            q.push(pts[i]);
            q.push(pts[i + 1]);
        }
        i += 3;
    }
    let m = (q.len() / 2) as isize;
    if m < 3 {
        return pts.to_vec();
    }
    let xf = |i: isize| -> f64 {
        if i < 0 {
            2.0 * q[0] - q[2]
        } else if i >= m {
            2.0 * q[(2 * m - 2) as usize] - q[(2 * m - 4) as usize]
        } else {
            q[(2 * i) as usize]
        }
    };
    let yf = |i: isize| -> f64 {
        if i < 0 {
            2.0 * q[1] - q[3]
        } else if i >= m {
            2.0 * q[(2 * m - 1) as usize] - q[(2 * m - 3) as usize]
        } else {
            q[(2 * i + 1) as usize]
        }
    };
    let mut out = vec![q[0], q[1], 0.5];
    for i in 0..m - 1 {
        let (x1, y1, x2, y2) = (xf(i), yf(i), xf(i + 1), yf(i + 1));
        let steps = 64.0f64.min((hypot(x2 - x1, y2 - y1) * px / 2.0).ceil());
        if steps > 2.0 {
            let (x0, y0, x3, y3) = (xf(i - 1), yf(i - 1), xf(i + 2), yf(i + 2));
            let t1 = or_else(hypot(x1 - x0, y1 - y0).sqrt(), 1e-6);
            let t2 = t1 + hypot(x2 - x1, y2 - y1).sqrt();
            let t3 = t2 + or_else(hypot(x3 - x2, y3 - y2).sqrt(), 1e-6);
            let mut k = 1.0;
            while k < steps {
                let t = t1 + ((t2 - t1) * k) / steps;
                let a1x = ((t1 - t) * x0 + t * x1) / t1;
                let a1y = ((t1 - t) * y0 + t * y1) / t1;
                let a2x = ((t2 - t) * x1 + (t - t1) * x2) / (t2 - t1);
                let a2y = ((t2 - t) * y1 + (t - t1) * y2) / (t2 - t1);
                let a3x = ((t3 - t) * x2 + (t - t2) * x3) / (t3 - t2);
                let a3y = ((t3 - t) * y2 + (t - t2) * y3) / (t3 - t2);
                let b1x = ((t2 - t) * a1x + t * a2x) / t2;
                let b1y = ((t2 - t) * a1y + t * a2y) / t2;
                let b2x = ((t3 - t) * a2x + (t - t1) * a3x) / (t3 - t1);
                let b2y = ((t3 - t) * a2y + (t - t1) * a3y) / (t3 - t1);
                out.push(((t2 - t) * b1x + (t - t1) * b2x) / (t2 - t1));
                out.push(((t2 - t) * b1y + (t - t1) * b2y) / (t2 - t1));
                out.push(0.5);
                k += 1.0;
            }
        }
        out.extend_from_slice(&[x2, y2, 0.5]);
    }
    out
}

/// exp(-(1.5k)^2 / (2 * 3.5^2)), k = 0..7.
const K: [f64; 8] = [1.0, 0.912, 0.693, 0.438, 0.23, 0.101, 0.037, 0.011];

/// `steady`: a finger's line, re-sampled every 1.5 screen px and averaged both ways with a
/// bell-shaped weighting. The ends stay where they were.
pub fn steady(pts: &[f64], px: f64) -> Vec<f64> {
    if pts.len() < 9 {
        return pts.to_vec();
    }
    let pts = curve_through(pts, px);
    let n = pts.len() / 3;
    let step = 1.5 / px;
    let mut r: Vec<f64> = Vec::new();
    let (mut x, mut y, mut left) = (pts[0], pts[1], step);
    r.push(x);
    r.push(y);
    for i in 1..n {
        let (tx, ty) = (pts[i * 3], pts[i * 3 + 1]);
        let mut d = hypot(tx - x, ty - y);
        while d >= left {
            x += ((tx - x) * left) / d;
            y += ((ty - y) * left) / d;
            d -= left;
            left = step;
            r.push(x);
            r.push(y);
        }
        left -= d;
        x = tx;
        y = ty;
    }
    r.push(x);
    r.push(y);
    let m = r.len() / 2;
    if !(5..=60000).contains(&m) {
        return pts;
    }
    let mut out = Vec::with_capacity(m * 3);
    for i in 0..m {
        let rr = i.min(m - 1 - i).min(K.len() - 1) as isize;
        let (mut sx, mut sy, mut sw) = (0.0, 0.0, 0.0);
        for k in -rr..=rr {
            let w = K[k.unsigned_abs()];
            let j = (i as isize + k) as usize;
            sx += r[j * 2] * w;
            sy += r[j * 2 + 1] * w;
            sw += w;
        }
        out.extend_from_slice(&[r5(sx / sw), r5(sy / sw), 0.5]);
    }
    out
}

/// `hueHex`: hsl(h, 70%, 42%) as #rrggbb. `h` is in [0, 360): app.js clamps the stored hue to 0..359;
/// outside that, `%` keeps JavaScript's sign and the result is not a colour app.js would make.
pub fn hue_hex(h: f64) -> String {
    debug_assert!((0.0..360.0).contains(&h), "hue {h}");
    let (s, l) = (0.7, 0.42);
    let c = (1.0 - (2.0 * l - 1.0f64).abs()) * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let sextant = ((h / 60.0).floor() as i64).rem_euclid(6);
    let (r, g, b) = match sextant {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let hex = |v: f64| format!("{:02x}", js_round((v + m) * 255.0) as i64);
    format!("#{}{}{}", hex(r), hex(g), hex(b))
}

/// The colour check `onName` applies: `#` and six hex digits, any case.
pub fn is_hex_color(c: &str) -> bool {
    let b = c.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

/// `onPing`'s box [x0, y0, x1, y1] round a ping's points.
pub fn ping_box(pts: &[f64]) -> [f64; 4] {
    let mut bb = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut i = 0;
    while i + 1 < pts.len() {
        bb[0] = bb[0].min(pts[i]);
        bb[1] = bb[1].min(pts[i + 1]);
        bb[2] = bb[2].max(pts[i]);
        bb[3] = bb[3].max(pts[i + 1]);
        i += 3;
    }
    bb
}

pub const PING_MS: f64 = 6000.0;

/// The soft light round a ping's line at the top of its beat, as plain wide strokes from the widest in: (width in
/// screen pixels, opacity). It stands in for a canvas shadow of 22, which Safari's engine blurs far too slowly for a
/// screen full of pings. The figures follow that shadow's fall-off in steps of 2 pixels, fine enough that no rings
/// show; a glow is drawn once, so the number of strokes costs nothing from picture to picture.
#[rustfmt::skip]
pub const PING_HALO: [(f64, f64); 12] = [
    (58.0, 0.015), (54.0, 0.008), (50.0, 0.011), (46.0, 0.015), (42.0, 0.019), (38.0, 0.023),
    (34.0, 0.028), (30.0, 0.032), (26.0, 0.035), (22.0, 0.036), (18.0, 0.035), (14.0, 0.066),
];

/// The same for the disc under the ping's letter: (what it adds to the disc's radius, share of the opacity). One
/// stroke for each half pixel, read off the old shadow: in wider steps rings showed round the disc.
#[rustfmt::skip]
pub const PING_DISC_HALO: [(f64, f64); 18] = [
    (9.0, 0.010), (8.5, 0.005), (8.0, 0.005), (7.5, 0.008), (7.0, 0.009), (6.5, 0.013),
    (6.0, 0.017), (5.5, 0.019), (5.0, 0.022), (4.5, 0.027), (4.0, 0.033), (3.5, 0.039),
    (3.0, 0.042), (2.5, 0.049), (2.0, 0.058), (1.5, 0.059), (1.0, 0.076), (0.5, 0.081),
];

/// Room round a ping's line for the widest of its light and its disc, in screen pixels.
pub const PING_ROOM: f64 = 32.0;
/// The canvas pixels the lines of all the glows may take between them.
pub const GLOW_PIXELS: f64 = 8.0e6;

/// The box a ping's glow is drawn in, in screen pixels [left, top, width, height]: its line (`bb`, in board units)
/// with room for the light, cut to the `screen` with the same room beyond each edge. `corner` is the board point at
/// the screen's top left and `k` the screen pixels to a board unit. None when none of it would show.
pub fn glow_box(bb: [f64; 4], corner: (f64, f64), k: f64, screen: (f64, f64)) -> Option<[f64; 4]> {
    let cut = |a: f64, b: f64, from: f64, size: f64| {
        let lo = ((a - from) * k - PING_ROOM).max(-PING_ROOM).floor();
        let hi = ((b - from) * k + PING_ROOM).min(size + PING_ROOM).ceil();
        (hi > lo).then_some((lo, hi - lo))
    };
    let (x, w) = cut(bb[0], bb[2], corner.0, screen.0)?;
    let (y, h) = cut(bb[1], bb[3], corner.1, screen.1)?;
    Some([x, y, w, h])
}

/// Canvas pixels to a screen pixel for a glow of `area` screen pixels, one of `glows`: the screen's own (`dpr`),
/// or fewer when its share of [`GLOW_PIXELS`] would not hold it.
pub fn glow_scale(area: f64, dpr: f64, glows: usize) -> f64 {
    dpr.min((GLOW_PIXELS / glows.max(1) as f64 / area.max(1.0)).sqrt())
}

/// `sendPing`'s point budget: simplify (after `steady` for a finger), doubling the tolerance
/// until 200 points or fewer remain. None: too short to ping.
pub fn ping_points(pts: &[f64], touch: bool, px: f64) -> Option<Vec<f64>> {
    if pts.len() < 6 {
        return None;
    }
    let mut eps = 2.0 / px;
    let src = if touch { steady(pts, px) } else { pts.to_vec() };
    let mut p = simplify(&src, eps);
    while p.len() > 600 {
        eps *= 2.0;
        p = simplify(&p, eps);
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glow_has_a_box_round_its_line_cut_to_the_screen() {
        let screen = (1000.0, 500.0);
        let at = |bb| glow_box(bb, (1.0, 2.0), 100.0, screen);
        assert_eq!(at([2.0, 3.0, 4.0, 3.0]), Some([68.0, 68.0, 264.0, 64.0]));
        // a line across everything is cut to the screen and the room beyond it
        assert_eq!(
            at([-50.0, -50.0, 50.0, 50.0]),
            Some([-32.0, -32.0, 1064.0, 564.0])
        );
        for off in [
            [20.0, 3.0, 30.0, 4.0],
            [-9.0, 3.0, 0.0, 4.0],
            [2.0, 20.0, 3.0, 30.0],
        ] {
            assert_eq!(at(off), None, "{off:?}");
        }
    }

    #[test]
    fn glows_stay_sharp_until_they_would_take_too_many_pixels() {
        assert_eq!(glow_scale(364.0 * 164.0, 2.0, 24), 2.0);
        assert_eq!(glow_scale(1024.0 * 768.0, 2.0, 1), 2.0);
        let area = 1064.0 * 832.0;
        let s = glow_scale(area, 2.0, 24);
        assert!(s < 1.0 && s > 0.5, "{s}");
        assert!((24.0 * area * s * s - GLOW_PIXELS).abs() < 1.0);
    }

    #[test]
    fn the_style_sheet_fades_a_glow_over_a_pings_life() {
        let css = include_str!("../../web/app.css");
        let fade = format!("glowFade {}s linear", PING_MS / 1000.0);
        assert!(css.contains(&fade), "{fade}");
    }

    #[test]
    fn two_colours_are_erasers_and_no_other() {
        assert_eq!(eraser(ERASER_INK), Some(Erase::Ink));
        assert_eq!(eraser(ERASER_COLOR), Some(Erase::All));
        // the relay stores a colour as it was sent, in either case
        assert_eq!(eraser("#FFFFFE"), Some(Erase::Ink));
        assert_eq!(eraser("#FFFFFF"), Some(Erase::All));
        assert_eq!(eraser("#FfFffF"), Some(Erase::All));
        for c in [
            "#fffffd", "#fdfdfd", "#fefefe", "#feffff", "#000000", "#111111", "", "#fff", "white",
            PING_COLOR,
        ] {
            assert_eq!(eraser(c), None, "{c}");
        }
        assert_ne!(ERASER_INK, ERASER_COLOR);
    }

    #[test]
    fn short_points_draw_nothing_rather_than_panic() {
        for pts in [&[][..], &[0.5], &[0.5, 0.5], &[0.1, 0.2, 0.5, 0.3]] {
            let _ = dot(pts, 0.004, 1000.0);
            let _ = full(pts, 0.004, 1000.0);
            let _ = text_layout("a\nb", pts, 0.02, 1000.0, false, false);
            let _ = bbox(pts, 0.004, None, |_| 10.0);
            let _ = bbox(pts, 0.004, Some("ab"), |_| 10.0);
            for i in 0..4 {
                let _ = seg(pts, 0.004, 1000.0, i);
            }
        }
        assert!(
            seg(&[0.1, 0.2, 0.5], 0.004, 1000.0, 1).is_empty(),
            "no point 1 to end at"
        );
        assert!(!seg(&[0.1, 0.2, 0.5, 0.3, 0.4, 0.5], 0.004, 1000.0, 1).is_empty());
    }

    #[test]
    fn r5_rounds_as_the_page_did() {
        assert_eq!(r5(0.123456), 0.12346);
        assert_eq!(r5(-0.000005), -0.0); // Math.round(-0.5) is -0
        assert_eq!(r5(0.000005), 0.00001);
        assert_eq!(r5(0.1f32 as f64), 0.1);
    }

    #[test]
    fn simplify_keeps_short_strokes_and_rounds_f32_output() {
        assert_eq!(
            simplify(&[0.1, 0.2, 0.5, 0.3, 0.4, 0.5], EPS),
            vec![0.1, 0.2, 0.5, 0.3, 0.4, 0.5]
        );
        // a straight line collapses to its ends
        let line: Vec<f64> = (0..10).flat_map(|i| [i as f64 * 0.01, 0.0, 0.5]).collect();
        assert_eq!(simplify(&line, EPS), vec![0.0, 0.0, 0.5, 0.09, 0.0, 0.5]);
    }

    #[test]
    fn hypot_is_v8s() {
        // Math.hypot in Node (V8); each differs from sqrt(a*a + b*b) in the last bit.
        assert_eq!(
            hypot(36.98935508728027, 41.53265953063965),
            55.61631233245278
        );
        assert_eq!(
            hypot(-42.54403114318848, 49.73731338977814),
            65.4507061011995
        );
        assert_eq!(
            hypot(11.811867356300354, -0.4041433334350586),
            11.818779221086835
        );
        assert_eq!(hypot(0.0, -0.0), 0.0);
        assert_eq!(hypot(f64::NAN, f64::INFINITY), f64::INFINITY);
        assert!(hypot(f64::NAN, 1.0).is_nan());
    }

    #[test]
    fn line_width_has_a_floor() {
        assert_eq!(line_w(0.004, 1000.0, 0.5), 0.004 * 1000.0 * 1.0);
        assert_eq!(line_w(0.0001, 100.0, 0.0), 0.6);
    }

    #[test]
    fn one_point_is_a_dot() {
        assert_eq!(
            full(&[0.1, 0.2, 0.5], 0.004, 1000.0),
            vec![Op::Disc(100.0, 200.0, 2.0)]
        );
        assert!(full(&[], 0.004, 1000.0).is_empty());
    }

    #[test]
    fn two_points_are_one_straight_cubic() {
        let ops = full(&[0.0, 0.0, 0.5, 0.3, 0.0, 0.5], 0.004, 1000.0);
        assert_eq!(
            ops,
            vec![
                Op::LineWidth(4.0),
                Op::Begin,
                Op::MoveTo(0.0, 0.0),
                Op::Bezier(0.0, 0.0, 300.0, 0.0, 300.0, 0.0),
                Op::Stroke
            ]
        );
    }

    #[test]
    fn a_gentle_turn_is_smooth_and_a_sharp_one_is_a_corner() {
        // gentle: the tangent at the middle point follows the chord from first to last
        let ops = full(
            &[0.0, 0.0, 0.5, 0.1, 0.0, 0.5, 0.2, 0.01, 0.5],
            0.004,
            1000.0,
        );
        let Op::Bezier(_, _, c2x, c2y, _, _) = ops[3] else {
            panic!()
        };
        assert!(c2x < 100.0 && c2y < 0.0);
        // sharp: straight back, so a zero tangent at the corner
        let ops = full(
            &[0.0, 0.0, 0.5, 0.1, 0.0, 0.5, 0.0, 0.0, 0.5],
            0.004,
            1000.0,
        );
        assert_eq!(ops[3], Op::Bezier(0.0, 0.0, 100.0, 0.0, 100.0, 0.0));
    }

    #[test]
    fn a_change_of_width_starts_a_new_path() {
        let ops = full(
            &[0.0, 0.0, 0.5, 0.1, 0.0, 0.5, 0.2, 0.0, 1.0],
            0.004,
            1000.0,
        );
        let strokes = ops.iter().filter(|o| **o == Op::Stroke).count();
        assert_eq!(strokes, 2);
        assert!(ops.contains(&Op::MoveTo(100.0, 0.0)));
    }

    #[test]
    fn seg_starts_at_the_previous_midpoint() {
        let p = [0.0, 0.0, 0.5, 0.1, 0.0, 0.5, 0.2, 0.1, 0.5];
        assert_eq!(seg(&p, 0.004, 1000.0, 1)[2], Op::MoveTo(0.0, 0.0));
        let s = seg(&p, 0.004, 1000.0, 2);
        assert_eq!(s[2], Op::MoveTo(50.0, 0.0));
        assert_eq!(s[3], Op::Quad(100.0, 0.0, 150.0, 50.0));
    }

    #[test]
    fn text_lines_are_spaced_by_line_height() {
        let (font, lines) = text_layout("a\nbc", &[0.1, 0.2, 0.5], 0.02, 1000.0, false, false);
        assert_eq!(font, format!("20px {}", FONT));
        assert_eq!(
            text_layout("a", &[0.0, 0.0], 0.02, 1000.0, true, true).0,
            format!("italic 700 20px {}", FONT)
        );
        assert_eq!(measure_font(true, false), format!("700 100px {}", FONT));
        assert_eq!(lines[0], ("a".to_string(), 100.0, 200.0 + 12.5));
        assert_eq!(lines[1], ("bc".to_string(), 100.0, 200.0 + 37.5));
    }

    #[test]
    fn bbox_pads_strokes_and_measures_text() {
        assert_eq!(
            bbox(&[0.1, 0.2, 0.5, 0.3, 0.1, 0.5], 0.01, None, |_| 0.0),
            [0.1 - 0.01, 0.1 - 0.01, 0.3 + 0.01, 0.2 + 0.01]
        );
        let b = bbox(&[0.1, 0.2, 0.5], 0.02, Some("ab\nabcd"), |s| {
            s.len() as f64 * 50.0
        });
        assert_eq!(b, [0.1, 0.2, 0.1 + 2.0 * 0.02, 0.2 + 2.0 * 1.25 * 0.02]);
    }

    #[test]
    fn curve_through_fills_in_far_samples_only() {
        let near = [0.0, 0.0, 0.7, 0.001, 0.0, 0.7, 0.002, 0.0, 0.7];
        let out = curve_through(&near, 1000.0);
        assert_eq!(out, vec![0.0, 0.0, 0.5, 0.001, 0.0, 0.5, 0.002, 0.0, 0.5]);
        let far = [0.0, 0.0, 0.5, 0.1, 0.0, 0.5, 0.2, 0.0, 0.5];
        let out = curve_through(&far, 1000.0);
        // 100 px apart: 50 steps per piece
        assert_eq!(out.len() / 3, 1 + 2 * 50);
        assert_eq!(&out[out.len() - 3..], &[0.2, 0.0, 0.5]);
        // a repeated point is dropped, and fewer than three points come back as they were
        assert_eq!(
            curve_through(&[0.0, 0.0, 0.3, 0.0, 0.0, 0.3, 1.0, 1.0, 0.3], 1000.0).len(),
            9
        );
    }

    #[test]
    fn steady_keeps_the_ends_and_flattens_a_wobble() {
        let mut pts = vec![];
        for i in 0..40 {
            let wob = if i % 2 == 0 { 0.0005 } else { -0.0005 };
            pts.extend_from_slice(&[
                i as f64 * 0.002,
                if i == 0 || i == 39 { 0.0 } else { wob },
                0.5,
            ]);
        }
        let out = steady(&pts, 1000.0);
        assert_eq!(&out[..2], &[0.0, 0.0]);
        assert_eq!(&out[out.len() - 3..out.len() - 1], &[0.078, 0.0]);
        let worst = out.chunks(3).map(|p| p[1].abs()).fold(0.0, f64::max);
        assert!(worst < 0.0003, "{worst}");
        assert_eq!(
            steady(&[0.0, 0.0, 0.5, 1.0, 1.0, 0.5], 1000.0),
            vec![0.0, 0.0, 0.5, 1.0, 1.0, 0.5]
        );
    }

    #[test]
    fn hue_hex_matches_the_page() {
        // values worked out from app.js hueHex
        assert_eq!(hue_hex(0.0), "#b62020");
        assert_eq!(hue_hex(120.0), "#20b620");
        assert_eq!(hue_hex(210.0), "#206bb6");
        assert_eq!(hue_hex(359.0), "#b62023");
        assert!(is_hex_color("#A0b1c2") && !is_hex_color("#a0b1c") && !is_hex_color("a0b1c2f"));
    }

    #[test]
    fn pings() {
        assert_eq!(
            ping_box(&[0.1, 0.5, 1.0, -0.2, 0.3, 1.0]),
            [-0.2, 0.3, 0.1, 0.5]
        );
        assert!(ping_points(&[0.0, 0.0, 0.5], false, 1000.0).is_none());
        let ring: Vec<f64> = (0..2000)
            .flat_map(|i| {
                let a = i as f64 * 0.0031;
                [0.1 * a.cos(), 0.1 * a.sin(), 0.5]
            })
            .collect();
        assert!(ping_points(&ring, false, 1000.0).unwrap().len() <= 600);
        // the halo is drawn widest first
        assert!(PING_HALO.windows(2).all(|w| w[0].0 > w[1].0));
        assert!(PING_DISC_HALO.windows(2).all(|w| w[0].0 > w[1].0));
    }
}
