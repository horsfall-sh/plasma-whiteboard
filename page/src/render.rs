//! Drawing: the stacked canvases and the time-sliced redraw, from app.js's rendering section.
//!
//! Finished items live on two canvases (A-185): `base` holds the diagram (shapes, arrows and
//! text) and `ink`, above it, holds the handwriting. `live`, on top, holds strokes in
//! progress. A finished item is stamped onto its canvas once, so the cost of drawing stays
//! flat however full the board gets. When the finished canvases must be redrawn (undo, hide, a
//! delete on a full board), the redraw goes to spare canvases a few milliseconds per frame and
//! is copied over when it is complete, so the board never flashes empty.
//!
//! An eraser stroke erases: it removes what is on a canvas and never paints ([`draw_item`]).
//! The paper and its grid are not on a canvas at all, so no eraser can reach them, and the
//! diagram being a canvas of its own is what lets an eraser take the handwriting off a shape
//! and leave the shape whole.
//!
//! Drawing goes through [`Surface`], which the browser's 2D context implements, so the order of
//! the calls is tested without a browser.

use crate::geom::{self, Erase, Op};
use crate::model::Live;
use crate::proto::Item;
use crate::shape::{self, Align, Scene};
use crate::view::{View, V};
use std::collections::HashMap;
#[cfg(target_arch = "wasm32")]
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

/// Milliseconds a frame spends redrawing finished items (`REDRAW_BUDGET_MS`).
pub const BUDGET_MS: f64 = 6.0;

/// The same while the view is being moved or zoomed: more of the frame, so the picture follows.
pub const MOVE_BUDGET_MS: f64 = 12.0;

/// The end angle of a dot's arc. The JavaScript page drew to 6.2832, a hair past 2π; it is kept
/// so the pixels match.
#[allow(clippy::approx_constant)] // deliberately not TAU
pub const DOT_END: f64 = 6.2832;

/// What drawing needs from a 2D context.
pub trait Surface {
    /// `setTransform(a, b, c, d, e, f)`. Not named `set_transform` or `transform`: the context's
    /// own methods of those names would shadow it.
    fn set_matrix(&mut self, m: [f64; 6]);
    /// `wipe`: clear the whole canvas, whatever the transform.
    fn wipe(&mut self);
    /// `prep`: stroke and fill in `c`, round caps and joins.
    fn prep(&mut self, c: &str);
    fn op(&mut self, op: &Op);
    /// `drawText`'s calls: the font and colour, then each line at its point (baseline middle,
    /// aligned left).
    fn text(&mut self, font: &str, c: &str, lines: &[(String, f64, f64)]);
    /// A bound label's lines: like [`Surface::text`], but each line's x is its left, middle or
    /// right by `align`. The default measures and shifts; a surface that can align text itself
    /// (the SVG export) says so instead.
    fn label(&mut self, font: &str, c: &str, align: Align, lines: &[(String, f64, f64)]) {
        let left: Vec<(String, f64, f64)> = lines
            .iter()
            .map(|(t, x, y)| {
                let w = self.measure(font, t);
                let x = match align {
                    Align::Left => *x,
                    Align::Center => x - w / 2.0,
                    Align::Right => x - w,
                };
                (t.clone(), x, *y)
            })
            .collect();
        self.text(font, c, &left);
    }
    /// The width in px of `line` in `font`, leaving the context's font as it was.
    fn measure(&mut self, font: &str, line: &str) -> f64;
    /// Erase instead of draw. While on, whatever is drawn removes what the canvas holds under
    /// it, whatever its colour (`destination-out`); off is ordinary drawing again.
    fn erase(&mut self, on: bool);
}

/// Each item's bounding box, worked out once: items never change. JavaScript kept it on the
/// item (`s.bb`); here it is kept by id. An id that comes back (a restored layer, a sheet off
/// the shelf) comes back with the same item, so its box still holds. An item that leaves the
/// board is dropped with [`Bounds::forget`] (the step-9 host calls it on undo, delete and a
/// layer drop); short of that the map is bounded by the board's lifetime, as `dropBoard` clears it.
#[derive(Clone, Debug, Default)]
pub struct Bounds(HashMap<String, [f64; 4]>);

impl Bounds {
    /// `bbox(s)`, measuring text on `ctx`.
    pub fn of(&mut self, s: &Item, ctx: &mut impl Surface) -> [f64; 4] {
        if let Some(b) = self.0.get(&s.id) {
            return *b;
        }
        let font = geom::measure_font(s.st.b, s.st.i);
        let b = geom::bbox(&s.pts, s.w, s.txt.as_deref(), |line| {
            ctx.measure(&font, line)
        });
        self.0.insert(s.id.clone(), b);
        b
    }

    /// Forget one item's box: it left the board (undo, delete, its layer dropped).
    pub fn forget(&mut self, id: &str) {
        self.0.remove(id);
    }

    /// How many boxes are kept.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no box is kept.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Forget every box (`dropBoard`: a new board).
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// `drawFull(ctx, s, v)`: a finished item. With a view `cull`, an item wholly outside it is
/// not drawn.
///
/// A shape or line (A-166) is drawn from `scene`: a line's ends follow the shapes they are
/// attached to, and it hops over the lines below it.
pub fn draw_full(
    ctx: &mut impl Surface,
    s: &Item,
    view: &View,
    cull: Option<V>,
    bounds: &mut Bounds,
    scene: &Scene,
) {
    if s.sh.is_some() {
        let Some((ops, bb)) = shape::item_ops(s, scene, view.bw) else {
            return;
        };
        if let Some(v) = cull {
            // a line moves with its shapes, so its box is the scene's, never cached
            let bb = match bb {
                // an arrow's label rides beside it, a little outside its box
                Some(b) => b,
                None => bounds.of(s, ctx),
            };
            let bb = if s.st.l.is_some() && s.sh.as_ref().is_some_and(shape::Shape::is_line) {
                [bb[0] - 0.08, bb[1] - 0.08, bb[2] + 0.08, bb[3] + 0.08]
            } else {
                bb
            };
            if view.off_screen(&bb, v) {
                return;
            }
        }
        // the label is laid out before drawing: measuring borrows the surface
        let font = geom::measure_font(s.st.b, s.st.i);
        let label = shape::label_of(s, scene, view.bw, &mut |w| ctx.measure(&font, w));
        ctx.prep(&s.c);
        if let Some(o) = s.st.o {
            ctx.op(&Op::Alpha(o));
        }
        if s.st.sd {
            ctx.op(&Op::Shadow(true));
        }
        let ops = if view.sketch && matches!(s.sh, Some(shape::Shape::Box { .. })) {
            sketchy(ops, &s.id)
        } else {
            ops
        };
        for op in ops {
            ctx.op(&op);
        }
        if s.st.sd {
            ctx.op(&Op::Shadow(false));
        }
        if let Some(p) = label {
            for op in p.halo_ops() {
                ctx.op(&op);
            }
            ctx.label(&p.font, &p.colour, p.align, &p.lines);
        }
        if s.st.o.is_some() {
            ctx.op(&Op::Alpha(1.0));
        }
        return;
    }
    if s.pts.len() < 3 {
        // JS drew nothing visible for a stroke here (an empty path, or NaN widths). A text item
        // with 2 numbers would have drawn at pts[0], pts[1], but the page never makes one.
        return;
    }
    if let Some(v) = cull {
        if view.off_screen(&bounds.of(s, ctx), v) {
            return;
        }
    }
    if let Some(t) = &s.txt {
        let (font, lines) = geom::text_layout(t, &s.pts, s.w, view.bw, s.st.b, s.st.i);
        ctx.text(&font, &s.c, &lines);
        return;
    }
    ctx.prep(&s.c);
    for op in geom::full(&s.pts, s.w, view.bw) {
        ctx.op(&op);
    }
}

/// The same path with each point nudged by up to about a pixel, the same way every time for an
/// item (the nudge comes from its id and the point's place in the path), so a box looks drawn by
/// hand and does not shimmer.
fn sketchy(ops: Vec<Op>, id: &str) -> Vec<Op> {
    let mut h: u32 = 2166136261;
    for b in id.bytes() {
        h = (h ^ u32::from(b)).wrapping_mul(16777619);
    }
    let mut k = 0u32;
    let mut j = move || {
        k += 1;
        let mut x = h ^ k.wrapping_mul(0x9e37_79b9);
        x = (x ^ (x >> 15)).wrapping_mul(0x85eb_ca6b);
        x ^= x >> 13;
        (f64::from(x & 0xffff) / 65535.0 - 0.5) * 2.4
    };
    ops.into_iter()
        .map(|op| match op {
            Op::MoveTo(x, y) => Op::MoveTo(x + j(), y + j()),
            Op::LineTo(x, y) => Op::LineTo(x + j(), y + j()),
            Op::Quad(a, b, c, d) => Op::Quad(a + j(), b + j(), c + j(), d + j()),
            op => op,
        })
        .collect()
}

/// A finished item, on the canvas it belongs to (A-185): `diagram` for a shape, an arrow or
/// text, `ink` for handwriting. An eraser stroke paints on neither. It erases the handwriting
/// under it, and the diagram too only when it is the kind that reaches into shapes
/// ([`Erase::All`]); the handwriting-only eraser makes no call on `diagram` at all.
///
/// Items are replayed in board order, so on each canvas an eraser removes what was drawn
/// before it and nothing drawn after.
pub fn draw_item(
    diagram: &mut impl Surface,
    ink: &mut impl Surface,
    s: &Item,
    view: &View,
    cull: Option<V>,
    bounds: &mut Bounds,
    scene: &Scene,
) {
    let Some(kind) = s.eraser() else {
        if s.is_ink() {
            draw_full(ink, s, view, cull, bounds, scene);
        } else {
            draw_full(diagram, s, view, cull, bounds, scene);
        }
        return;
    };
    ink.erase(true);
    draw_full(ink, s, view, cull, bounds, scene);
    ink.erase(false);
    if kind == Erase::All {
        diagram.erase(true);
        draw_full(diagram, s, view, cull, bounds, scene);
        diagram.erase(false);
    }
}

/// The outline of a live stroke's points added since the last call.
fn new_ops(s: &Live, bw: f64) -> Vec<Op> {
    let n = s.pts.len() / 3;
    let mut ops = vec![];
    if s.drawn == 0 && n >= 1 {
        ops.push(geom::dot(&s.pts, s.w, bw));
    }
    for i in s.drawn.max(1)..n {
        ops.extend(geom::seg(&s.pts, s.w, bw, i));
    }
    ops
}

/// `drawNew(s)`: the points of a live stroke added since the last call. A hidden layer's
/// stroke is counted as drawn without being drawn.
pub fn draw_new(ctx: &mut impl Surface, s: &mut Live, bw: f64, hidden: bool) {
    if !hidden {
        ctx.prep(&s.c);
        for op in new_ops(s, bw) {
            ctx.op(&op);
        }
    }
    s.drawn = s.pts.len() / 3;
}

/// The points of a live eraser stroke added since the last call, erased from the finished
/// canvases as [`draw_item`] will erase the whole stroke once it is finished: an eraser in
/// progress removes what is under the pen at once and is never drawn on the live canvas.
pub fn erase_new(
    diagram: &mut impl Surface,
    ink: &mut impl Surface,
    s: &mut Live,
    kind: Erase,
    bw: f64,
    hidden: bool,
) {
    if !hidden {
        let ops = new_ops(s, bw);
        if !ops.is_empty() {
            rub(ink, &s.c, &ops);
            if kind == Erase::All {
                rub(diagram, &s.c, &ops);
            }
        }
    }
    s.drawn = s.pts.len() / 3;
}

/// Erase `ops` from one canvas, leaving it drawing again.
fn rub(ctx: &mut impl Surface, c: &str, ops: &[Op]) {
    ctx.erase(true);
    ctx.prep(c);
    for op in ops {
        ctx.op(op);
    }
    ctx.erase(false);
}

/// The new points of a live stroke, wherever they belong: an ordinary stroke is drawn on
/// `live`, an eraser erases from the finished canvases. Says whether it erased.
pub fn draw_live(
    live: &mut impl Surface,
    diagram: &mut impl Surface,
    ink: &mut impl Surface,
    s: &mut Live,
    bw: f64,
    hidden: bool,
) -> bool {
    match geom::eraser(&s.c) {
        Some(kind) => {
            erase_new(diagram, ink, s, kind, bw, hidden);
            !hidden
        }
        None => {
            draw_new(live, s, bw, hidden);
            false
        }
    }
}

/// `redrawLive`, less the pings (the caller draws those after): the live canvas from scratch at
/// the current view. An eraser in progress is not on the live canvas (it has already erased
/// from the finished ones), so it is passed over and keeps its place.
pub fn redraw_live<'a>(
    ctx: &mut impl Surface,
    view: &View,
    live: impl IntoIterator<Item = &'a mut Live>,
    hidden: impl Fn(&Live) -> bool,
) {
    ctx.set_matrix(view.ctx_transform(view.cur()));
    ctx.wipe();
    for s in live {
        if geom::eraser(&s.c).is_some() {
            continue;
        }
        s.drawn = 0;
        let h = hidden(s);
        draw_new(ctx, s, view.bw, h);
    }
}

/// After the finished canvases were redrawn: every eraser stroke still in progress erases from
/// them again, from its first point. A redraw replays finished items only, so without this an
/// eraser that is half way across the board would give back what it had erased.
pub fn erase_live_again<'a>(
    diagram: &mut impl Surface,
    ink: &mut impl Surface,
    live: impl IntoIterator<Item = &'a mut Live>,
    bw: f64,
    hidden: impl Fn(&Live) -> bool,
) {
    for s in live {
        if let Some(kind) = geom::eraser(&s.c) {
            s.drawn = 0;
            let h = hidden(s);
            erase_new(diagram, ink, s, kind, bw, h);
        }
    }
}

/// How a slice of the redraw ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A newer redraw replaced this one: nothing was done.
    Stale,
    /// Out of time: ask for the next frame and call [`Redraw::step`] again with the same `gen`.
    More,
    /// The spare canvas is complete: copy it onto the base ([`blit`]), set the base's
    /// transform to [`Redraw::rv`] and restretch it.
    Swap,
    /// Every item is on the base.
    Done,
}

/// The time-sliced redraw of finished items. The invariant: `strokes[..cursor]` are on the
/// canvas being drawn, which is the spare one while `buffered`.
#[derive(Clone, Debug)]
pub struct Redraw {
    pub gen: u64,
    pub cursor: usize,
    pub buffered: bool,
    /// A frame is asked for (`loopScheduled`).
    pub scheduled: bool,
    /// The view the running redraw draws at.
    pub target: V,
    /// The view the base canvas holds.
    pub rv: V,
}

impl Default for Redraw {
    fn default() -> Redraw {
        let v = V {
            z: 1.0,
            x: 0.0,
            y: 0.0,
        };
        Redraw {
            gen: 0,
            cursor: 0,
            buffered: false,
            scheduled: false,
            target: v,
            rv: v,
        }
    }
}

impl Redraw {
    /// `redrawBase(direct)`, first half. Returns the new generation. Then the caller, when
    /// `direct`: sets the base's transform to `rv`, restretches and wipes it; otherwise sets the
    /// spare's transform to `target` and wipes it. Then it calls [`Redraw::step`] at once.
    ///
    /// `direct` clears the base and fills it in as it goes (first load, resize).
    pub fn start(&mut self, direct: bool, cur: V) -> u64 {
        self.gen += 1;
        self.scheduled = false;
        self.cursor = 0;
        self.buffered = !direct;
        self.target = cur;
        if direct {
            self.rv = cur;
        }
        self.gen
    }

    /// `step(gen)`: draws items from `cursor` until the budget is spent. `draw(i, buffered)`
    /// draws `strokes[i]` (when its layer is shown) on the spare canvas if `buffered`, else on
    /// the base, at [`Redraw::target`]. `now` is `performance.now()`.
    pub fn step(
        &mut self,
        gen: u64,
        len: usize,
        budget: f64,
        mut now: impl FnMut() -> f64,
        mut draw: impl FnMut(usize, bool),
    ) -> Step {
        if gen != self.gen {
            return Step::Stale;
        }
        self.scheduled = false;
        let t0 = now();
        while self.cursor < len {
            let i = self.cursor;
            self.cursor += 1;
            draw(i, self.buffered);
            if now() - t0 > budget {
                break;
            }
        }
        if self.cursor < len {
            self.scheduled = true;
            Step::More
        } else if self.buffered {
            self.buffered = false;
            self.rv = self.target;
            Step::Swap
        } else {
            Step::Done
        }
    }

    /// `kick`: wake the loop. The generation to step in the next frame, or `None` when a frame
    /// is already asked for.
    pub fn kick(&mut self) -> Option<u64> {
        if self.scheduled {
            return None;
        }
        self.scheduled = true;
        Some(self.gen)
    }
}

#[cfg(target_arch = "wasm32")]
impl Surface for CanvasRenderingContext2d {
    fn set_matrix(&mut self, m: [f64; 6]) {
        let _ = CanvasRenderingContext2d::set_transform(self, m[0], m[1], m[2], m[3], m[4], m[5]);
    }

    fn wipe(&mut self) {
        self.save();
        let _ = CanvasRenderingContext2d::set_transform(self, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        if let Some(cv) = self.canvas() {
            self.clear_rect(0.0, 0.0, cv.width() as f64, cv.height() as f64);
        }
        self.restore();
    }

    fn prep(&mut self, c: &str) {
        self.set_stroke_style_str(c);
        self.set_fill_style_str(c);
        self.set_line_cap("round");
        self.set_line_join("round");
    }

    fn op(&mut self, op: &Op) {
        match *op {
            Op::LineWidth(w) => self.set_line_width(w),
            Op::Begin => self.begin_path(),
            Op::MoveTo(x, y) => self.move_to(x, y),
            Op::Quad(a, b, c, d) => self.quadratic_curve_to(a, b, c, d),
            Op::Bezier(a, b, c, d, e, f) => self.bezier_curve_to(a, b, c, d, e, f),
            Op::Stroke => self.stroke(),
            Op::Disc(x, y, r) => {
                self.begin_path();
                let _ = self.arc(x, y, r, 0.0, DOT_END);
                self.fill();
            }
            Op::LineTo(x, y) => self.line_to(x, y),
            Op::Close => self.close_path(),
            Op::Fill => self.fill(),
            Op::Ellipse(x, y, rx, ry) => {
                let _ = self.ellipse(x, y, rx, ry, 0.0, 0.0, std::f64::consts::TAU);
            }
            Op::Alpha(a) => self.set_global_alpha(a),
            Op::Shadow(on) => {
                if on {
                    self.set_shadow_color("rgba(0,0,0,0.28)");
                    self.set_shadow_blur(10.0);
                    self.set_shadow_offset_y(3.0);
                } else {
                    self.set_shadow_color("rgba(0,0,0,0)");
                    self.set_shadow_blur(0.0);
                    self.set_shadow_offset_y(0.0);
                }
            }
            Op::Dash(d, g) => {
                let a = js_sys::Array::new();
                if d > 0.0 || g > 0.0 {
                    a.push(&d.into());
                    a.push(&g.into());
                }
                let _ = self.set_line_dash(&a);
            }
            Op::FillColor(c) => {
                self.set_fill_style_str(&format!("#{c:06x}"));
                self.fill();
            }
            Op::Gradient {
                from,
                to,
                angle,
                hard,
                bb,
            } => {
                let ((x0, y0), (x1, y1)) = crate::geom::gradient_line(angle, bb);
                let (p, q) = crate::geom::gradient_stops(hard);
                let g = self.create_linear_gradient(x0, y0, x1, y1);
                let (a, b) = (format!("#{from:06x}"), format!("#{to:06x}"));
                let _ = g.add_color_stop(0.0, &a);
                let _ = g.add_color_stop(p as f32, &a);
                let _ = g.add_color_stop(q as f32, &b);
                let _ = g.add_color_stop(1.0, &b);
                self.set_fill_style_canvas_gradient(&g);
                self.fill();
            }
        }
    }

    fn text(&mut self, font: &str, c: &str, lines: &[(String, f64, f64)]) {
        self.set_font(font);
        self.set_fill_style_str(c);
        self.set_text_baseline("middle");
        self.set_text_align("left");
        for (line, x, y) in lines {
            let _ = self.fill_text(line, *x, *y);
        }
    }

    fn measure(&mut self, font: &str, line: &str) -> f64 {
        self.save();
        self.set_font(font);
        let w = self.measure_text(line).map(|m| m.width()).unwrap_or(0.0);
        self.restore();
        w
    }

    fn erase(&mut self, on: bool) {
        // Every clone of a context is the one context, so this is never left on: whoever
        // draws next (a stamped item, a blit) must find it drawing.
        let _ =
            self.set_global_composite_operation(if on { "destination-out" } else { "source-over" });
    }
}

#[cfg(target_arch = "wasm32")]
/// The end of a buffered redraw: the spare canvas, pixel for pixel, onto the wiped base.
pub fn blit(base: &CanvasRenderingContext2d, spare: &HtmlCanvasElement) {
    // a clone of the handle (the same context), only because wipe() takes &mut self
    let mut b = base.clone();
    b.wipe();
    base.save();
    let _ = base.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let _ = base.draw_image_with_html_canvas_element(spare, 0.0, 0.0);
    base.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sketch_look_nudges_points_a_little_and_the_same_way_every_time() {
        let ops = vec![
            Op::Begin,
            Op::MoveTo(100.0, 100.0),
            Op::LineTo(200.0, 100.0),
            Op::Close,
        ];
        let a = sketchy(ops.clone(), "box1");
        assert_eq!(a, sketchy(ops.clone(), "box1"), "stable");
        assert_ne!(a, ops, "moved");
        assert_ne!(a, sketchy(ops.clone(), "box2"), "per item");
        let Op::MoveTo(x, y) = a[1] else { panic!() };
        assert!((x - 100.0).abs() <= 1.2 && (y - 100.0).abs() <= 1.2);
    }

    /// Records the calls, as the differential harness's JavaScript context does.
    #[derive(Default)]
    struct Rec(Vec<String>);

    impl Surface for Rec {
        fn set_matrix(&mut self, m: [f64; 6]) {
            self.0.push(format!("T{m:?}"));
        }
        fn wipe(&mut self) {
            self.0.push("wipe".into());
        }
        fn prep(&mut self, c: &str) {
            self.0.push(format!("prep {c}"));
        }
        fn op(&mut self, op: &Op) {
            self.0.push(format!("{op:?}"));
        }
        fn text(&mut self, font: &str, c: &str, lines: &[(String, f64, f64)]) {
            self.0.push(format!("text {font} {c} {lines:?}"));
        }
        fn measure(&mut self, _font: &str, line: &str) -> f64 {
            self.0.push(format!("measure {line}"));
            line.chars().count() as f64 * 50.0 // 0.5 of the size per character
        }
        fn erase(&mut self, on: bool) {
            self.0
                .push(format!("erase {}", if on { "on" } else { "off" }));
        }
    }

    fn view() -> View {
        let mut v = View::default();
        v.layout(1600.0, 900.0, 1.0);
        v
    }

    fn stroke(id: &str, pts: Vec<f64>) -> Item {
        Item {
            id: id.into(),
            l: Some(1),
            q: None,
            c: "#d63031".into(),
            w: 0.002,
            pts,
            txt: None,
            sh: None,
            st: Default::default(),
        }
    }

    #[test]
    fn a_stroke_is_prepped_then_drawn_as_geom_says() {
        let v = view();
        let s = stroke("a", vec![0.1, 0.1, 0.5, 0.2, 0.15, 0.5, 0.3, 0.1, 0.5]);
        let mut r = Rec::default();
        draw_full(
            &mut r,
            &s,
            &v,
            None,
            &mut Bounds::default(),
            &Scene::default(),
        );
        assert_eq!(r.0[0], "prep #d63031");
        let want: Vec<String> = geom::full(&s.pts, s.w, v.bw)
            .iter()
            .map(|o| format!("{o:?}"))
            .collect();
        assert_eq!(r.0[1..], want[..]);
    }

    #[test]
    fn short_point_lists_draw_nothing() {
        let mut r = Rec::default();
        for pts in [vec![], vec![0.1, 0.2]] {
            draw_full(
                &mut r,
                &stroke("a", pts),
                &view(),
                None,
                &mut Bounds::default(),
                &Scene::default(),
            );
        }
        assert!(r.0.is_empty());
    }

    #[test]
    fn off_screen_items_are_culled_and_measured_once() {
        let v = view();
        let cur = v.cur();
        let mut b = Bounds::default();
        let mut r = Rec::default();
        let far = stroke("far", vec![1.9, 1.0, 0.5]);
        draw_full(&mut r, &far, &v, Some(cur), &mut b, &Scene::default());
        assert!(r.0.is_empty(), "outside the view");
        draw_full(&mut r, &far, &v, None, &mut b, &Scene::default());
        assert_eq!(r.0.len(), 2, "no view, no cull: prep and the dot");

        let t = Item {
            txt: Some("ab\nc".into()),
            w: 0.02,
            pts: vec![0.1, 0.1, 0.5],
            ..stroke("t", vec![])
        };
        let mut r = Rec::default();
        draw_full(&mut r, &t, &v, Some(cur), &mut b, &Scene::default());
        draw_full(&mut r, &t, &v, Some(cur), &mut b, &Scene::default());
        let measured = r.0.iter().filter(|c| c.starts_with("measure")).count();
        assert_eq!(measured, 2, "two lines, measured on the first draw only");
        let texts: Vec<&String> = r.0.iter().filter(|c| c.starts_with("text")).collect();
        assert_eq!(texts.len(), 2);
        let (font, lines) = geom::text_layout("ab\nc", &t.pts, t.w, v.bw, t.st.b, t.st.i);
        assert_eq!(*texts[0], format!("text {font} #d63031 {lines:?}"));
        assert_eq!(b.len(), 2, "far and t");
        b.forget("far");
        b.forget("gone");
        assert_eq!(b.len(), 1, "forget drops one box; an unknown id is a no-op");
        let mut r = Rec::default();
        draw_full(&mut r, &t, &v, Some(cur), &mut b, &Scene::default());
        assert!(
            !r.0.iter().any(|c| c.starts_with("measure")),
            "t kept its box"
        );
        b.clear();
        assert!(b.is_empty());
    }

    #[test]
    fn two_crossing_connectors_ripple_once_and_only_when_the_viewer_asks() {
        use crate::shape::Shape;
        let sh = |v: serde_json::Value| Shape::from_value(&v);
        let mk = |id: &str, pts: Vec<f64>, v| Item {
            sh: sh(v),
            ..stroke(id, pts)
        };
        let a = mk(
            "A",
            vec![0.1, 0.1, 0.5, 0.2, 0.2, 0.5],
            serde_json::json!({"k": "rect", "n": "nA"}),
        );
        let b = mk(
            "B",
            vec![0.8, 0.1, 0.5, 0.9, 0.2, 0.5],
            serde_json::json!({"k": "ellipse", "n": "nB"}),
        );
        let c = mk(
            "C",
            vec![0.1, 0.4, 0.5, 0.2, 0.5, 0.5],
            serde_json::json!({"k": "tri", "n": "nC"}),
        );
        let d = mk(
            "D",
            vec![0.8, 0.4, 0.5, 0.9, 0.5, 0.5],
            serde_json::json!({"k": "rect", "n": "nD", "f": true}),
        );
        // A's right to D's left, and C's right to B's left: an X between the four shapes
        let ad = mk(
            "ad",
            vec![0.0; 6],
            serde_json::json!({"k": "line", "a": {"n": "nA", "s": 1, "t": 0.5}, "b": {"n": "nD", "s": 3, "t": 0.5}}),
        );
        let cb = mk(
            "cb",
            vec![0.0; 6],
            serde_json::json!({"k": "line", "a": {"n": "nC", "s": 1, "t": 0.5}, "b": {"n": "nB", "s": 3, "t": 0.5}}),
        );
        let items = [a, b, c, d, ad, cb];
        let v = view();
        let drawn = |scene: &Scene| {
            let mut r = Rec::default();
            for it in &items {
                draw_full(&mut r, it, &v, Some(v.cur()), &mut Bounds::default(), scene);
            }
            r.0
        };
        let curves = |log: &[String]| log.iter().filter(|c| c.starts_with("Bezier")).count();
        // a scene draws no ripple until the viewer turns it on (A-185): two plain lines cross
        let mut scene = Scene::build(&items, |_| false);
        let plain = drawn(&scene);
        assert_eq!(curves(&plain), 0, "{plain:#?}");
        // on: the later line alone ripples, once: one rise and one fall
        scene.hop = true;
        let rippled = drawn(&scene);
        assert_eq!(curves(&rippled), 2, "{rippled:#?}");
        assert_eq!(
            rippled.len(),
            plain.len() + 3,
            "a line to the ripple, up and down: nothing else changes"
        );
        for log in [&plain, &rippled] {
            assert_eq!(log.iter().filter(|c| c.starts_with("Ellipse")).count(), 1);
            assert_eq!(
                log.iter().filter(|c| *c == "Fill").count(),
                1 + 2,
                "the filled box and two heads"
            );
        }
    }

    #[test]
    fn a_live_stroke_draws_only_what_is_new() {
        let mut s = Live {
            id: "x".into(),
            l: Some(1),
            c: "#111111".into(),
            w: 0.002,
            pts: vec![0.1, 0.1, 0.5],
            drawn: 0,
        };
        let mut r = Rec::default();
        draw_new(&mut r, &mut s, 1000.0, false);
        assert_eq!(
            r.0,
            [
                "prep #111111".to_string(),
                format!("{:?}", geom::dot(&s.pts, s.w, 1000.0))
            ]
        );
        s.pts.extend([0.2, 0.1, 0.5, 0.3, 0.2, 0.5]);
        let mut r = Rec::default();
        draw_new(&mut r, &mut s, 1000.0, false);
        let segs: Vec<String> = (1..3)
            .flat_map(|i| geom::seg(&s.pts, s.w, 1000.0, i))
            .map(|o| format!("{o:?}"))
            .collect();
        assert_eq!(r.0[1..], segs[..], "no dot again, the two new pieces");
        assert_eq!(s.drawn, 3);
        s.pts.extend([0.4, 0.2, 0.5]);
        let mut r = Rec::default();
        draw_new(&mut r, &mut s, 1000.0, true);
        assert!(r.0.is_empty());
        assert_eq!(s.drawn, 4, "hidden still counts as drawn");
    }

    #[test]
    fn redraw_live_starts_over_at_the_view() {
        let v = view();
        let mut a = Live {
            id: "a".into(),
            l: Some(1),
            c: "#111111".into(),
            w: 0.002,
            pts: vec![0.1, 0.1, 0.5],
            drawn: 1,
        };
        let mut b = Live {
            l: Some(2),
            ..a.clone()
        };
        let mut r = Rec::default();
        redraw_live(&mut r, &v, [&mut a, &mut b], |s| s.l == Some(2));
        assert_eq!(
            r.0[..2],
            [
                format!("T{:?}", v.ctx_transform(v.cur())),
                "wipe".to_string()
            ]
        );
        assert_eq!(r.0.len(), 4, "a's prep and dot; b hidden");
        assert_eq!((a.drawn, b.drawn), (1, 1));
    }

    const WAVE: [f64; 9] = [0.1, 0.1, 0.5, 0.2, 0.15, 0.5, 0.3, 0.1, 0.5];

    /// An eraser stroke of colour `c` over [`WAVE`], as wide as the eraser is.
    fn rubber(id: &str, c: &str) -> Item {
        Item {
            c: c.into(),
            w: 0.002 * geom::ERASER_SCALE,
            ..stroke(id, WAVE.to_vec())
        }
    }

    /// What `draw_full` alone calls for one item, with no culling.
    fn full(s: &Item) -> Vec<String> {
        let mut r = Rec::default();
        draw_full(
            &mut r,
            s,
            &view(),
            None,
            &mut Bounds::default(),
            &Scene::default(),
        );
        r.0
    }

    /// The calls of a log that put colour on its canvas: every call made while not erasing.
    fn painted(log: &[String]) -> Vec<&String> {
        let mut erasing = false;
        let mut out = vec![];
        for c in log {
            match c.as_str() {
                "erase on" => erasing = true,
                "erase off" => erasing = false,
                _ if !erasing => out.push(c),
                _ => {}
            }
        }
        assert!(!erasing, "a canvas was left erasing: {log:?}");
        out
    }

    /// `items` replayed in order through [`draw_item`]: what the diagram and the ink canvas saw.
    fn route(items: &[Item]) -> (Vec<String>, Vec<String>) {
        let v = view();
        let scene = Scene::build(items, |_| false);
        let (mut diagram, mut ink) = (Rec::default(), Rec::default());
        let mut b = Bounds::default();
        for it in items {
            draw_item(
                &mut diagram,
                &mut ink,
                it,
                &v,
                Some(v.cur()),
                &mut b,
                &scene,
            );
        }
        (diagram.0, ink.0)
    }

    /// A filled box, a free arrow and a text, each in colour `c`.
    fn diagram_items(c: &str) -> [Item; 3] {
        use crate::shape::Shape;
        let sh = |j: serde_json::Value| Shape::from_value(&j);
        let boxed = Item {
            c: c.into(),
            sh: sh(serde_json::json!({"k": "rect", "n": "n1", "f": true})),
            ..stroke("box", vec![0.1, 0.1, 0.5, 0.3, 0.3, 0.5])
        };
        let arrow = Item {
            c: c.into(),
            sh: sh(serde_json::json!({"k": "line", "h": "end"})),
            ..stroke("arrow", vec![0.4, 0.1, 0.5, 0.6, 0.3, 0.5])
        };
        let text = Item {
            c: c.into(),
            txt: Some("hi".into()),
            w: 0.02,
            ..stroke("text", vec![0.1, 0.5, 0.5])
        };
        assert!(boxed.sh.is_some() && arrow.sh.is_some());
        [boxed, arrow, text]
    }

    #[test]
    fn handwriting_goes_on_the_ink_canvas_and_shapes_arrows_and_text_on_the_diagram() {
        let pen = stroke("pen", WAVE.to_vec());
        let (diagram, ink) = route(std::slice::from_ref(&pen));
        assert!(
            diagram.is_empty(),
            "handwriting makes no call on the diagram"
        );
        assert_eq!(ink, full(&pen));
        // the diagram is the diagram whatever its colour: a white box is a box, never an eraser
        for c in ["#d63031", geom::ERASER_COLOR, geom::ERASER_INK] {
            for it in diagram_items(c) {
                let (diagram, ink) = route(std::slice::from_ref(&it));
                assert!(ink.is_empty(), "{} {c}", it.id);
                assert!(!diagram.is_empty(), "{} {c}", it.id);
                assert_eq!(
                    painted(&diagram).len(),
                    diagram.len(),
                    "{} {c}: drawn, nothing erased",
                    it.id
                );
            }
        }
    }

    /// The bug v0.3.2 fixes (A-185): the eraser used to PAINT white. That covered the grid, which
    /// is not on a canvas at all but under them, and every shape, arrow and text. An eraser now
    /// paints nothing, so nothing of it can cover the grid, and the eraser that erases
    /// handwriting only makes no call on the diagram canvas.
    #[test]
    fn the_eraser_erases_handwriting_and_paints_nothing_so_the_grid_and_the_diagram_stay() {
        let before = stroke("before", WAVE.to_vec());
        let rub = rubber("rub", geom::ERASER_INK);
        let after = stroke("after", vec![0.1, 0.2, 0.5, 0.3, 0.2, 0.5]);
        let [boxed, arrow, text] = diagram_items("#0984e3");
        let board = [
            boxed.clone(),
            before.clone(),
            arrow.clone(),
            rub.clone(),
            text.clone(),
            after.clone(),
        ];
        let (diagram, ink) = route(&board);
        let (untouched, none) = route(&[boxed, arrow, text]);
        assert!(none.is_empty());
        assert_eq!(
            diagram, untouched,
            "the diagram is drawn as if the eraser was never there"
        );
        // the ink canvas: what was written before, the eraser between its two switches, what came after
        let mut want = full(&before);
        want.push("erase on".into());
        want.extend(full(&rub));
        want.push("erase off".into());
        want.extend(full(&after));
        assert_eq!(ink, want);
        assert_eq!(
            painted(&ink).len(),
            full(&before).len() + full(&after).len(),
            "the eraser paints nothing"
        );
        // upper case on the wire is the same eraser
        let (diagram, ink) = route(&[rubber("rub", "#FFFFFE")]);
        assert!(diagram.is_empty());
        assert!(painted(&ink).is_empty() && ink.len() > 2);
    }

    #[test]
    fn the_eraser_that_reaches_into_shapes_erases_both_canvases_and_still_paints_nothing() {
        for c in [geom::ERASER_COLOR, "#FFFFFF"] {
            let rub = rubber("rub", c);
            let mut want = vec!["erase on".to_string()];
            want.extend(full(&rub));
            want.push("erase off".into());
            assert!(want.len() > 3, "the eraser stroke has an outline");
            let (diagram, ink) = route(&[rub]);
            assert_eq!(ink, want, "{c}");
            assert_eq!(diagram, want, "{c}");
            assert!(
                painted(&ink).is_empty() && painted(&diagram).is_empty(),
                "{c}"
            );
        }
        // an eraser that draws nothing (off the screen, or too short) still leaves both drawing
        let far = Item {
            pts: vec![1.9, 1.0, 0.5],
            ..rubber("far", geom::ERASER_COLOR)
        };
        let short = Item {
            pts: vec![0.1, 0.2],
            ..rubber("short", geom::ERASER_COLOR)
        };
        for it in [far, short] {
            let (diagram, ink) = route(&[it]);
            assert_eq!(ink, ["erase on", "erase off"]);
            assert_eq!(diagram, ["erase on", "erase off"]);
        }
    }

    fn live(id: &str, c: &str, pts: &[f64]) -> Live {
        Live {
            id: id.into(),
            l: Some(1),
            c: c.into(),
            w: 0.012,
            pts: pts.to_vec(),
            drawn: 0,
        }
    }

    /// `ops` between the two switches, as one canvas is erased.
    fn rubbed(c: &str, ops: Vec<Op>) -> Vec<String> {
        let mut want = vec!["erase on".to_string(), format!("prep {c}")];
        want.extend(ops.iter().map(|o| format!("{o:?}")));
        want.push("erase off".into());
        want
    }

    #[test]
    fn a_live_eraser_erases_as_it_goes_and_is_never_drawn_on_the_live_canvas() {
        let bw = 1000.0;
        for (c, reaches) in [
            (geom::ERASER_INK, false),
            (geom::ERASER_COLOR, true),
            ("#FFFFFE", false),
        ] {
            let mut s = live("e", c, &WAVE[..3]);
            let (mut top, mut diagram, mut ink) = (Rec::default(), Rec::default(), Rec::default());
            assert!(
                draw_live(&mut top, &mut diagram, &mut ink, &mut s, bw, false),
                "{c}: it erased"
            );
            let dot = rubbed(c, vec![geom::dot(&s.pts, s.w, bw)]);
            assert!(top.0.is_empty(), "{c}: nothing on the live canvas");
            assert_eq!(ink.0, dot, "{c}");
            assert_eq!(diagram.0, if reaches { dot } else { vec![] }, "{c}");
            assert_eq!(s.drawn, 1);

            s.pts.extend(&WAVE[3..]);
            let (mut top, mut diagram, mut ink) = (Rec::default(), Rec::default(), Rec::default());
            assert!(draw_live(
                &mut top,
                &mut diagram,
                &mut ink,
                &mut s,
                bw,
                false
            ));
            let segs = rubbed(
                c,
                (1..3).flat_map(|i| geom::seg(&s.pts, s.w, bw, i)).collect(),
            );
            assert!(top.0.is_empty());
            assert_eq!(ink.0, segs, "{c}: the two new pieces, no dot again");
            assert_eq!(diagram.0, if reaches { segs } else { vec![] }, "{c}");
            assert_eq!(s.drawn, 3, "one step, however many canvases were erased");

            // nothing new: no call at all
            let (mut top, mut diagram, mut ink) = (Rec::default(), Rec::default(), Rec::default());
            draw_live(&mut top, &mut diagram, &mut ink, &mut s, bw, false);
            assert!(top.0.is_empty() && diagram.0.is_empty() && ink.0.is_empty());

            // a hidden layer's eraser erases nothing, and says so
            s.pts.extend([0.4, 0.2, 0.5]);
            assert!(!draw_live(
                &mut top,
                &mut diagram,
                &mut ink,
                &mut s,
                bw,
                true
            ));
            assert!(top.0.is_empty() && diagram.0.is_empty() && ink.0.is_empty());
            assert_eq!(s.drawn, 4, "hidden still counts as drawn");
        }
        // an ordinary stroke is drawn on the live canvas and touches neither finished canvas
        let mut s = live("p", "#111111", &WAVE[..3]);
        let (mut top, mut diagram, mut ink) = (Rec::default(), Rec::default(), Rec::default());
        assert!(!draw_live(
            &mut top,
            &mut diagram,
            &mut ink,
            &mut s,
            bw,
            false
        ));
        assert_eq!(
            top.0,
            [
                "prep #111111".to_string(),
                format!("{:?}", geom::dot(&s.pts, s.w, bw))
            ]
        );
        assert!(diagram.0.is_empty() && ink.0.is_empty());
    }

    #[test]
    fn redraw_live_passes_over_an_eraser_in_progress() {
        let v = view();
        let mut pen = live("p", "#111111", &WAVE[..3]);
        let mut rub = Live {
            drawn: 2,
            ..live("e", geom::ERASER_INK, &WAVE)
        };
        let mut all = Live {
            drawn: 3,
            ..live("f", geom::ERASER_COLOR, &WAVE)
        };
        let mut r = Rec::default();
        redraw_live(&mut r, &v, [&mut rub, &mut pen, &mut all], |_| false);
        assert_eq!(
            r.0.len(),
            4,
            "the matrix, the wipe, the pen's prep and dot: {:?}",
            r.0
        );
        assert_eq!(r.0[2], "prep #111111");
        assert!(painted(&r.0).len() == 4, "no erasing on the live canvas");
        assert_eq!(
            (pen.drawn, rub.drawn, all.drawn),
            (1, 2, 3),
            "an eraser keeps its place"
        );
    }

    #[test]
    fn erasers_in_progress_erase_again_from_their_first_point_after_a_redraw() {
        let bw = 1000.0;
        let mut pen = Live {
            drawn: 1,
            ..live("p", "#111111", &WAVE)
        };
        let mut rub = Live {
            drawn: 3,
            ..live("e", geom::ERASER_INK, &WAVE)
        };
        let mut all = Live {
            drawn: 3,
            ..live("f", geom::ERASER_COLOR, &WAVE[..6])
        };
        let mut gone = Live {
            l: Some(2),
            drawn: 1,
            ..live("g", geom::ERASER_COLOR, &WAVE)
        };
        let whole = |s: &Live| {
            let n = s.pts.len() / 3;
            let mut ops = vec![geom::dot(&s.pts, s.w, bw)];
            ops.extend((1..n).flat_map(|i| geom::seg(&s.pts, s.w, bw, i)));
            rubbed(&s.c, ops)
        };
        let (want_rub, want_all) = (whole(&rub), whole(&all));
        let (mut diagram, mut ink) = (Rec::default(), Rec::default());
        erase_live_again(
            &mut diagram,
            &mut ink,
            [&mut pen, &mut rub, &mut all, &mut gone],
            bw,
            |s| s.l == Some(2),
        );
        assert_eq!(
            ink.0,
            [want_rub, want_all.clone()].concat(),
            "both erasers, whole, in order"
        );
        assert_eq!(diagram.0, want_all, "only the one that reaches into shapes");
        assert_eq!(
            (pen.drawn, rub.drawn, all.drawn, gone.drawn),
            (1, 3, 2, 3),
            "the pen is not touched; hidden counts"
        );
    }

    /// A clock that moves `per` ms each time it is read.
    fn clock(per: f64) -> impl FnMut() -> f64 {
        let mut t = 0.0;
        move || {
            t += per;
            t
        }
    }

    #[test]
    fn a_direct_redraw_fills_the_base_in_slices() {
        let mut r = Redraw::default();
        let cur = V {
            z: 2.0,
            x: 0.1,
            y: 0.2,
        };
        let g = r.start(true, cur);
        assert_eq!((r.rv, r.target, r.buffered), (cur, cur, false));
        let mut drawn = vec![];
        // 2.5 ms per item: the budget (more than 6) is passed after the third
        assert_eq!(
            r.step(g, 7, BUDGET_MS, clock(2.5), |i, b| drawn.push((i, b))),
            Step::More
        );
        assert_eq!((r.cursor, r.scheduled), (3, true));
        assert_eq!(r.kick(), None, "a frame is already asked for");
        assert_eq!(
            r.step(g, 7, BUDGET_MS, clock(2.5), |i, b| drawn.push((i, b))),
            Step::More
        );
        assert_eq!(
            r.step(g, 7, BUDGET_MS, clock(2.5), |i, b| drawn.push((i, b))),
            Step::Done
        );
        assert_eq!(drawn, (0..7).map(|i| (i, false)).collect::<Vec<_>>());
        assert!(!r.scheduled);
        assert_eq!(r.kick(), Some(g));
    }

    #[test]
    fn a_buffered_redraw_swaps_at_the_end_and_a_newer_one_wins() {
        let mut r = Redraw::default();
        let old = r.rv;
        let cur = V {
            z: 1.5,
            x: 0.0,
            y: 0.0,
        };
        let g1 = r.start(false, cur);
        assert_eq!(r.rv, old, "the base keeps its view until the swap");
        assert_eq!(
            r.step(g1, 4, BUDGET_MS, clock(4.0), |_, b| assert!(b)),
            Step::More
        );
        let g2 = r.start(false, cur);
        assert_eq!(
            r.step(g1, 4, BUDGET_MS, clock(0.0), |_, _| panic!("stale")),
            Step::Stale
        );
        assert_eq!(r.cursor, 0);
        assert_eq!(
            r.step(g2, 4, BUDGET_MS, clock(0.0), |_, b| assert!(b)),
            Step::Swap
        );
        assert_eq!((r.rv, r.buffered), (cur, false));
        // an empty board swaps at once
        let g3 = r.start(
            false,
            V {
                z: 1.0,
                x: 0.0,
                y: 0.0,
            },
        );
        assert_eq!(
            r.step(g3, 0, BUDGET_MS, clock(0.0), |_, _| unreachable!()),
            Step::Swap
        );
    }
}
