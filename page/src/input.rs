//! Pointer input and text annotations: app.js's pointer handlers, the wheel and Safari gesture
//! zoom, the text box and undo.
//!
//! Pen: draws. Mouse: left button draws; middle button or Space+drag pans. Fingers: two pinch
//! and pan; one draws, until a pen has been seen, after which single fingers are ignored (a
//! resting hand). On a view link one finger or the mouse pans.
//!
//! [`Input`] holds only the gesture state. Everything else (the board, the view, the socket,
//! the canvases, the text box element) is behind [`Host`], called in the order app.js did, so
//! each handler's branching is tested with a recording host and no browser.

use crate::geom::Op;
use crate::geom::{self, r5, EPS, ERASER_COLOR, ERASER_INK, ERASER_SCALE, LINE_HEIGHT, TEXT_SCALE};
use crate::guides::{self, Guide};
use crate::model::Board;
use crate::proto::{Item, Layer, Out};
use crate::shape::{
    self, anchor_point, elbow, is_auto, norm_box, Anchor, BoxKind, Heads, Hover, Node, Scene,
    Shape, Style,
};
use crate::view::{clamp, js_round, View, MAX_ZOOM, WH, WW, WX, WY};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

/// A stroke holds at most 20,000 points.
pub const MAX_PTS: usize = 60_000;
/// A text annotation keeps at most this many lines.
pub const MAX_LINES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mouse,
    Pen,
    Touch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Erase,
    Text,
    Move,
    Ping,
    /// Drag out a shape; drag one of mine to move it.
    Shape(BoxKind),
    /// Drag a straight line; an end dropped on a shape attaches to it.
    Line,
    /// Pick my items (click, shift-click, a marquee) to move, delete or group them.
    Select,
    /// Fill one of my shapes with the current colour; the same colour again clears it.
    Bucket,
}

/// One pointer event, or one of its coalesced samples. `x`, `y` are client px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ptr {
    pub id: i32,
    pub kind: Kind,
    pub button: i16,
    pub buttons: u16,
    pub pressure: f64,
    pub x: f64,
    pub y: f64,
    pub primary: bool,
    /// Shift held: a click adds to the selection.
    pub shift: bool,
}

/// The eraser's outline: the diameter, in screen px, of the thin circle that shows where the
/// eraser would rub, or None where none is shown. It is the eraser's own thickness (the stroke
/// it draws) at the view's zoom. A pen or mouse shows it on hover too; a finger only while it
/// touches, because a finger has no hover. The Pencil's eraser end counts as the eraser.
pub fn eraser_ring(pen: &Pen, v: &View, e: &Ptr) -> Option<f64> {
    let eraser_end = e.kind == Kind::Pen && (e.button == 5 || e.buttons & 32 != 0);
    if !pen.edit
        || !(pen.tool == Tool::Erase || eraser_end)
        || pen.tool == Tool::Ping && !eraser_end
    {
        return None;
    }
    if e.kind == Kind::Touch && e.buttons & 1 == 0 {
        return None;
    }
    Some(v.pen_w(pen.width * ERASER_SCALE) * v.bw * v.zoom)
}

/// What the toolbar and `hello` have set.
/// Whether I may edit an item on layer `l`: my own, or anyone's when the board is open.
pub fn own(open: bool, me: Option<Layer>, l: Option<Layer>) -> bool {
    me.is_some() && (open || l == me)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pen {
    /// `role === 'edit'`.
    pub edit: bool,
    pub me: Option<Layer>,
    pub tool: Tool,
    pub color: Option<String>,
    pub my_color: Option<String>,
    pub width: f64,
    /// New shapes are filled, not outlined.
    pub fill: bool,
    /// Which ends of a new line carry an arrowhead.
    pub heads: Heads,
    /// New lines are bent (an automatic route with rounded corners), not straight.
    pub bent: bool,
    /// The line style, fill colour and bold/italic new items get (never groups).
    pub style: Style,
    /// Snap to grid is on (per viewer, never synced).
    pub snap: bool,
    /// The eraser also erases the shapes, arrows and text under it. Off, it erases handwriting
    /// only (per viewer, never synced).
    pub erase_all: bool,
    /// A finished box or line is selected, as if clicked (per viewer, never synced; off by default).
    pub auto_select: bool,
    /// Local mode: any editor may edit any item (the relay says so in its hello).
    pub open: bool,
}

impl Pen {
    pub fn owns(&self, l: Option<Layer>) -> bool {
        own(self.open, self.me, l)
    }
}

/// The socket as input sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Net {
    /// `hello` received on the current socket.
    pub online: bool,
    /// The snapshot is complete on the current socket.
    pub ready: bool,
    /// A private board: only in this browser.
    pub local: bool,
}

/// The rest of the page. Effects are named after the app.js functions they stand for.
pub trait Host {
    fn board(&mut self) -> &mut Board;
    fn view(&self) -> &View;
    /// Ids of my finished items, for undo.
    fn mine(&mut self) -> &mut Vec<String>;
    fn pen(&self) -> Pen;
    fn net(&self) -> Net;
    fn hidden(&self, l: Option<Layer>) -> bool;
    /// `performance.now()`.
    fn now(&self) -> f64;
    /// A new item id.
    fn new_id(&mut self) -> String;
    /// The board element's left and top, client px.
    fn rect(&self) -> (f64, f64);
    /// The item's bounding box (`bbox`, cached).
    fn bbox(&mut self, s: &Item) -> [f64; 4];

    fn send(&mut self, o: Out);
    fn set_view(&mut self, z: f64, x: f64, y: f64, settle: bool);
    fn zoom_at(&mut self, f: f64, sx: f64, sy: f64, settle: bool);
    fn settle_view(&mut self);
    fn capture(&mut self, pointer: i32);
    /// The `drawing` class on the body.
    fn set_drawing(&mut self, on: bool);
    /// Ask for an animation frame that calls [`Input::flush`].
    fn request_flush(&mut self);
    fn draw_new(&mut self, id: &str);
    fn redraw_live(&mut self);
    fn insert_stroke(&mut self, s: Item);
    fn remove_stroke(&mut self, id: &str) -> bool;
    fn send_ping(&mut self, pts: Vec<f64>, touch: bool);
    /// A ping ended: back to the pen (`tool = 'pen'; markTools()`).
    fn ping_done(&mut self);
    fn save_local(&mut self);
    /// Show the text box with `text`, place it ([`editor_box`]) and focus it.
    fn editor_show(&mut self, ed: &Editor, text: &str);
    /// The text box's value.
    fn editor_text(&self) -> String;
    /// Hide, empty and blur the text box.
    fn editor_hide(&mut self);
    /// The open text box's bold/italic changed: restyle it.
    fn editor_style(&mut self, ed: &Editor);
    /// Bold/italic for the next new text.
    fn set_text_style(&mut self, b: bool, i: bool);
    /// Where every visible shape and line is (rebuilt when the board changes).
    fn scene(&mut self) -> &Scene;
    /// Show `o` over the live canvas until the next call; `None` clears it.
    fn overlay(&mut self, o: Option<Overlay>);
    /// The selection changed: whether Group and Ungroup would do anything now, and whether
    /// there is `any` selection at all (which is what Delete needs).
    fn sel_changed(&mut self, can_group: bool, can_ungroup: bool, any: bool);
    /// How the first selected item looks (its outline, its fill, its gradient), for the
    /// toolbar's two circles; `None` when nothing is selected.
    fn sel_look(&mut self, _look: Option<SelLook>) {}
}

/// The look of a selected item, shown in the toolbar's colour circles.
#[derive(Clone, Debug, PartialEq)]
pub struct SelLook {
    pub stroke: String,
    pub fill: Option<String>,
    pub grad: Option<shape::Grad>,
}

/// What the page draws over the live canvas during a shape gesture: ghosts of the result, and
/// the anchors a line end can attach to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    /// Each ghost's colour and ops (board px), drawn at half opacity.
    pub ghosts: Vec<(String, Vec<Op>)>,
    /// Anchor dots, board units; `true` for the one a release would attach to.
    pub dots: Vec<(f64, f64, bool)>,
    /// The selection's box, board units.
    pub sel: Option<[f64; 4]>,
    /// S2-4: a selected line's handles, board units: `(x, y, kind)`, kind `0` an end and `1`
    /// the middle.
    pub handles: Vec<(f64, f64, u8)>,
    /// S2-4: the path of the line under a hovering pointer, in board px, to be drawn as a
    /// highlight along the line itself.
    pub hover: Vec<Op>,
    /// The marquee being dragged, board units.
    pub marquee: Option<[f64; 4]>,
    /// A-247: alignment guides to draw while a box is drawn, moved or resized.
    pub guides: Vec<Guide>,
}

/// One end of a line being drawn: where it is, and the anchor it is on.
#[derive(Clone, Debug, PartialEq)]
pub struct End {
    pub x: f64,
    pub y: f64,
    pub at: Option<Anchor>,
}

/// How long (ms) the drawn end of a line takes to reach an anchor it has just taken.
pub const GLIDE_MS: f64 = 100.0;

/// How the far end of a line being drawn is shown (A-185). The end a release would commit goes
/// onto an anchor at once. The drawn end eases there from where it was last drawn, so the line
/// does not jump: fast at first, slowing onto the anchor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// Where the end was last drawn (board units).
    pub at: (f64, f64),
    /// While the end is on an anchor: where it was drawn when it took that anchor, and when.
    pub glide: Option<((f64, f64), f64)>,
    /// The anchor dots last shown, kept for the frames between pointer moves.
    pub dots: Vec<(f64, f64, bool)>,
}

impl Shown {
    /// The end goes from `was` to `to`. Taking an anchor, or another one, starts a glide from
    /// the point last drawn. A free end has none: it is under the pointer at once.
    fn retarget(&mut self, was: &Option<Anchor>, to: &Option<Anchor>, now: f64) {
        match to {
            None => self.glide = None,
            Some(_) if self.glide.is_none() || was != to => self.glide = Some((self.at, now)),
            Some(_) => {}
        }
    }

    /// Where the end `(x, y)` is drawn at `now`, kept as the point last drawn.
    fn step(&mut self, x: f64, y: f64, now: f64) -> (f64, f64) {
        self.at = match self.glide {
            Some(((fx, fy), t0)) if now - t0 < GLIDE_MS => {
                let u = ((now - t0) / GLIDE_MS).clamp(0.0, 1.0);
                let k = 1.0 - (1.0 - u).powi(3);
                (fx + (x - fx) * k, fy + (y - fy) * k)
            }
            _ => (x, y),
        };
        self.at
    }
}

/// A shape gesture in progress (board units).
// One gesture is live at a time (a single `Option<Gest>`), never a collection, so the size gap
// between variants costs nothing; boxing `Item` would touch every match site for no gain.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Gest {
    NewBox {
        pointer: i32,
        kind: BoxKind,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    MoveBox {
        pointer: i32,
        old: Item,
        sx: f64,
        sy: f64,
        dx: f64,
        dy: f64,
    },
    Line {
        pointer: i32,
        a: End,
        b: End,
        shown: Shown,
    },
    /// A marquee from empty board; `base` is what was selected before (kept with Shift).
    Marquee {
        pointer: i32,
        base: Vec<String>,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    /// The selection being dragged. `corner` is the top-left of its shapes, lines and text,
    /// which is what lands on the grid when snap is on. A selection of handwriting alone has
    /// none, and moves freely. `slop` is how far the pointer must travel before the drag begins
    /// (board units; `TAP_SLOP_PX` for a pen or a finger, nothing for a mouse); it is zero once
    /// the drag has begun.
    MoveSel {
        pointer: i32,
        sx: f64,
        sy: f64,
        dx: f64,
        dy: f64,
        corner: Option<(f64, f64)>,
        slop: f64,
    },
    /// A-247: a selected box being resized by a corner. `(fx, fy)` is the opposite corner, which
    /// stays; `bb` is the box as it now stands; `text` is the text bound to the box, if any.
    ResizeBox {
        pointer: i32,
        old: Item,
        text: Option<Item>,
        fx: f64,
        fy: f64,
        bb: [f64; 4],
    },
    /// A-247: one end of a selected line being dragged, to a free point or to an anchor.
    /// `fixed` is the other end; `mov` is the end under the pointer; `to_b` says it is end b.
    LineEnd {
        pointer: i32,
        old: Item,
        to_b: bool,
        fixed: End,
        mov: End,
        dots: Vec<(f64, f64, bool)>,
    },
    /// S2-4: the middle handle of a selected line being dragged to `at`: a straight line bends
    /// there, a smart route is sent through it.
    LineMid {
        pointer: i32,
        old: Item,
        at: (f64, f64),
    },
    /// A-251: bend node `idx` of a selected line being dragged; `at` is where it is now.
    BendNode {
        pointer: i32,
        old: Item,
        idx: usize,
        at: (f64, f64),
    },
    /// Item 5: the label of a selected arrow being dragged. `home` is where the line puts it
    /// with no hand placement (its middle), `size` its box, `grab` where in the box the pointer
    /// took hold, `at` the middle of the label now; all in board units.
    LabelDrag {
        pointer: i32,
        old: Item,
        home: (f64, f64),
        size: (f64, f64),
        grab: (f64, f64),
        at: (f64, f64),
    },
}

impl Gest {
    /// Whether this gesture belongs to the select tool (the others draw new things).
    fn is_select(&self) -> bool {
        matches!(
            self,
            Gest::Marquee { .. }
                | Gest::MoveSel { .. }
                | Gest::ResizeBox { .. }
                | Gest::LineEnd { .. }
                | Gest::LineMid { .. }
                | Gest::BendNode { .. }
                | Gest::LabelDrag { .. }
        )
    }

    fn pointer(&self) -> i32 {
        match self {
            Gest::NewBox { pointer, .. }
            | Gest::MoveBox { pointer, .. }
            | Gest::Line { pointer, .. }
            | Gest::Marquee { pointer, .. }
            | Gest::MoveSel { pointer, .. }
            | Gest::ResizeBox { pointer, .. }
            | Gest::LineEnd { pointer, .. }
            | Gest::LineMid { pointer, .. }
            | Gest::BendNode { pointer, .. }
            | Gest::LabelDrag { pointer, .. } => *pointer,
        }
    }
}

/// S2-4: the point half way along the path from `(p[0], p[1])` through `bends` to `(p[2], p[3])`.
pub fn path_mid(p: &[f64; 4], bends: &[(f64, f64)]) -> (f64, f64) {
    let mut pts = vec![(p[0], p[1])];
    pts.extend(bends.iter().copied());
    pts.push((p[2], p[3]));
    let dist = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
    let len: f64 = pts.windows(2).map(|w| dist(w[0], w[1])).sum();
    let mut left = len / 2.0;
    for w in pts.windows(2) {
        let d = dist(w[0], w[1]);
        if d >= left && d > 0.0 {
            let t = left / d;
            return (
                w[0].0 + (w[1].0 - w[0].0) * t,
                w[0].1 + (w[1].1 - w[0].1) * t,
            );
        }
        left -= d;
    }
    (p[2], p[3])
}

/// The stroke being drawn here.
#[derive(Clone, Debug, PartialEq)]
pub struct Cur {
    pub id: String,
    pub pointer: i32,
    /// Points not sent yet.
    pub out: Vec<f64>,
    pub sent: bool,
    pub pen: bool,
    pub ping: bool,
    pub touch: bool,
}

/// A two-finger zoom in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pinch {
    pub d0: f64,
    pub z0: f64,
    pub bx: f64,
    pub by: f64,
}

/// A one-pointer pan in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    pub pointer: i32,
    pub x: f64,
    pub y: f64,
}

/// The text box while it is open. `old` is my text being edited, off the board meanwhile.
#[derive(Clone, Debug, PartialEq)]
pub struct Editor {
    pub x: f64,
    pub y: f64,
    pub c: String,
    pub w: f64,
    /// Bold and italic, as the item will carry them in its `sh`.
    pub b: bool,
    pub i: bool,
    pub old: Option<Item>,
    /// S2-2: a shape's own label is being edited in place: the shape, the inner text box
    /// (board units) the editor is held to, and the smallest size it shrinks to.
    pub label: Option<LabelEdit>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LabelEdit {
    pub shape: Item,
    pub area: [f64; 4],
    pub floor: f64,
    pub align: shape::Align,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    /// Board setting, on by default: a fill or opacity change also stores a label colour that
    /// reads on it (`colour::label_colour`), once, like any text colour.
    pub auto_contrast: bool,
    pub cur: Option<Cur>,
    /// A pen has been used in this browser.
    pub pen_seen: bool,
    /// Time of the last pen event.
    pub pen_at: f64,
    flush_queued: bool,
    /// Fingers on the board, in the order they landed.
    pub touches: IndexMap<i32, (f64, f64)>,
    pub pinch: Option<Pinch>,
    pub drag: Option<Drag>,
    /// A tap that will place text on release.
    pub text_tap: Option<i32>,
    /// A-247: the box whose own text box is open (the text will be bound to it).
    box_bind: Option<Item>,
    pub space_down: bool,
    gesture_zoom: f64,
    last_touch_at: f64,
    pub editor: Option<Editor>,
    pub gest: Option<Gest>,
    /// The progressive anchors under a line end.
    pub hover: Hover,
    /// An overlay is showing.
    shown: bool,
    /// Edits that replace or remove items, by the id `mine` holds for them: what undo puts
    /// back. A plain new item has none; undo just takes it away.
    pub steps: HashMap<String, Step>,
    /// A-297: what undo took away, newest last, so redo can put it back.
    pub redo: Vec<Redo>,
    /// My selected items (every member of a selected group).
    pub sel: Vec<String>,
    /// The groups entered by double-click, outermost first: clicks pick inside the last.
    pub group_path: Vec<String>,
    /// The last select click: when, and on which item (for a double-click).
    last_click: Option<(f64, String)>,
    /// A-249: a free point on a box's outline, made by a double-click there. The next press on
    /// it starts a line from it; any other press drops it, so nothing is kept unless a line starts.
    outline: Option<End>,
    /// S2-6: a line started by a click on a node and waiting for the second click.
    armed: Option<End>,
    /// S2-4: the line the pointer is over with the select tool.
    hov: Option<String>,
    /// A-251: the bend node last picked (line id, index): Delete removes it.
    node_pick: Option<(String, usize)>,
    /// A-251: when and which node was last pressed (for a double-click).
    last_node: Option<(f64, String, usize)>,
    /// A-251: a press on the body of the already-selected line; a click that does not move adds
    /// a bend node there.
    add_at: Option<(String, f64, f64)>,
    /// A-247: what Ctrl/Cmd+C copied, and how many times it has been pasted since.
    clip: Vec<Item>,
    pastes: u32,
}

/// One change of my items, undone as one: `gone` are the items it took away (put back with
/// new ids by undo, so a moved box returns with its name and its arrows), `new` the ids it added.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub gone: Vec<Item>,
    pub new: Vec<String>,
}

/// A-297: one undone change. `items` are what undo took off the board; `now` the ids of what it
/// put back (none for a plain new item); `mine` is how many entries `mine` held right after, so a
/// new drawing since then drops the redo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Redo {
    pub now: Vec<String>,
    pub items: Vec<Item>,
    pub mine: usize,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            auto_contrast: true,
            cur: None,
            pen_seen: false,
            pen_at: -1e9,
            flush_queued: false,
            touches: IndexMap::new(),
            pinch: None,
            drag: None,
            text_tap: None,
            box_bind: None,
            space_down: false,
            gesture_zoom: 1.0,
            last_touch_at: -1e9,
            editor: None,
            gest: None,
            hover: Hover::default(),
            steps: HashMap::new(),
            shown: false,
            sel: vec![],
            group_path: vec![],
            last_click: None,
            outline: None,
            armed: None,
            hov: None,
            node_pick: None,
            last_node: None,
            add_at: None,
            clip: vec![],
            pastes: 0,
            redo: Vec::new(),
        }
    }
}

/// `viewer`: a view link, or no layer yet.
fn viewer(p: &Pen) -> bool {
    !p.edit || p.me.is_none()
}

fn online_ready(h: &impl Host) -> bool {
    let n = h.net();
    n.online && n.ready
}

/// The two fingers of a pinch: their midpoint (board-relative px) and their distance.
fn two(touches: &IndexMap<i32, (f64, f64)>, rect: (f64, f64)) -> (f64, f64, f64) {
    let mut it = touches.values();
    let (a, b) = (
        it.next().copied().unwrap_or_default(),
        it.next().copied().unwrap_or_default(),
    );
    (
        (a.0 + b.0) / 2.0 - rect.0,
        (a.1 + b.1) / 2.0 - rect.1,
        geom::hypot(a.0 - b.0, a.1 - b.1),
    )
}

/// What a right-click is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ctx {
    Canvas,
    Shape,
    Line,
    Multi,
}

fn is_frame(s: &Item) -> bool {
    matches!(
        s.sh,
        Some(Shape::Box {
            kind: shape::BoxKind::Frame,
            ..
        })
    )
}

impl Input {
    /// `addPoint`.
    fn add_point(&mut self, h: &mut impl Host, e: &Ptr, rect: (f64, f64)) {
        let Some(cur) = self.cur.as_mut() else { return };
        let v = h.view();
        let (bx, by) = v.board_point(e.x - rect.0, e.y - rect.1);
        let zoom = v.zoom;
        let Some(s) = h.board().live.get_mut(&cur.id) else {
            return;
        };
        if e.kind == Kind::Touch {
            cur.touch = true;
        }
        let (x, y) = (r5(bx), r5(by));
        let p = if e.kind == Kind::Pen && e.pressure > 0.0 {
            js_round(e.pressure * 1000.0) / 1000.0
        } else {
            0.5
        };
        let n = s.pts.len();
        if n > 0 && (s.pts[n - 3] - x).abs() + (s.pts[n - 2] - y).abs() < 0.0003 / zoom.max(1.0) {
            return; // jitter
        }
        if n >= MAX_PTS {
            return;
        }
        s.pts.extend_from_slice(&[x, y, p]);
        if cur.sent {
            cur.out.extend_from_slice(&[x, y, p]);
        }
    }

    /// `queueFlush`: draw and send at most one batch of points per animation frame.
    fn queue_flush(&mut self, h: &mut impl Host) {
        if self.flush_queued {
            return;
        }
        self.flush_queued = true;
        h.request_flush();
    }

    /// The animation frame [`Host::request_flush`] asked for.
    pub fn flush(&mut self, h: &mut impl Host) {
        self.flush_queued = false;
        self.glide_frame(h);
        let Some(cur) = self.cur.as_mut() else { return };
        if h.board().live.contains_key(&cur.id) {
            h.draw_new(&cur.id);
        }
        if cur.sent && !cur.out.is_empty() {
            h.send(Out::Points {
                id: cur.id.clone(),
                pts: std::mem::take(&mut cur.out),
            });
        }
    }

    /// `abandonStroke`: a second finger turned the stroke into a pinch.
    fn abandon_stroke(&mut self, h: &mut impl Host) {
        let Some(cur) = self.cur.take() else { return };
        h.set_drawing(false);
        if h.board().end_live(&cur.id) {
            h.redraw_live();
        }
        if cur.sent {
            h.send(Out::Undo { id: cur.id });
        }
    }

    /// `startPinch`.
    fn start_pinch(&mut self, h: &mut impl Host) {
        if self.cur.as_ref().is_some_and(|c| !c.pen) {
            self.abandon_stroke(h);
        }
        self.drag = None;
        self.text_tap = None;
        let (mx, my, d) = two(&self.touches, h.rect());
        let v = h.view();
        let k = v.bw * v.zoom;
        self.pinch = Some(Pinch {
            d0: if d == 0.0 { 1.0 } else { d },
            z0: v.zoom,
            bx: v.pan_x + mx / k,
            by: v.pan_y + my / k,
        });
    }

    /// `pointerdown`. Returns whether to `preventDefault`.
    pub fn down(&mut self, h: &mut impl Host, e: &Ptr) -> bool {
        let t = e.kind;
        let now = h.now();
        if t == Kind::Pen {
            self.pen_seen = true;
            self.pen_at = now;
        }
        if t == Kind::Touch {
            self.last_touch_at = now;
            // A hand landing while the pen is at work is not a gesture.
            if self.cur.as_ref().is_some_and(|c| c.pen) || now - self.pen_at < 400.0 {
                return false;
            }
            // A first finger means no others are down: forget any whose lift was lost.
            if e.primary && !self.touches.is_empty() {
                self.touches.clear();
                self.pinch = None;
            }
            self.touches.insert(e.id, (e.x, e.y));
            if self.touches.len() == 2 {
                self.start_pinch(h);
                return true;
            }
            if self.touches.len() > 2 {
                return false;
            }
        }
        if self.pinch.is_some() {
            return false;
        }
        if self.editor.is_some() {
            // a tap outside the text box finishes it; a resting hand does not
            if !(t == Kind::Touch && self.pen_seen) {
                self.close_editor(h, true);
            }
            return true;
        }
        let pen = h.pen();
        let viewer = viewer(&pen);
        let primary = t != Kind::Mouse || e.button == 0;
        if (t == Kind::Mouse && (e.button == 1 || (e.button == 0 && self.space_down)))
            || (primary && (viewer || pen.tool == Tool::Move))
        {
            h.capture(e.id);
            self.drag = Some(Drag {
                pointer: e.id,
                x: e.x,
                y: e.y,
            });
            return true;
        }
        if t == Kind::Mouse && e.button != 0 {
            return true;
        }
        let Some(color) = pen.color.clone() else {
            return true;
        };
        if viewer || self.cur.is_some() {
            return true;
        }
        if pen.tool == Tool::Bucket {
            self.bucket(h, e, &color);
            return true;
        }
        if t == Kind::Touch && self.pen_seen {
            return true;
        }
        h.capture(e.id);
        if pen.tool == Tool::Text {
            self.text_tap = Some(e.id);
            return true;
        }
        if matches!(pen.tool, Tool::Shape(_) | Tool::Line) {
            self.shape_down(h, e, &pen);
            return true;
        }
        if pen.tool == Tool::Select {
            self.select_down(h, e);
            return true;
        }
        // a double-click on a shape with the pen still edits the shape's label
        if pen.tool == Tool::Pen && t == Kind::Mouse {
            let rect = h.rect();
            let (x, y) = h.view().board_point(e.x - rect.0, e.y - rect.1);
            if let Some(hit) =
                Self::pick(h, x, y).filter(|s| matches!(s.sh, Some(Shape::Box { .. })))
            {
                let double = self
                    .last_click
                    .as_ref()
                    .is_some_and(|(t0, id)| now - t0 < DOUBLE_MS && *id == hit.id);
                self.last_click = Some((now, hit.id.clone()));
                if double {
                    self.last_click = None;
                    h.capture(e.id);
                    self.sel = Self::members(h, &hit.id);
                    self.show_sel(h, Overlay::default());
                    self.box_text(h, &hit);
                    return true;
                }
            } else {
                self.last_click = None;
            }
        }
        // Button 5 / buttons bit 32 is the eraser end of a pen.
        let pen_eraser = t == Kind::Pen && (e.button == 5 || e.buttons & 32 != 0);
        let ping = pen.tool == Tool::Ping && !pen_eraser;
        let erase = !ping && (pen.tool == Tool::Erase || pen_eraser);
        let id = h.new_id();
        let c = if ping {
            pen.my_color.clone().unwrap_or_default()
        } else if erase {
            // Which eraser this is rides in its colour: handwriting only, unless the viewer has
            // asked it to reach into shapes as well.
            if pen.erase_all {
                ERASER_COLOR
            } else {
                ERASER_INK
            }
            .to_string()
        } else {
            color
        };
        let w = h.view().pen_w(if ping {
            0.004
        } else if erase {
            pen.width * ERASER_SCALE
        } else {
            pen.width
        });
        h.board().begin(&id, pen.me, &c, w);
        let n = h.net();
        // A ping is drawn here only; it goes out as one message when it ends.
        let sent = !ping && n.online && n.ready;
        self.cur = Some(Cur {
            id: id.clone(),
            pointer: e.id,
            out: vec![],
            sent,
            pen: t == Kind::Pen,
            ping,
            touch: false,
        });
        h.set_drawing(true);
        if sent {
            h.send(Out::Begin { id, c, w });
        }
        let rect = h.rect();
        self.add_point(h, e, rect);
        self.queue_flush(h);
        true
    }

    /// `pointermove`. `coalesced` are the event's coalesced samples (may be empty).
    pub fn moved(&mut self, h: &mut impl Host, e: &Ptr, coalesced: &[Ptr]) {
        if e.kind == Kind::Pen {
            self.pen_at = h.now();
        }
        if e.kind == Kind::Touch {
            if let Some(f) = self.touches.get_mut(&e.id) {
                *f = (e.x, e.y);
                if let Some(p) = self.pinch {
                    if self.touches.len() >= 2 {
                        let (mx, my, d) = two(&self.touches, h.rect());
                        let v = h.view();
                        let z = MAX_ZOOM.min(v.min_zoom().max(p.z0 * d / p.d0));
                        let k = v.bw * z;
                        h.set_view(z, p.bx - mx / k, p.by - my / k, false);
                        return;
                    }
                }
            }
        }
        if let Some(d) = self.drag.as_mut() {
            if e.id == d.pointer {
                let v = h.view();
                let k = v.bw * v.zoom;
                let (z, x, y) = (v.zoom, v.pan_x - (e.x - d.x) / k, v.pan_y - (e.y - d.y) / k);
                h.set_view(z, x, y, false);
                d.x = e.x;
                d.y = e.y;
                return;
            }
        }
        if let Some(g) = self.gest.as_ref().filter(|g| g.pointer() == e.id) {
            if g.is_select() {
                self.select_move(h, e);
            } else {
                self.shape_move(h, e);
            }
            return;
        }
        if self.cur.is_none() && self.gest.is_none() {
            if h.pen().tool == Tool::Select {
                self.select_hover(h, e);
            } else {
                self.line_hover(h, e);
            }
        }
        if self.cur.as_ref().is_none_or(|c| c.pointer != e.id) {
            return;
        }
        let rect = h.rect();
        // Coalesced events give every pen sample, not just one per frame.
        if coalesced.is_empty() {
            self.add_point(h, e, rect);
        } else {
            for c in coalesced {
                self.add_point(h, c, rect);
            }
        }
        self.queue_flush(h);
    }

    /// `endStroke`.
    fn end_stroke(&mut self, h: &mut impl Host, pointer: i32) {
        if self.cur.as_ref().is_none_or(|c| c.pointer != pointer) {
            return;
        }
        let Some(Cur {
            id,
            sent,
            out,
            touch,
            ping,
            pen: stylus,
            ..
        }) = self.cur.take()
        else {
            return;
        };
        let v = h.view();
        let (bw, zoom) = (v.bw, v.zoom);
        // Tolerance: a third of a pixel at 100%, never looser when zoomed out.
        let eps = if touch {
            0.3 / (bw * zoom)
        } else {
            EPS / zoom.max(1.0)
        };
        h.set_drawing(false);
        let Some(s) = h.board().live.get(&id).cloned() else {
            return;
        };
        if ping {
            h.board().end_live(&id);
            h.redraw_live();
            h.send_ping(s.pts, touch);
            h.ping_done();
            return;
        }
        if sent && !out.is_empty() {
            h.send(Out::Points {
                id: id.clone(),
                pts: out,
            });
        }
        h.board().end_live(&id);
        // a mouse click with no drag (under 3 px) draws nothing
        let tiny = !stylus && !touch && {
            let span = |o: usize| {
                let v: Vec<f64> = s.pts.iter().skip(o).step_by(3).copied().collect();
                v.iter().cloned().fold(f64::MIN, f64::max)
                    - v.iter().cloned().fold(f64::MAX, f64::min)
            };
            span(0).max(span(1)) * bw * zoom < 3.0
        };
        if s.pts.is_empty() || tiny {
            h.redraw_live();
            if sent {
                h.send(Out::Undo { id });
            }
            return;
        }
        // Zoomed in, detail is finer: tighten the tolerance to match.
        let pts = geom::simplify(
            &if touch {
                geom::steady(&s.pts, bw * zoom)
            } else {
                s.pts
            },
            eps,
        );
        let f = Item {
            id: id.clone(),
            l: h.pen().me,
            q: None,
            c: s.c,
            w: s.w,
            pts,
            txt: None,
            sh: None,
            st: Default::default(),
        };
        h.insert_stroke(f.clone());
        h.redraw_live();
        h.board().pending.insert(id.clone(), f.clone());
        h.mine().push(id.clone());
        // Confirmed by `ok`. If the socket is down or still loading the snapshot, the stroke
        // goes out as `s` when `ready` arrives.
        if sent {
            h.send(Out::End {
                id,
                c: f.c,
                w: f.w,
                pts: f.pts,
            });
        } else if online_ready(h) {
            h.send(Out::Stroke {
                id,
                c: f.c,
                w: f.w,
                pts: f.pts,
                txt: None,
                sh: None,
                st: Default::default(),
            });
        }
    }

    /// `pointerEnd`, for `pointerup` (`up`), `pointercancel` and `lostpointercapture`.
    pub fn end(&mut self, h: &mut impl Host, e: &Ptr, up: bool) {
        if e.kind == Kind::Pen {
            self.pen_at = h.now();
        }
        if self.touches.shift_remove(&e.id).is_some()
            && self.pinch.is_some()
            && self.touches.len() < 2
        {
            self.pinch = None;
            h.settle_view();
        }
        if self.drag.is_some_and(|d| d.pointer == e.id) {
            self.drag = None;
            h.settle_view();
            return;
        }
        if self.text_tap == Some(e.id) {
            self.text_tap = None;
            if up {
                self.text_at(h, e);
            }
            return;
        }
        if let Some(g) = self.gest.as_ref().filter(|g| g.pointer() == e.id) {
            if g.is_select() {
                self.select_end(h, up);
            } else {
                self.shape_end(h, up);
            }
            return;
        }
        self.end_stroke(h, e.id);
    }

    /// `visibilitychange` to hidden: a lift can go missing when the app is sent to the
    /// background mid-stroke.
    pub fn hidden(&mut self, h: &mut impl Host) {
        if let Some(p) = self.cur.as_ref().map(|c| c.pointer) {
            self.end_stroke(h, p);
        }
        self.touches.clear();
        self.pinch = None;
        self.drag = None;
        self.text_tap = None;
        self.cancel_shape(h);
        h.settle_view();
    }

    /// `wheel`, not over a panel (the caller checks that and `preventDefault`s).
    pub fn wheel(&self, h: &mut impl Host, w: &Wheel) {
        let Wheel {
            dx,
            dy,
            line,
            zoom_key,
            cx,
            cy,
        } = *w;
        let rect = h.rect();
        let k = if line { 16.0 } else { 1.0 };
        if zoom_key {
            // A trackpad pinch sends small steps; a mouse wheel notch sends 100 or more. Cap a
            // step at about 1.35x.
            let d = (-30f64).max(30f64.min(dy * k));
            h.zoom_at((-d * 0.01).exp(), cx - rect.0, cy - rect.1, false);
        } else {
            let v = h.view();
            let s = v.bw * v.zoom;
            let (z, x, y) = (v.zoom, v.pan_x + (dx * k) / s, v.pan_y + (dy * k) / s);
            h.set_view(z, x, y, false);
        }
    }

    /// Safari `gesturestart`.
    pub fn gesture_start(&mut self, h: &impl Host) {
        self.gesture_zoom = h.view().zoom;
    }

    /// Safari `gesturechange`: a Mac trackpad pinch. `scale` is `e.scale` (NaN when absent).
    pub fn gesture_change(&self, h: &mut impl Host, scale: f64, cx: f64, cy: f64) {
        // fingers on the board are handled as pointers; `!e.scale`
        if !self.touches.is_empty() || scale == 0.0 || scale.is_nan() {
            return;
        }
        // a resting hand, not a trackpad
        if self.cur.is_some() || h.now() - self.last_touch_at < 1000.0 {
            return;
        }
        let rect = h.rect();
        let f = (self.gesture_zoom * scale) / h.view().zoom;
        h.zoom_at(f, cx - rect.0, cy - rect.1, false);
    }

    // ---- text annotations ------------------------------------------------------------------
    // A text annotation is an item in my layer like a stroke: one anchor point (its top left),
    // a font size in board units, and the text.

    /// `openEditor`.
    pub fn open_editor(&mut self, h: &mut impl Host, x: f64, y: f64, old: Option<Item>) {
        let pen = h.pen();
        let ed = Editor {
            x,
            y,
            c: old
                .as_ref()
                .map_or_else(|| pen.color.clone().unwrap_or_default(), |o| o.c.clone()),
            w: old.as_ref().map_or(pen.width * TEXT_SCALE, |o| o.w),
            b: old.as_ref().map_or(pen.style.b, |o| o.st.b),
            i: old.as_ref().map_or(pen.style.i, |o| o.st.i),
            old,
            label: None,
        };
        if let Some(o) = &ed.old {
            h.remove_stroke(&o.id); // shown in the box while it is edited
        }
        let text = ed
            .old
            .as_ref()
            .and_then(|o| o.txt.clone())
            .unwrap_or_default();
        h.editor_show(&ed, &text);
        self.editor = Some(ed);
    }

    /// `closeEditor`.
    pub fn close_editor(&mut self, h: &mut impl Host, save: bool) {
        let Some(ed) = self.editor.take() else { return };
        let bind = self.box_bind.take();
        let txt = clean_text(&h.editor_text());
        h.editor_hide();
        if let Some(le) = &ed.label {
            // the shape comes back as it was; then the label is one ordinary edit of it
            h.remove_stroke(&le.shape.id);
            h.insert_stroke(le.shape.clone());
            if save && le.shape.st.l.as_deref().unwrap_or("") != txt.as_str() {
                self.sel = vec![le.shape.id.clone()];
                self.restyle_sel(h, "l", &txt);
            }
            return;
        }
        if let Some(old) = &ed.old {
            if !save
                || (old.txt.as_deref() == Some(txt.as_str())
                    && old.st.b == ed.b
                    && old.st.i == ed.i)
            {
                h.insert_stroke(old.clone()); // unchanged: put it back
                return;
            }
            // replaced or emptied: the old one goes, as an undo
            if h.board().has(&old.id) {
                h.remove_stroke(&old.id); // a reconnect may have put it back
            }
            h.board().pending.shift_remove(&old.id);
            if online_ready(h) {
                h.send(Out::Undo { id: old.id.clone() });
            } else {
                h.board().undo_queue.push(old.id.clone());
            }
        }
        let me = h.pen().me;
        if !save || js_trim(&txt).is_empty() || me.is_none() {
            return;
        }
        let id = h.new_id();
        // a re-edited text keeps its groups
        let mut g = ed.old.map(|o| o.st.g).unwrap_or_default();
        // A-247: a new text from a box's own text box is bound to that box (unless it is
        // as deep in groups as the relay allows, when it stays an ordinary text)
        let mut rebound = None;
        if let (true, Some(bx)) = (
            g.is_empty(),
            bind.and_then(|b| h.board().strokes.iter().find(|s| s.id == b.id).cloned()),
        ) {
            if let Some(Shape::Box { n, .. }) = &bx.sh {
                let bid = bind_id(n);
                let mut bg = bx.st.g.clone();
                if bg.last() != Some(&bid) {
                    if bg.len() < shape::MAX_GROUP_DEPTH {
                        bg.push(bid.clone());
                        rebound = Some((
                            bx.clone(),
                            Item {
                                id: h.new_id(),
                                q: None,
                                st: Style {
                                    g: bg.clone(),
                                    ..bx.st.clone()
                                },
                                ..bx.clone()
                            },
                        ));
                    } else {
                        bg.clear();
                    }
                }
                g = bg;
            }
        }
        let st = Style {
            b: ed.b,
            i: ed.i,
            g,
            ..Style::default()
        };
        let mut f = Item {
            id: id.clone(),
            l: me,
            q: None,
            c: ed.c,
            w: r5(ed.w),
            pts: vec![r5(ed.x), r5(ed.y), 0.5],
            txt: Some(txt),
            sh: None,
            st,
        };
        if let Some(bx) = rebound
            .clone()
            .map(|r| r.1)
            .or_else(|| Self::bound_box(h, &f))
        {
            Self::centre_in(h, &mut f, &bx);
        }
        if let Some((was, nb)) = rebound {
            self.edit(h, vec![was], vec![nb, f]);
            return;
        }
        h.insert_stroke(f.clone());
        h.board().pending.insert(id.clone(), f.clone());
        h.mine().push(id.clone());
        if online_ready(h) {
            h.send(Out::Stroke {
                id,
                c: f.c,
                w: f.w,
                pts: f.pts,
                txt: f.txt,
                sh: None,
                st: f.st,
            });
        }
    }

    /// A-250: put the items of an imported diagram on the board as mine, one frame each, so a
    /// refusal of one leaves the rest. Each is a step the person can undo. Nothing is sent here:
    /// the ids come back in order for `Conn::upload`, which sends them in bites the relay's rate
    /// limit allows (v0.5.7: a 600-item import used to trip the limit and drop the socket).
    pub fn add_items(&mut self, h: &mut impl Host, items: Vec<Item>) -> Vec<String> {
        let me = h.pen().me;
        let mut ids = Vec::new();
        if me.is_none() {
            return ids;
        }
        for mut f in items {
            f.l = me;
            f.q = None;
            h.insert_stroke(f.clone());
            h.board().pending.insert(f.id.clone(), f.clone());
            h.mine().push(f.id.clone());
            ids.push(f.id.clone());
        }
        ids
    }

    /// `textAt`: a tap with the text tool edits my text under it, or starts a new one there.
    fn text_at(&mut self, h: &mut impl Host, e: &Ptr) {
        let rect = h.rect();
        let (x, y) = h.view().board_point(e.x - rect.0, e.y - rect.1);
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        let n = h.board().strokes.len();
        for i in (0..n).rev() {
            let s = &h.board().strokes[i];
            if s.txt.is_none() || !own(open, me, s.l) {
                continue;
            }
            let s = s.clone();
            if h.hidden(s.l) {
                continue;
            }
            let b = h.bbox(&s);
            if x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3] {
                // a text item read from damaged storage may carry fewer than two numbers
                let [ax, ay] = [s.pts.first(), s.pts.get(1)].map(|v| v.copied().unwrap_or(0.0));
                return self.open_editor(h, ax, ay, Some(s));
            }
        }
        let hh = h.pen().width * TEXT_SCALE * LINE_HEIGHT;
        self.open_editor(h, x, clamp(y - hh / 2.0, WY, WY + WH - hh), None);
    }

    /// `undo`: take back my latest item still on the board.
    pub fn undo(&mut self, h: &mut impl Host) {
        if !h.pen().edit {
            return;
        }
        if self.editor.is_some() {
            self.close_editor(h, false); // undo while typing cancels the text box
            return;
        }
        if !self.sel.is_empty() {
            self.sel.clear();
            self.show_sel(h, Overlay::default());
        }
        while let Some(id) = h.mine().pop() {
            if let Some(step) = self.steps.remove(&id) {
                if self.undo_step(h, step) {
                    return;
                }
                continue;
            }
            if !h.board().has(&id) {
                continue; // already gone (layer deleted, refused)
            }
            if let Some(it) = h.board().get(&id).cloned() {
                let mine = h.mine().len();
                self.redo.push(Redo {
                    now: Vec::new(),
                    items: vec![it],
                    mine,
                });
            }
            h.remove_stroke(&id);
            h.board().pending.shift_remove(&id);
            if online_ready(h) {
                h.send(Out::Undo { id });
            } else if !h.net().local {
                h.board().undo_queue.push(id);
            }
            h.save_local();
            return;
        }
    }

    /// A window `keydown`, after [`key`] read it.
    /// A-292: an arrow key with a selection moves it a little (a bigger step with Shift), as one
    /// edit with the arrows on its boxes. `false`: nothing is selected, so the key is not taken.
    pub fn nudge(&mut self, h: &mut impl Host, dx: f64, dy: f64, big: bool) -> bool {
        let old = self.sel_items(h);
        if old.is_empty() || viewer(&h.pen()) {
            return false;
        }
        if self.gest.is_some() || self.editor.is_some() {
            return true;
        }
        let step = if big { 40.0 } else { 5.0 } * Self::per_px(h);
        let new: Vec<Item> = old
            .iter()
            .map(|s| Item {
                id: h.new_id(),
                q: None,
                ..shifted_item(s, dx * step, dy * step)
            })
            .collect();
        self.node_pick = None;
        self.replace_sel(h, old, new);
        self.show_sel(h, Overlay::default());
        true
    }

    pub fn key(&mut self, h: &mut impl Host, k: Key) {
        match k {
            Key::Undo => self.undo(h),
            Key::Redo => self.redo(h),
            Key::Space => self.space_down = true,
            Key::Delete => self.delete_sel(h),
            Key::Group => self.group_sel(h),
            Key::Ungroup => self.ungroup_sel(h),
            Key::Bold => self.text_style(h, true),
            Key::Italic => self.text_style(h, false),
            Key::Copy => self.copy_sel(h),
            Key::Paste => self.paste(h),
            _ => {}
        }
    }

    /// The value of style `key` (`fill`, `stroke`, `tc`) every selected item shares, if any.
    pub fn sel_value(&self, h: &mut impl Host, key: &str) -> Option<String> {
        let items = self.sel_items(h);
        let get = |s: &Item| match key {
            "fill" => s.st.fc.clone(),
            "stroke" => Some(s.c.to_ascii_lowercase()),
            "tc" => s.st.tc.clone(),
            "route" if matches!(s.sh, Some(Shape::Line { .. })) => {
                Some(s.st.rt.map_or("straight", |k| k.key()).to_string())
            }
            "gradient" if matches!(s.sh, Some(Shape::Box { .. })) => {
                Some(if s.st.gr.is_some() { "on" } else { "off" }.into())
            }
            "wrap" if matches!(s.sh, Some(Shape::Box { .. })) && s.st.l.is_some() => {
                Some(if s.st.wr { "on" } else { "off" }.into())
            }
            "shadow" if matches!(s.sh, Some(Shape::Box { .. })) => {
                Some(if s.st.sd { "on" } else { "off" }.into())
            }
            "avoid" if s.st.rt.is_some() => Some(if s.st.no_av { "off" } else { "on" }.into()),
            _ => None,
        };
        let first = get(items.first()?)?;
        items
            .iter()
            .all(|s| get(s).as_deref() == Some(first.as_str()))
            .then_some(first)
    }

    /// The gradient of the first selected shape: `None` when nothing selected is a shape,
    /// `Some(None)` when that shape is flat.
    pub fn sel_grad(&self, h: &mut impl Host) -> Option<Option<shape::Grad>> {
        self.sel_items(h)
            .iter()
            .find(|s| matches!(s.sh, Some(Shape::Box { .. })))
            .map(|s| s.st.gr)
    }

    /// The style menu: set `key` to `val` on my selected shapes and arrows, as ONE edit and one
    /// undo. Keys: `fill` (a colour, or `none`), `stroke` (a colour), `tc` (the label's colour,
    /// or `auto`), `fs` (S, M, L, XL or `auto`), `o` (opacity, 1 is opaque), `rr` (corner
    /// radius, a share of the shorter side), `width` (an outline width in board units).
    /// Returns whether anything was changed.
    pub fn restyle_sel(&mut self, h: &mut impl Host, key: &str, val: &str) -> bool {
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        if self.gest.is_some() || viewer(&h.pen()) {
            return false;
        }
        let colour = |v: &str| shape::rgb(v).map(|_| v.to_ascii_lowercase());
        let size = fs_key;
        let mut old = Vec::new();
        let mut new = Vec::new();
        for it in self.sel_items(h) {
            let boxy = matches!(it.sh, Some(Shape::Box { .. }));
            let liney = matches!(it.sh, Some(Shape::Line { .. }));
            // free text is a stroke that carries words: its colour is its stroke colour
            let texty = it.txt.is_some() && it.sh.is_none() && matches!(key, "stroke" | "tc");
            if !own(open, me, it.l) || !(boxy || liney || texty) {
                continue;
            }
            let mut n = it.clone();
            match key {
                "tc" if texty => {
                    if let Some(c) = colour(val) {
                        n.c = c;
                    }
                }
                "fill" if boxy => {
                    n.st.fc = if val == "none" { None } else { colour(val) };
                    n.st.gr = None;
                }
                "gset" if boxy => {
                    let v: Vec<&str> = val.split(',').collect();
                    let col = |s: &str| shape::rgb(&format!("#{s}"));
                    n.st.gr = match v[..] {
                        [f, t, a, h] => {
                            match (col(f), col(t), a.parse::<f64>(), h.parse::<f64>()) {
                                (Some(from), Some(to), Ok(a), Ok(h))
                                    if a.is_finite() && h.is_finite() =>
                                {
                                    Some(shape::Grad {
                                        from,
                                        to,
                                        angle: a.rem_euclid(360.0),
                                        hard: h.clamp(0.0, 1.0),
                                    })
                                }
                                _ => n.st.gr,
                            }
                        }
                        _ => n.st.gr,
                    };
                    if let Some(g) = n.st.gr {
                        n.st.fc = Some(g.mid());
                    }
                }
                "gradient" | "gfrom" | "gto" | "gangle" | "ghard" if boxy => {
                    let base = n.st.gr.or_else(|| {
                        let from = n.st.fc.as_deref().and_then(shape::rgb).unwrap_or(0xdbeafe);
                        Some(shape::Grad {
                            from,
                            to: 0xffffff,
                            angle: 180.0,
                            hard: 0.0,
                        })
                    });
                    n.st.gr = match (key, base) {
                        ("gradient", _) if val == "off" => {
                            // solid again, in the first colour: the second does not linger
                            if let Some(g) = n.st.gr {
                                n.st.fc = Some(format!("#{:06x}", g.from));
                            }
                            None
                        }
                        ("gradient", b) => b,
                        ("gfrom", Some(g)) => shape::rgb(val).map(|c| shape::Grad { from: c, ..g }),
                        ("gto", Some(g)) => shape::rgb(val).map(|c| shape::Grad { to: c, ..g }),
                        ("gangle", Some(g)) => val
                            .parse::<f64>()
                            .ok()
                            .filter(|a| a.is_finite())
                            .map(|a| shape::Grad {
                                angle: a.rem_euclid(360.0),
                                ..g
                            }),
                        ("ghard", Some(g)) => val
                            .parse::<f64>()
                            .ok()
                            .filter(|a| a.is_finite())
                            .map(|a| shape::Grad {
                                hard: a.clamp(0.0, 1.0),
                                ..g
                            }),
                        _ => None,
                    };
                    if let Some(g) = n.st.gr {
                        n.st.fc = Some(g.mid());
                    }
                }
                "stroke" => {
                    if let Some(c) = colour(val) {
                        n.c = c;
                    }
                }
                "l" => {
                    let t = clean_text(val);
                    n.st.l = if js_trim(&t).is_empty() {
                        None
                    } else {
                        Some(t)
                    };
                }
                "tc" if val == "auto" => {
                    n.st.tc =
                        n.st.fc
                            .as_deref()
                            .filter(|_| boxy)
                            .and_then(|f| crate::colour::label_colour(f, n.st.o.unwrap_or(1.0)))
                            .map(|(c, _)| c);
                }
                "tc" => n.st.tc = colour(val),
                "fs" => n.st.fs = size(val),
                "ta" => {
                    if let Some(a) = shape::Align::from_key(val) {
                        n.st.ta = Some(a);
                    }
                }
                "route" if liney => {
                    let rt = crate::route::RouteKind::from_key(val);
                    if rt.is_none() && val != "straight" {
                        continue;
                    }
                    n.st.rt = rt;
                    n.st.no_av = false;
                    let bends = match rt {
                        None => vec![],
                        Some(_) => h.scene().resolve(&n).map(|s| s.bends).unwrap_or_default(),
                    };
                    if let Some(Shape::Line { bends: b, .. }) = n.sh.as_mut() {
                        *b = bends;
                    }
                }
                "avoid" if liney => {
                    if n.st.rt.is_some() {
                        n.st.no_av = val != "on";
                        let bends = h.scene().resolve(&n).map(|s| s.bends).unwrap_or_default();
                        if let Some(Shape::Line { bends: b, .. }) = n.sh.as_mut() {
                            *b = bends;
                        }
                    }
                }
                "heads" if liney => {
                    if let (Some(hd), Some(Shape::Line { h: lh, .. })) =
                        (shape::Heads::from_key(val), n.sh.as_mut())
                    {
                        *lh = hd;
                    }
                }
                "shadow" if boxy => n.st.sd = val == "on",
                "wrap" if boxy => n.st.wr = val == "on",
                "o" => {
                    n.st.o = val
                        .parse::<f64>()
                        .ok()
                        .filter(|o| *o < 1.0)
                        .map(|o| o.max(0.05));
                }
                "rr" if boxy => {
                    n.st.rr = val
                        .parse::<f64>()
                        .ok()
                        .filter(|r| *r > 0.0)
                        .map(|r| r.min(0.5));
                }
                "width" => {
                    if let Some(w) = val
                        .parse::<f64>()
                        .ok()
                        .filter(|w| (0.0005..=0.05).contains(w))
                    {
                        n.w = w;
                    }
                }
                "dash" => {
                    if let Some(d) = shape::Dash::from_menu_key(val) {
                        n.st.d = d;
                    }
                }
                _ => {}
            }
            if self.auto_contrast
                && boxy
                && matches!(
                    key,
                    "fill" | "o" | "gradient" | "gset" | "gfrom" | "gto" | "gangle" | "ghard"
                )
            {
                n.st.tc =
                    n.st.fc
                        .as_deref()
                        .and_then(|f| crate::colour::label_colour(f, n.st.o.unwrap_or(1.0)))
                        .map(|(c, _)| c);
            }
            // an arrow's label is written in its stroke colour, darkened until it reads on the
            // board (4.5:1); a stroke that already reads leaves the label on the stroke
            if self.auto_contrast && liney && key == "stroke" {
                n.st.tc = crate::colour::arrow_label_colour(&n.c).filter(|c| *c != n.c);
            }
            // wrapped text: a new label, size or weight may need a taller shape
            shape::grow_wrapped(&mut n);
            if n.c != it.c || n.w != it.w || n.st != it.st || n.sh != it.sh || n.pts != it.pts {
                n.id = h.new_id();
                n.q = None;
                old.push(it);
                new.push(n);
            }
        }
        if new.is_empty() {
            return false;
        }
        self.replace_sel(h, old, new);
        self.sel_redraw(h);
        true
    }

    /// What a right-click or long-press at `(x, y)` is on. An item that is not selected yet
    /// becomes the selection (its whole group with it); a click on empty canvas leaves the
    /// selection alone.
    pub fn ctx_show_kind(&mut self, h: &mut impl Host, x: f64, y: f64) -> Ctx {
        self.ctx_open(h, x, y)
    }

    pub fn ctx_open(&mut self, h: &mut impl Host, x: f64, y: f64) -> Ctx {
        if viewer(&h.pen()) {
            return Ctx::Canvas;
        }
        if let Some(it) = Self::pick(h, x, y) {
            if !self.sel.contains(&it.id) {
                let u = unit_of(&it, &self.group_path).unwrap_or_else(|| it.id.clone());
                self.sel = Self::members(h, &u);
                self.show_sel(h, Overlay::default());
            }
        }
        let items = self.sel_items(h);
        match items.as_slice() {
            [] => Ctx::Canvas,
            [one] if matches!(one.sh, Some(Shape::Line { .. })) => Ctx::Line,
            [one] if matches!(one.sh, Some(Shape::Box { .. })) => Ctx::Shape,
            _ if items
                .iter()
                .all(|i| matches!(i.sh, Some(Shape::Line { .. }))) =>
            {
                Ctx::Line
            }
            _ if items.len() == 2
                && items.iter().any(|i| i.txt.is_some())
                && items
                    .iter()
                    .any(|i| matches!(i.sh, Some(Shape::Box { .. }))) =>
            {
                Ctx::Shape
            }
            _ => Ctx::Multi,
        }
    }

    /// Select everything of mine that is on the board and not hidden.
    pub fn select_all(&mut self, h: &mut impl Host) {
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        self.sel = h
            .board()
            .strokes
            .iter()
            .filter(|s| own(open, me, s.l) && me.is_some() && s.eraser().is_none() && !is_frame(s))
            .map(|s| s.id.clone())
            .collect();
        self.show_sel(h, Overlay::default());
    }

    /// Copy and paste the selection in one go (Duplicate).
    pub fn duplicate(&mut self, h: &mut impl Host) {
        self.copy_sel(h);
        self.paste(h);
    }

    /// A new box of kind `kind` centred on `(x, y)`, in the pen's colour, selected.
    pub fn add_box_at(&mut self, h: &mut impl Host, kind: BoxKind, x: f64, y: f64) {
        let pen = h.pen();
        if pen.me.is_none() || viewer(&pen) || self.gest.is_some() {
            return;
        }
        let (hw, hh) = (0.06, 0.035);
        let pt = |x: f64, y: f64| [r5(x), r5(y), 0.5];
        let pts = [pt(x - hw, y - hh), pt(x + hw, y + hh)].concat();
        let n = kind.node_name(&h.new_id());
        let w = h.view().pen_w(pen.width);
        let c = pen.color.clone().unwrap_or_default();
        let id = self.commit(
            h,
            c,
            w,
            pts,
            Shape::Box {
                kind,
                fill: pen.fill,
                n,
            },
        );
        self.pick_drawn(h, id);
    }

    /// Bring to front, bring forward, send backward or send to back (`to`: `front`, `forward`,
    /// `backward`, `back`) for my selected items. The stack is the order items were stored in,
    /// so an item moves by being stored again after the ones it now sits in front of: the
    /// tail of my stack from the first change on is re-stored in its new order, as one edit.
    /// Frames stay behind everything. Returns whether the order changed.
    pub fn order_sel(&mut self, h: &mut impl Host, to: &str) -> bool {
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        if self.gest.is_some() || viewer(&h.pen()) || me.is_none() {
            return false;
        }
        let mut mine: Vec<Item> = h
            .board()
            .strokes
            .iter()
            .filter(|s| own(open, me, s.l) && !is_frame(s))
            .cloned()
            .collect();
        mine.sort_by(crate::model::by_q);
        let picked = |s: &Item| self.sel.contains(&s.id);
        let before: Vec<String> = mine.iter().map(|s| s.id.clone()).collect();
        match to {
            "front" => mine.sort_by_key(|s| picked(s)),
            "back" => mine.sort_by_key(|s| !picked(s)),
            "forward" => {
                for k in (0..mine.len().saturating_sub(1)).rev() {
                    if picked(&mine[k]) && !picked(&mine[k + 1]) {
                        mine.swap(k, k + 1);
                    }
                }
            }
            "backward" => {
                for k in 1..mine.len() {
                    if picked(&mine[k]) && !picked(&mine[k - 1]) {
                        mine.swap(k, k - 1);
                    }
                }
            }
            _ => return false,
        }
        let Some(first) = (0..mine.len()).find(|&k| mine[k].id != before[k]) else {
            return false;
        };
        let old: Vec<Item> = mine[first..].to_vec();
        let mut sel = Vec::new();
        let new: Vec<Item> = old
            .iter()
            .map(|it| {
                let mut n = it.clone();
                n.id = h.new_id();
                n.q = None;
                n.st.z = None;
                if picked(it) {
                    sel.push(n.id.clone());
                }
                n
            })
            .collect();
        // the old items are stored in the order they sit in now; the edit wants them as they were
        let old_by_board: Vec<Item> = old;
        self.edit_at(h, old_by_board, new);
        self.sel = sel;
        self.sel_redraw(h);
        true
    }

    /// Bold (`bold`) or italic flipped by its button or Ctrl/Cmd+B/I: the open text box, else
    /// my selected text items as ONE edit (all on unless all are on already), else the style
    /// of the next new text.
    pub fn text_style(&mut self, h: &mut impl Host, bold: bool) {
        let flip = |b: &mut bool, i: &mut bool| if bold { *b = !*b } else { *i = !*i };
        if let Some(ed) = self.editor.as_mut() {
            flip(&mut ed.b, &mut ed.i);
            let ed = ed.clone();
            h.editor_style(&ed);
            return;
        }
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        let texts: Vec<Item> = self
            .sel_items(h)
            .into_iter()
            .filter(|s| {
                (s.txt.is_some() || matches!(s.sh, Some(Shape::Box { .. } | Shape::Line { .. })))
                    && own(open, me, s.l)
            })
            .collect();
        if !texts.is_empty() && self.gest.is_none() {
            let get = |s: &Item| if bold { s.st.b } else { s.st.i };
            let on = !texts.iter().all(get);
            let new: Vec<Item> = texts
                .iter()
                .filter(|s| get(s) != on)
                .map(|s| {
                    let mut st = s.st.clone();
                    if bold {
                        st.b = on
                    } else {
                        st.i = on
                    }
                    Item {
                        id: h.new_id(),
                        q: None,
                        st,
                        ..s.clone()
                    }
                })
                .collect();
            let old: Vec<Item> = texts.into_iter().filter(|s| get(s) != on).collect();
            self.replace_sel(h, old, new);
            self.sel_redraw(h);
            return;
        }
        let s = h.pen().style;
        let (mut b, mut i) = (s.b, s.i);
        flip(&mut b, &mut i);
        h.set_text_style(b, i);
    }

    /// `keyup` of Space, or the window losing focus.
    pub fn space_up(&mut self) {
        self.space_down = false;
    }
}

// ---- shapes and lines (A-166) --------------------------------------------------------------
// A shape is an item whose two points are its box corners; a line is one whose two points are
// its ends. Both go out as one `s` frame when the drag ends, like a text annotation.

impl Input {
    /// The pointer as a board point.
    fn board_at(h: &impl Host, e: &Ptr) -> (f64, f64) {
        let rect = h.rect();
        h.view().board_point(e.x - rect.0, e.y - rect.1)
    }

    /// Board units per screen px.
    fn per_px(h: &impl Host) -> f64 {
        let v = h.view();
        1.0 / (v.bw * v.zoom)
    }

    /// A line end at `(x, y)`: on the anchor it snaps to, if any (never on `except`, the
    /// node the other end is on), with the dots of the shape it is near.
    fn end_at(
        &mut self,
        h: &mut impl Host,
        x: f64,
        y: f64,
        except: Option<&str>,
    ) -> (End, Vec<(f64, f64, bool)>) {
        let (px, now) = (Self::per_px(h), h.now());
        let Some((n, nd)) = h
            .scene()
            .top_node(x, y, shape::NEAR_PX * px, except)
            .map(|(n, nd)| (n.to_string(), *nd))
        else {
            self.hover.step(None, None, now);
            return (End { x, y, at: None }, vec![]);
        };
        let (sp, ssp) = (shape::SNAP_PX * px, shape::SUB_SNAP_PX * px);
        let resting = shape::snap(&nd, self.hover.side_of(&n), x, y, sp, ssp, false);
        self.hover.step(Some(&n), resting, now);
        let exp = self.hover.side_of(&n);
        let on = shape::snap(&nd, exp, x, y, sp, ssp, true);
        let dots = shape::anchors(&nd, exp)
            .into_iter()
            .map(|(s, t, (ax, ay))| (ax, ay, on == Some((s, t))))
            .collect();
        let end = match on {
            Some((s, t)) => {
                let (ax, ay) = shape::anchor_point(nd.kind, &nd.bb, s, t);
                End {
                    x: ax,
                    y: ay,
                    at: Some(Anchor {
                        n,
                        s,
                        t: shape::round_t(t),
                        // a person put this end on this anchor: the router leaves it there
                        pin: 2,
                    }),
                }
            }
            None => End { x, y, at: None },
        };
        (end, dots)
    }

    fn show(&mut self, h: &mut impl Host, o: Option<Overlay>) {
        if o.is_none() && !self.shown {
            return;
        }
        self.shown = o.is_some();
        h.overlay(o);
    }

    /// The bucket: the top shape of mine under the point gets `color` as its fill, one change
    /// and one undo; the same colour again takes the fill off. Empty board does nothing.
    fn bucket(&mut self, h: &mut impl Host, e: &Ptr, color: &str) {
        let (x, y) = Self::board_at(h, e);
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        let hit = h
            .board()
            .strokes
            .iter()
            .rev()
            .find(|s| {
                own(open, me, s.l)
                    && matches!(s.sh, Some(Shape::Box { .. }))
                    && shape::norm_box(&s.pts)
                        .is_some_and(|b| x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3])
            })
            .cloned();
        let Some(old) = hit.filter(|s| !h.hidden(s.l)) else {
            return;
        };
        let c = color.to_ascii_lowercase();
        let fc = if old.st.fc.as_deref() == Some(c.as_str()) {
            None
        } else {
            shape::rgb(&c).map(|_| c)
        };
        if fc == old.st.fc {
            return;
        }
        let id = h.new_id();
        let new = Item {
            id,
            q: None,
            st: Style {
                fc,
                ..old.st.clone()
            },
            ..old.clone()
        };
        self.edit(h, vec![old], vec![new]);
    }

    /// (x, y) on the nearest grid point when snap to grid is on.
    fn snap(h: &mut impl Host, x: f64, y: f64) -> (f64, f64) {
        if !h.pen().snap {
            return (x, y);
        }
        let s = h.view().grid_step();
        ((x / s).round() * s, (y / s).round() * s)
    }

    /// A move by (dx, dy) of something whose corner is (x0, y0), adjusted so the corner lands
    /// on the grid when snap is on.
    fn snap_by(h: &mut impl Host, x0: f64, y0: f64, dx: f64, dy: f64) -> (f64, f64) {
        let (x, y) = Self::snap(h, x0 + dx, y0 + dy);
        (x - x0, y - y0)
    }

    /// A line end: an anchor wins, a free end snaps.
    fn snap_end(h: &mut impl Host, e: End) -> End {
        if e.at.is_some() {
            return e;
        }
        let (x, y) = Self::snap(h, e.x, e.y);
        End { x, y, at: None }
    }

    /// The line tool over the board with nothing pressed: the anchors of the shape it is near.
    /// S2-4: with the select tool the line under the pointer is lit along its own path.
    fn select_hover(&mut self, h: &mut impl Host, e: &Ptr) {
        let pen = h.pen();
        let lit = if viewer(&pen) || e.kind == Kind::Touch {
            None
        } else {
            let (x, y) = Self::board_at(h, e);
            Self::pick(h, x, y).filter(|it| {
                matches!(it.sh, Some(Shape::Line { .. })) && !self.sel.contains(&it.id)
            })
        };
        if lit.as_ref().map(|i| &i.id) == self.hov.as_ref() {
            return;
        }
        self.hov = lit.as_ref().map(|i| i.id.clone());
        let Some(it) = lit else {
            return self.show_sel(h, Overlay::default());
        };
        let Some(sg) = h.scene().seg(&it.id).cloned() else {
            return;
        };
        let bw = h.view().bw;
        let w = sg.w + 6.0 * Self::per_px(h);
        let ops = shape::bent_ops_as(
            &sg.p,
            &sg.bends,
            w,
            shape::Heads::None,
            shape::Dash::default(),
            bw,
            it.st.rt,
        );
        let o = Overlay {
            hover: ops,
            ..Overlay::default()
        };
        self.show_overlay_with_sel(h, o);
    }

    fn line_hover(&mut self, h: &mut impl Host, e: &Ptr) {
        let pen = h.pen();
        if pen.tool != Tool::Line || viewer(&pen) || e.kind == Kind::Touch {
            return self.show(h, None);
        }
        let (x, y) = Self::board_at(h, e);
        let (end, dots) = self.end_at(h, x, y, None);
        if let Some(a) = self.armed.clone() {
            // the first click is down: the line follows the pointer
            let mut shown = Shown {
                at: (end.x, end.y),
                glide: None,
                dots,
            };
            let o = self.line_ghost(h, &a, &end, &mut shown);
            return self.show(h, Some(o));
        }
        self.show(
            h,
            (!dots.is_empty()).then(|| Overlay {
                ghosts: vec![],
                dots,
                ..Overlay::default()
            }),
        );
    }

    fn shape_down(&mut self, h: &mut impl Host, e: &Ptr, pen: &Pen) {
        let (x, y) = Self::board_at(h, e);
        let pointer = e.id;
        match pen.tool {
            Tool::Line => {
                let (a, dots) = self.end_at(h, x, y, None);
                let a = Self::snap_end(h, a);
                // S2-6: the second click of click-click: the line runs from the first node to
                // where this one lands
                let a = match self.armed.take() {
                    Some(first) => {
                        let b = Self::snap_end(h, a);
                        self.gest = Some(Gest::Line {
                            pointer,
                            a: first,
                            b: b.clone(),
                            shown: Shown {
                                at: (b.x, b.y),
                                glide: None,
                                dots,
                            },
                        });
                        return;
                    }
                    None => a,
                };
                let shown = Shown {
                    at: (a.x, a.y),
                    glide: None,
                    dots: dots.clone(),
                };
                self.gest = Some(Gest::Line {
                    pointer,
                    a: a.clone(),
                    b: a,
                    shown,
                });
                self.show(
                    h,
                    Some(Overlay {
                        ghosts: vec![],
                        dots,
                        ..Overlay::default()
                    }),
                );
            }
            Tool::Shape(kind) => {
                let m = 4.0 * Self::per_px(h);
                let (me, open) = (pen.me, pen.open);
                let mut hit = None;
                for s in h.board().strokes.iter().rev() {
                    if !own(open, me, s.l) || !matches!(s.sh, Some(Shape::Box { .. })) {
                        continue;
                    }
                    if let Some([x0, y0, x1, y1]) = shape::norm_box(&s.pts) {
                        if x >= x0 - m && x <= x1 + m && y >= y0 - m && y <= y1 + m {
                            hit = Some(s.clone());
                            break;
                        }
                    }
                }
                self.gest = Some(match hit.filter(|s| !h.hidden(s.l)) {
                    Some(old) => Gest::MoveBox {
                        pointer,
                        old,
                        sx: x,
                        sy: y,
                        dx: 0.0,
                        dy: 0.0,
                    },
                    None => {
                        let (x, y) = Self::snap(h, x, y);
                        Gest::NewBox {
                            pointer,
                            kind,
                            x0: x,
                            y0: y,
                            x1: x,
                            y1: y,
                        }
                    }
                });
            }
            _ => {}
        }
    }

    /// The overlay for a line being drawn from `a` to `b`: its ghost, with the far end where
    /// the glide has it by now, and the anchor dots. It asks for another frame while that end
    /// is still on its way (A-185).
    fn line_ghost(&mut self, h: &mut impl Host, a: &End, b: &End, shown: &mut Shown) -> Overlay {
        let pen = h.pen();
        let (bw, w) = (h.view().bw, h.view().pen_w(pen.width));
        let (x, y) = shown.step(b.x, b.y, h.now());
        if (x, y) != (b.x, b.y) {
            self.queue_flush(h);
        }
        // a routed line goes to where the pointer is, not along the glide: its route is for that end
        let (x, y) = if pen.style.rt.is_some() {
            (b.x, b.y)
        } else {
            (x, y)
        };
        let p = [a.x, a.y, x, y];
        // S2-6: the preview is routed by the current style, round the shapes, as it will be
        let bends = match pen.style.rt {
            Some(k) => h.scene().route_nodes(k, pen.style.no_av, &a.at, &b.at, &p),
            None if pen.bent => shape::elbow(&p),
            None => vec![],
        };
        let ops = shape::bent_ops_as(&p, &bends, w, pen.heads, pen.style.d, bw, pen.style.rt);
        Overlay {
            ghosts: vec![(pen.color.clone().unwrap_or_default(), ops)],
            dots: shown.dots.clone(),
            ..Overlay::default()
        }
    }

    /// An animation frame while a line is being drawn (A-185): its far end is drawn further
    /// along the glide. A pointer move draws it too, so this is what moves it while the
    /// pointer is still.
    fn glide_frame(&mut self, h: &mut impl Host) {
        let Some(Gest::Line { b, shown, .. }) = &self.gest else {
            return;
        };
        if shown.glide.is_none() || shown.at == (b.x, b.y) {
            return;
        }
        let Some(Gest::Line {
            pointer,
            a,
            b,
            mut shown,
        }) = self.gest.take()
        else {
            return;
        };
        let o = self.line_ghost(h, &a, &b, &mut shown);
        self.gest = Some(Gest::Line {
            pointer,
            a,
            b,
            shown,
        });
        self.show(h, Some(o));
    }

    fn shape_move(&mut self, h: &mut impl Host, e: &Ptr) {
        let (x, y) = Self::board_at(h, e);
        let Some(mut g) = self.gest.take() else {
            return;
        };
        let pen = h.pen();
        let bw = h.view().bw;
        let w = h.view().pen_w(pen.width);
        let c = pen.color.clone().unwrap_or_default();
        let o = match &mut g {
            Gest::NewBox {
                kind,
                x0,
                y0,
                x1,
                y1,
                ..
            } => {
                (*x1, *y1) = Self::snap(h, x, y);
                let others = Self::other_boxes(h, &[]);
                let (q, guides) =
                    guides::snap_corner((*x0, *y0), (*x1, *y1), &others, Self::guide_tol(h));
                (*x1, *y1) = q;
                let bb = [x0.min(*x1), y0.min(*y1), x0.max(*x1), y0.max(*y1)];
                Overlay {
                    ghosts: vec![(
                        c,
                        shape::box_ops(*kind, &bb, pen.fill, None, pen.style.d, w, bw),
                    )],
                    guides,
                    ..Overlay::default()
                }
            }
            Gest::MoveBox {
                old,
                sx,
                sy,
                dx,
                dy,
                ..
            } => {
                (*dx, *dy) = (x - *sx, y - *sy);
                let mut gs = vec![];
                if let Some([x0, y0, x1, y1]) = shape::norm_box(&old.pts) {
                    (*dx, *dy) = Self::snap_by(h, x0, y0, *dx, *dy);
                    let others = Self::other_boxes(h, std::slice::from_ref(&old.id));
                    let (gx, gy, g) = guides::snap_move(
                        [x0 + *dx, y0 + *dy, x1 + *dx, y1 + *dy],
                        &others,
                        Self::guide_tol(h),
                    );
                    (*dx, *dy) = (*dx + gx, *dy + gy);
                    gs = g;
                }
                Overlay {
                    guides: gs,
                    ..self.move_ghost(h, old, *dx, *dy)
                }
            }
            Gest::Line { a, b, shown, .. } => {
                let except = a.at.as_ref().map(|e| e.n.clone());
                let (end, dots) = self.end_at(h, x, y, except.as_deref());
                let end = Self::snap_end(h, end);
                shown.retarget(&b.at, &end.at, h.now());
                *b = end;
                shown.dots = dots;
                self.line_ghost(h, a, b, shown)
            }
            Gest::Marquee { .. }
            | Gest::MoveSel { .. }
            | Gest::ResizeBox { .. }
            | Gest::LineEnd { .. }
            | Gest::LineMid { .. }
            | Gest::BendNode { .. }
            | Gest::LabelDrag { .. } => Overlay::default(),
        };
        self.gest = Some(g);
        self.show(h, Some(o));
    }

    /// The moved box and every line on it, where they would be.
    fn move_ghost(&self, h: &mut impl Host, old: &Item, dx: f64, dy: f64) -> Overlay {
        let bw = h.view().bw;
        let Some(Shape::Box { kind, fill, n }) = &old.sh else {
            return Overlay::default();
        };
        let Some([x0, y0, x1, y1]) = shape::norm_box(&old.pts) else {
            return Overlay::default();
        };
        let nd = Node {
            kind: *kind,
            bb: [x0 + dx, y0 + dy, x1 + dx, y1 + dy],
        };
        let mut ghosts = vec![(
            old.c.clone(),
            shape::box_ops(
                *kind,
                &nd.bb,
                *fill,
                old.st.fc.as_deref(),
                old.st.d,
                old.w,
                bw,
            ),
        )];
        let lines: Vec<Item> = h
            .board()
            .strokes
            .iter()
            .filter(|s| s.sh.as_ref().is_some_and(|sh| sh.touches(n)))
            .cloned()
            .collect();
        for it in lines {
            if h.hidden(it.l) {
                continue;
            }
            if let Some(seg) = h.scene().resolve_with(&it, Some((n, &nd))) {
                ghosts.push((
                    it.c.clone(),
                    shape::bent_ops_as(&seg.p, &seg.bends, seg.w, seg.h, it.st.d, bw, it.st.rt),
                ));
            }
        }
        Overlay {
            ghosts,
            ..Overlay::default()
        }
    }

    fn shape_end(&mut self, h: &mut impl Host, up: bool) {
        let g = self.gest.take();
        self.hover = Hover::default();
        self.show(h, None);
        let (Some(g), true) = (g, up) else { return };
        let pen = h.pen();
        let px = Self::per_px(h);
        let w = h.view().pen_w(pen.width);
        let c = pen.color.clone().unwrap_or_default();
        let pt = |x: f64, y: f64| [r5(x), r5(y), 0.5];
        match g {
            Gest::NewBox {
                kind,
                x0,
                y0,
                x1,
                y1,
                ..
            } => {
                if (x1 - x0).abs().max((y1 - y0).abs()) < 4.0 * px {
                    return; // a click, not a drag
                }
                let n = kind.node_name(&h.new_id());
                let pts = [pt(x0, y0), pt(x1, y1)].concat();
                let id = self.commit(
                    h,
                    c,
                    w,
                    pts,
                    Shape::Box {
                        kind,
                        fill: pen.fill,
                        n,
                    },
                );
                self.pick_drawn(h, id);
            }
            Gest::MoveBox { old, dx, dy, .. } => {
                if dx.abs().max(dy.abs()) < 2.0 * px || old.pts.len() < 6 {
                    return;
                }
                let pts = [
                    pt(old.pts[0] + dx, old.pts[1] + dy),
                    pt(old.pts[3] + dx, old.pts[4] + dy),
                ]
                .concat();
                let id = h.new_id();
                let moved = Item {
                    id,
                    q: None,
                    pts,
                    ..old.clone()
                };
                self.edit(h, vec![old], vec![moved]);
            }
            Gest::Line { a, b, .. } => {
                if (b.x - a.x).hypot(b.y - a.y) < 4.0 * px {
                    // a click on a node starts a line that the next click finishes
                    if a.at.is_some() {
                        self.armed = Some(a);
                    }
                    return;
                }
                let pts = [pt(a.x, a.y), pt(b.x, b.y)].concat();
                // the relay refuses a line with both ends on one shape (end_at never makes one)
                let bt =
                    b.at.filter(|bt| a.at.as_ref().is_none_or(|at| at.n != bt.n));
                let bends = match pen.style.rt {
                    Some(k) => {
                        h.scene()
                            .route_nodes(k, pen.style.no_av, &a.at, &bt, &[a.x, a.y, b.x, b.y])
                    }
                    None if pen.bent => shape::elbow(&[a.x, a.y, b.x, b.y]),
                    None => vec![],
                };
                let id = self.commit(
                    h,
                    c,
                    w,
                    pts,
                    Shape::Line {
                        h: pen.heads,
                        a: a.at,
                        b: bt,
                        bends,
                    },
                );
                self.pick_drawn(h, id);
            }
            Gest::Marquee { .. }
            | Gest::MoveSel { .. }
            | Gest::ResizeBox { .. }
            | Gest::LineEnd { .. }
            | Gest::LineMid { .. }
            | Gest::BendNode { .. }
            | Gest::LabelDrag { .. } => {}
        }
    }

    /// A finished shape or line on my layer, sent as one `s`.
    fn commit(
        &mut self,
        h: &mut impl Host,
        c: String,
        w: f64,
        pts: Vec<f64>,
        sh: Shape,
    ) -> Option<String> {
        let me = h.pen().me;
        me?;
        let st = h.pen().style.clone();
        let id = h.new_id();
        let f = Item {
            id: id.clone(),
            l: me,
            q: None,
            c,
            w,
            pts,
            txt: None,
            sh: Some(sh),
            st,
        };
        self.change(h, &[], vec![f]);
        h.mine().push(id.clone());
        Some(id)
    }

    /// The shape just drawn is the selection when the viewer asked for that.
    fn pick_drawn(&mut self, h: &mut impl Host, id: Option<String>) {
        if let (Some(id), true) = (id, h.pen().auto_select) {
            self.sel = vec![id];
            self.group_path.clear();
            self.show_sel(h, Overlay::default());
        }
    }

    /// Replace my items `old` with `new` as ONE change: one `x` to the relay (applied whole or
    /// not at all), one undo step. `new` items need fresh ids; a box keeps its name, so its
    /// arrows stay on it. Nothing happens when `old` holds an item that is not mine.
    pub fn edit(&mut self, h: &mut impl Host, mut old: Vec<Item>, mut new: Vec<Item>) {
        // the arrows on a box that moved or was resized pick their sides again (and fan out
        // along a shared side), as one change with the box
        self.follow_boxes(h, &mut old, &mut new);
        // an edit keeps the place in the stack of what it replaces (`z`); only the order ops
        // move an item
        if old.len() == new.len() {
            for (o, n) in old.iter().zip(new.iter_mut()) {
                n.st.z = o.st.z.or(o.q);
            }
        }
        self.edit_at(h, old, new);
    }

    /// Arrows of mine on a box that this edit moves or resizes: their free ends take the side
    /// that now faces the other end, the ends on one side of a shape fan out in the order of
    /// their far ends, and an arrow whose route was automatic stays on it. An end the person
    /// placed by hand (`pin`) keeps its side, and its place along it when that was pinned too.
    /// The rewritten arrows join this edit, so the move and its arrows are one undo step.
    fn follow_boxes(&mut self, h: &mut impl Host, old: &mut Vec<Item>, new: &mut Vec<Item>) {
        use crate::lanes::{replan, LEnd, Ln};
        let mut moved: HashMap<String, Node> = HashMap::new();
        for n in new.iter() {
            let Some(Shape::Box { kind, n: name, .. }) = &n.sh else {
                continue;
            };
            let Some(bb) = norm_box(&n.pts) else { continue };
            let was = old.iter().find_map(|o| match &o.sh {
                Some(Shape::Box { n: on, .. }) if on == name => norm_box(&o.pts),
                _ => None,
            });
            if was.is_some_and(|w| w.iter().zip(&bb).any(|(a, b)| (a - b).abs() > 1e-6)) {
                moved.insert(name.clone(), Node { kind: *kind, bb });
            }
        }
        if moved.is_empty() {
            return;
        }
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        let mut nodes = h.scene().nodes.clone();
        nodes.extend(moved.iter().map(|(k, v)| (k.clone(), *v)));
        let already: HashSet<String> = old.iter().map(|o| o.id.clone()).collect();
        let lines: Vec<Item> = h
            .board()
            .strokes
            .iter()
            .filter(|s| {
                own(open, me, s.l)
                    && !already.contains(&s.id)
                    && s.pts.len() >= 6
                    && matches!(&s.sh, Some(Shape::Line { a: Some(a), b: Some(b), .. })
                        if nodes.contains_key(&a.n) && nodes.contains_key(&b.n) && a.n != b.n)
            })
            .cloned()
            .collect();
        let lns: Vec<Ln> = lines
            .iter()
            .map(|it| {
                let Some(Shape::Line {
                    a: Some(a),
                    b: Some(b),
                    ..
                }) = &it.sh
                else {
                    unreachable!("filtered to lines with both ends")
                };
                let end = |e: &Anchor| LEnd {
                    n: e.n.clone(),
                    s: e.s,
                    t: e.t,
                    pin: e.pin,
                };
                Ln {
                    id: it.id.clone(),
                    a: end(a),
                    b: end(b),
                    p: [it.pts[0], it.pts[1], it.pts[3], it.pts[4]],
                    force: false,
                }
            })
            .collect();
        for (it, d) in lines.iter().zip(replan(&nodes, &lns)) {
            let Some(Shape::Line {
                h: heads,
                a: Some(a),
                b: Some(b),
                bends,
            }) = &it.sh
            else {
                continue;
            };
            let pt = |e: &Anchor, s: u8, t: f64| {
                let nd = &nodes[&e.n];
                anchor_point(nd.kind, &nd.bb, s, t)
            };
            let (pa, pb) = (pt(a, d.a.0, d.a.1), pt(b, d.b.0, d.b.1));
            let far = (pa.0 - it.pts[0]).abs() > 1e-3
                || (pa.1 - it.pts[1]).abs() > 1e-3
                || (pb.0 - it.pts[3]).abs() > 1e-3
                || (pb.1 - it.pts[4]).abs() > 1e-3;
            if !(d.changed || far) {
                continue;
            }
            let written = [it.pts[0], it.pts[1], it.pts[3], it.pts[4]];
            let was_auto = is_auto(&written, bends);
            let p = [pa.0, pa.1, pb.0, pb.1];
            let mut n = it.clone();
            n.id = h.new_id();
            n.pts = vec![p[0], p[1], it.pts[2], p[2], p[3], it.pts[5]];
            let sides_changed = (a.s, b.s) != (d.a.0, d.b.0);
            let bends = if it.st.rt.is_some() {
                bends.clone()
            } else if was_auto || (sides_changed && !bends.is_empty()) {
                elbow(&p)
            } else {
                bends.clone()
            };
            n.sh = Some(Shape::Line {
                h: *heads,
                a: Some(Anchor {
                    s: d.a.0,
                    t: d.a.1,
                    ..a.clone()
                }),
                b: Some(Anchor {
                    s: d.b.0,
                    t: d.b.1,
                    ..b.clone()
                }),
                bends,
            });
            n.st.z = it.st.z.or(it.q);
            old.push(it.clone());
            new.push(n);
        }
    }

    /// `edit`, with the new items placed as they are (the order ops).
    fn edit_at(&mut self, h: &mut impl Host, old: Vec<Item>, new: Vec<Item>) {
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        if me.is_none()
            || old.iter().any(|o| !own(open, me, o.l))
            || (old.is_empty() && new.is_empty())
        {
            return;
        }
        let gone: Vec<String> = old.iter().map(|o| o.id.clone()).collect();
        let ids: Vec<String> = new.iter().map(|n| n.id.clone()).collect();
        self.change(h, &gone, new);
        // the step goes under its last new id, or a fresh key when it only removes
        let key = ids
            .last()
            .cloned()
            .unwrap_or_else(|| format!("~{}", h.new_id()));
        // `mine` keeps the old ids below the step: undo renames them when it puts them back,
        // and they stand for themselves again if the relay refuses the change
        self.steps.insert(
            key.clone(),
            Step {
                gone: old,
                new: ids,
            },
        );
        h.mine().push(key);
    }

    /// Take `gone` off the board and put `new` on, and tell the relay: one frame for one
    /// part, an `x` for more. Offline, removals queue and new items wait in `pending` as usual.
    fn change(&mut self, h: &mut impl Host, gone: &[String], new: Vec<Item>) {
        for id in gone {
            if h.board().has(id) {
                h.remove_stroke(id);
            }
            h.board().pending.shift_remove(id);
        }
        let me = h.pen().me;
        let new: Vec<Item> = new
            .into_iter()
            .map(|mut f| {
                f.l = me;
                f
            })
            .collect();
        for f in &new {
            h.insert_stroke(f.clone());
            h.board().pending.insert(f.id.clone(), f.clone());
        }
        if online_ready(h) {
            let mut parts: Vec<Out> = gone.iter().map(|id| Out::Undo { id: id.clone() }).collect();
            parts.extend(new.iter().map(out_of));
            if parts.len() == 1 {
                h.send(parts.pop().expect("one part"));
            } else if !parts.is_empty() {
                h.send(Out::Batch(parts));
            }
        } else if !h.net().local {
            h.board().undo_queue.extend(gone.iter().cloned());
        }
        h.save_local();
    }

    /// Undo one step: its new items go and its old ones come back, as one change. `false`
    /// when there is nothing left of it to undo (its items were refused or deleted).
    fn undo_step(&mut self, h: &mut impl Host, step: Step) -> bool {
        let live: Vec<String> = step
            .new
            .iter()
            .filter(|id| h.board().has(id))
            .cloned()
            .collect();
        // refused: the relay gave the old items back already
        let refused = (!step.new.is_empty() && live.is_empty())
            || step.gone.iter().any(|g| h.board().has(&g.id));
        if refused {
            return false;
        }
        let snap: Vec<Item> = live
            .iter()
            .filter_map(|id| h.board().get(id).cloned())
            .collect();
        let mut back = Vec::new();
        for g in step.gone {
            let g_q = g.q;
            let id = h.new_id();
            self.renamed(h, &g.id, &id);
            let mut back_it = Item { id, q: None, ..g };
            back_it.st.z = back_it.st.z.or(g_q);
            back.push(back_it);
        }
        let now: Vec<String> = back.iter().map(|b| b.id.clone()).collect();
        let mine = h.mine().len();
        self.change(h, &live, back);
        // an undone delete has no `snap` but still has something to redo: take `now` off again
        if !snap.is_empty() || !now.is_empty() {
            self.redo.push(Redo {
                now,
                items: snap,
                mine,
            });
        }
        true
    }

    /// A-297 `redo`: put back what the last undo took away, under new ids, as one step. A new
    /// drawing since that undo drops the whole redo list.
    pub fn redo(&mut self, h: &mut impl Host) {
        if !h.pen().edit || self.editor.is_some() {
            return;
        }
        let n = h.mine().len();
        let Some(r) = self.redo.pop() else { return };
        if r.mine != n {
            self.redo.clear();
            return;
        }
        let old: Vec<Item> = r
            .now
            .iter()
            .filter_map(|id| h.board().get(id).cloned())
            .collect();
        if old.len() != r.now.len() {
            return; // what undo put back was deleted since: redo must not bring it back
        }
        let new: Vec<Item> = r
            .items
            .into_iter()
            .map(|mut i| {
                // keep the place in the stack: the board's `q` goes to `z` as undo does
                i.st.z = i.st.z.or(i.q);
                Item {
                    id: h.new_id(),
                    q: None,
                    ..i
                }
            })
            .collect();
        if !self.sel.is_empty() {
            self.sel.clear();
            self.show_sel(h, Overlay::default());
        }
        self.edit(h, old, new);
    }

    /// An item came back under a new id: older undo entries for it now mean the new one.
    fn renamed(&mut self, h: &mut impl Host, old: &str, new: &str) {
        for m in h.mine().iter_mut() {
            if m == old {
                *m = new.to_string();
            }
        }
        if let Some(st) = self.steps.remove(old) {
            self.steps.insert(new.to_string(), st);
        }
        for st in self.steps.values_mut() {
            for n in st.new.iter_mut() {
                if n == old {
                    *n = new.to_string();
                }
            }
        }
    }

    /// Escape, a tool change or the page hiding: drop the gesture and its overlay.
    pub fn cancel_shape(&mut self, h: &mut impl Host) {
        self.gest = None;
        self.armed = None;
        self.hover = Hover::default();
        self.show(h, None);
    }
}

// ---- selection and groups (A-166 items 12, 17) ---------------------------------------------
// The select tool picks my items. A click picks the unit under it: the item, or the outermost
// group it is in below the groups entered by double-click. Moving, deleting, grouping and
// ungrouping are each ONE edit: one `x` to the relay and one undo step.

/// A click picks this much past an item's edge, screen px.
const PICK_PX: f64 = 6.0;
/// A pen or a finger that picks something has to travel this far (screen px) before it drags
/// it. A tap with a Pencil rolls a little, and without this the tap moved what it picked
/// (A-185). A mouse stays still when it clicks and needs none.
const TAP_SLOP_PX: f64 = 6.0;
/// Two clicks on one item this close together (ms) are a double-click.
const DOUBLE_MS: f64 = 400.0;

/// Distance from `(x, y)` to the segment `a`-`b`.
fn seg_dist(x: f64, y: f64, a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l = dx * dx + dy * dy;
    let t = if l == 0.0 {
        0.0
    } else {
        (((x - a.0) * dx + (y - a.1) * dy) / l).clamp(0.0, 1.0)
    };
    (x - a.0 - t * dx).hypot(y - a.1 - t * dy)
}

/// `pts` (x, y, p triples) moved by `(dx, dy)`.
fn shifted(pts: &[f64], dx: f64, dy: f64) -> Vec<f64> {
    pts.chunks(3)
        .flat_map(|c| {
            [
                r5(c[0] + dx),
                r5(c.get(1).copied().unwrap_or(0.0) + dy),
                c.get(2).copied().unwrap_or(0.5),
            ]
        })
        .collect()
}

/// `it` moved by `(dx, dy)`: its points, and a line's bend nodes with them.
fn shifted_item(it: &Item, dx: f64, dy: f64) -> Item {
    let sh = match &it.sh {
        Some(Shape::Line { h, a, b, bends }) if !bends.is_empty() => Some(Shape::Line {
            h: *h,
            a: a.clone(),
            b: b.clone(),
            bends: bends
                .iter()
                .map(|&(x, y)| (r5(x + dx), r5(y + dy)))
                .collect(),
        }),
        other => other.clone(),
    };
    Item {
        pts: shifted(&it.pts, dx, dy),
        sh,
        ..it.clone()
    }
}

/// A-247: the group id that binds a box's text to the box. It is the innermost group of both
/// items, named after the box's node name, so it needs nothing new on the wire: an older page
/// sees an ordinary group, and a board saved before this loads unchanged.
const BIND_PREFIX: &str = "bt_";

fn bind_id(node: &str) -> String {
    format!("{BIND_PREFIX}{node}")
}

fn is_bind(g: &str) -> bool {
    g.starts_with(BIND_PREFIX)
}

/// What a click picks: the group `g[depth]` when the item is deeper than `path`, else the item.
/// `None` when the item is not inside `path` at all.
fn unit_of(it: &Item, path: &[String]) -> Option<String> {
    let g = &it.st.g;
    if !g.starts_with(path) {
        return None;
    }
    Some(g.get(path.len()).cloned().unwrap_or_else(|| it.id.clone()))
}

impl Input {
    /// Whether the select tool may pick `s`: mine, visible, not an eraser stroke.
    fn pickable(h: &impl Host, s: &Item, me: Option<Layer>) -> bool {
        h.pen().owns(s.l) && me.is_some() && s.eraser().is_none() && !h.hidden(s.l)
    }

    /// The nodes of line `old` (nodes `bends`) once its ends are at `p`: an automatic route is
    /// worked out again for the new ends, any other keeps its nodes (ADR 0003).
    fn route_after(old: &Item, bends: &[(f64, f64)], p: &[f64; 4]) -> Vec<(f64, f64)> {
        if old.pts.len() < 6 {
            return bends.to_vec();
        }
        let was = [old.pts[0], old.pts[1], old.pts[3], old.pts[4]];
        if shape::is_auto(&was, bends) {
            shape::elbow(p)
        } else {
            bends.to_vec()
        }
    }

    /// My topmost item under board point `(x, y)`.
    fn pick(h: &mut impl Host, x: f64, y: f64) -> Option<Item> {
        let me = h.pen().me;
        let m = PICK_PX * Self::per_px(h);
        let n = h.board().strokes.len();
        for i in (0..n).rev() {
            let s = h.board().strokes[i].clone();
            if !Self::pickable(h, &s, me) {
                continue;
            }
            let hit = match &s.sh {
                Some(Shape::Line { .. }) => {
                    let tol = m + s.w / 2.0;
                    h.scene().seg(&s.id).is_some_and(|sg| {
                        let mut v = vec![(sg.p[0], sg.p[1])];
                        v.extend(sg.bends.iter().copied());
                        v.push((sg.p[2], sg.p[3]));
                        v.windows(2).any(|w| seg_dist(x, y, w[0], w[1]) <= tol)
                    })
                }
                Some(Shape::Box { .. }) => {
                    let b = h.bbox(&s);
                    x >= b[0] - m && x <= b[2] + m && y >= b[1] - m && y <= b[3] + m
                }
                None if s.txt.is_some() => {
                    let b = h.bbox(&s);
                    x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3]
                }
                None => {
                    let xy: Vec<(f64, f64)> = s
                        .pts
                        .chunks(3)
                        .filter(|c| c.len() >= 2)
                        .map(|c| (c[0], c[1]))
                        .collect();
                    let tol = m + s.w / 2.0;
                    match xy.len() {
                        0 => false,
                        1 => (x - xy[0].0).hypot(y - xy[0].1) <= tol,
                        _ => xy.windows(2).any(|w| seg_dist(x, y, w[0], w[1]) <= tol),
                    }
                }
            };
            if hit {
                return Some(s);
            }
        }
        None
    }

    /// Every one of my items in the unit `u` (a group id or an item id).
    fn members(h: &mut impl Host, u: &str) -> Vec<String> {
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        let all: Vec<Item> = h
            .board()
            .strokes
            .iter()
            .filter(|s| own(open, me, s.l))
            .cloned()
            .collect();
        let mut ids: Vec<String> = all
            .iter()
            .filter(|s| s.st.g.iter().any(|g| g == u))
            .map(|s| s.id.clone())
            .collect();
        if ids.is_empty() && all.iter().any(|s| s.id == u) {
            ids.push(u.to_string());
        }
        ids
    }

    /// The selected items still on the board, in board order.
    fn sel_items(&self, h: &mut impl Host) -> Vec<Item> {
        h.board()
            .strokes
            .iter()
            .filter(|s| self.sel.contains(&s.id))
            .cloned()
            .collect()
    }

    /// The top-left of the selection's shapes, lines and text: box corners, line ends and the
    /// outline boxes of text. Handwriting has no say in it, because handwriting never snaps to
    /// anything; a selection of handwriting alone has no corner.
    fn sel_corner(&self, h: &mut impl Host) -> Option<(f64, f64)> {
        let mut c: Option<(f64, f64)> = None;
        for s in self.sel_items(h) {
            let (x, y) = match &s.sh {
                Some(Shape::Box { .. }) => match shape::norm_box(&s.pts) {
                    Some(b) => (b[0], b[1]),
                    None => continue,
                },
                Some(Shape::Line { .. }) => match h.scene().seg(&s.id).map(|sg| sg.p) {
                    Some(p) => (p[0].min(p[2]), p[1].min(p[3])),
                    None => continue,
                },
                None if s.txt.is_some() => {
                    let b = h.bbox(&s);
                    (b[0], b[1])
                }
                None => continue,
            };
            c = Some(c.map_or((x, y), |(a, b)| (a.min(x), b.min(y))));
        }
        c
    }

    /// Show the selection's box (and `extra`), and tell the toolbar what Group and Delete can do.
    /// How near (board units) an edge, centre, size or gap must be to snap to a guide.
    fn guide_tol(h: &impl Host) -> f64 {
        6.0 * Self::per_px(h)
    }

    /// A-247: the rectangles of every box on the board except those in `skip`: what guides
    /// line up against.
    fn other_boxes(h: &mut impl Host, skip: &[String]) -> Vec<[f64; 4]> {
        h.board()
            .strokes
            .iter()
            .filter(|s| !skip.contains(&s.id))
            .filter(|s| matches!(s.sh, Some(Shape::Box { .. })))
            .filter_map(|s| shape::norm_box(&s.pts))
            .collect()
    }

    /// The rectangle round the selection (line ends, boxes, text, ink), board units.
    fn sel_rect(&self, h: &mut impl Host) -> Option<[f64; 4]> {
        let mut bb: Option<[f64; 4]> = None;
        for s in self.sel_items(h) {
            let b = match &s.sh {
                Some(Shape::Line { .. }) => match h.scene().seg(&s.id).map(|sg| sg.p) {
                    Some(p) => [
                        p[0].min(p[2]),
                        p[1].min(p[3]),
                        p[0].max(p[2]),
                        p[1].max(p[3]),
                    ],
                    None => h.bbox(&s),
                },
                // a box is its drawn rectangle, not its padded bounds: the guides compare edges
                Some(Shape::Box { .. }) => shape::norm_box(&s.pts).unwrap_or_else(|| h.bbox(&s)),
                _ => h.bbox(&s),
            };
            bb = Some(match bb {
                None => b,
                Some(a) => [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ],
            });
        }
        bb
    }

    fn show_overlay_with_sel(&mut self, h: &mut impl Host, extra: Overlay) {
        self.show_sel(h, extra)
    }

    fn show_sel(&mut self, h: &mut impl Host, extra: Overlay) {
        let items = self.sel_items(h);
        self.sel.retain(|id| items.iter().any(|s| &s.id == id));
        let mut bb: Option<[f64; 4]> = None;
        for s in &items {
            let b = match &s.sh {
                Some(Shape::Line { .. }) => match h.scene().seg(&s.id).map(|sg| sg.p) {
                    Some(p) => [
                        p[0].min(p[2]),
                        p[1].min(p[3]),
                        p[0].max(p[2]),
                        p[1].max(p[3]),
                    ],
                    None => h.bbox(s),
                },
                _ => h.bbox(s),
            };
            bb = Some(match bb {
                None => b,
                Some(a) => [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ],
            });
        }
        let units = self.units(&items);
        let can_group = units.len() >= 2;
        let can_ungroup = items.iter().any(|s| s.st.g.len() > self.group_path.len());
        h.sel_changed(can_group, can_ungroup, !items.is_empty());
        h.sel_look(items.first().map(|s| {
            SelLook {
                stroke: s.c.clone(),
                fill: matches!(s.sh, Some(Shape::Box { .. }))
                    .then(|| s.st.fc.clone())
                    .flatten(),
                grad: s.st.gr,
            }
        }));
        let mut o = Overlay {
            sel: if extra.ghosts.is_empty() { bb } else { None },
            ..extra
        };
        // A-251, S2-4: a selected line has no bounding box: a handle on each end, one in the
        // middle, and a dot on each node it was given by hand
        if o.ghosts.is_empty() {
            if let Some(ln) = self.sel_line(h) {
                if let Some(sg) = h.scene().seg(&ln.id) {
                    o.sel = None;
                    o.handles.push((sg.p[0], sg.p[1], 0));
                    o.handles.push((sg.p[2], sg.p[3], 0));
                    if Self::has_mid(&ln, &sg.bends) {
                        let (mx, my) = path_mid(&sg.p, &sg.bends);
                        o.handles.push((mx, my, 1));
                    }
                    if ln.st.rt.is_none() {
                        o.dots.extend(sg.bends.iter().map(|&(x, y)| (x, y, false)));
                    }
                }
            }
        }
        let empty = o.ghosts.is_empty()
            && o.hover.is_empty()
            && o.dots.is_empty()
            && o.sel.is_none()
            && o.handles.is_empty()
            && o.marquee.is_none()
            && o.guides.is_empty();
        self.show(h, (!empty).then_some(o));
    }

    /// The distinct units (groups below the entered path, or loose items) in `items`.
    fn units(&self, items: &[Item]) -> Vec<String> {
        let mut u: Vec<String> = vec![];
        for s in items {
            let k = unit_of(s, &self.group_path).unwrap_or_else(|| s.id.clone());
            if !u.contains(&k) {
                u.push(k);
            }
        }
        u
    }

    /// Clear the selection and leave any entered group (Escape, a tool change).
    pub fn deselect(&mut self, h: &mut impl Host) {
        let had = !self.sel.is_empty() || !self.group_path.is_empty();
        self.sel.clear();
        self.group_path.clear();
        self.last_click = None;
        if had {
            self.show_sel(h, Overlay::default());
        }
    }

    /// A-247: open the text box of box `bx`. The text bound to the box is edited; else a new
    /// text starts centred in it, and is bound to the box when it is saved.
    fn box_text(&mut self, h: &mut impl Host, bx: &Item) {
        let (Some(_), Some(Shape::Box { n, .. })) = (shape::norm_box(&bx.pts), &bx.sh) else {
            return;
        };
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        let bid = bind_id(n);
        let bound = h
            .board()
            .strokes
            .iter()
            .rev()
            .find(|s| s.txt.is_some() && own(open, me, s.l) && s.st.g.last() == Some(&bid))
            .cloned();
        if let Some(t) = bound.filter(|t| !h.hidden(t.l)) {
            let [ax, ay] = [t.pts.first(), t.pts.get(1)].map(|v| v.copied().unwrap_or(0.0));
            self.open_editor(h, ax, ay, Some(t));
        } else {
            self.open_label_editor(h, bx);
        }
    }

    /// The old way to label a box: a separate text, bound to it. Kept for the tests of that
    /// binding; the editor now writes the shape's own label.
    #[cfg(test)]
    fn bound_text_editor(&mut self, h: &mut impl Host, bx: &Item) {
        let Some(bb) = shape::norm_box(&bx.pts) else {
            return;
        };
        let hh = h.pen().width * TEXT_SCALE * LINE_HEIGHT;
        let x = (bb[0] + bb[2]) / 2.0 - hh;
        let y = clamp((bb[1] + bb[3]) / 2.0 - hh / 2.0, WY, WY + WH - hh);
        self.open_editor(h, x, y, None);
        self.box_bind = Some(bx.clone());
    }

    /// S2-2: edit the label of box `bx` in place. The editor is held to the shape's inner text
    /// box; the shape is shown without its label while it is open.
    pub fn open_label_editor(&mut self, h: &mut impl Host, bx: &Item) {
        let (Some(bb), Some(Shape::Box { kind, .. })) = (shape::norm_box(&bx.pts), &bx.sh) else {
            return;
        };
        let bw = h.view().bw;
        let area = crate::label::area(*kind, bb.map(|v| v * bw)).map(|v| v / bw);
        let frame = *kind == shape::BoxKind::Frame;
        let size = bx.st.fs.unwrap_or(if frame {
            crate::label::FRAME_SIZE
        } else {
            crate::label::DEFAULT_SIZE
        });
        let ed = Editor {
            x: area[0],
            y: area[1],
            c: bx.st.tc.clone().unwrap_or_else(|| bx.c.clone()),
            w: size,
            b: bx.st.b,
            i: bx.st.i,
            old: None,
            label: Some(LabelEdit {
                shape: bx.clone(),
                area,
                floor: if frame {
                    size
                } else {
                    crate::label::FLOOR.min(size)
                },
                align: bx.st.ta.unwrap_or(if frame {
                    shape::Align::Left
                } else {
                    shape::Align::Center
                }),
            }),
        };
        let text = bx.st.l.clone().unwrap_or_default();
        let mut bare = bx.clone();
        bare.st.l = None;
        h.remove_stroke(&bx.id);
        h.insert_stroke(bare);
        h.editor_show(&ed, &text);
        self.editor = Some(ed);
    }

    /// The box that text `t` is bound to, if it still is on the board and is mine.
    fn bound_box(h: &mut impl Host, t: &Item) -> Option<Item> {
        let node = t.st.g.last()?.strip_prefix(BIND_PREFIX)?.to_string();
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        h.board()
            .strokes
            .iter()
            .rev()
            .find(|s| {
                own(open, me, s.l) && s.sh.as_ref().and_then(Shape::node) == Some(node.as_str())
            })
            .cloned()
    }

    /// Move text `t` so that its centre is the centre of box `bx`.
    fn centre_in(h: &mut impl Host, t: &mut Item, bx: &Item) {
        let Some(bb) = shape::norm_box(&bx.pts) else {
            return;
        };
        let b = h.bbox(t);
        let (dx, dy) = (
            (bb[0] + bb[2]) / 2.0 - (b[0] + b[2]) / 2.0,
            (bb[1] + bb[3]) / 2.0 - (b[1] + b[3]) / 2.0,
        );
        t.pts = shifted(&t.pts, dx, dy);
    }

    /// A-247: the single selected box (and its bound text, if that is selected too) when
    /// `(x, y)` is on one of the box's corners: the box, its text, and the opposite corner.
    fn resize_hit(
        &self,
        h: &mut impl Host,
        x: f64,
        y: f64,
    ) -> Option<(Item, Option<Item>, f64, f64)> {
        let items = self.sel_items(h);
        let mut boxes = items
            .iter()
            .filter(|s| matches!(s.sh, Some(Shape::Box { .. })));
        let bx = boxes.next()?.clone();
        if boxes.next().is_some() {
            return None;
        }
        let Some(Shape::Box { n, .. }) = &bx.sh else {
            return None;
        };
        let bid = bind_id(n);
        let mut text = None;
        for s in items.iter().filter(|s| s.id != bx.id) {
            if s.txt.is_some() && s.st.g.last() == Some(&bid) && text.is_none() {
                text = Some(s.clone());
            } else {
                return None; // anything else selected: no handles
            }
        }
        let (me, open) = {
            let p = h.pen();
            (p.me, p.open)
        };
        if !own(open, me, bx.l) || h.hidden(bx.l) {
            return None;
        }
        let [x0, y0, x1, y1] = shape::norm_box(&bx.pts)?;
        let r = 10.0 * Self::per_px(h);
        [
            (x0, y0, x1, y1),
            (x1, y0, x0, y1),
            (x0, y1, x1, y0),
            (x1, y1, x0, y0),
        ]
        .into_iter()
        .find(|(cx, cy, ..)| (x - cx).hypot(y - cy) <= r)
        .map(|(_, _, fx, fy)| (bx, text, fx, fy))
    }

    /// A-247: the one selected line when `(x, y)` is on one of its ends: the line, whether it is
    /// end b, the other end and this end.
    fn line_end_hit(&self, h: &mut impl Host, x: f64, y: f64) -> Option<(Item, bool, End, End)> {
        let items = self.sel_items(h);
        let [ln] = items.as_slice() else { return None };
        let Some(Shape::Line { a, b, .. }) = &ln.sh else {
            return None;
        };
        if !h.pen().owns(ln.l) || h.hidden(ln.l) {
            return None;
        }
        let p = h.scene().seg(&ln.id)?.p;
        let r = self.grab_px(h) * Self::per_px(h);
        let ea = End {
            x: p[0],
            y: p[1],
            at: a.clone(),
        };
        let eb = End {
            x: p[2],
            y: p[3],
            at: b.clone(),
        };
        if (x - eb.x).hypot(y - eb.y) <= r {
            Some((ln.clone(), true, ea, eb))
        } else if (x - ea.x).hypot(y - ea.y) <= r {
            Some((ln.clone(), false, eb, ea))
        } else {
            None
        }
    }

    /// A-251: the one selected line of mine, when that is all that is selected.
    fn sel_line(&self, h: &mut impl Host) -> Option<Item> {
        let items = self.sel_items(h);
        let [ln] = items.as_slice() else { return None };
        if !matches!(ln.sh, Some(Shape::Line { .. })) || !h.pen().owns(ln.l) || h.hidden(ln.l) {
            return None;
        }
        Some(ln.clone())
    }

    /// A-251: `old` as a new item whose bend nodes are `bends` (an empty list is a straight line).
    fn with_bends(h: &mut impl Host, old: &Item, bends: Vec<(f64, f64)>) -> Item {
        let sh = match &old.sh {
            Some(Shape::Line { h: heads, a, b, .. }) => Some(Shape::Line {
                h: *heads,
                a: a.clone(),
                b: b.clone(),
                bends,
            }),
            other => other.clone(),
        };
        // a node edited by hand ends the automatic route (S2-5): the nodes are now the line's
        let st = Style {
            rt: None,
            no_av: false,
            sd: false,
            gr: None,
            ..old.st.clone()
        };
        Item {
            id: h.new_id(),
            q: None,
            sh,
            st,
            ..old.clone()
        }
    }

    /// S2-4: whether a line has a middle handle: a straight line, or a smart route (a line
    /// with nodes of its own has a handle on each of them).
    fn has_mid(ln: &Item, bends: &[(f64, f64)]) -> bool {
        ln.st.rt.is_some() || bends.is_empty()
    }

    /// Item 5: the drag of the label of the selected arrow, when `(x, y)` is on that label.
    fn label_grab(&self, h: &mut impl Host, x: f64, y: f64, pointer: i32) -> Option<Gest> {
        let ln = self.sel_line(h)?;
        let bw = h.view().bw;
        let b = h.scene().label_box(&ln.id, bw)?.map(|v| v / bw);
        let slop = 0.25 * self.grab_px(h) * Self::per_px(h);
        if x < b[0] - slop || x > b[2] + slop || y < b[1] - slop || y > b[3] + slop {
            return None;
        }
        let home = h
            .scene()
            .label_home(&ln.id, bw)
            .map(|c| (c.0 / bw, c.1 / bw))?;
        let mid = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
        Some(Gest::LabelDrag {
            pointer,
            old: ln,
            home,
            size: (b[2] - b[0], b[3] - b[1]),
            grab: (x - mid.0, y - mid.1),
            at: mid,
        })
    }

    /// S2-4: the selected line when `(x, y)` is on its middle handle.
    fn mid_hit(&self, h: &mut impl Host, x: f64, y: f64) -> Option<Item> {
        let ln = self.sel_line(h)?;
        let sg = h.scene().seg(&ln.id)?;
        if !Self::has_mid(&ln, &sg.bends) {
            return None;
        }
        let (mx, my) = path_mid(&sg.p, &sg.bends);
        ((x - mx).hypot(y - my) <= self.grab_px(h) * Self::per_px(h)).then_some(ln)
    }

    /// S2-4: the nodes of `old` drawn through the point `at`. A straight line gets that one
    /// node. A smart route is routed to the point and on from it, each half round the shapes.
    fn mid_bends(h: &mut impl Host, old: &Item, p: &[f64; 4], at: (f64, f64)) -> Vec<(f64, f64)> {
        let (Some(kind), Some(Shape::Line { a, b, .. })) = (old.st.rt, &old.sh) else {
            return vec![at];
        };
        let sc = h.scene();
        let mut out = sc.route_nodes(kind, old.st.no_av, a, &None, &[p[0], p[1], at.0, at.1]);
        out.push(at);
        out.extend(sc.route_nodes(kind, old.st.no_av, &None, b, &[at.0, at.1, p[2], p[3]]));
        out.truncate(shape::MAX_BENDS);
        out
    }

    /// How far from a handle's centre (screen px) a press still takes it: a 24 px target, 44 px
    /// under a finger, though the disc drawn is about 10 px.
    fn grab_px(&self, h: &mut impl Host) -> f64 {
        if h.now() - self.last_touch_at < 1500.0 {
            22.0
        } else {
            12.0
        }
    }

    /// A-251: the selected line and its drawn nodes, when `(x, y)` is on one of them.
    fn bend_hit(&self, h: &mut impl Host, x: f64, y: f64) -> Option<(Item, usize)> {
        let ln = self.sel_line(h)?;
        let bends = h.scene().seg(&ln.id)?.bends.clone();
        let r = self.grab_px(h) * Self::per_px(h);
        bends
            .iter()
            .position(|&(bx, by)| (x - bx).hypot(y - by) <= r)
            .map(|i| (ln, i))
    }

    /// A-251: line `ln` with node `idx` taken out, as one edit.
    fn remove_node(&mut self, h: &mut impl Host, ln: Item, idx: usize) {
        let Some(sg) = h.scene().seg(&ln.id) else {
            return;
        };
        let mut bends = sg.bends.clone();
        if idx >= bends.len() {
            return;
        }
        bends.remove(idx);
        let nl = Self::with_bends(h, &ln, bends);
        self.replace_sel(h, vec![ln], vec![nl]);
    }

    /// A-251: line `ln` with a new node at `(x, y)` on the segment nearest it (at most
    /// `MAX_BENDS` nodes), as one edit.
    fn add_node(&mut self, h: &mut impl Host, ln: Item, x: f64, y: f64) {
        let Some(sg) = h.scene().seg(&ln.id) else {
            return;
        };
        let mut bends = sg.bends.clone();
        if bends.len() >= shape::MAX_BENDS {
            return;
        }
        let mut path = vec![(sg.p[0], sg.p[1])];
        path.extend(bends.iter().copied());
        path.push((sg.p[2], sg.p[3]));
        let at = path
            .windows(2)
            .enumerate()
            .min_by(|a, b| {
                let da = seg_dist(x, y, a.1[0], a.1[1]);
                let db = seg_dist(x, y, b.1[0], b.1[1]);
                da.total_cmp(&db)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        bends.insert(at, (r5(clamp(x, WX, WX + WW)), r5(clamp(y, WY, WY + WH))));
        let nl = Self::with_bends(h, &ln, bends);
        self.replace_sel(h, vec![ln], vec![nl]);
    }

    fn select_down(&mut self, h: &mut impl Host, e: &Ptr) {
        let (x, y) = Self::board_at(h, e);
        let pointer = e.id;
        let now = h.now();
        self.add_at = None;
        if let Some((ln, idx)) = self.bend_hit(h, x, y) {
            let again = self
                .last_node
                .as_ref()
                .is_some_and(|(t, id, i)| now - t < DOUBLE_MS && *id == ln.id && *i == idx);
            self.last_click = None;
            if again {
                self.last_node = None;
                self.node_pick = None;
                self.remove_node(h, ln, idx);
                return self.show_sel(h, Overlay::default());
            }
            self.last_node = Some((now, ln.id.clone(), idx));
            self.node_pick = Some((ln.id.clone(), idx));
            let at = h
                .scene()
                .seg(&ln.id)
                .and_then(|sg| sg.bends.get(idx).copied())
                .unwrap_or((x, y));
            self.gest = Some(Gest::BendNode {
                pointer,
                old: ln,
                idx,
                at,
            });
            return;
        }
        if let Some(ln) = self.mid_hit(h, x, y) {
            self.last_click = None;
            self.node_pick = None;
            self.gest = Some(Gest::LineMid {
                pointer,
                old: ln,
                at: (x, y),
            });
            return;
        }
        if let Some(g) = self.label_grab(h, x, y, pointer) {
            self.last_click = None;
            self.node_pick = None;
            self.gest = Some(g);
            return;
        }
        self.node_pick = None;
        if let Some(o) = self.outline.take() {
            if (x - o.x).hypot(y - o.y) <= 10.0 * Self::per_px(h) {
                self.last_click = None;
                let shown = Shown {
                    at: (o.x, o.y),
                    glide: None,
                    dots: vec![],
                };
                self.gest = Some(Gest::Line {
                    pointer,
                    a: o.clone(),
                    b: o,
                    shown,
                });
                self.show(h, None);
                return;
            }
        }
        if let Some((old, text, fx, fy)) = self.resize_hit(h, x, y) {
            let bb = shape::norm_box(&old.pts).unwrap_or_default();
            self.last_click = None;
            self.gest = Some(Gest::ResizeBox {
                pointer,
                old,
                text,
                fx,
                fy,
                bb,
            });
            return;
        }
        if let Some((old, to_b, fixed, mov)) = self.line_end_hit(h, x, y) {
            self.last_click = None;
            self.gest = Some(Gest::LineEnd {
                pointer,
                old,
                to_b,
                fixed,
                mov,
                dots: vec![],
            });
            return;
        }
        let Some(hit) = Self::pick(h, x, y) else {
            // A-292: a press on blank paper inside a many-item selection takes the whole
            // selection along, so a group can be moved by the gap between its items
            let inside = self.sel.len() > 1
                && !e.shift
                && self
                    .sel_rect(h)
                    .is_some_and(|[a, b, c, d]| x >= a && x <= c && y >= b && y <= d);
            if inside {
                let corner = self.sel_corner(h);
                let slop = if e.kind == Kind::Mouse {
                    0.0
                } else {
                    TAP_SLOP_PX * Self::per_px(h)
                };
                self.last_click = None;
                self.gest = Some(Gest::MoveSel {
                    pointer,
                    sx: x,
                    sy: y,
                    dx: 0.0,
                    dy: 0.0,
                    corner,
                    slop,
                });
                return self.show_sel(h, Overlay::default());
            }
            let base = if e.shift { self.sel.clone() } else { vec![] };
            if !e.shift {
                self.sel.clear();
                self.group_path.clear();
            }
            self.last_click = None;
            self.gest = Some(Gest::Marquee {
                pointer,
                base,
                x0: x,
                y0: y,
                x1: x,
                y1: y,
            });
            return self.show_sel(h, Overlay::default());
        };
        // a click outside the entered group leaves it
        if unit_of(&hit, &self.group_path).is_none() {
            self.group_path.clear();
        }
        let was_sel = self.sel.len() == 1 && self.sel[0] == hit.id;
        let double = self
            .last_click
            .as_ref()
            .is_some_and(|(t, id)| now - t < DOUBLE_MS && *id == hit.id);
        self.last_click = Some((now, hit.id.clone()));
        let mut unit = unit_of(&hit, &self.group_path).unwrap_or_else(|| hit.id.clone());
        let is_box = matches!(hit.sh, Some(Shape::Box { .. }));
        if double && is_box && unit == hit.id {
            // A-249: a double-click on the outline, not inside, makes a connection point there
            let px = Self::per_px(h);
            let on = h
                .scene()
                .top_node(x, y, 8.0 * px, None)
                .and_then(|(n, nd)| {
                    shape::outline_point(nd, x, y, 8.0 * px)
                        .map(|(s, t, p)| (n.to_string(), s, t, p))
                });
            if let Some((n, s, t, (ax, ay))) = on {
                self.last_click = None;
                self.sel = Self::members(h, &unit);
                self.outline = Some(End {
                    x: ax,
                    y: ay,
                    at: Some(Anchor { n, s, t, pin: 2 }),
                });
                self.show_sel(
                    h,
                    Overlay {
                        dots: vec![(ax, ay, true)],
                        ..Overlay::default()
                    },
                );
                return;
            }
        }
        if double
            && (unit == hit.id || is_bind(&unit))
            && (is_box || (hit.txt.is_some() && is_bind(&unit)))
        {
            // A-247: a double-click on a box (or on its text) opens that box's own text box
            self.last_click = None;
            self.sel = Self::members(h, &unit);
            self.show_sel(h, Overlay::default());
            let bx = if is_box {
                Some(hit.clone())
            } else {
                Self::bound_box(h, &hit)
            };
            if let Some(bx) = bx {
                self.box_text(h, &bx);
            }
            return;
        }
        if double && unit != hit.id {
            // enter the group: the next click picks inside it
            self.group_path.push(unit);
            unit = unit_of(&hit, &self.group_path).unwrap_or_else(|| hit.id.clone());
            self.sel = Self::members(h, &unit);
            self.last_click = None;
        } else if e.shift {
            let ids = Self::members(h, &unit);
            if ids.iter().all(|i| self.sel.contains(i)) {
                self.sel.retain(|i| !ids.contains(i));
            } else {
                self.sel.extend(
                    ids.into_iter()
                        .filter(|i| !self.sel.contains(i))
                        .collect::<Vec<_>>(),
                );
            }
            return self.show_sel(h, Overlay::default());
        } else if !self.sel.contains(&hit.id) {
            self.sel = Self::members(h, &unit);
        }
        if matches!(hit.sh, Some(Shape::Line { .. })) && was_sel && !e.shift && !double {
            self.add_at = Some((hit.id.clone(), x, y));
        }
        let corner = self.sel_corner(h);
        // a mouse click keeps still; a pen or a finger rolls as it taps (A-185)
        let slop = if e.kind == Kind::Mouse {
            0.0
        } else {
            TAP_SLOP_PX * Self::per_px(h)
        };
        self.gest = Some(Gest::MoveSel {
            pointer,
            sx: x,
            sy: y,
            dx: 0.0,
            dy: 0.0,
            corner,
            slop,
        });
        self.show_sel(h, Overlay::default());
    }

    fn select_move(&mut self, h: &mut impl Host, e: &Ptr) {
        let (x, y) = Self::board_at(h, e);
        let Some(mut g) = self.gest.take() else {
            return;
        };
        let extra = match &mut g {
            Gest::Marquee {
                base,
                x0,
                y0,
                x1,
                y1,
                ..
            } => {
                (*x1, *y1) = (x, y);
                let r = [x0.min(*x1), y0.min(*y1), x0.max(*x1), y0.max(*y1)];
                self.sel = base.clone();
                for id in self.in_marquee(h, r) {
                    if !self.sel.contains(&id) {
                        self.sel.push(id);
                    }
                }
                Overlay {
                    marquee: Some(r),
                    ..Overlay::default()
                }
            }
            Gest::LineMid { old, at, .. } => {
                *at = (clamp(x, WX, WX + WW), clamp(y, WY, WY + WH));
                let (old, at) = (old.clone(), *at);
                match h.scene().seg(&old.id).map(|s| (s.p, s.h)) {
                    Some((p, heads)) => {
                        let bends = Self::mid_bends(h, &old, &p, at);
                        let (bwid, w) = (h.view().bw, h.view().pen_w(old.w));
                        Overlay {
                            ghosts: vec![(
                                old.c.clone(),
                                shape::bent_ops_as(&p, &bends, w, heads, old.st.d, bwid, None),
                            )],
                            ..Overlay::default()
                        }
                    }
                    None => Overlay::default(),
                }
            }
            Gest::LabelDrag { at, grab, size, .. } => {
                *at = (
                    clamp(x - grab.0, WX + size.0 / 2.0, WX + WW - size.0 / 2.0),
                    clamp(y - grab.1, WY + size.1 / 2.0, WY + WH - size.1 / 2.0),
                );
                let bw = h.view().bw;
                let (hw, hh) = (size.0 / 2.0 * bw, size.1 / 2.0 * bw);
                let (cx, cy) = (at.0 * bw, at.1 * bw);
                Overlay {
                    ghosts: vec![(
                        "#2563eb".to_string(),
                        vec![
                            Op::LineWidth(1.5),
                            Op::Begin,
                            Op::MoveTo(cx - hw, cy - hh),
                            Op::LineTo(cx + hw, cy - hh),
                            Op::LineTo(cx + hw, cy + hh),
                            Op::LineTo(cx - hw, cy + hh),
                            Op::Close,
                            Op::Stroke,
                        ],
                    )],
                    ..Overlay::default()
                }
            }
            Gest::BendNode { old, idx, at, .. } => {
                *at = (clamp(x, WX, WX + WW), clamp(y, WY, WY + WH));
                let seg = h.scene().seg(&old.id).map(|s| (s.p, s.bends.clone(), s.h));
                match seg {
                    Some((p, mut bends, heads)) => {
                        if let Some(b) = bends.get_mut(*idx) {
                            *b = *at;
                        }
                        let (bwid, w) = (h.view().bw, h.view().pen_w(old.w));
                        Overlay {
                            ghosts: vec![(
                                old.c.clone(),
                                shape::bent_ops_as(&p, &bends, w, heads, old.st.d, bwid, old.st.rt),
                            )],
                            ..Overlay::default()
                        }
                    }
                    None => Overlay::default(),
                }
            }
            Gest::MoveSel {
                sx,
                sy,
                dx,
                dy,
                corner,
                slop,
                ..
            } => {
                let (mx, my) = (x - *sx, y - *sy);
                if mx.hypot(my) < *slop {
                    // still a tap: nothing moves, and no ghost is drawn
                    Overlay::default()
                } else {
                    // the drag has begun, and it is measured from where the pointer went down
                    *slop = 0.0;
                    (*dx, *dy) = (mx, my);
                    if let Some((ox, oy)) = *corner {
                        (*dx, *dy) = Self::snap_by(h, ox, oy, *dx, *dy);
                    }
                    let mut gs = vec![];
                    if let Some([a, b, c, d]) = self.sel_rect(h) {
                        let others = Self::other_boxes(h, &self.sel);
                        let (gx, gy, g) = guides::snap_move(
                            [a + *dx, b + *dy, c + *dx, d + *dy],
                            &others,
                            Self::guide_tol(h),
                        );
                        (*dx, *dy) = (*dx + gx, *dy + gy);
                        gs = g;
                    }
                    Overlay {
                        guides: gs,
                        ..self.sel_ghost(h, *dx, *dy)
                    }
                }
            }
            Gest::LineEnd {
                old,
                to_b,
                fixed,
                mov,
                dots,
                ..
            } => {
                let except = fixed.at.as_ref().map(|a| a.n.clone());
                let (end, d) = self.end_at(h, x, y, except.as_deref());
                *mov = Self::snap_end(h, end);
                *dots = d;
                let (bwid, w) = (h.view().bw, h.view().pen_w(old.w));
                let (heads, ob) = match &old.sh {
                    Some(Shape::Line { h, bends, .. }) => (*h, bends.clone()),
                    _ => (Heads::End, vec![]),
                };
                let p = if *to_b {
                    [fixed.x, fixed.y, mov.x, mov.y]
                } else {
                    [mov.x, mov.y, fixed.x, fixed.y]
                };
                let bends = Self::route_after(old, &ob, &p);
                Overlay {
                    ghosts: vec![(
                        old.c.clone(),
                        shape::bent_ops_as(&p, &bends, w, heads, old.st.d, bwid, old.st.rt),
                    )],
                    dots: dots.clone(),
                    ..Overlay::default()
                }
            }
            Gest::ResizeBox {
                old, fx, fy, bb, ..
            } => {
                let (px, py) = Self::snap(h, x, y);
                let others = Self::other_boxes(h, std::slice::from_ref(&old.id));
                let ((px, py), guides) =
                    guides::snap_corner((*fx, *fy), (px, py), &others, Self::guide_tol(h));
                *bb = [fx.min(px), fy.min(py), fx.max(px), fy.max(py)];
                let (bwid, w) = (h.view().bw, h.view().pen_w(old.w));
                match &old.sh {
                    Some(Shape::Box { kind, fill, .. }) => Overlay {
                        ghosts: vec![(
                            old.c.clone(),
                            shape::box_ops(
                                *kind,
                                bb,
                                *fill,
                                old.st.fc.as_deref(),
                                old.st.d,
                                w,
                                bwid,
                            ),
                        )],
                        guides,
                        ..Overlay::default()
                    },
                    _ => Overlay::default(),
                }
            }
            _ => Overlay::default(),
        };
        self.gest = Some(g);
        self.show_sel(h, extra);
    }

    /// The members of every unit wholly inside `r`.
    fn in_marquee(&self, h: &mut impl Host, r: [f64; 4]) -> Vec<String> {
        let me = h.pen().me;
        let all: Vec<Item> = h.board().strokes.clone();
        let mut inside: HashMap<String, bool> = HashMap::new();
        let mut order: Vec<String> = vec![];
        for s in &all {
            if !Self::pickable(h, s, me) {
                continue;
            }
            let Some(u) = unit_of(s, &self.group_path) else {
                continue;
            };
            let b = match &s.sh {
                Some(Shape::Line { .. }) => match h.scene().seg(&s.id).map(|sg| sg.p) {
                    Some(p) => [
                        p[0].min(p[2]),
                        p[1].min(p[3]),
                        p[0].max(p[2]),
                        p[1].max(p[3]),
                    ],
                    None => continue,
                },
                _ => h.bbox(s),
            };
            let ok = b[0] >= r[0] && b[1] >= r[1] && b[2] <= r[2] && b[3] <= r[3];
            let e = inside.entry(u.clone()).or_insert_with(|| {
                order.push(u.clone());
                true
            });
            *e &= ok;
        }
        let mut ids = vec![];
        for u in order {
            if inside[&u] {
                ids.extend(Self::members(h, &u));
            }
        }
        ids
    }

    /// The selection moved by `(dx, dy)`, with every line on a moved shape following.
    fn sel_ghost(&self, h: &mut impl Host, dx: f64, dy: f64) -> Overlay {
        let bw = h.view().bw;
        let items = self.sel_items(h);
        let mut moved: HashMap<String, Node> = HashMap::new();
        let mut ghosts = vec![];
        for s in &items {
            match &s.sh {
                Some(Shape::Box { kind, fill, n }) => {
                    let Some([x0, y0, x1, y1]) = shape::norm_box(&s.pts) else {
                        continue;
                    };
                    let nd = Node {
                        kind: *kind,
                        bb: [x0 + dx, y0 + dy, x1 + dx, y1 + dy],
                    };
                    ghosts.push((
                        s.c.clone(),
                        shape::box_ops(*kind, &nd.bb, *fill, s.st.fc.as_deref(), s.st.d, s.w, bw),
                    ));
                    moved.insert(n.clone(), nd);
                }
                Some(Shape::Line { .. }) => {}
                None if s.txt.is_some() => {
                    let b = h.bbox(s);
                    ghosts.push((
                        s.c.clone(),
                        shape::box_ops(
                            BoxKind::Rect,
                            &[b[0] + dx, b[1] + dy, b[2] + dx, b[3] + dy],
                            false,
                            None,
                            shape::Dash::Solid,
                            0.001,
                            bw,
                        ),
                    ));
                }
                None => ghosts.push((s.c.clone(), geom::full(&shifted(&s.pts, dx, dy), s.w, bw))),
            }
        }
        let lines: Vec<Item> = h
            .board()
            .strokes
            .iter()
            .filter(|s| {
                s.sh.as_ref().is_some_and(|sh| {
                    sh.is_line()
                        && (self.sel.contains(&s.id) || moved.keys().any(|n| sh.touches(n)))
                })
            })
            .cloned()
            .collect();
        for it in lines {
            if h.hidden(it.l) {
                continue;
            }
            let it = if self.sel.contains(&it.id) {
                shifted_item(&it, dx, dy)
            } else {
                it
            };
            if let Some(seg) = h.scene().resolve_in(&it, |n| moved.get(n).copied()) {
                ghosts.push((
                    it.c.clone(),
                    shape::bent_ops_as(&seg.p, &seg.bends, seg.w, seg.h, it.st.d, bw, it.st.rt),
                ));
            }
        }
        Overlay {
            ghosts,
            ..Overlay::default()
        }
    }

    fn select_end(&mut self, h: &mut impl Host, up: bool) {
        let g = self.gest.take();
        if let (Some(Gest::ResizeBox { old, text, bb, .. }), true) = (g.clone(), up) {
            let px = Self::per_px(h);
            let was = shape::norm_box(&old.pts).unwrap_or(bb);
            let moved = bb
                .iter()
                .zip(was.iter())
                .any(|(a, b)| (a - b).abs() >= 2.0 * px);
            if moved && bb[2] - bb[0] >= 4.0 * px && bb[3] - bb[1] >= 4.0 * px {
                let pts = vec![r5(bb[0]), r5(bb[1]), 0.5, r5(bb[2]), r5(bb[3]), 0.5];
                let mut nb = Item {
                    id: h.new_id(),
                    q: None,
                    pts,
                    ..old.clone()
                };
                shape::grow_wrapped(&mut nb);
                let mut olds = vec![old];
                let mut news = vec![nb.clone()];
                if let Some(t) = text {
                    let mut nt = Item {
                        id: h.new_id(),
                        q: None,
                        ..t.clone()
                    };
                    Self::centre_in(h, &mut nt, &nb);
                    olds.push(t);
                    news.push(nt);
                }
                self.replace_sel(h, olds, news);
            }
            return self.show_sel(h, Overlay::default());
        }
        if let (
            Some(Gest::LineEnd {
                old,
                to_b,
                fixed,
                mov,
                ..
            }),
            true,
        ) = (g.clone(), up)
        {
            let px = Self::per_px(h);
            let (a, b) = if to_b { (fixed, mov) } else { (mov, fixed) };
            let was: Vec<f64> = [0, 1, 3, 4]
                .iter()
                .map(|i| old.pts.get(*i).copied().unwrap_or(0.0))
                .collect();
            let moved = (if to_b {
                (was[2] - b.x).hypot(was[3] - b.y)
            } else {
                (was[0] - a.x).hypot(was[1] - a.y)
            }) >= 2.0 * px;
            let same_anchor = |o: &Option<Anchor>, n: &Option<Anchor>| o == n;
            let (oa, ob) = match &old.sh {
                Some(Shape::Line { a, b, .. }) => (a.clone(), b.clone()),
                _ => (None, None),
            };
            let repointed = if to_b {
                !same_anchor(&ob, &b.at)
            } else {
                !same_anchor(&oa, &a.at)
            };
            if (moved || repointed) && (b.x - a.x).hypot(b.y - a.y) >= 4.0 * px {
                // the relay refuses a line with both ends on one shape
                let bt =
                    b.at.filter(|bt| a.at.as_ref().is_none_or(|at| at.n != bt.n));
                if let Some(Shape::Line {
                    h: heads,
                    bends: old_bends,
                    ..
                }) = old.sh.clone()
                {
                    let pts = vec![r5(a.x), r5(a.y), 0.5, r5(b.x), r5(b.y), 0.5];
                    let old_bends =
                        Self::route_after(&old, &old_bends, &[r5(a.x), r5(a.y), r5(b.x), r5(b.y)]);
                    let nl = Item {
                        id: h.new_id(),
                        q: None,
                        pts,
                        sh: Some(Shape::Line {
                            h: heads,
                            a: a.at,
                            b: bt,
                            bends: old_bends,
                        }),
                        ..old.clone()
                    };
                    self.replace_sel(h, vec![old], vec![nl]);
                }
            }
            return self.show_sel(h, Overlay::default());
        }
        if let (Some(Gest::LineMid { old, at, .. }), true) = (g.clone(), up) {
            if let Some(p) = h.scene().seg(&old.id).map(|s| s.p) {
                let mid = path_mid(&p, &[]);
                if (mid.0 - at.0).hypot(mid.1 - at.1) >= 2.0 * Self::per_px(h) {
                    let at = (r5(at.0), r5(at.1));
                    let bends = Self::mid_bends(h, &old, &p, at);
                    let nl = Self::with_bends(h, &old, bends);
                    self.replace_sel(h, vec![old], vec![nl]);
                }
            }
            return self.show_sel(h, Overlay::default());
        }
        if let (Some(Gest::LabelDrag { old, home, at, .. }), true) = (g.clone(), up) {
            // one edit: the label's nudge from where the line puts it (a share of the width)
            let (dx, dy) = (at.0 - home.0, at.1 - home.1);
            let was = (old.st.lx.unwrap_or(0.0), old.st.ly.unwrap_or(0.0));
            let px = Self::per_px(h);
            if (dx - was.0).hypot(dy - was.1) >= 2.0 * px {
                // dropped back on its home spot: no nudge at all, not a nudge of zero
                let home_again = dx.hypot(dy) < 2.0 * px;
                let nl = Item {
                    id: h.new_id(),
                    q: None,
                    st: Style {
                        lx: (!home_again).then(|| r5(dx)),
                        ly: (!home_again).then(|| r5(dy)),
                        ..old.st.clone()
                    },
                    ..old.clone()
                };
                self.replace_sel(h, vec![old], vec![nl]);
            }
            return self.show_sel(h, Overlay::default());
        }
        if let (Some(Gest::BendNode { old, idx, at, .. }), true) = (g.clone(), up) {
            if let Some(sg) = h.scene().seg(&old.id) {
                let mut bends = sg.bends.clone();
                let moved = bends
                    .get(idx)
                    .is_some_and(|b| (b.0 - at.0).hypot(b.1 - at.1) >= 2.0 * Self::per_px(h));
                if moved {
                    bends[idx] = (r5(at.0), r5(at.1));
                    let nl = Self::with_bends(h, &old, bends);
                    let nid = nl.id.clone();
                    self.replace_sel(h, vec![old], vec![nl]);
                    // the line has a new id now: Delete right after the drag still means this node
                    self.node_pick = Some((nid, idx));
                }
            }
            return self.show_sel(h, Overlay::default());
        }
        if let (Some(Gest::MoveSel { dx, dy, .. }), true) = (g, up) {
            if dx.abs().max(dy.abs()) >= 2.0 * Self::per_px(h) {
                let old = self.sel_items(h);
                let new: Vec<Item> = old
                    .iter()
                    .map(|s| Item {
                        id: h.new_id(),
                        q: None,
                        ..shifted_item(s, dx, dy)
                    })
                    .collect();
                self.replace_sel(h, old, new);
            } else if let (Some((id, ax, ay)), true) = (self.add_at.take(), up) {
                // A-251: a click on the selected line adds a bend node there
                if let Some(ln) = self.sel_line(h).filter(|l| l.id == id) {
                    self.add_node(h, ln, ax, ay);
                }
            }
        }
        self.add_at = None;
        self.show_sel(h, Overlay::default());
    }

    /// One edit from `old` to `new`; the selection becomes `new`.
    fn replace_sel(&mut self, h: &mut impl Host, old: Vec<Item>, new: Vec<Item>) {
        let keep: Vec<String> = self
            .sel
            .iter()
            .filter(|id| !old.iter().any(|o| &o.id == *id))
            .cloned()
            .collect();
        let ids: Vec<String> = new.iter().map(|n| n.id.clone()).collect();
        self.edit(h, old, new);
        self.sel = keep.into_iter().chain(ids).collect();
    }

    /// Delete or Backspace, or the toolbar's Delete: the selection goes, as one edit.
    pub fn delete_sel(&mut self, h: &mut impl Host) {
        let old = self.sel_items(h);
        if old.is_empty() || self.gest.is_some() {
            return;
        }
        // A-251: with a bend node picked, Delete takes that node out, not the line
        if let Some((id, idx)) = self.node_pick.take() {
            if let Some(ln) = self.sel_line(h).filter(|l| l.id == id) {
                self.remove_node(h, ln, idx);
                return self.show_sel(h, Overlay::default());
            }
        }
        self.replace_sel(h, old, vec![]);
        self.sel.clear();
        self.show_sel(h, Overlay::default());
    }

    /// Ctrl/Cmd+C: the selection goes to the page's own clipboard. A box's bound text is in the
    /// selection already (they share a group), so it is copied with the box.
    pub fn copy_sel(&mut self, h: &mut impl Host) {
        let items = self.sel_items(h);
        if items.is_empty() || self.gest.is_some() {
            return;
        }
        self.clip = items;
        self.pastes = 0;
    }

    /// Ctrl/Cmd+V: the copied items come back as new items a little down and to the right of
    /// where they were (further on each paste), on top of the board, and are selected. Each
    /// box gets a new node name, so lines on the original stay on it; a line copied with its
    /// boxes follows the copies, and a line copied without them is left unattached at that end.
    /// A bound text's group is renamed after its box's new node name.
    pub fn paste(&mut self, h: &mut impl Host) {
        if self.clip.is_empty() || self.gest.is_some() || viewer(&h.pen()) {
            return;
        }
        let me = h.pen().me;
        let step = 12.0 * Self::per_px(h);
        self.pastes += 1;
        let d = step * f64::from(self.pastes);
        let mut nodes: HashMap<String, String> = HashMap::new();
        for it in &self.clip {
            if let Some(Shape::Box { kind, n, .. }) = it.sh.as_ref() {
                nodes.insert(n.clone(), kind.node_name(&h.new_id()));
            }
        }
        let mut groups: HashMap<String, String> = HashMap::new();
        for it in &self.clip {
            for g in &it.st.g {
                if groups.contains_key(g) {
                    continue;
                }
                let to = match g.strip_prefix(BIND_PREFIX).and_then(|n| nodes.get(n)) {
                    Some(n) => bind_id(n),
                    None => h.new_id(),
                };
                groups.insert(g.clone(), to);
            }
        }
        let clip = self.clip.clone();
        let mut new = Vec::with_capacity(clip.len());
        for it in clip {
            let mut st = it.st.clone();
            // a copy is a new thing: it does not keep the original's stable name
            st.rf = None;
            st.g = it
                .st
                .g
                .iter()
                .filter_map(|g| groups.get(g).cloned())
                .collect();
            let sh = it.sh.as_ref().map(|sh| match sh {
                Shape::Box { kind, fill, n } => Shape::Box {
                    kind: *kind,
                    fill: *fill,
                    n: nodes.get(n).cloned().unwrap_or_else(|| n.clone()),
                },
                Shape::Line {
                    h: heads,
                    a,
                    b,
                    bends,
                } => {
                    let map = |e: &Option<Anchor>| {
                        e.as_ref().and_then(|e| {
                            nodes.get(&e.n).map(|n| Anchor {
                                n: n.clone(),
                                ..e.clone()
                            })
                        })
                    };
                    Shape::Line {
                        h: *heads,
                        a: map(a),
                        b: map(b),
                        bends: bends.iter().map(|&(x, y)| (r5(x + d), r5(y + d))).collect(),
                    }
                }
            });
            new.push(Item {
                id: h.new_id(),
                l: me,
                q: None,
                pts: shifted(&it.pts, d, d),
                sh,
                st,
                ..it
            });
        }
        let ids: Vec<String> = new.iter().map(|n| n.id.clone()).collect();
        self.edit(h, vec![], new);
        self.sel = ids;
        self.show_sel(h, Overlay::default());
    }

    /// Ctrl/Cmd+G: the selected units become one group, inside the entered one.
    pub fn group_sel(&mut self, h: &mut impl Host) {
        let old = self.sel_items(h);
        if self.units(&old).len() < 2 || self.gest.is_some() {
            return;
        }
        let at = self.group_path.len();
        if old.iter().any(|s| {
            s.st.g.len() >= shape::MAX_GROUP_DEPTH || !s.st.g.starts_with(&self.group_path)
        }) {
            return;
        }
        let gid = h.new_id();
        let new: Vec<Item> = old
            .iter()
            .map(|s| {
                let mut st = s.st.clone();
                st.g.insert(at, gid.clone());
                Item {
                    id: h.new_id(),
                    q: None,
                    st,
                    ..s.clone()
                }
            })
            .collect();
        self.replace_sel(h, old, new);
        self.show_sel(h, Overlay::default());
    }

    /// Shift+Ctrl/Cmd+G: the selected groups below the entered one come apart one level.
    pub fn ungroup_sel(&mut self, h: &mut impl Host) {
        let at = self.group_path.len();
        let old: Vec<Item> = self
            .sel_items(h)
            .into_iter()
            .filter(|s| s.st.g.get(at).is_some_and(|g| !is_bind(g)))
            .collect();
        if old.is_empty() || self.gest.is_some() {
            return;
        }
        let new: Vec<Item> = old
            .iter()
            .map(|s| {
                let mut st = s.st.clone();
                st.g.remove(at);
                Item {
                    id: h.new_id(),
                    q: None,
                    st,
                    ..s.clone()
                }
            })
            .collect();
        self.replace_sel(h, old, new);
        self.show_sel(h, Overlay::default());
    }

    /// Draw the selection's box again (after something cleared the overlay).
    pub fn sel_redraw(&mut self, h: &mut impl Host) {
        if !self.sel.is_empty() && self.gest.is_none() {
            self.show_sel(h, Overlay::default());
        }
    }

    /// The board changed under the selection (a refusal, a layer deleted): drop what is gone.
    pub fn sel_check(&mut self, h: &mut impl Host) {
        if self.sel.is_empty() || self.gest.is_some() {
            return;
        }
        let n = self.sel.len();
        let on: Vec<String> = self
            .sel
            .iter()
            .filter(|id| h.board().has(id))
            .cloned()
            .collect();
        if on.len() != n {
            self.sel = on;
            self.show_sel(h, Overlay::default());
        }
    }
}

/// The `s` frame that sends item `f`.
pub fn out_of(f: &Item) -> Out {
    Out::Stroke {
        id: f.id.clone(),
        c: f.c.clone(),
        w: f.w,
        pts: f.pts.clone(),
        txt: f.txt.clone(),
        sh: f.sh.clone(),
        st: f.st.clone(),
    }
}

/// A `wheel` event.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wheel {
    pub dx: f64,
    pub dy: f64,
    /// `deltaMode === 1`: the deltas are lines.
    pub line: bool,
    /// Ctrl or Cmd held, or a trackpad pinch.
    pub zoom_key: bool,
    /// The pointer, client px.
    pub cx: f64,
    pub cy: f64,
}

/// What a window `keydown` asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    None,
    Undo,
    /// A-297: Cmd/Ctrl+Shift+Z, or Ctrl+Y.
    Redo,
    /// Escape: close the open panel.
    ClosePanel,
    ZoomStep(f64),
    ZoomHome,
    /// An arrow key: `(dx, dy)` is the direction; the bool is Shift. It nudges a selection, and
    /// with none it steps the page.
    Arrow(f64, f64, bool),
    Space,
    /// Delete or Backspace: remove the selection.
    Delete,
    /// Ctrl/Cmd+G: group the selection.
    Group,
    /// Shift+Ctrl/Cmd+G: take the selection out of its group.
    Ungroup,
    /// Ctrl/Cmd+B and Ctrl/Cmd+I: bold and italic text.
    Bold,
    Italic,
    /// Ctrl/Cmd+C and Ctrl/Cmd+V: copy and paste the selection.
    Copy,
    Paste,
}

impl Key {
    /// Whether the handler calls `preventDefault`.
    pub fn prevents(self) -> bool {
        matches!(
            self,
            Key::Undo
                | Key::Redo
                | Key::Space
                | Key::Group
                | Key::Ungroup
                | Key::Bold
                | Key::Italic
                | Key::Copy
                | Key::Paste
        )
    }
}

/// The window `keydown` handler's choice. `in_input`: the target is an `<input>`.
pub fn key(key: &str, ctrl: bool, meta: bool, shift: bool, alt: bool, in_input: bool) -> Key {
    if (ctrl || meta) && !alt && key.to_lowercase() == "z" {
        return match (in_input, shift) {
            (true, _) => Key::None,
            (false, false) => Key::Undo,
            (false, true) => Key::Redo,
        };
    }
    if ctrl && !meta && !shift && !alt && key.to_lowercase() == "y" {
        return if in_input { Key::None } else { Key::Redo };
    }
    if (ctrl || meta) && !alt && key.to_lowercase() == "g" {
        return match (in_input, shift) {
            (true, _) => Key::None,
            (false, false) => Key::Group,
            (false, true) => Key::Ungroup,
        };
    }
    if (ctrl || meta) && !shift && !alt && !in_input {
        match key.to_lowercase().as_str() {
            "b" => return Key::Bold,
            "i" => return Key::Italic,
            "c" => return Key::Copy,
            "v" => return Key::Paste,
            _ => {}
        }
    }
    if key == "Escape" {
        return Key::ClosePanel;
    }
    if in_input || ctrl || meta || alt {
        return Key::None;
    }
    match key {
        "+" | "=" => Key::ZoomStep(1.5),
        "-" => Key::ZoomStep(1.0 / 1.5),
        "0" => Key::ZoomHome,
        "ArrowLeft" => Key::Arrow(-1.0, 0.0, shift),
        "ArrowRight" => Key::Arrow(1.0, 0.0, shift),
        "ArrowUp" => Key::Arrow(0.0, -1.0, shift),
        "ArrowDown" => Key::Arrow(0.0, 1.0, shift),
        " " => Key::Space,
        "Delete" | "Backspace" if !shift => Key::Delete,
        _ => Key::None,
    }
}

/// The text box's `keydown`: `Some(save)` closes it (and `preventDefault`s). The event never
/// reaches the window handler.
pub fn editor_key(key: &str, shift: bool, composing: bool) -> Option<bool> {
    match key {
        "Enter" if !shift && !composing => Some(true),
        // A-297: Escape keeps what was typed, as a click away does; undo cancels the box
        "Escape" => Some(true),
        _ => None,
    }
}

/// `placeEditor` without the height, which needs the element's `scrollHeight`: left, top,
/// font size and width in CSS px. The height is `max(scrollHeight, font * LINE_HEIGHT)`.
pub fn editor_box(ed: &Editor, v: &View) -> (f64, f64, f64, f64) {
    let k = v.bw * v.zoom;
    let px = ed.w * k;
    let left = (ed.x - v.pan_x) * k;
    let top = (ed.y - v.pan_y) * k;
    let width = 60f64.max((crate::view::WX + crate::view::WW - v.pan_x) * k - left - 2.0);
    (left, top, px, width)
}

/// The label size a menu key names, in board units; `auto` and anything else: the default.
pub fn fs_key(v: &str) -> Option<f64> {
    match v {
        "XS" => Some(0.010),
        "S" => Some(0.014),
        "M" => Some(0.018),
        "L" => Some(0.026),
        "XL" => Some(0.038),
        _ => None,
    }
}

/// S2-2: the inner text box of a label editor in CSS px: left, top, width, height.
pub fn label_editor_box(le: &LabelEdit, v: &View) -> (f64, f64, f64, f64) {
    let k = v.bw * v.zoom;
    let [x0, y0, x1, y1] = le.area;
    (
        (x0 - v.pan_x) * k,
        (y0 - v.pan_y) * k,
        (x1 - x0) * k,
        (y1 - y0) * k,
    )
}

/// JavaScript's `\s` (WhiteSpace and LineTerminator), which `trim` also strips. Not Rust's
/// `char::is_whitespace`: that has U+0085 and lacks U+FEFF.
pub fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

/// The text box's value as it is stored: tabs become spaces, other control characters but the
/// newline go, at most 20 lines, no trailing white space.
pub fn clean_text(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|&c| !(c < ' ' && c != '\n' || c == '\u{7f}'))
        .collect();
    let joined = s.split('\n').take(MAX_LINES).collect::<Vec<_>>().join("\n");
    joined.trim_end_matches(js_space).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Board;

    /// WB4: a line item whose points are too few to hold both ends keeps its nodes
    /// instead of panicking on an out-of-range index.
    #[test]
    fn route_after_a_short_item_keeps_its_nodes() {
        let item = |pts: Vec<f64>| Item {
            id: "x".into(),
            l: None,
            q: None,
            c: "#000".into(),
            w: 1.0,
            pts,
            txt: None,
            sh: None,
            st: Style::default(),
        };
        let bends = [(1.0, 2.0)];
        let p = [0.0, 0.0, 10.0, 10.0];
        for n in 0..6 {
            let old = item(vec![0.0; n]);
            assert_eq!(
                Input::route_after(&old, &bends, &p),
                bends.to_vec(),
                "len {n}"
            );
        }
    }

    /// A host that records what input asked of it.
    struct Rec {
        board: Board,
        view: View,
        mine: Vec<String>,
        pen: Pen,
        net: Net,
        now: f64,
        ids: u32,
        log: Vec<String>,
        sent: Vec<Out>,
        text: String,
        hidden: Vec<Layer>,
        scene: Scene,
        over: Option<Overlay>,
        look: Option<SelLook>,
    }

    impl Rec {
        fn new() -> Rec {
            let mut view = View::default();
            view.layout(1300.0, 800.0, 1.0);
            Rec {
                board: Board::default(),
                view,
                mine: vec![],
                pen: Pen {
                    edit: true,
                    me: Some(1),
                    tool: Tool::Pen,
                    color: Some("#111111".into()),
                    my_color: Some("#abcdef".into()),
                    width: 0.004,
                    fill: false,
                    heads: Heads::End,
                    bent: false,
                    style: Style::default(),
                    snap: false,
                    erase_all: false,
                    auto_select: false,
                    open: false,
                },
                net: Net {
                    online: true,
                    ready: true,
                    local: false,
                },
                now: 10_000.0,
                ids: 0,
                log: vec![],
                sent: vec![],
                text: String::new(),
                hidden: vec![],
                scene: Scene::default(),
                over: None,
                look: None,
            }
        }
        fn frames(&self) -> Vec<String> {
            self.sent.iter().map(Out::frame).collect()
        }
    }

    impl Host for Rec {
        fn board(&mut self) -> &mut Board {
            &mut self.board
        }
        fn view(&self) -> &View {
            &self.view
        }
        fn mine(&mut self) -> &mut Vec<String> {
            &mut self.mine
        }
        fn pen(&self) -> Pen {
            self.pen.clone()
        }
        fn net(&self) -> Net {
            self.net
        }
        fn hidden(&self, l: Option<Layer>) -> bool {
            l.is_some_and(|l| self.hidden.contains(&l))
        }
        fn now(&self) -> f64 {
            self.now
        }
        fn new_id(&mut self) -> String {
            self.ids += 1;
            format!("id{}", self.ids)
        }
        fn rect(&self) -> (f64, f64) {
            (0.0, 0.0)
        }
        fn bbox(&mut self, s: &Item) -> [f64; 4] {
            geom::bbox(&s.pts, s.w, s.txt.as_deref(), |l| {
                l.chars().count() as f64 * 50.0
            }) // px at the 100px measure font
        }
        fn send(&mut self, o: Out) {
            self.sent.push(o);
        }
        fn set_view(&mut self, z: f64, x: f64, y: f64, settle: bool) {
            self.view.set(z, x, y);
            self.log.push(format!("view {settle}"));
        }
        fn zoom_at(&mut self, f: f64, sx: f64, sy: f64, settle: bool) {
            self.view.zoom_at(f, sx, sy);
            self.log.push(format!("zoom_at {f:.4} {settle}"));
        }
        fn settle_view(&mut self) {
            self.log.push("settle".into());
        }
        fn capture(&mut self, p: i32) {
            self.log.push(format!("capture {p}"));
        }
        fn set_drawing(&mut self, on: bool) {
            self.log.push(format!("drawing {on}"));
        }
        fn request_flush(&mut self) {
            self.log.push("raf".into());
        }
        fn draw_new(&mut self, id: &str) {
            self.log.push(format!("draw_new {id}"));
        }
        fn redraw_live(&mut self) {
            self.log.push("redraw_live".into());
        }
        fn insert_stroke(&mut self, s: Item) {
            self.log.push(format!("insert {}", s.id));
            self.board.insert(s);
        }
        fn remove_stroke(&mut self, id: &str) -> bool {
            self.log.push(format!("remove {id}"));
            self.board.remove(id)
        }
        fn send_ping(&mut self, pts: Vec<f64>, touch: bool) {
            self.log.push(format!("ping {} {touch}", pts.len()));
        }
        fn ping_done(&mut self) {
            self.pen.tool = Tool::Pen;
            self.log.push("ping_done".into());
        }
        fn save_local(&mut self) {
            self.log.push("save_local".into());
        }
        fn editor_show(&mut self, ed: &Editor, text: &str) {
            self.text = text.into();
            self.log
                .push(format!("editor_show {} {}", ed.old.is_some(), text));
        }
        fn editor_text(&self) -> String {
            self.text.clone()
        }
        fn editor_hide(&mut self) {
            self.text.clear();
            self.log.push("editor_hide".into());
        }
        fn editor_style(&mut self, ed: &Editor) {
            self.log.push(format!("editor_style {} {}", ed.b, ed.i));
        }
        fn set_text_style(&mut self, b: bool, i: bool) {
            self.pen.style.b = b;
            self.pen.style.i = i;
        }
        fn scene(&mut self) -> &Scene {
            let hidden = self.hidden.clone();
            self.scene = Scene::build(&self.board.strokes, |s| {
                s.l.is_some_and(|l| hidden.contains(&l))
            });
            &self.scene
        }
        fn overlay(&mut self, o: Option<Overlay>) {
            self.log.push(format!(
                "overlay {}",
                o.as_ref().map_or("off".into(), |o| format!(
                    "{} ghosts {} dots",
                    o.ghosts.len(),
                    o.dots.len()
                ))
            ));
            self.over = o;
        }
        fn sel_changed(&mut self, g: bool, u: bool, any: bool) {
            self.log.push(format!("sel {g} {u} {any}"));
        }
        fn sel_look(&mut self, look: Option<SelLook>) {
            self.look = look;
        }
    }

    #[test]
    fn the_eraser_outline_is_the_erasers_size_and_shown_only_while_erasing() {
        let mut h = Rec::new();
        let at = |kind, buttons| Ptr {
            buttons,
            ..ptr(kind, 1, 50.0, 50.0)
        };
        // not the eraser: no outline, whatever the pointer
        for k in [Kind::Pen, Kind::Mouse, Kind::Touch] {
            assert_eq!(eraser_ring(&h.pen, &h.view, &at(k, 1)), None);
        }
        h.pen.tool = Tool::Erase;
        let d = h.view.pen_w(0.004 * ERASER_SCALE) * h.view.bw * h.view.zoom;
        assert!(d > 10.0, "{d}");
        // the eraser tool: on hover for a Pencil and a mouse, with the size of its stroke
        assert_eq!(eraser_ring(&h.pen, &h.view, &at(Kind::Pen, 0)), Some(d));
        assert_eq!(eraser_ring(&h.pen, &h.view, &at(Kind::Mouse, 0)), Some(d));
        assert_eq!(eraser_ring(&h.pen, &h.view, &at(Kind::Pen, 1)), Some(d));
        // a finger has no hover: only while it touches
        assert_eq!(eraser_ring(&h.pen, &h.view, &at(Kind::Touch, 0)), None);
        assert_eq!(eraser_ring(&h.pen, &h.view, &at(Kind::Touch, 1)), Some(d));
        // it grows with the thickness setting and keeps its screen size at any zoom
        h.pen.width = 0.008;
        assert!(eraser_ring(&h.pen, &h.view, &at(Kind::Pen, 0)).unwrap() > d);
        h.pen.width = 0.004;
        h.view.zoom = 2.0;
        assert!((eraser_ring(&h.pen, &h.view, &at(Kind::Pen, 0)).unwrap() - d).abs() < 0.5);
        // a viewer who cannot edit has no eraser
        h.pen.edit = false;
        assert_eq!(eraser_ring(&h.pen, &h.view, &at(Kind::Pen, 0)), None);
    }

    #[test]
    fn the_pencils_eraser_end_shows_the_outline_with_any_tool_but_the_ping_does_not() {
        let mut h = Rec::new();
        let end = Ptr {
            buttons: 32,
            button: 5,
            ..ptr(Kind::Pen, 1, 5.0, 5.0)
        };
        assert!(eraser_ring(&h.pen, &h.view, &end).is_some());
        h.pen.tool = Tool::Ping;
        let tip = ptr(Kind::Pen, 1, 5.0, 5.0);
        assert_eq!(eraser_ring(&h.pen, &h.view, &tip), None);
    }

    fn ptr(kind: Kind, id: i32, x: f64, y: f64) -> Ptr {
        Ptr {
            id,
            kind,
            button: 0,
            buttons: 1,
            pressure: 0.5,
            x,
            y,
            primary: true,
            shift: false,
        }
    }
    fn mouse(x: f64, y: f64) -> Ptr {
        ptr(Kind::Mouse, 1, x, y)
    }

    #[test]
    fn mouse_stroke_online() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        assert!(i.down(&mut h, &mouse(100.0, 100.0)));
        i.moved(&mut h, &mouse(140.0, 120.0), &[]);
        i.moved(&mut h, &mouse(180.0, 100.0), &[]); // flush still queued: no second raf
        assert_eq!(h.log, ["capture 1", "drawing true", "raf"]);
        i.flush(&mut h);
        i.moved(&mut h, &mouse(220.0, 130.0), &[]);
        i.end(&mut h, &mouse(220.0, 130.0), true);
        let f = h.frames();
        assert!(
            f[0].starts_with(r##"{"t":"b","id":"id1","c":"#111111","w":"##),
            "{}",
            f[0]
        );
        // the down point and two moves in the first frame's batch, one move in the next
        let npts = |o: &Out| {
            if let Out::Points { pts, .. } = o {
                pts.len()
            } else {
                0
            }
        };
        assert_eq!((npts(&h.sent[1]), npts(&h.sent[2])), (9, 3), "{f:?}");
        let (x, y) = h.view.board_point(100.0, 100.0);
        assert!(
            f[1].starts_with(&format!(
                r#"{{"t":"p","id":"id1","pts":[{},{},0.5,"#,
                r5(x),
                r5(y)
            )),
            "{}",
            f[1]
        );
        assert!(f[3].starts_with(r#"{"t":"e","id":"id1""#), "{}", f[3]);
        assert_eq!(f.len(), 4);
        assert!(
            h.board.pending.contains_key("id1") && h.board.has("id1") && h.board.live.is_empty()
        );
        assert_eq!(h.mine, ["id1"]);
        assert!(i.cur.is_none());
    }

    #[test]
    fn offline_and_loading_strokes() {
        // not ready: nothing on the wire until `ready` resends it as `s`
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.net.ready = false;
        i.down(&mut h, &mouse(100.0, 100.0));
        i.moved(&mut h, &mouse(140.0, 120.0), &[]);
        i.end(&mut h, &mouse(140.0, 120.0), true);
        assert!(h.sent.is_empty());
        assert!(h.board.pending.contains_key("id1"));
        // began offline, online by the lift: goes out as `s`
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.net.online = false;
        i.down(&mut h, &mouse(100.0, 100.0));
        h.net.online = true;
        i.moved(&mut h, &mouse(140.0, 120.0), &[]);
        i.end(&mut h, &mouse(140.0, 120.0), true);
        assert_eq!(h.sent.len(), 1);
        assert!(matches!(h.sent[0], Out::Stroke { txt: None, .. }));
    }

    #[test]
    fn jitter_and_pressure() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let mut p = ptr(Kind::Pen, 3, 100.0, 100.0);
        p.pressure = 0.12345;
        i.down(&mut h, &p);
        let mut q = p;
        q.x += 0.1; // under 0.0003 board units at 100%: dropped
        i.moved(&mut h, &q, &[]);
        q.x = 120.0;
        q.pressure = 0.0; // a pen at zero pressure is 0.5
        i.moved(&mut h, &q, &[q, Ptr { x: 121.0, ..q }]);
        let pts = &h.board.live["id1"].pts;
        assert_eq!(pts.len(), 9);
        assert_eq!((pts[2], pts[5], pts[8]), (0.123, 0.5, 0.5));
        assert!(i.pen_seen);
    }

    #[test]
    fn empty_stroke_is_undone() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.down(&mut h, &mouse(100.0, 100.0));
        h.board.live.get_mut("id1").unwrap().pts.clear();
        i.end(&mut h, &mouse(100.0, 100.0), true);
        assert!(matches!(
            &h.sent[..],
            [Out::Begin { .. }, Out::Points { .. }, Out::Undo { .. }]
        ));
        assert!(!h.board.has("id1") && h.mine.is_empty());
    }

    #[test]
    fn two_fingers_pan_and_zoom_together_for_this_viewer_only() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let a = ptr(Kind::Touch, 1, 100.0, 100.0);
        let b = Ptr {
            primary: false,
            ..ptr(Kind::Touch, 2, 300.0, 100.0)
        };
        i.down(&mut h, &a);
        i.down(&mut h, &b);
        let v0 = h.view.clone();
        // both fingers slide 50px left at the same distance: a pure pan, zoom unchanged
        i.moved(&mut h, &Ptr { x: 50.0, ..a }, &[]);
        i.moved(&mut h, &Ptr { x: 250.0, ..b }, &[]);
        let k = v0.bw * v0.zoom;
        assert!((h.view.zoom - v0.zoom).abs() < 1e-12);
        assert!(
            (h.view.pan_x - (v0.pan_x + 50.0 / k)).abs() < 1e-9,
            "{} {}",
            h.view.pan_x,
            v0.pan_x
        );
        // spreading while sliding: the board point under the midpoint stays under it
        let r = h.rect();
        let under = v0.board_point(200.0 - r.0, 100.0 - r.1);
        i.moved(&mut h, &Ptr { x: 450.0, ..b }, &[]);
        let (mx, my) = (250.0, 100.0);
        let now = h.view.board_point(mx - r.0, my - r.1);
        assert!((h.view.zoom - 2.0 * v0.zoom).abs() < 1e-9);
        assert!(
            (now.0 - under.0).abs() < 1e-9 && (now.1 - under.1).abs() < 1e-9,
            "{now:?} {under:?}"
        );
        // the view is this viewer's: only the first finger's begun-then-undone stroke went out
        assert!(
            matches!(h.sent.as_slice(), [Out::Begin { .. }, Out::Undo { .. }]),
            "{:?}",
            h.sent
        );
    }

    #[test]
    fn second_finger_turns_the_stroke_into_a_pinch() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.down(&mut h, &ptr(Kind::Touch, 1, 100.0, 100.0));
        assert!(i.cur.is_some());
        let mut b = ptr(Kind::Touch, 2, 300.0, 100.0);
        b.primary = false;
        assert!(i.down(&mut h, &b));
        assert!(i.cur.is_none() && i.pinch.is_some());
        assert!(matches!(h.sent.last(), Some(Out::Undo { id }) if id == "id1"));
        assert!(h.board.live.is_empty());
        // spread to twice the distance: twice the zoom
        i.moved(&mut h, &Ptr { x: 500.0, ..b }, &[]);
        assert!((h.view.zoom - 2.0).abs() < 1e-9, "{}", h.view.zoom);
        // one lift ends the pinch and settles; the other finger then draws nothing
        i.end(&mut h, &b, true);
        assert!(i.pinch.is_none());
        assert_eq!(h.log.iter().filter(|l| *l == "settle").count(), 1);
        // a third finger is ignored
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.down(&mut h, &ptr(Kind::Touch, 1, 0.0, 0.0));
        i.down(
            &mut h,
            &Ptr {
                primary: false,
                ..ptr(Kind::Touch, 2, 50.0, 0.0)
            },
        );
        assert!(!i.down(
            &mut h,
            &Ptr {
                primary: false,
                ..ptr(Kind::Touch, 3, 90.0, 0.0)
            }
        ));
    }

    #[test]
    fn a_resting_hand_is_ignored_once_a_pen_is_seen() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.down(&mut h, &ptr(Kind::Pen, 9, 100.0, 100.0));
        // palm while the pen draws
        assert!(!i.down(&mut h, &ptr(Kind::Touch, 1, 400.0, 400.0)));
        assert!(i.touches.is_empty());
        i.end(&mut h, &ptr(Kind::Pen, 9, 100.0, 100.0), true);
        // within 400ms of the pen
        h.now += 300.0;
        assert!(!i.down(&mut h, &ptr(Kind::Touch, 1, 400.0, 400.0)));
        // later, one finger neither draws nor pans
        h.now += 1000.0;
        assert!(i.down(&mut h, &ptr(Kind::Touch, 1, 400.0, 400.0)));
        assert!(i.cur.is_none() && i.drag.is_none());
    }

    #[test]
    fn pans() {
        // a viewer's finger pans
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.edit = false;
        let x0 = h.view.pan_x;
        i.down(&mut h, &ptr(Kind::Touch, 1, 500.0, 300.0));
        i.moved(&mut h, &ptr(Kind::Touch, 1, 400.0, 300.0), &[]);
        assert!(h.view.pan_x > x0);
        i.end(&mut h, &ptr(Kind::Touch, 1, 400.0, 300.0), true);
        assert_eq!(h.log, ["capture 1", "view false", "settle"]);
        // Space + left button, and the middle button
        for (space, button) in [(true, 0), (false, 1)] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            i.space_down = space;
            i.down(
                &mut h,
                &Ptr {
                    button,
                    ..mouse(10.0, 10.0)
                },
            );
            assert!(i.drag.is_some() && i.cur.is_none());
        }
        // the right button does nothing
        let (mut h, mut i) = (Rec::new(), Input::default());
        assert!(i.down(
            &mut h,
            &Ptr {
                button: 2,
                ..mouse(10.0, 10.0)
            }
        ));
        assert!(i.drag.is_none() && i.cur.is_none() && h.log.is_empty());
    }

    // ---- the eraser and handwriting (A-185) ----

    #[test]
    fn the_eraser_erases_handwriting_only_until_the_viewer_lets_it_into_shapes() {
        use crate::geom::Erase;
        for (all, colour, kind) in [
            (false, ERASER_INK, Erase::Ink),
            (true, ERASER_COLOR, Erase::All),
        ] {
            // the eraser tool, and the eraser end of a pen while the pen tool is on
            for pen_end in [false, true] {
                let (mut h, mut i) = (Rec::new(), Input::default());
                h.pen.erase_all = all;
                h.pen.tool = if pen_end { Tool::Pen } else { Tool::Erase };
                let p = |x: f64, y: f64| {
                    if pen_end {
                        Ptr {
                            button: 5,
                            buttons: 32,
                            ..ptr(Kind::Pen, 4, x, y)
                        }
                    } else {
                        mouse(x, y)
                    }
                };
                i.down(&mut h, &p(100.0, 100.0));
                let live = &h.board.live["id1"];
                assert_eq!(
                    (live.c.as_str(), live.w),
                    (colour, h.view.pen_w(0.004 * ERASER_SCALE))
                );
                i.moved(&mut h, &p(160.0, 130.0), &[]);
                i.end(&mut h, &p(160.0, 130.0), true);
                // which eraser it is goes out in the colour of `b` and `e`, and in nothing else
                let (f, want) = (h.frames(), format!(r#""c":"{colour}""#));
                assert!(
                    f[0].starts_with(r#"{"t":"b""#) && f[0].contains(&want),
                    "{f:?}"
                );
                let e = f.last().unwrap();
                assert!(
                    e.starts_with(r#"{"t":"e""#) && e.contains(&want) && !e.contains(r#""sh""#),
                    "{f:?}"
                );
                let done = h.board.strokes.last().unwrap();
                assert_eq!(
                    (done.eraser(), done.c.as_str()),
                    (Some(kind), colour),
                    "into shapes {all}, pen end {pen_end}"
                );
                assert_eq!(
                    h.pen.color.as_deref(),
                    Some("#111111"),
                    "the pen keeps its own colour"
                );
            }
        }
    }

    #[test]
    fn the_bucket_never_fills_handwriting() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        // a closed loop drawn by hand: it looks like a box, and it is still handwriting
        let p = at(&h, x, y);
        i.down(&mut h, &p);
        for (cx, cy) in [(x + 0.1, y), (x + 0.1, y + 0.1), (x, y + 0.1), (x, y)] {
            let p = at(&h, cx, cy);
            i.moved(&mut h, &p, &[]);
        }
        i.end(&mut h, &p, true);
        let ring = h.board.strokes.last().unwrap().clone();
        assert!(ring.is_ink() && ring.pts.len() == 5 * 3, "{:?}", ring.pts);
        let (sent, before) = (h.sent.len(), h.board.strokes.clone());
        h.pen.tool = Tool::Bucket;
        h.pen.color = Some("#e53935".into());
        // inside the loop, and right on its line
        for (bx, by) in [(x + 0.05, y + 0.05), (x + 0.05, y)] {
            let p = at(&h, bx, by);
            i.down(&mut h, &p);
            i.end(&mut h, &p, true);
        }
        assert_eq!(h.sent.len(), sent, "{:?}", h.frames());
        assert_eq!(h.board.strokes, before);
    }

    #[test]
    fn handwriting_goes_where_the_pen_goes_and_is_never_tied_to_a_shape() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.snap = true;
        let s = h.view.grid_step();
        let on = |v: f64| ((v / s).round() * s - v).abs() < 1e-4;
        let near = |a: f64, b: f64| (a - b).abs() < 2e-5;
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 4.0 * s, y + 3.0 * s));
        let b = h.board.strokes.last().unwrap().clone();
        assert!(
            on(b.pts[0]) && on(b.pts[1]),
            "the box is on the grid: {:?}",
            b.pts
        );
        let sent = h.sent.len();
        // the pen, from a point on the box's left edge to a point outside it, both off the grid
        h.pen.tool = Tool::Pen;
        let (from, to) = (
            (b.pts[0], b.pts[1] + 0.37 * s),
            (b.pts[0] - 2.31 * s, b.pts[1] + 5.43 * s),
        );
        drag(&mut h, &mut i, from, to);
        let w = h.board.strokes.last().unwrap().clone();
        let n = w.pts.len();
        assert!(
            near(w.pts[0], from.0)
                && near(w.pts[1], from.1)
                && near(w.pts[n - 3], to.0)
                && near(w.pts[n - 2], to.1),
            "{:?}",
            w.pts
        );
        assert!(
            !on(w.pts[1]) && !on(w.pts[n - 3]) && !on(w.pts[n - 2]),
            "nothing snapped: {:?}",
            w.pts
        );
        assert_eq!(
            (w.sh.clone(), w.st.clone(), w.txt.clone()),
            (None, Style::default(), None),
            "no shape, no anchor, no group"
        );
        // on the wire it is a stroke and nothing more
        let f = h.frames()[sent..].to_vec();
        assert!(
            f.last().unwrap().starts_with(r#"{"t":"e""#)
                && f.iter().all(|m| !m.contains(r#""sh""#)),
            "{f:?}"
        );
        // and the box is as it was
        assert_eq!(h.board.get(&b.id), Some(&b));
    }

    #[test]
    fn a_selection_of_handwriting_moves_freely_and_a_shape_in_it_still_lands_on_the_grid() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.snap = true;
        let s = h.view.grid_step();
        let on = |v: f64| ((v / s).round() * s - v).abs() < 1e-4;
        let near = |a: f64, b: f64| (a - b).abs() < 2e-5;
        let (x, y) = mid(&h);
        // handwriting, off the grid
        let (hx, hy) = (x + 0.37 * s, y + 0.41 * s);
        drag(&mut h, &mut i, (hx, hy), (hx + 2.0 * s, hy + s));
        let w = h.board.strokes.last().unwrap().clone();
        // taken by its middle with the select tool, it goes exactly as far as the pointer does
        h.pen.tool = Tool::Select;
        let (gx, gy, dx, dy) = (hx + s, hy + 0.5 * s, 1.29 * s, 2.63 * s);
        drag(&mut h, &mut i, (gx, gy), (gx + dx, gy + dy));
        let w2 = h.board.strokes.last().unwrap().clone();
        assert!(w2.id != w.id && w2.is_ink(), "{w2:?}");
        assert!(
            near(w2.pts[0] - w.pts[0], dx) && near(w2.pts[1] - w.pts[1], dy),
            "moved freely: {:?} to {:?}",
            w.pts,
            w2.pts
        );
        assert!(
            !on(w2.pts[0]) && !on(w2.pts[1]),
            "and not onto the grid: {:?}",
            w2.pts
        );
        // a box beside it, placed on the grid; one marquee takes both
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(
            &mut h,
            &mut i,
            (x + 8.0 * s, y),
            (x + 11.0 * s, y + 2.0 * s),
        );
        let b = h.board.strokes.last().unwrap().clone();
        assert!(on(b.pts[0]) && on(b.pts[1]), "{:?}", b.pts);
        h.pen.tool = Tool::Select;
        h.now += 1000.0;
        drag(
            &mut h,
            &mut i,
            (x - 2.0 * s, y - 2.0 * s),
            (x + 13.0 * s, y + 7.0 * s),
        );
        assert_eq!(
            i.sel.len(),
            2,
            "the marquee holds the handwriting and the box"
        );
        // dragged by the box, off the grid: the box's corner lands on the grid, where before the
        // corner of the whole selection did, and the handwriting keeps its place beside the box
        h.now += 1000.0;
        let (gx, gy) = (b.pts[0] + 1.5 * s, b.pts[1] + s);
        drag(&mut h, &mut i, (gx, gy), (gx - 2.37 * s, gy + 1.21 * s));
        let b2 = h
            .board
            .strokes
            .iter()
            .find(|t| t.sh.is_some())
            .unwrap()
            .clone();
        let w3 = h.board.strokes.iter().find(|t| t.is_ink()).unwrap().clone();
        assert!(b2.id != b.id && w3.id != w2.id, "both moved");
        assert!(
            on(b2.pts[0]) && on(b2.pts[1]) && (b2.pts[0] - b.pts[0]).abs() > s,
            "the box moved on the grid: {:?}",
            b2.pts
        );
        assert!(
            near(w3.pts[0] - b2.pts[0], w2.pts[0] - b.pts[0])
                && near(w3.pts[1] - b2.pts[1], w2.pts[1] - b.pts[1]),
            "side by side as before"
        );
    }

    #[test]
    fn the_select_tool_never_picks_an_eraser_stroke_and_a_white_shape_is_a_shape() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        let rub = |id: &str, c: &str, y: f64| Item {
            id: id.into(),
            l: Some(1),
            c: c.into(),
            w: 0.024,
            pts: vec![x, y, 0.5, x + 0.1, y, 0.5],
            ..Item::default()
        };
        h.board.insert(rub("r1", ERASER_INK, y));
        h.board.insert(rub("r2", "#FFFFFF", y + 0.1)); // an old board's eraser, in another client's spelling
        h.pen.tool = Tool::Select;
        click(&mut h, &mut i, x + 0.05, y, false);
        click(&mut h, &mut i, x + 0.05, y + 0.1, false);
        assert!(i.sel.is_empty(), "a click on either picks nothing");
        h.now += 1000.0;
        drag(&mut h, &mut i, (x - 0.05, y - 0.05), (x + 0.2, y + 0.2));
        assert!(i.sel.is_empty(), "nor does a marquee around both");
        i.key(&mut h, Key::Delete);
        assert!(h.sent.is_empty() && h.board.has("r1") && h.board.has("r2"));
        // white is a colour like any other on a shape, so a white box is picked
        h.board.insert(Item {
            id: "box".into(),
            l: Some(1),
            c: "#ffffff".into(),
            w: 0.004,
            pts: vec![x + 0.3, y, 0.5, x + 0.4, y + 0.1, 0.5],
            sh: Some(Shape::Box {
                kind: BoxKind::Rect,
                fill: false,
                n: "n1".into(),
            }),
            ..Item::default()
        });
        click(&mut h, &mut i, x + 0.35, y + 0.05, false);
        assert_eq!(i.sel, ["box"]);
    }

    #[test]
    fn eraser_and_ping() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.down(
            &mut h,
            &Ptr {
                button: 5,
                ..ptr(Kind::Pen, 4, 10.0, 10.0)
            },
        );
        assert_eq!(h.board.live["id1"].c, ERASER_INK);
        assert_eq!(h.board.live["id1"].w, h.view.pen_w(0.004 * ERASER_SCALE));
        // ping: drawn here only, sent whole at the end, and the tool stays
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.tool = Tool::Ping;
        i.down(&mut h, &mouse(10.0, 10.0));
        assert_eq!(h.board.live["id1"].c, "#abcdef");
        i.moved(&mut h, &mouse(60.0, 60.0), &[]);
        i.end(&mut h, &mouse(60.0, 60.0), true);
        assert!(h.sent.is_empty());
        assert_eq!(h.log[h.log.len() - 2..], ["redraw_live", "ping 6 false"]);
        assert_eq!(h.pen.tool, Tool::Ping);
    }

    /// A-323: the glowing stroke stays in hand. Two strokes with a tablet pen are two pings,
    /// neither is kept as ink, and the tool is still the ping.
    #[test]
    fn ping_stays_the_tool_after_a_stroke() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.tool = Tool::Ping;
        for n in 1..=2 {
            i.down(&mut h, &ptr(Kind::Pen, 4, 10.0, 10.0));
            i.moved(&mut h, &ptr(Kind::Pen, 4, 60.0, 60.0), &[]);
            i.end(&mut h, &ptr(Kind::Pen, 4, 60.0, 60.0), true);
            assert_eq!(h.pen.tool, Tool::Ping, "after stroke {n}");
            let pings = h.log.iter().filter(|l| l.starts_with("ping ")).count();
            assert_eq!(pings, n);
        }
        assert!(h.sent.is_empty());
        assert!(h.board.live.is_empty());
        assert!(!h.log.iter().any(|l| l.starts_with("insert ")));
    }

    #[test]
    fn hidden_page_ends_the_stroke() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.down(&mut h, &mouse(10.0, 10.0));
        i.moved(&mut h, &mouse(60.0, 60.0), &[]);
        i.hidden(&mut h);
        assert!(i.cur.is_none() && h.board.has("id1"));
        assert_eq!(h.log.last().unwrap(), "settle");
        // a lost capture after the lift is harmless
        i.end(&mut h, &mouse(60.0, 60.0), false);
    }

    #[test]
    fn text_new_edit_and_cancel() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.tool = Tool::Text;
        i.down(&mut h, &mouse(200.0, 200.0));
        assert_eq!(i.text_tap, Some(1));
        i.end(&mut h, &mouse(200.0, 200.0), true);
        let ed = i.editor.clone().unwrap();
        assert_eq!(ed.w, 0.004 * TEXT_SCALE);
        h.text = "hi\tthere\u{7}\n\n \u{feff}".into();
        // a tap elsewhere finishes it
        assert!(i.down(&mut h, &mouse(900.0, 600.0)));
        assert!(i.editor.is_none());
        let Some(Out::Stroke { id, txt, pts, .. }) = h.sent.last().cloned() else {
            panic!("{:?}", h.sent)
        };
        assert_eq!(txt.as_deref(), Some("hi there"));
        assert_eq!(pts, [r5(ed.x), r5(ed.y), 0.5]);
        assert_eq!(h.mine, [id.as_str()]);
        // tap on it: edit it, off the board meanwhile
        i.end(&mut h, &mouse(900.0, 600.0), true); // the finishing tap's lift places nothing
        assert!(i.editor.is_none());
        i.down(&mut h, &mouse(200.0, 200.0));
        i.end(&mut h, &mouse(200.0, 200.0), true);
        assert!(i.editor.as_ref().unwrap().old.is_some());
        assert!(!h.board.has(&id));
        assert_eq!(h.text, "hi there");
        // unchanged: put back, nothing sent
        let n = h.sent.len();
        i.close_editor(&mut h, true);
        assert!(h.board.has(&id) && h.sent.len() == n);
        // changed offline: the old one is queued as an undo, the new one waits in pending
        i.down(&mut h, &mouse(200.0, 200.0));
        i.end(&mut h, &mouse(200.0, 200.0), true);
        h.net.online = false;
        h.text = "bye".into();
        i.close_editor(&mut h, true);
        assert_eq!(h.board.undo_queue, [id.as_str()]);
        assert_eq!(h.sent.len(), n);
        assert_eq!(h.board.pending.len(), 1);
        assert_eq!(h.board.pending[0].txt.as_deref(), Some("bye"));
        // undo while typing cancels the box
        i.down(&mut h, &mouse(900.0, 100.0));
        i.end(&mut h, &mouse(900.0, 100.0), true);
        h.text = "never".into();
        i.undo(&mut h);
        assert!(i.editor.is_none());
        assert!(h
            .board
            .strokes
            .iter()
            .all(|s| s.txt.as_deref() != Some("never")));
    }

    #[test]
    fn hidden_and_others_text_is_not_edited() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.tool = Tool::Text;
        let (x, y) = h.view.board_point(200.0, 200.0);
        for (id, l) in [("other", 2), ("mine", 1)] {
            h.board.insert(Item {
                id: id.into(),
                l: Some(l),
                q: Some(1.0),
                c: "#111111".into(),
                w: 0.02,
                pts: vec![x - 0.001, y - 0.001, 0.5],
                txt: Some("t".into()),
                sh: None,
                st: Default::default(),
            });
        }
        h.hidden = vec![1];
        i.down(&mut h, &mouse(200.0, 200.0));
        i.end(&mut h, &mouse(200.0, 200.0), true);
        assert!(i.editor.as_ref().unwrap().old.is_none());
        i.close_editor(&mut h, false);
        h.hidden.clear();
        i.down(&mut h, &mouse(200.0, 200.0));
        i.end(&mut h, &mouse(200.0, 200.0), true);
        assert_eq!(i.editor.as_ref().unwrap().old.as_ref().unwrap().id, "mine");
    }

    #[test]
    fn a_short_text_item_opens_without_a_panic() {
        // council pass 2 G6: a text item with one number, as damaged storage can hold
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.tool = Tool::Text;
        let (x, _) = h.view.board_point(200.0, 200.0);
        h.board.insert(Item {
            id: "short".into(),
            l: Some(1),
            q: Some(1.0),
            c: "#111111".into(),
            w: 10.0,
            pts: vec![x - 0.001],
            txt: Some("t".into()),
            sh: None,
            st: Default::default(),
        });
        i.down(&mut h, &mouse(200.0, 200.0));
        i.end(&mut h, &mouse(200.0, 200.0), true);
        let ed = i.editor.as_ref().unwrap();
        assert_eq!(ed.old.as_ref().unwrap().id, "short");
        assert_eq!((ed.x, ed.y), (x - 0.001, 0.0));
    }

    #[test]
    fn undo_skips_gone_items() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        for x in [100.0, 300.0] {
            i.down(&mut h, &mouse(x, 100.0));
            i.moved(&mut h, &mouse(x + 50.0, 120.0), &[]);
            i.end(&mut h, &mouse(x + 50.0, 120.0), true);
        }
        h.board.remove("id2"); // refused, or its layer deleted
        h.sent.clear();
        i.undo(&mut h);
        assert_eq!(h.frames(), [r#"{"t":"u","id":"id1"}"#]);
        assert!(h.mine.is_empty() && !h.board.has("id1"));
        // offline queues it; a private board does not
        for local in [false, true] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            h.net = Net {
                online: false,
                ready: false,
                local,
            };
            i.down(&mut h, &mouse(100.0, 100.0));
            i.moved(&mut h, &mouse(150.0, 120.0), &[]);
            i.end(&mut h, &mouse(150.0, 120.0), true);
            i.undo(&mut h);
            assert_eq!(h.board.undo_queue.len(), if local { 0 } else { 1 });
            assert_eq!(h.log.last().unwrap(), "save_local");
        }
        // a viewer cannot undo
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.edit = false;
        h.mine.push("x".into());
        i.undo(&mut h);
        assert_eq!(h.mine.len(), 1);
    }

    #[test]
    fn keys() {
        assert_eq!(key("z", true, false, false, false, false), Key::Undo);
        assert_eq!(key("Z", false, true, false, false, false), Key::Undo);
        assert_eq!(key("z", true, false, true, false, false), Key::Redo);
        assert_eq!(key("Z", false, true, true, false, false), Key::Redo);
        assert_eq!(key("y", true, false, false, false, false), Key::Redo);
        assert_eq!(key("y", true, false, false, false, true), Key::None);
        assert_eq!(key("z", true, false, false, false, true), Key::None);
        assert_eq!(
            key("Escape", false, false, false, false, true),
            Key::ClosePanel
        );
        assert_eq!(
            key("+", false, false, false, false, false),
            Key::ZoomStep(1.5)
        );
        assert_eq!(
            key("=", false, false, false, false, false),
            Key::ZoomStep(1.5)
        );
        assert_eq!(
            key("-", false, false, false, false, false),
            Key::ZoomStep(1.0 / 1.5)
        );
        assert_eq!(key("0", false, false, false, false, false), Key::ZoomHome);
        assert_eq!(
            key("ArrowUp", false, false, false, false, false),
            Key::Arrow(0.0, -1.0, false)
        );
        assert_eq!(key("0", true, false, false, false, false), Key::None);
        assert_eq!(key("0", false, false, false, false, true), Key::None);
        assert_eq!(key(" ", false, false, false, false, false), Key::Space);
        assert!(Key::Space.prevents() && Key::Undo.prevents() && !Key::ZoomHome.prevents());
        assert_eq!(key("g", true, false, false, false, false), Key::Group);
        assert_eq!(key("G", false, true, true, false, false), Key::Ungroup);
        assert_eq!(key("g", true, false, false, false, true), Key::None);
        assert_eq!(
            key("Delete", false, false, false, false, false),
            Key::Delete
        );
        assert_eq!(
            key("Backspace", false, false, false, false, false),
            Key::Delete
        );
        assert_eq!(
            key("Backspace", false, false, false, false, true),
            Key::None
        );
        assert!(Key::Group.prevents() && Key::Ungroup.prevents() && !Key::Delete.prevents());
        assert_eq!(editor_key("Enter", false, false), Some(true));
        assert_eq!(editor_key("Enter", true, false), None);
        assert_eq!(editor_key("Enter", false, true), None);
        assert_eq!(editor_key("Escape", false, false), Some(true));
        let mut i = Input::default();
        let mut h = Rec::new();
        i.key(&mut h, Key::Space);
        assert!(i.space_down);
        i.space_up();
        assert!(!i.space_down);
    }

    #[test]
    fn wheel_and_gesture() {
        let (mut h, i) = (Rec::new(), Input::default());
        i.wheel(
            &mut h,
            &Wheel {
                dy: 500.0,
                zoom_key: true,
                cx: 650.0,
                cy: 400.0,
                ..Wheel::default()
            },
        ); // capped at 30
        assert_eq!(h.log, [format!("zoom_at {:.4} false", (-0.3f64).exp())]);
        let y0 = h.view.pan_y;
        h.view.set(2.0, h.view.pan_x, h.view.pan_y);
        let y1 = h.view.pan_y;
        i.wheel(
            &mut h,
            &Wheel {
                dy: 3.0,
                line: true,
                ..Wheel::default()
            },
        ); // 3 lines = 48 px
        assert!(
            (h.view.pan_y - (y1 + 48.0 / (h.view.bw * 2.0))).abs() < 1e-12,
            "{y0} {y1} {}",
            h.view.pan_y
        );
        // gesture: ignored while fingers are down or right after a touch
        let (mut h, mut i) = (Rec::new(), Input::default());
        i.gesture_start(&h);
        i.gesture_change(&mut h, f64::NAN, 0.0, 0.0);
        i.gesture_change(&mut h, 0.0, 0.0, 0.0);
        i.down(&mut h, &ptr(Kind::Touch, 1, 0.0, 0.0));
        i.end(&mut h, &ptr(Kind::Touch, 1, 0.0, 0.0), true);
        h.log.clear();
        i.gesture_change(&mut h, 2.0, 0.0, 0.0);
        assert!(h.log.is_empty());
        h.now += 1000.0;
        i.gesture_change(&mut h, 2.0, 0.0, 0.0);
        assert_eq!(h.log, ["zoom_at 2.0000 false"]);
    }

    #[test]
    fn text_cleaning_is_javascripts() {
        assert_eq!(clean_text("a\tb"), "a b");
        assert_eq!(clean_text("a\u{0}\u{1b}\u{7f}b\r"), "ab");
        // U+0085 is not white space to JavaScript, U+FEFF is
        assert_eq!(clean_text("x\u{85}"), "x\u{85}");
        assert_eq!(clean_text("x \u{3000}\u{feff}\n\n"), "x");
        let many = (0..30)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(clean_text(&many).lines().count(), MAX_LINES);
        assert_eq!(js_trim("\u{feff} \u{a0}"), "");
        assert_eq!(js_trim("\u{85}"), "\u{85}");
    }

    #[test]
    fn bold_and_italic_style_the_text_box_my_selection_or_the_next_text() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        // in the text box: Ctrl+B flips it, and the saved item carries sh b
        i.open_editor(&mut h, x, y, None);
        h.text = "hi".into();
        i.key(&mut h, key("b", true, false, false, false, false));
        assert!(i.editor.as_ref().unwrap().b && h.log.last().unwrap() == "editor_style true false");
        i.close_editor(&mut h, true);
        let Some(Out::Stroke { id, st, .. }) = h.sent.last().cloned() else {
            panic!("{:?}", h.sent)
        };
        assert!(st.b && !st.i);
        assert!(
            h.sent
                .last()
                .unwrap()
                .frame()
                .contains(r#""sh":{"k":"text","b":true}"#),
            "{}",
            h.sent.last().unwrap().frame()
        );
        assert!(!h.pen.style.b, "the box's style is not the next text's");
        // selected: italic goes on as ONE edit (an x), bold kept, one undo step
        i.sel = vec![id.clone()];
        let (n, steps) = (h.sent.len(), i.steps.len());
        i.text_style(&mut h, false);
        assert_eq!(h.sent.len(), n + 1);
        let Some(Out::Batch(parts)) = h.sent.last().cloned() else {
            panic!("{:?}", h.sent.last())
        };
        assert!(
            matches!(&parts[..], [Out::Undo { id: u }, Out::Stroke { st, txt: Some(t), .. }] if *u == id && st.b && st.i && t == "hi")
        );
        assert_eq!(i.steps.len(), steps + 1);
        assert_eq!(i.sel.len(), 1);
        assert_ne!(i.sel[0], id);
        // nothing open or selected: it sets the next text's style
        i.sel.clear();
        i.text_style(&mut h, true);
        assert!(h.pen.style.b && !h.pen.style.i);
        i.open_editor(&mut h, x + 0.1, y, None);
        assert!(i.editor.as_ref().unwrap().b);
        // the keys
        assert_eq!(key("I", false, true, false, false, false), Key::Italic);
        assert_eq!(key("b", true, false, true, false, false), Key::None);
        assert_eq!(key("b", true, false, false, false, true), Key::None);
        assert!(Key::Bold.prevents());
    }

    #[test]
    fn editor_box_matches_place_editor() {
        let mut v = View::default();
        v.layout(1300.0, 800.0, 1.0);
        let ed = Editor {
            x: 0.5,
            y: 0.1,
            c: "#111111".into(),
            w: 0.02,
            b: false,
            i: false,
            old: None,
            label: None,
        };
        let (l, t, px, w) = editor_box(&ed, &v);
        let k = v.bw * v.zoom;
        assert_eq!(
            (l, t, px),
            ((0.5 - v.pan_x) * k, (0.1 - v.pan_y) * k, 0.02 * k)
        );
        assert_eq!(w, 60f64.max((2.0 - v.pan_x) * k - l - 2.0));
    }

    // ---- shapes and lines (A-166) ----

    /// The pointer at board point `(bx, by)`.
    fn at(h: &Rec, bx: f64, by: f64) -> Ptr {
        let v = &h.view;
        let k = v.bw * v.zoom;
        mouse((bx - v.pan_x) * k, (by - v.pan_y) * k)
    }

    fn drag(h: &mut Rec, i: &mut Input, from: (f64, f64), to: (f64, f64)) {
        let p = at(h, from.0, from.1);
        i.down(h, &p);
        let p = at(h, (from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
        i.moved(h, &p, &[]);
        let p = at(h, to.0, to.1);
        i.moved(h, &p, &[]);
        i.end(h, &p, true);
    }

    fn sh_of(o: &Out) -> Option<Shape> {
        match o {
            Out::Stroke { sh, .. } => sh.clone(),
            _ => None,
        }
    }

    /// A board point well inside the visible paper.
    fn mid(h: &Rec) -> (f64, f64) {
        let v = &h.view;
        (
            v.pan_x + v.vis_w(v.zoom) / 2.0,
            v.pan_y + v.vis_h(v.zoom) / 2.0,
        )
    }

    /// Three of my rectangles in a row, and a line from the first to the second.
    fn three_boxes_and_a_line(h: &mut Rec, i: &mut Input) -> (f64, f64) {
        let (x, y) = mid(h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        for k in 0..3 {
            let x0 = x + 0.2 * k as f64;
            drag(h, i, (x0, y), (x0 + 0.1, y + 0.1));
        }
        h.pen.tool = Tool::Line;
        drag(h, i, (x + 0.05, y + 0.05), (x + 0.25, y + 0.05));
        assert_eq!(h.mine.len(), 4);
        h.pen.tool = Tool::Select;
        (x, y)
    }

    /// A select-tool click at board point `(x, y)`, later than any earlier one.
    fn click(h: &mut Rec, i: &mut Input, x: f64, y: f64, shift: bool) {
        h.now += 1000.0;
        let p = Ptr {
            shift,
            ..at(h, x, y)
        };
        i.down(h, &p);
        i.end(h, &p, true);
    }

    fn batch(o: &Out) -> Vec<Out> {
        match o {
            Out::Batch(a) => a.clone(),
            o => panic!("not one x: {}", o.frame()),
        }
    }

    fn line_bends(h: &Rec) -> Vec<(f64, f64)> {
        match h.board.strokes.last().and_then(|s| s.sh.clone()) {
            Some(Shape::Line { bends, .. }) => bends,
            o => panic!("not a line: {o:?}"),
        }
    }

    fn a_selected_straight_line(h: &mut Rec, i: &mut Input, len: f64) -> (f64, f64) {
        let (x, y) = mid(h);
        h.pen.tool = Tool::Line;
        drag(h, i, (x, y), (x + len, y));
        h.pen.tool = Tool::Select;
        click(h, i, x + 0.01, y, false);
        assert_eq!(i.sel.len(), 1, "the first click selects the line");
        assert!(line_bends(h).is_empty());
        (x, y)
    }

    /// A-251: a click on the selected line adds a node there; dragging its handle moves it;
    /// picking it and pressing Delete takes it out again, and the line is straight.
    #[test]
    fn a_click_adds_a_bend_node_a_drag_moves_it_and_delete_removes_it() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        click(&mut h, &mut i, x + 0.13, y, false);
        let b = line_bends(&h);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!((b[0].0 - (x + 0.13)).abs() < 1e-3);
        drag(&mut h, &mut i, (x + 0.13, y), (x + 0.13, y + 0.1));
        let b = line_bends(&h);
        assert_eq!(b.len(), 1);
        assert!((b[0].1 - (y + 0.1)).abs() < 1e-3, "{b:?}");
        click(&mut h, &mut i, x + 0.13, y + 0.1, false);
        assert_eq!(line_bends(&h).len(), 1, "picking a node changes nothing");
        i.key(&mut h, Key::Delete);
        assert!(
            line_bends(&h).is_empty(),
            "Delete took the node, not the line"
        );
        assert_eq!(i.sel.len(), 1);
    }

    /// v0.5.7: Delete right after a drag still takes the node out, not the whole line (the drag
    /// gives the line a new id; the picked node followed the old one).
    #[test]
    fn delete_after_dragging_a_bend_node_takes_the_node_not_the_line() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        click(&mut h, &mut i, x + 0.13, y, false);
        assert_eq!(line_bends(&h).len(), 1);
        drag(&mut h, &mut i, (x + 0.13, y), (x + 0.13, y + 0.1));
        i.key(&mut h, Key::Delete);
        assert!(line_bends(&h).is_empty(), "the node went, the line stays");
        assert_eq!(i.sel.len(), 1);
    }

    /// v0.5.7: a bend node may sit anywhere on the board (x -1..2), not only on the middle page.
    #[test]
    fn a_bend_node_can_be_dragged_past_the_middle_page() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        click(&mut h, &mut i, x + 0.13, y, false);
        drag(&mut h, &mut i, (x + 0.13, y), (1.5, y));
        let b = line_bends(&h);
        assert!(b[0].0 > 1.2, "{b:?}");
    }

    /// A-251: a double-click on a node removes it.
    #[test]
    fn a_double_click_on_a_bend_node_removes_it() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        click(&mut h, &mut i, x + 0.13, y, false);
        assert_eq!(line_bends(&h).len(), 1);
        h.now += 1000.0;
        for _ in 0..2 {
            let p = at(&h, x + 0.13, y);
            i.down(&mut h, &p);
            i.end(&mut h, &p, true);
            h.now += 100.0;
        }
        assert!(line_bends(&h).is_empty());
    }

    /// A-251: at most 16 nodes; a click on a full line adds nothing.
    #[test]
    fn a_line_takes_at_most_sixteen_bend_nodes() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.9);
        for k in 0..20 {
            click(&mut h, &mut i, x + 0.04 + 0.04 * k as f64, y, false);
        }
        assert_eq!(line_bends(&h).len(), shape::MAX_BENDS);
    }

    /// A-251: a drag on the selected line still moves the whole line, with no node added.
    #[test]
    fn dragging_the_selected_line_moves_it_and_adds_no_node() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        drag(&mut h, &mut i, (x + 0.13, y), (x + 0.13, y + 0.1));
        assert!(line_bends(&h).is_empty());
        let l = h.board.strokes.last().unwrap();
        assert!((l.pts[1] - (y + 0.1)).abs() < 1e-3, "{:?}", l.pts);
    }

    /// A-292: the three boxes and the line, all selected by a marquee.
    fn a_selected_group(h: &mut Rec, i: &mut Input) -> (f64, f64) {
        let (x, y) = three_boxes_and_a_line(h, i);
        drag(h, i, (x - 0.05, y - 0.05), (x + 0.55, y + 0.2));
        assert_eq!(i.sel.len(), 4);
        h.now += 1000.0;
        (x, y)
    }

    fn left_of(h: &Rec) -> f64 {
        h.board
            .strokes
            .iter()
            .filter(|s| s.sh.as_ref().is_some_and(|sh| sh.node().is_some()))
            .map(|s| s.pts[0])
            .fold(f64::MAX, f64::min)
    }

    /// A-292: a mouse drag by one item moves every selected item (connector too), one undo.
    #[test]
    fn a_mouse_drag_by_one_item_moves_the_whole_selection_in_one_edit() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_group(&mut h, &mut i);
        let l0 = left_of(&h);
        let sent = h.sent.len();
        drag(&mut h, &mut i, (x + 0.02, y + 0.02), (x + 0.12, y + 0.02));
        assert_eq!(h.sent.len(), sent + 1, "one batch");
        assert!((left_of(&h) - l0 - 0.1).abs() < 1e-3);
        assert_eq!(i.sel.len(), 4);
        i.undo(&mut h);
        assert!((left_of(&h) - l0).abs() < 1e-3, "one undo puts it back");
    }

    /// A-292: a press on the blank paper between the items of a selection moves it too.
    #[test]
    fn a_drag_from_the_gap_inside_a_selection_moves_it_and_keeps_it() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_group(&mut h, &mut i);
        let l0 = left_of(&h);
        let (gx, gy) = (x + 0.35, y + 0.02);
        assert!(
            Input::pick(&mut h, gx, gy).is_none(),
            "blank: {gx} {gy} {x} {y}"
        );
        drag(&mut h, &mut i, (gx, gy), (gx + 0.1, gy));
        assert!((left_of(&h) - l0 - 0.1).abs() < 1e-3);
        assert_eq!(i.sel.len(), 4, "still selected");
    }

    /// A-292: a finger drags the selection too, once it has travelled past the tap slop.
    #[test]
    fn a_touch_drag_moves_the_whole_selection() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_group(&mut h, &mut i);
        let l0 = left_of(&h);
        let t = |h: &Rec, bx: f64, by: f64| Ptr {
            kind: Kind::Touch,
            ..at(h, bx, by)
        };
        let p = t(&h, x + 0.02, y + 0.02);
        assert!(i.down(&mut h, &p));
        for k in 1..=5 {
            let p = t(&h, x + 0.02 + 0.02 * f64::from(k), y + 0.02);
            i.moved(&mut h, &p, &[]);
        }
        let p = t(&h, x + 0.12, y + 0.02);
        i.end(&mut h, &p, true);
        assert!(
            (left_of(&h) - l0 - 0.1).abs() < 1e-3,
            "{}",
            left_of(&h) - l0
        );
        assert_eq!(i.sel.len(), 4);
    }

    /// A-292: arrows nudge a selection (Shift further), as one edit and one undo, and never
    /// change the zoom; with nothing selected they are not taken (page navigation).
    #[test]
    fn arrow_keys_nudge_a_selection_and_never_zoom() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        assert!(
            !i.nudge(&mut h, 1.0, 0.0, false),
            "nothing selected: not taken"
        );
        let (_x, y) = a_selected_group(&mut h, &mut i);
        let zoom = h.view.zoom;
        let (l0, px) = (left_of(&h), 1.0 / (h.view.bw * h.view.zoom));
        let sent = h.sent.len();
        assert!(i.nudge(&mut h, 1.0, 0.0, false));
        assert_eq!(h.sent.len(), sent + 1, "one batch");
        assert!(
            (left_of(&h) - l0 - 5.0 * px).abs() < 2e-5,
            "5 px, to the wire's rounding"
        );
        assert!(i.nudge(&mut h, 0.0, 1.0, true));
        let line = h
            .board
            .strokes
            .iter()
            .find(|s| s.sh.as_ref().is_some_and(Shape::is_line));
        assert!(
            line.is_some_and(|l| l.pts[1] > y),
            "the connector went with it"
        );
        assert_eq!(i.sel.len(), 4);
        assert_eq!(h.view.zoom, zoom, "zoom untouched");
        i.undo(&mut h);
        i.undo(&mut h);
        assert!((left_of(&h) - l0).abs() < 2e-5);
        assert_eq!(
            key("ArrowLeft", false, false, true, false, false),
            Key::Arrow(-1.0, 0.0, true)
        );
    }

    #[test]
    fn a_marquee_moves_three_shapes_and_their_connector_as_one_x_and_one_undo() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        let line = h.mine[3].clone();
        let before: Vec<Item> = h.board.strokes.clone();
        drag(&mut h, &mut i, (x - 0.05, y - 0.05), (x + 0.55, y + 0.2));
        assert_eq!(i.sel.len(), 4, "the marquee holds all four");
        assert!(
            h.over.as_ref().is_some_and(|o| o.sel.is_some()),
            "the selection shows its box"
        );
        let sent = h.sent.len();
        // drag the first box down: everything selected goes with it, in ONE x
        let p = at(&h, x + 0.02, y + 0.02);
        i.down(&mut h, &p);
        let p = at(&h, x + 0.02, y + 0.12);
        i.moved(&mut h, &p, &[]);
        assert_eq!(
            h.over.as_ref().map(|o| o.ghosts.len()),
            Some(4),
            "ghosts of three boxes and the line"
        );
        i.end(&mut h, &p, true);
        assert_eq!(h.sent.len(), sent + 1);
        let parts = batch(&h.sent[sent]);
        assert_eq!(parts.len(), 8);
        assert!(
            parts[..4].iter().all(|p| matches!(p, Out::Undo { .. }))
                && parts[4..].iter().all(|p| matches!(p, Out::Stroke { .. }))
        );
        for b in &before {
            assert!(!h.board.has(&b.id));
        }
        let names: Vec<Option<String>> = h
            .board
            .strokes
            .iter()
            .map(|s| s.sh.as_ref().and_then(|sh| sh.node().map(String::from)))
            .collect();
        let old_names: Vec<Option<String>> = before
            .iter()
            .map(|s| s.sh.as_ref().and_then(|sh| sh.node().map(String::from)))
            .collect();
        assert_eq!(
            names, old_names,
            "boxes keep their names, so the connector follows"
        );
        let moved_line = h
            .board
            .strokes
            .iter()
            .find(|s| s.sh.as_ref().is_some_and(Shape::is_line))
            .unwrap()
            .id
            .clone();
        let seg = h.scene().seg(&moved_line).unwrap().clone();
        assert!(
            (seg.p[1] - (y + 0.15)).abs() < 0.02,
            "the line moved down with the boxes: {:?}",
            seg.p
        );
        assert_eq!(i.sel.len(), 4, "the moved items stay selected");
        // ONE undo puts all four back where they were
        i.undo(&mut h);
        assert_eq!(h.sent.len(), sent + 2);
        assert_eq!(batch(&h.sent[sent + 1]).len(), 8);
        let pos: Vec<Vec<f64>> = h.board.strokes.iter().map(|s| s.pts.clone()).collect();
        let was: Vec<Vec<f64>> = before.iter().map(|s| s.pts.clone()).collect();
        assert_eq!(pos, was);
        assert!(i.sel.is_empty());
        // the next undo takes away the line, under the id it came back with
        assert!(!h.mine.contains(&line));
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 3);
        assert!(!h
            .board
            .strokes
            .iter()
            .any(|s| s.sh.as_ref().is_some_and(Shape::is_line)));
    }

    #[test]
    fn double_click_on_a_box_opens_its_text_box() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        let a = (x + 0.02, y + 0.09);
        click(&mut h, &mut i, a.0, a.1, false);
        assert!(i.editor.is_none(), "one click only selects");
        let p = at(&h, a.0, a.1);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        let ed = i
            .editor
            .clone()
            .expect("the second click opens the text box");
        assert!(ed.old.is_none());
        assert_eq!(i.sel.len(), 1, "the box stays selected");
    }

    #[test]
    fn a_double_click_on_a_box_outline_makes_a_point_that_only_a_line_keeps() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        let px = 1.0 / (h.view.bw * h.view.zoom);
        let (name, bb) = node_at(&mut h, &mut i, BoxKind::Rect, (x, y), (x + 0.3, y + 0.2));
        h.pen.tool = Tool::Select;
        let (mx, ey) = ((bb[0] + bb[2]) / 2.0 + 0.05, bb[1] + 2.0 * px);
        let sent = h.sent.len();
        click(&mut h, &mut i, mx, ey, false);
        let p = at(&h, mx, ey);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert!(i.editor.is_none(), "the outline does not open the text box");
        let o = i.outline.clone().expect("a point on the outline");
        let a = o.at.clone().expect("named as an anchor");
        assert_eq!((a.n.as_str(), a.s), (name.as_str(), 0));
        assert!(
            (a.t - ((mx - bb[0]) / (bb[2] - bb[0]))).abs() < 0.02 && (o.y - bb[1]).abs() < 1e-9,
            "free, not snapped to the middle: {a:?}"
        );
        assert_eq!(h.sent.len(), sent, "nothing is kept yet");
        // a press elsewhere drops it
        click(&mut h, &mut i, bb[0] - 0.2, bb[1] - 0.2, false);
        assert!(i.outline.is_none());
        assert_eq!(h.sent.len(), sent);
        // made again, a press on it starts a line from it, and the line keeps it
        click(&mut h, &mut i, mx, ey, false);
        let p = at(&h, mx, ey);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert!(i.outline.is_some());
        drag(&mut h, &mut i, (o.x, o.y), (bb[2] + 0.2, bb[3] + 0.2));
        let Some(Shape::Line { a: Some(la), .. }) = sh_of(h.sent.last().unwrap()) else {
            panic!("{:?}", h.frames())
        };
        assert_eq!((la.n.as_str(), la.s), (name.as_str(), 0));
        assert!(i.outline.is_none());
    }

    /// Double-click a box, type, close: the text is bound to the box by `bt_<node>`.
    fn bound_pair(h: &mut Rec, i: &mut Input) -> (f64, f64) {
        let (x, y) = three_boxes_and_a_line(h, i);
        let a = (x + 0.02, y + 0.09);
        click(h, i, a.0, a.1, false);
        let bx = Input::pick(h, a.0, a.1).expect("box");
        i.bound_text_editor(h, &bx);
        assert!(i.editor.is_some());
        h.text = "hello".into();
        i.close_editor(h, true);
        (a.0, a.1)
    }

    #[test]
    fn a_double_click_on_a_shape_edits_its_label_in_its_inner_text_box_and_commits_one_edit() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        let a = (x + 0.02, y + 0.09);
        click(&mut h, &mut i, a.0, a.1, false);
        let p = at(&h, a.0, a.1);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        let ed = i.editor.clone().expect("editor");
        let le = ed
            .label
            .clone()
            .expect("a label editor, not a separate text");
        let bb = shape::norm_box(&le.shape.pts).unwrap();
        // inside the shape, never outside it
        assert!(
            le.area[0] >= bb[0] && le.area[2] <= bb[2],
            "{:?} in {bb:?}",
            le.area
        );
        assert!(le.area[1] >= bb[1] && le.area[3] <= bb[3]);
        assert!(le.area[2] - le.area[0] > 0.0);
        // while it is open the shape shows no label of its own
        assert!(h.board.strokes.iter().all(|s| s.st.l.is_none()));
        // Escape cancels: the shape is back as it was
        i.close_editor(&mut h, false);
        assert!(h.board.strokes.iter().any(|s| s.id == le.shape.id));
        assert!(i.editor.is_none());
        // again, and Enter commits
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert!(i.editor.as_ref().is_some_and(|e| e.label.is_some()));
        h.text = "Hello there".into();
        i.close_editor(&mut h, true);
        let lab: Vec<&Item> = h
            .board
            .strokes
            .iter()
            .filter(|s| s.st.l.as_deref() == Some("Hello there"))
            .collect();
        assert_eq!(lab.len(), 1, "the shape carries its label");
        assert!(
            h.board.strokes.iter().all(|s| s.txt.is_none()),
            "no separate text"
        );
        assert_eq!(
            lab[0].sh.as_ref().and_then(Shape::node),
            le.shape.sh.as_ref().and_then(Shape::node)
        );
    }

    #[test]
    fn the_text_menu_keys_restyle_the_selection_and_auto_colour_reads_on_the_fill() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        click(&mut h, &mut i, x + 0.02, y + 0.09, false);
        assert!(i.restyle_sel(&mut h, "fill", "#1e3a8a"));
        assert!(i.restyle_sel(&mut h, "fs", "XL"));
        assert!(i.restyle_sel(&mut h, "ta", "r"));
        assert!(i.restyle_sel(&mut h, "tc", "#ff0000"));
        assert!(i.restyle_sel(&mut h, "tc", "auto"));
        let b = h
            .board
            .strokes
            .iter()
            .find(|s| s.st.fc.as_deref() == Some("#1e3a8a"))
            .expect("box");
        assert_eq!(b.st.fs, Some(0.038));
        assert_eq!(b.st.ta, Some(shape::Align::Right));
        // a dark fill gets light text
        assert!(
            b.st.tc
                .as_deref()
                .is_some_and(|c| c != "#ff0000" && c != "#1f2937"),
            "{:?}",
            b.st.tc
        );
    }

    #[test]
    fn picking_a_colour_with_a_shape_selected_recolours_it_and_keeps_the_selection_and_tool() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        click(&mut h, &mut i, x + 0.02, y + 0.09, false);
        let before = i.sel.clone();
        assert!(!before.is_empty());
        h.pen.tool = Tool::Select;
        // the front circle: the outline; the back circle: the fill
        assert!(i.restyle_sel(&mut h, "stroke", "#dc2626"));
        assert!(i.restyle_sel(&mut h, "fill", "#dbeafe"));
        assert_eq!(h.pen.tool, Tool::Select, "the tool stays");
        assert_eq!(i.sel.len(), before.len(), "the selection stays");
        assert_eq!(i.sel_value(&mut h, "stroke").as_deref(), Some("#dc2626"));
        assert_eq!(i.sel_value(&mut h, "fill").as_deref(), Some("#dbeafe"));
        // each pick is one undo step
        i.undo(&mut h);
        let live = |h: &Rec, fc: &str| {
            h.board
                .strokes
                .iter()
                .any(|s| s.st.fc.as_deref() == Some(fc))
        };
        assert!(!live(&h, "#dbeafe"), "the fill pick is undone alone");
        assert!(
            h.board.strokes.iter().any(|s| s.c == "#dc2626"),
            "the outline pick stays"
        );
    }

    #[test]
    fn a_mouse_click_with_the_pen_draws_nothing_and_a_double_click_on_a_shape_edits_it() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        h.pen.tool = Tool::Pen;
        let n = h.board.strokes.len();
        let p = at(&h, 0.9, 0.9);
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert_eq!(h.board.strokes.len(), n, "no dot");
        let p = at(&h, x + 0.02, y + 0.09);
        h.now += 1000.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert!(
            i.editor.as_ref().is_some_and(|e| e.label.is_some()),
            "label editor opens"
        );
        assert_eq!(h.board.strokes.len(), n);
    }

    #[test]
    fn order_sel_restores_my_items_in_the_new_stack_order_and_keeps_the_selection() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        three_boxes_and_a_line(&mut h, &mut i);
        let boxes = |h: &Rec| {
            let mut v: Vec<&Item> = h
                .board
                .strokes
                .iter()
                .filter(|s| matches!(s.sh, Some(Shape::Box { .. })))
                .collect();
            v.sort_by(|a, b| crate::model::by_q(a, b));
            v.iter().map(|s| s.pts[0]).collect::<Vec<f64>>()
        };
        let x0 = boxes(&h);
        let first = h
            .board
            .strokes
            .iter()
            .find(|s| matches!(s.sh, Some(Shape::Box { .. })) && s.pts[0] == x0[0])
            .unwrap()
            .id
            .clone();
        i.sel = vec![first];
        assert!(i.order_sel(&mut h, "front"));
        assert_eq!(boxes(&h).last(), Some(&x0[0]));
        assert_eq!(i.sel.len(), 1);
        assert!(!i.order_sel(&mut h, "front"), "already in front");
        assert!(i.order_sel(&mut h, "back"));
        assert_eq!(boxes(&h)[0], x0[0]);
    }

    #[test]
    fn paste_copies_a_bound_box_and_its_text_a_little_down_and_right() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (ax, ay) = bound_pair(&mut h, &mut i);
        i.deselect(&mut h);
        click(&mut h, &mut i, ax, ay, false);
        assert_eq!(i.sel.len(), 2);
        let before = h.board.strokes.len();
        let old_ids = i.sel.clone();
        let old_box = h
            .board
            .strokes
            .iter()
            .find(|s| old_ids.contains(&s.id) && s.txt.is_none())
            .expect("box")
            .clone();
        let old_node = old_box
            .sh
            .as_ref()
            .and_then(Shape::node)
            .unwrap()
            .to_string();
        i.key(&mut h, Key::Copy);
        i.key(&mut h, Key::Paste);
        assert_eq!(h.board.strokes.len(), before + 2);
        assert_eq!(i.sel.len(), 2);
        assert!(i.sel.iter().all(|id| !old_ids.contains(id)));
        let nb = h
            .board
            .strokes
            .iter()
            .find(|s| i.sel.contains(&s.id) && s.txt.is_none())
            .expect("new box")
            .clone();
        let nt = h
            .board
            .strokes
            .iter()
            .find(|s| i.sel.contains(&s.id) && s.txt.is_some())
            .expect("new text")
            .clone();
        assert_eq!(nt.txt.as_deref(), Some("hello"));
        let new_node = nb.sh.as_ref().and_then(Shape::node).unwrap().to_string();
        assert_ne!(new_node, old_node);
        assert_eq!(nt.st.g, vec![bind_id(&new_node)]);
        assert_eq!(nb.st.g, nt.st.g);
        assert!(
            nb.pts[0] > old_box.pts[0] && nb.pts[1] > old_box.pts[1],
            "down and right"
        );
        // the original is untouched, and one undo takes the whole paste away
        assert!(h.board.strokes.iter().any(|s| s.id == old_box.id));
        i.key(&mut h, Key::Undo);
        assert_eq!(h.board.strokes.len(), before);
        // a second paste lands further on
        i.key(&mut h, Key::Paste);
        i.key(&mut h, Key::Paste);
        assert_eq!(h.board.strokes.len(), before + 4);
    }

    #[test]
    fn a_moved_box_snaps_its_left_edge_to_another_boxs_and_shows_a_guide() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.1));
        drag(&mut h, &mut i, (x + 0.4, y + 0.3), (x + 0.5, y + 0.4));
        h.pen.tool = Tool::Select;
        click(&mut h, &mut i, x + 0.42, y + 0.38, false);
        assert_eq!(i.sel.len(), 1);
        let id = i.sel[0].clone();
        // down, then a drag that ends 0.003 to the right of the other box's left edge
        h.now += 1000.0;
        let p = at(&h, x + 0.42, y + 0.38);
        i.down(&mut h, &p);
        let p = at(&h, x + 0.42 - 0.397, y + 0.38);
        i.moved(&mut h, &p, &[]);
        assert!(
            h.over.as_ref().is_some_and(|o| !o.guides.is_empty()),
            "a guide is shown"
        );
        i.end(&mut h, &p, true);
        let moved = h
            .board
            .strokes
            .iter()
            .find(|s| {
                s.sh.as_ref().is_some_and(|sh| sh.node().is_some())
                    && s.id != id
                    && s.pts[1] > y + 0.2
            })
            .expect("moved box");
        assert!(
            (moved.pts[0] - x).abs() < 1e-3,
            "left edges line up: {} vs {}",
            moved.pts[0],
            x
        );
    }

    #[test]
    fn a_drawn_box_and_line_are_selected_only_when_the_setting_is_on() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        // off (the default): nothing is selected after drawing
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.1));
        assert!(i.sel.is_empty(), "off: the new box is not selected");
        // on: a box is selected as if clicked, and shows the selected state
        h.pen.auto_select = true;
        drag(&mut h, &mut i, (x + 0.3, y), (x + 0.4, y + 0.1));
        assert_eq!(
            i.sel,
            vec![h.mine.last().unwrap().clone()],
            "on: the new box is selected"
        );
        assert!(
            h.over.as_ref().is_some_and(|o| o.sel.is_some()),
            "and drawn as selected"
        );
        // and so is a line
        i.deselect(&mut h);
        h.pen.tool = Tool::Line;
        drag(&mut h, &mut i, (x, y + 0.3), (x + 0.2, y + 0.3));
        assert_eq!(
            i.sel,
            vec![h.mine.last().unwrap().clone()],
            "on: the new line is selected"
        );
        // a click that draws nothing selects nothing new
        i.deselect(&mut h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        let p = at(&h, x + 0.6, y + 0.6);
        h.now += 1000.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert!(i.sel.is_empty(), "a click is not a drawing");
    }

    #[test]
    fn paste_keys_are_read() {
        assert_eq!(key("c", true, false, false, false, false), Key::Copy);
        assert_eq!(key("V", false, true, false, false, false), Key::Paste);
        assert_eq!(key("v", true, false, false, false, true), Key::None);
        assert!(Key::Copy.prevents() && Key::Paste.prevents());
    }

    #[test]
    fn a_boxs_text_is_bound_to_the_box_and_follows_it() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (ax, ay) = bound_pair(&mut h, &mut i);
        let t = h
            .board
            .strokes
            .iter()
            .find(|s| s.txt.as_deref() == Some("hello"))
            .expect("text")
            .clone();
        assert_eq!(t.st.g.len(), 1);
        assert!(is_bind(&t.st.g[0]));
        let bx = h
            .board
            .strokes
            .iter()
            .find(|s| s.st.g == t.st.g && s.txt.is_none())
            .expect("bound box")
            .clone();
        assert_eq!(
            bind_id(bx.sh.as_ref().and_then(Shape::node).unwrap()),
            t.st.g[0]
        );
        // the text is centred in the box
        let bb = shape::norm_box(&bx.pts).unwrap();
        let tb = h.bbox(&t);
        assert!(((bb[0] + bb[2]) - (tb[0] + tb[2])).abs() < 0.01);
        // a click on the box picks the pair
        i.deselect(&mut h);
        click(&mut h, &mut i, ax, ay, false);
        assert_eq!(i.sel.len(), 2, "box and text are one unit");
        // a second double-click edits the same text
        let p = at(&h, ax, ay);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert_eq!(
            i.editor
                .as_ref()
                .and_then(|e| e.old.as_ref())
                .map(|o| o.id.clone()),
            Some(t.id.clone())
        );
        i.close_editor(&mut h, false);
        // delete takes both
        i.deselect(&mut h);
        click(&mut h, &mut i, ax, ay, false);
        i.key(&mut h, Key::Delete);
        assert!(h
            .board
            .strokes
            .iter()
            .all(|s| s.txt.as_deref() != Some("hello") && s.id != bx.id));
    }

    #[test]
    fn resizing_a_box_by_a_corner_keeps_its_text_centred() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (ax, ay) = bound_pair(&mut h, &mut i);
        let (x, y) = (ax - 0.02, ay - 0.09);
        i.deselect(&mut h);
        click(&mut h, &mut i, ax, ay, false);
        assert_eq!(i.sel.len(), 2);
        let node_box = |h: &Rec| {
            h.board
                .strokes
                .iter()
                .find(|s| s.txt.is_none() && s.st.g.len() == 1)
                .unwrap()
                .clone()
        };
        let before = shape::norm_box(&node_box(&h).pts).unwrap();
        drag(&mut h, &mut i, (x + 0.1, y + 0.1), (x + 0.3, y + 0.25));
        let nb = node_box(&h);
        let after = shape::norm_box(&nb.pts).unwrap();
        assert!(after[2] > before[2] && after[3] > before[3], "the box grew");
        assert_eq!(
            (after[0], after[1]),
            (before[0], before[1]),
            "the opposite corner stays"
        );
        let t = h
            .board
            .strokes
            .iter()
            .find(|s| s.txt.as_deref() == Some("hello"))
            .unwrap()
            .clone();
        assert_eq!(t.st.g, nb.st.g, "still bound");
        let tb = h.bbox(&t);
        assert!(
            ((after[0] + after[2]) - (tb[0] + tb[2])).abs() < 0.01
                && ((after[1] + after[3]) - (tb[1] + tb[3])).abs() < 0.01
        );
    }

    #[test]
    fn dragging_a_selected_lines_end_repoints_it_to_another_box() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        let line = |h: &Rec| {
            h.board
                .strokes
                .iter()
                .find(|s| matches!(s.sh, Some(Shape::Line { .. })))
                .unwrap()
                .clone()
        };
        let ends = |l: &Item| match &l.sh {
            Some(Shape::Line { a, b, .. }) => (a.clone(), b.clone()),
            _ => panic!("not a line"),
        };
        let (a0, b0) = ends(&line(&h));
        assert!(a0.is_some() && b0.is_some(), "both ends start on boxes");
        i.deselect(&mut h);
        // the line's own midpoint: anchors decide where it really runs
        let lid = line(&h).id;
        let p = h.scene().seg(&lid).unwrap().p;
        click(
            &mut h,
            &mut i,
            (p[0] + p[2]) / 2.0,
            (p[1] + p[3]) / 2.0,
            false,
        );
        assert_eq!(i.sel, vec![lid.clone()], "the line is selected");
        let end = p;
        drag(&mut h, &mut i, (end[2], end[3]), (x + 0.4, y + 0.05));
        let (a1, b1) = ends(&line(&h));
        assert_eq!(a1, a0, "the other end stays");
        assert!(
            b1.is_some() && b1.as_ref().map(|b| &b.n) != b0.as_ref().map(|b| &b.n),
            "end b now on another box"
        );
        assert_eq!(
            h.board
                .strokes
                .iter()
                .filter(|s| matches!(s.sh, Some(Shape::Line { .. })))
                .count(),
            1,
            "replaced, not added"
        );
    }

    #[test]
    fn ungroup_never_breaks_a_boxs_text_binding() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (ax, ay) = bound_pair(&mut h, &mut i);
        i.deselect(&mut h);
        click(&mut h, &mut i, ax, ay, false);
        i.key(&mut h, Key::Ungroup);
        let t = h
            .board
            .strokes
            .iter()
            .find(|s| s.txt.as_deref() == Some("hello"))
            .unwrap();
        assert!(is_bind(&t.st.g[0]), "the bind stays");
    }

    #[test]
    fn a_text_without_a_bind_stays_an_ordinary_text() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        h.pen.tool = Tool::Text;
        let p = at(&h, x - 0.2, y - 0.2);
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        h.text = "plain".into();
        i.close_editor(&mut h, true);
        let t = h
            .board
            .strokes
            .iter()
            .find(|s| s.txt.as_deref() == Some("plain"))
            .expect("text");
        assert!(t.st.g.is_empty());
    }

    #[test]
    fn groups_select_together_nest_enter_by_double_click_and_come_apart() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        // boxes by name: an edit gives them new ids and puts them on top
        let names: Vec<String> = h
            .board
            .strokes
            .iter()
            .filter_map(|s| s.sh.as_ref().and_then(|sh| sh.node().map(String::from)))
            .collect();
        let box_at = |h: &Rec, k: usize| {
            h.board
                .strokes
                .iter()
                .find(|s| s.sh.as_ref().and_then(Shape::node) == Some(names[k].as_str()))
                .unwrap()
                .clone()
        };
        let (a, b, c) = (
            (x + 0.02, y + 0.09),
            (x + 0.22, y + 0.09),
            (x + 0.42, y + 0.09),
        );
        click(&mut h, &mut i, a.0, a.1, false);
        assert_eq!(i.sel.len(), 1);
        click(&mut h, &mut i, b.0, b.1, true);
        assert_eq!(i.sel.len(), 2, "shift-click adds");
        assert_eq!(
            h.log
                .iter()
                .rev()
                .find(|l| l.starts_with("sel "))
                .map(String::as_str),
            Some("sel true false true")
        );
        let sent = h.sent.len();
        i.key(&mut h, Key::Group);
        let parts = batch(&h.sent[sent]);
        assert_eq!(parts.len(), 4, "group = one x: two u, two s");
        let g1 = box_at(&h, 0).st.g.clone();
        assert_eq!(g1.len(), 1);
        assert_eq!(box_at(&h, 1).st.g, g1);
        assert!(box_at(&h, 2).st.g.is_empty());
        // a click on one member picks the group
        i.deselect(&mut h);
        click(&mut h, &mut i, b.0, b.1, false);
        assert_eq!(i.sel.len(), 2);
        // and the group nests in a new one with C, outer first
        click(&mut h, &mut i, c.0, c.1, true);
        assert_eq!(i.sel.len(), 3);
        i.key(&mut h, Key::Group);
        let (ga, gc) = (box_at(&h, 0).st.g.clone(), box_at(&h, 2).st.g.clone());
        assert_eq!(ga.len(), 2);
        assert_eq!(ga[1], g1[0], "the old group is inside");
        assert_eq!(gc, vec![ga[0].clone()]);
        // double-click enters a group, one level per double-click
        i.deselect(&mut h);
        click(&mut h, &mut i, a.0, a.1, false);
        assert_eq!(i.sel.len(), 3);
        let p = at(&h, a.0, a.1);
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert_eq!(i.group_path, vec![ga[0].clone()]);
        assert_eq!(
            i.sel.len(),
            2,
            "inside the outer group, the inner one is the unit"
        );
        click(&mut h, &mut i, a.0, a.1, false);
        assert_eq!(i.sel.len(), 2, "a single click stays at this level");
        h.now += 100.0;
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert_eq!(i.group_path, ga);
        assert_eq!(i.sel, vec![box_at(&h, 0).id], "inside both, one box");
        // a click outside the entered group leaves it
        click(&mut h, &mut i, x + 0.15, y + 0.5, false);
        assert!(i.sel.is_empty() && i.group_path.is_empty());
        // ungroup takes off the outer level only
        click(&mut h, &mut i, a.0, a.1, false);
        let sent = h.sent.len();
        i.key(&mut h, Key::Ungroup);
        assert_eq!(batch(&h.sent[sent]).len(), 6);
        assert_eq!(box_at(&h, 0).st.g, g1);
        assert!(box_at(&h, 2).st.g.is_empty());
        // undo regroups
        i.undo(&mut h);
        assert_eq!(box_at(&h, 0).st.g, ga);
        // delete the group: one x, and undo brings it back
        click(&mut h, &mut i, a.0, a.1, false);
        let sent = h.sent.len();
        i.key(&mut h, Key::Delete);
        let parts = batch(&h.sent[sent]);
        assert!(parts.len() == 3 && parts.iter().all(|p| matches!(p, Out::Undo { .. })));
        assert_eq!(h.board.strokes.len(), 1, "only the line is left");
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 4);
        assert_eq!(box_at(&h, 0).st.g, ga);
        // Escape (deselect) empties the selection
        click(&mut h, &mut i, a.0, a.1, false);
        i.deselect(&mut h);
        assert!(i.sel.is_empty() && h.over.is_none());
    }

    #[test]
    fn select_never_picks_someone_elses_item() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.board.insert(Item {
            id: "theirs".into(),
            l: Some(2),
            c: "#111111".into(),
            w: 0.004,
            pts: vec![x, y, 0.5, x + 0.1, y + 0.1, 0.5],
            sh: Some(Shape::Box {
                kind: BoxKind::Rect,
                fill: true,
                n: "n9".into(),
            }),
            ..Item::default()
        });
        h.pen.tool = Tool::Select;
        click(&mut h, &mut i, x + 0.05, y + 0.05, false);
        assert!(i.sel.is_empty());
        drag(&mut h, &mut i, (x - 0.05, y - 0.05), (x + 0.2, y + 0.2));
        assert!(i.sel.is_empty());
        i.key(&mut h, Key::Delete);
        assert!(h.sent.is_empty() && h.board.has("theirs"));
    }

    /// A pen at board point `(bx, by)`.
    fn pen_at(h: &Rec, bx: f64, by: f64) -> Ptr {
        Ptr {
            kind: Kind::Pen,
            id: 4,
            ..at(h, bx, by)
        }
    }

    /// A select-tool tap with a pen that rolls `(rx, ry)` screen px between touching and lifting.
    fn pen_tap(h: &mut Rec, i: &mut Input, bx: f64, by: f64, (rx, ry): (f64, f64)) {
        let p = pen_at(h, bx, by);
        i.down(h, &p);
        let q = Ptr {
            x: p.x + rx,
            y: p.y + ry,
            ..p
        };
        i.moved(h, &q, &[]);
        i.end(h, &q, true);
    }

    /// What the toolbar last heard about the selection.
    fn last_sel(h: &Rec) -> Option<&str> {
        h.log
            .iter()
            .rev()
            .find(|l| l.starts_with("sel "))
            .map(String::as_str)
    }

    /// A-185: a Pencil rolls a few pixels as it taps. With the Select tool that used to move
    /// what the tap picked: new ids, an undo step, and no double-tap into a group.
    #[test]
    fn a_pen_tap_that_rolls_picks_and_moves_nothing_while_a_mouse_is_as_before() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        let before: Vec<(String, Vec<f64>)> = h
            .board
            .strokes
            .iter()
            .map(|s| (s.id.clone(), s.pts.clone()))
            .collect();
        let first = h.mine[0].clone();
        let sent = h.sent.len();
        // the pen comes down on the first box and rolls 3 px before it lifts
        let p = pen_at(&h, x + 0.02, y + 0.02);
        i.down(&mut h, &p);
        let q = Ptr {
            x: p.x + 3.0,
            y: p.y + 1.0,
            ..p
        };
        i.moved(&mut h, &q, &[]);
        assert!(
            h.over
                .as_ref()
                .is_some_and(|o| o.ghosts.is_empty() && o.sel.is_some()),
            "a tap shows the pick, never a ghost"
        );
        i.end(&mut h, &q, true);
        assert_eq!(i.sel, vec![first.clone()], "the box is picked");
        assert_eq!(h.sent.len(), sent, "and nothing was sent: {:?}", h.frames());
        let after: Vec<(String, Vec<f64>)> = h
            .board
            .strokes
            .iter()
            .map(|s| (s.id.clone(), s.pts.clone()))
            .collect();
        assert_eq!(after, before, "nothing moved and nothing was renamed");
        assert_eq!(h.mine.len(), 4, "a tap leaves nothing to undo");
        // a finger rolls as well
        i.deselect(&mut h);
        let p = Ptr {
            kind: Kind::Touch,
            id: 7,
            ..at(&h, x + 0.02, y + 0.02)
        };
        i.pen_seen = false;
        h.now += 1000.0;
        i.down(&mut h, &p);
        let q = Ptr { x: p.x - 4.0, ..p };
        i.moved(&mut h, &q, &[]);
        i.end(&mut h, &q, true);
        assert_eq!(
            (i.sel.clone(), h.sent.len()),
            (vec![first.clone()], sent),
            "a finger's tap picks and moves nothing"
        );
        // a mouse is as it was: a drag with the button down is a move from the first pixel (here
        // 12 px, past the guides' 6 px reach: the box already sits on its neighbours' guides, so
        // a drag of 3 px would be pulled straight back onto them)
        i.deselect(&mut h);
        let p = at(&h, x + 0.02, y + 0.02);
        i.down(&mut h, &p);
        let q = Ptr {
            x: p.x + 12.0,
            y: p.y + 1.0,
            ..p
        };
        i.moved(&mut h, &q, &[]);
        assert!(
            h.over.as_ref().is_some_and(|o| !o.ghosts.is_empty()),
            "a mouse drags from the first pixel"
        );
        i.end(&mut h, &q, true);
        assert_eq!(h.sent.len(), sent + 1, "{:?}", h.frames());
        assert!(!h.board.has(&first), "the moved box has a new id");
    }

    /// The slop only decides whether a drag has begun. Once it has, the arrow is under the pen:
    /// it moves by the whole distance from where the pen came down, as one edit.
    #[test]
    fn a_pen_past_the_slop_drags_an_arrow_by_the_whole_distance_as_one_edit() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Line;
        drag(&mut h, &mut i, (x, y), (x + 0.2, y));
        let old = h.board.strokes[0].clone();
        assert!(old.sh.as_ref().is_some_and(Shape::is_line));
        h.pen.tool = Tool::Select;
        let sent = h.sent.len();
        let px = 1.0 / (h.view.bw * h.view.zoom);
        let p = pen_at(&h, x + 0.1, y);
        i.down(&mut h, &p);
        assert_eq!(i.sel, vec![old.id.clone()]);
        // under the slop nothing follows the pen
        i.moved(&mut h, &Ptr { y: p.y + 5.0, ..p }, &[]);
        assert!(
            h.over.as_ref().is_some_and(|o| o.ghosts.is_empty()),
            "5 px is still a tap"
        );
        // past it the ghost is under the pen
        i.moved(&mut h, &Ptr { y: p.y + 7.0, ..p }, &[]);
        assert_eq!(
            h.over.as_ref().map(|o| o.ghosts.len()),
            Some(1),
            "7 px is a drag"
        );
        // and the drag stays begun when the pen comes back near where it started
        i.moved(&mut h, &Ptr { y: p.y + 3.0, ..p }, &[]);
        assert_eq!(
            h.over.as_ref().map(|o| o.ghosts.len()),
            Some(1),
            "there is no second dead zone"
        );
        let q = Ptr {
            x: p.x + 4.0,
            y: p.y + 20.0,
            ..p
        };
        i.moved(&mut h, &q, &[]);
        i.end(&mut h, &q, true);
        assert_eq!(h.sent.len(), sent + 1, "one edit: {:?}", h.frames());
        assert_eq!(
            batch(&h.sent[sent]).len(),
            2,
            "the old line off and the new one on"
        );
        let new = h.board.strokes[0].clone();
        assert_ne!(new.id, old.id);
        for k in [0, 3] {
            let (dx, dy) = (new.pts[k] - old.pts[k], new.pts[k + 1] - old.pts[k + 1]);
            assert!(
                (dx - 4.0 * px).abs() < 2e-5 && (dy - 20.0 * px).abs() < 2e-5,
                "all 20 px, the first 6 included: {dx} {dy} at {px} a px"
            );
        }
        assert_eq!(
            i.sel,
            vec![new.id.clone()],
            "the moved arrow stays selected"
        );
        // one undo puts it back where it was
        i.undo(&mut h);
        assert_eq!(h.board.strokes[0].pts, old.pts);
    }

    /// The double-tap that enters a group is two taps on one item. When the first tap moved
    /// the group, the second met an item with a new id and was a first tap again.
    #[test]
    fn a_pen_double_tap_that_rolls_enters_a_group() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        let (a, b) = ((x + 0.02, y + 0.09), (x + 0.22, y + 0.09));
        click(&mut h, &mut i, a.0, a.1, false);
        click(&mut h, &mut i, b.0, b.1, true);
        i.key(&mut h, Key::Group);
        i.deselect(&mut h);
        let sent = h.sent.len();
        h.now += 1000.0;
        pen_tap(&mut h, &mut i, a.0, a.1, (3.0, 0.0));
        assert_eq!(i.sel.len(), 2, "the first tap picks the group");
        assert!(i.group_path.is_empty());
        h.now += 150.0;
        pen_tap(&mut h, &mut i, a.0, a.1, (-4.0, 2.0));
        assert_eq!(i.group_path.len(), 1, "the second enters it");
        assert_eq!(i.sel.len(), 1, "and picks the one box inside");
        assert_eq!(
            h.sent.len(),
            sent,
            "neither tap moved anything: {:?}",
            h.frames()
        );
    }

    /// A-185: the toolbar's Delete takes exactly what is selected. One line of three goes as
    /// one edit, the others are untouched, and Undo brings it back. Each time the selection
    /// changes the toolbar hears whether there is anything to delete.
    #[test]
    fn delete_takes_one_line_of_several_and_the_toolbar_hears_when_there_is_a_selection() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Line;
        for k in 0..3 {
            let y0 = y + 0.05 * k as f64;
            drag(&mut h, &mut i, (x, y0), (x + 0.2, y0));
        }
        // and a line drawn by hand, which the Select tool picks as well
        h.pen.tool = Tool::Pen;
        drag(&mut h, &mut i, (x, y + 0.2), (x + 0.2, y + 0.22));
        let ids: Vec<String> = h.board.strokes.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids.len(), 4);
        h.pen.tool = Tool::Select;
        assert_eq!(last_sel(&h), None, "nothing has been selected yet");
        // a pen tap on the middle line picks it alone
        h.now += 1000.0;
        pen_tap(&mut h, &mut i, x + 0.1, y + 0.05, (2.0, -2.0));
        assert_eq!(i.sel, vec![ids[1].clone()]);
        assert_eq!(
            last_sel(&h),
            Some("sel false false true"),
            "one thing: nothing to group, something to delete"
        );
        let sent = h.sent.len();
        i.delete_sel(&mut h);
        assert_eq!(h.sent.len(), sent + 1);
        assert!(
            matches!(&h.sent[sent], Out::Undo { id } if *id == ids[1]),
            "one u for the one line: {:?}",
            h.frames()
        );
        let left: Vec<String> = h.board.strokes.iter().map(|s| s.id.clone()).collect();
        assert_eq!(
            left,
            [ids[0].clone(), ids[2].clone(), ids[3].clone()],
            "the others are untouched"
        );
        assert!(i.sel.is_empty() && h.over.is_none());
        assert_eq!(
            last_sel(&h),
            Some("sel false false false"),
            "nothing is left to delete"
        );
        // with nothing selected Delete does nothing
        i.delete_sel(&mut h);
        assert_eq!(h.sent.len(), sent + 1);
        // Undo brings the line back
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 4);
        // the line drawn by hand goes the same way
        h.now += 1000.0;
        pen_tap(&mut h, &mut i, x + 0.1, y + 0.21, (-2.0, 1.0));
        assert_eq!(i.sel, vec![ids[3].clone()]);
        i.delete_sel(&mut h);
        assert!(!h.board.has(&ids[3]) && h.board.strokes.len() == 3);
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 4);
        // while the pen holds a pick, Delete leaves it alone
        h.now += 1000.0;
        let p = pen_at(&h, x + 0.1, y);
        i.down(&mut h, &p);
        let sent = h.sent.len();
        i.delete_sel(&mut h);
        assert_eq!((h.sent.len(), i.sel.clone()), (sent, vec![ids[0].clone()]));
        i.end(&mut h, &p, true);
        // Escape and Undo both empty the selection, and the toolbar hears of each
        assert_eq!(last_sel(&h), Some("sel false false true"));
        i.deselect(&mut h);
        assert_eq!(last_sel(&h), Some("sel false false false"));
        h.now += 1000.0;
        pen_tap(&mut h, &mut i, x + 0.1, y, (0.0, 0.0));
        assert_eq!(last_sel(&h), Some("sel false false true"));
        i.undo(&mut h);
        assert_eq!(last_sel(&h), Some("sel false false false"));
    }

    #[test]
    fn a_shape_is_dragged_out_and_sent_as_one_s() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Ellipse);
        h.pen.fill = true;
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.05));
        assert_eq!(h.sent.len(), 1, "{:?}", h.frames());
        let Some(Shape::Box {
            kind: BoxKind::Ellipse,
            fill: true,
            n,
        }) = sh_of(&h.sent[0])
        else {
            panic!("{:?}", h.frames())
        };
        assert!(!n.is_empty());
        assert!(
            h.log.iter().any(|l| l == "overlay 1 ghosts 0 dots"),
            "a ghost while dragging"
        );
        assert_eq!(h.log.last().map(String::as_str), Some("save_local"));
        assert_eq!(h.over, None, "the ghost goes on release");
        assert_eq!(h.mine.len(), 1);
        // a click without a drag makes nothing
        drag(&mut h, &mut i, (x + 0.3, y), (x + 0.3, y));
        assert_eq!(h.sent.len(), 1);
    }

    /// A-185: line style and thickness moved beside the shape picker, and what they do is as it
    /// was. With Dotted, Large and green picked, the Square tool draws ONE green dotted square at
    /// that thickness, and the ghost under the pointer already shows it so.
    #[test]
    fn dotted_and_green_and_a_square_draw_one_green_dotted_square() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        let green = crate::colour::SWATCHES
            .iter()
            .find(|(_, n)| *n == "Green")
            .expect("a green swatch")
            .0;
        h.pen.style.d = shape::Dash::Dot;
        h.pen.width = 0.009;
        h.pen.color = Some(green.into());
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        let w = h.view.pen_w(0.009);
        // while it is dragged the ghost is green and dotted: a dot is a dash of no length
        let p = at(&h, x, y);
        i.down(&mut h, &p);
        let p = at(&h, x + 0.1, y + 0.1);
        i.moved(&mut h, &p, &[]);
        let o = h.over.clone().expect("a ghost while dragging");
        let [(c, ops)] = &o.ghosts[..] else {
            panic!("{:?}", o.ghosts)
        };
        assert_eq!(c.as_str(), green);
        assert!(
            ops.windows(2)
                .any(|p| matches!(p, [Op::Dash(a, b), Op::Stroke] if *a == 0.0 && *b > 0.0)),
            "{ops:?}"
        );
        // on release ONE item goes out: a square, green, dotted and thick
        i.end(&mut h, &p, true);
        assert_eq!(h.sent.len(), 1, "{:?}", h.frames());
        let Out::Stroke {
            c,
            w: sent_w,
            sh:
                Some(Shape::Box {
                    kind: BoxKind::Rect,
                    fill: false,
                    ..
                }),
            st,
            ..
        } = &h.sent[0]
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!((c.as_str(), *sent_w, st.d), (green, w, shape::Dash::Dot));
        let f = &h.frames()[0];
        assert!(
            f.contains("\"d\":\"dot\"") && f.contains(green),
            "the relay is told the style and the colour: {f}"
        );
        assert_eq!(h.mine.len(), 1);
        // with Solid picked again the next square is plain: the style is the pen's, and it is sent only when set
        h.pen.style.d = shape::Dash::Solid;
        drag(&mut h, &mut i, (x + 0.2, y), (x + 0.3, y + 0.1));
        assert_eq!(h.sent.len(), 2, "{:?}", h.frames());
        let Out::Stroke {
            sh:
                Some(Shape::Box {
                    kind: BoxKind::Rect,
                    ..
                }),
            st,
            ..
        } = &h.sent[1]
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!(st.d, shape::Dash::Solid);
        assert!(!h.frames()[1].contains("\"d\":"), "{:?}", h.frames());
    }

    #[test]
    fn the_bucket_fills_my_shape_round_trips_clears_with_the_same_colour_and_undoes() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.1));
        let first = h.board.strokes.last().unwrap().clone();
        h.pen.tool = Tool::Bucket;
        h.pen.color = Some("#E53935".into());
        // empty board: nothing
        let n = h.sent.len();
        let p = at(&h, x + 0.3, y + 0.3);
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert_eq!(h.sent.len(), n);
        // inside the shape: one x (u old + e new) with the fill on the wire
        let p = at(&h, x + 0.05, y + 0.05);
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        let f = h.frames().last().unwrap().clone();
        assert!(
            f.starts_with(r#"{"t":"x""#) && f.contains(r##""fc":"#e53935""##),
            "{f}"
        );
        // what the relay echoes back parses to the same fill, and draws with it
        let v: serde_json::Value = serde_json::from_str(&f).unwrap();
        let back = Item::from_value(&v["a"][1]).unwrap();
        assert_eq!(back.st.fc.as_deref(), Some("#e53935"));
        let filled = h.board.strokes.last().unwrap().clone();
        assert_eq!(filled.st.fc, back.st.fc);
        let (ops, _) = shape::item_ops(&filled, &h.scene().clone(), 1000.0).unwrap();
        assert!(ops.contains(&geom::Op::FillColor(0xe53935)), "{ops:?}");
        assert_eq!(filled.sh, first.sh, "same shape, same node");
        // the same colour again takes it off
        i.down(&mut h, &p);
        i.end(&mut h, &p, true);
        assert_eq!(h.board.strokes.last().unwrap().st.fc, None);
        // undo puts the fill back, undo again the plain shape where it was
        i.undo(&mut h);
        assert_eq!(
            h.board.strokes.last().unwrap().st.fc.as_deref(),
            Some("#e53935")
        );
        i.undo(&mut h);
        let b = h.board.strokes.last().unwrap();
        assert_eq!((b.st.fc.clone(), b.pts.clone()), (None, first.pts.clone()));
    }

    #[test]
    fn snap_to_grid_places_moves_and_frees_line_ends_but_anchors_win() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        h.pen.snap = true;
        let s = h.view.grid_step();
        let on = |v: f64| ((v / s).round() * s - v).abs() < 1e-4;
        let (x, y) = mid(&h);
        let (x, y) = (x + 0.37 * s, y + 0.41 * s); // off the grid
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 4.3 * s, y + 3.2 * s));
        let b = h.board.strokes.last().unwrap().clone();
        assert!(
            [b.pts[0], b.pts[1], b.pts[3], b.pts[4]].into_iter().all(on),
            "placed on the grid: {:?}",
            b.pts
        );
        let Some(Shape::Box { n, .. }) = b.sh.clone() else {
            panic!()
        };
        // a line from the box (its anchor wins) to an off-grid point (snaps)
        h.pen.tool = Tool::Line;
        drag(
            &mut h,
            &mut i,
            (b.pts[0] + 0.5 * s, b.pts[1] + 0.33 * s),
            (x + 9.3 * s, y + 7.6 * s),
        );
        let l = h.board.strokes.last().unwrap().clone();
        let Some(Shape::Line {
            a: Some(a),
            b: None,
            ..
        }) = l.sh.clone()
        else {
            panic!("{:?}", l.sh)
        };
        assert_eq!(a.n, n);
        assert!(
            on(l.pts[3]) && on(l.pts[4]),
            "the free end snapped: {:?}",
            l.pts
        );
        // moving the box by an off-grid amount lands its corner on the grid
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        let (gx, gy) = (b.pts[0] + 0.5 * s, b.pts[1] + 0.5 * s);
        drag(&mut h, &mut i, (gx, gy), (gx + 2.37 * s, gy + 1.21 * s));
        let m = h
            .board
            .strokes
            .iter()
            .find(|t| matches!(&t.sh, Some(Shape::Box { n: m, .. }) if *m == n))
            .unwrap()
            .clone();
        assert!(
            on(m.pts[0]) && on(m.pts[1]) && (m.pts[0] - b.pts[0]).abs() > s / 2.0,
            "moved on the grid: {:?}",
            m.pts
        );
        // and so does a selection moved with the select tool
        h.pen.tool = Tool::Select;
        let (gx, gy) = (m.pts[0] + 0.5 * s, m.pts[1] + 0.5 * s);
        drag(&mut h, &mut i, (gx, gy), (gx - 3.61 * s, gy + 2.18 * s));
        let m2 = h
            .board
            .strokes
            .iter()
            .find(|t| matches!(&t.sh, Some(Shape::Box { n: m, .. }) if *m == n))
            .unwrap()
            .clone();
        assert!(
            on(m2.pts[0]) && on(m2.pts[1]) && m2.id != m.id,
            "selection moved on the grid: {:?}",
            m2.pts
        );
    }

    #[test]
    fn my_shape_moves_as_an_undo_and_a_new_item_with_the_same_node() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.1));
        let first = h.mine[0].clone();
        let Some(Shape::Box { n, .. }) = sh_of(&h.sent[0]) else {
            panic!()
        };
        // a line from it to free space, then drag the shape (any shape tool grabs mine)
        h.pen.tool = Tool::Line;
        drag(&mut h, &mut i, (x + 0.05, y + 0.05), (x + 0.4, y + 0.05));
        let Some(Shape::Line {
            a: Some(a),
            b: None,
            ..
        }) = sh_of(&h.sent[1])
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!(a.n, n);
        h.pen.tool = Tool::Shape(BoxKind::Tri);
        let p = at(&h, x + 0.05, y + 0.05);
        i.down(&mut h, &p);
        let p = at(&h, x + 0.15, y + 0.25);
        i.moved(&mut h, &p, &[]);
        assert_eq!(
            h.over.as_ref().map(|o| o.ghosts.len()),
            Some(2),
            "the shape and its line"
        );
        i.end(&mut h, &p, true);
        // one change: the old box goes and the moved one comes, applied whole by the relay
        let Out::Batch(parts) = h.sent[2].clone() else {
            panic!("{:?}", h.frames())
        };
        assert_eq!(parts[0], Out::Undo { id: first.clone() });
        let Some(Shape::Box {
            kind: BoxKind::Rect,
            n: n2,
            ..
        }) = sh_of(&parts[1])
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!(n2, n, "same node, so the line follows");
        assert!(!h.board.has(&first));
        let line = h.mine[1].clone();
        let seg = h.scene().seg(&line).unwrap().clone();
        assert!(
            (seg.p[1] - (y + 0.25)).abs() < 1e-4,
            "the attached end moved down 0.2: {:?}",
            seg.p
        );
        assert!((seg.p[2] - (x + 0.4)).abs() < 1e-4, "the free end stayed");

        // B1: undo puts the box back where it was, under its name, with the line still on it
        let Out::Stroke { id: moved, .. } = parts[1].clone() else {
            panic!()
        };
        i.undo(&mut h);
        let Out::Batch(back) = h.sent[3].clone() else {
            panic!("{:?}", h.frames())
        };
        assert_eq!(back[0], Out::Undo { id: moved.clone() });
        let Out::Stroke {
            id: again,
            pts,
            sh: Some(Shape::Box { n: n3, .. }),
            ..
        } = back[1].clone()
        else {
            panic!("{back:?}")
        };
        assert_eq!(n3, n);
        assert_ne!(again, first, "a new id: the relay never takes one twice");
        assert!(!h.board.has(&moved) && h.board.has(&again));
        assert!(
            (pts[1] - h.board.strokes.iter().find(|s| s.id == again).unwrap().pts[1]).abs() < 1e-9
        );
        let seg = h.scene().seg(&line).unwrap().clone();
        assert!(
            (seg.p[1] - (y + 0.05)).abs() < 1e-4,
            "the attached end is back: {:?}",
            seg.p
        );
        // and the earlier steps still undo: the line, then the box
        i.undo(&mut h);
        assert_eq!(h.sent[4], Out::Undo { id: line.clone() });
        i.undo(&mut h);
        assert_eq!(h.sent[5], Out::Undo { id: again.clone() });
        assert!(h.board.strokes.is_empty());
        i.undo(&mut h);
        assert_eq!(h.sent.len(), 6, "nothing left");
    }

    #[test]
    fn a_refused_move_is_not_undone_twice() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.1));
        let first = h.mine[0].clone();
        let old = Item {
            q: Some(1.0),
            ..h.board.strokes[0].clone()
        };
        drag(&mut h, &mut i, (x + 0.05, y + 0.05), (x + 0.15, y + 0.25));
        let Out::Batch(parts) = h.sent[1].clone() else {
            panic!("{:?}", h.frames())
        };
        let Out::Stroke { id: moved, .. } = parts[1].clone() else {
            panic!()
        };
        // the relay refuses the change: `no` for the new box, the old one back
        h.board.refused(&moved);
        h.remove_stroke(&moved);
        h.insert_stroke(old);
        i.undo(&mut h);
        assert_eq!(
            h.sent.last(),
            Some(&Out::Undo { id: first.clone() }),
            "undo takes the box away, once"
        );
        assert!(h.board.strokes.is_empty());
    }

    #[test]
    fn a_line_attaches_both_ends_and_a_dropped_end_in_space_is_free() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 0.1, y + 0.1));
        drag(&mut h, &mut i, (x + 0.3, y), (x + 0.4, y + 0.1));
        let nodes: Vec<String> = h
            .sent
            .iter()
            .filter_map(sh_of)
            .filter_map(|s| s.node().map(String::from))
            .collect();
        h.pen.tool = Tool::Line;
        h.pen.heads = Heads::Both;
        // inside each shape, nearer the facing sides
        drag(&mut h, &mut i, (x + 0.09, y + 0.05), (x + 0.31, y + 0.05));
        let Some(Shape::Line {
            h: Heads::Both,
            a: Some(a),
            b: Some(b),
            ..
        }) = sh_of(&h.sent[2])
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!((a.n.as_str(), a.s, a.t), (nodes[0].as_str(), 1, 0.5));
        assert_eq!((b.n.as_str(), b.s, b.t), (nodes[1].as_str(), 3, 0.5));
        // detached: an end dropped away from any shape keeps its drawn point
        drag(&mut h, &mut i, (x + 0.05, y + 0.09), (x + 0.05, y + 0.4));
        let Some(Shape::Line {
            a: Some(_),
            b: None,
            ..
        }) = sh_of(&h.sent[3])
        else {
            panic!("{:?}", h.frames())
        };
        // both ends on one shape is never made: the second end stays free
        drag(&mut h, &mut i, (x + 0.01, y + 0.05), (x + 0.099, y + 0.05));
        let Some(Shape::Line {
            a: Some(_),
            b: None,
            ..
        }) = sh_of(&h.sent[4])
        else {
            panic!("{:?}", h.frames())
        };
    }

    #[test]
    fn resting_on_an_anchor_expands_the_side_and_a_sub_anchor_survives_the_wire() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        drag(&mut h, &mut i, (x, y), (x + 0.2, y + 0.2));
        drag(&mut h, &mut i, (x + 0.5, y), (x + 0.6, y + 0.2));
        h.pen.tool = Tool::Line;
        let p = at(&h, x + 0.02, y + 0.1);
        i.down(&mut h, &p);
        // rest on the second shape's left middle
        let p = at(&h, x + 0.5, y + 0.1);
        i.moved(&mut h, &p, &[]);
        assert_eq!(h.over.as_ref().unwrap().dots.len(), 8);
        h.now += 1700.0;
        i.moved(&mut h, &p, &[]);
        // move off it, along the edge: the side expands into 15 sub-anchors after its corner
        h.now += 50.0;
        let p = at(&h, x + 0.5, y + 0.0375); // t = 0.8125 on the left side (it runs bottom to top)
        i.moved(&mut h, &p, &[]);
        assert_eq!(h.over.as_ref().unwrap().dots.len(), 4 + 3 + 15);
        i.end(&mut h, &p, true);
        let Some(Shape::Line { b: Some(b), .. }) = sh_of(&h.sent[2]) else {
            panic!("{:?}", h.frames())
        };
        assert_eq!((b.s, b.t), (3, 0.8125));
        // the frame as another browser gets it back from the relay
        let f = h.sent[2]
            .frame()
            .replacen(r#""t":"s""#, r#""t":"e","q":3,"l":1"#, 1);
        let Some(crate::proto::In::End(it)) = crate::proto::In::parse(&f) else {
            panic!("{f}")
        };
        assert_eq!(it.sh, sh_of(&h.sent[2]));
        let sc = Scene::build([&h.board.strokes[0], &h.board.strokes[1], &it], |_| false);
        let seg = sc.seg(&it.id).unwrap();
        assert!((seg.p[3] - (y + 0.0375)).abs() < 1e-9, "{:?}", seg.p);
    }

    // ---- corner anchors and the gliding end (A-185) ----

    /// One of my shapes drawn from board point `p` to `q`: its node name and its box.
    fn node_at(
        h: &mut Rec,
        i: &mut Input,
        kind: BoxKind,
        p: (f64, f64),
        q: (f64, f64),
    ) -> (String, [f64; 4]) {
        h.pen.tool = Tool::Shape(kind);
        let sent = h.sent.len();
        drag(h, i, p, q);
        let n = sh_of(&h.sent[sent])
            .and_then(|s| s.node().map(String::from))
            .expect("a shape with a name");
        (
            n,
            shape::norm_box(&h.board.strokes.last().unwrap().pts).unwrap(),
        )
    }

    /// Where the ghost of the line being drawn ends, board units (a solid line without heads).
    fn ghost_end(h: &Rec) -> (f64, f64) {
        let o = h.over.as_ref().expect("a ghost while dragging");
        let [(_, ops)] = &o.ghosts[..] else {
            panic!("{:?}", o.ghosts)
        };
        let Some(Op::LineTo(x, y)) = ops.iter().rev().find(|op| matches!(op, Op::LineTo(..)))
        else {
            panic!("{ops:?}")
        };
        (x / h.view.bw, y / h.view.bw)
    }

    fn near(p: (f64, f64), q: (f64, f64)) -> bool {
        (p.0 - q.0).hypot(p.1 - q.1) < 1e-9
    }

    #[test]
    fn a_line_end_dropped_by_a_corner_attaches_there_and_the_wire_keeps_it_as_t_0() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        let px = 1.0 / (h.view.bw * h.view.zoom);
        let (a, abb) = node_at(&mut h, &mut i, BoxKind::Rect, (x, y), (x + 0.1, y + 0.1));
        let (b, bbb) = node_at(
            &mut h,
            &mut i,
            BoxKind::Tri,
            (x + 0.3, y),
            (x + 0.4, y + 0.1),
        );
        h.pen.tool = Tool::Line;
        // from just outside the square's bottom right corner to just above the triangle's top
        drag(
            &mut h,
            &mut i,
            (abb[2] + 7.0 * px, abb[3] + 7.0 * px),
            ((bbb[0] + bbb[2]) / 2.0, bbb[1] - 10.0 * px),
        );
        let Some(Shape::Line {
            a: Some(ea),
            b: Some(eb),
            ..
        }) = sh_of(&h.sent[2])
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!((ea.n.as_str(), ea.s, ea.t), (a.as_str(), 2, 0.0));
        assert_eq!((eb.n.as_str(), eb.s, eb.t), (b.as_str(), 0, 0.0));
        // a corner goes over the wire as t 0, which the relay has always taken
        let f = h.sent[2].frame();
        assert_eq!(f.matches(r#""t":0,"p":2}"#).count(), 2, "{f}");
        // another browser draws both ends on those corners
        let f = f.replacen(r#""t":"s""#, r#""t":"e","q":3,"l":1"#, 1);
        let Some(crate::proto::In::End(it)) = crate::proto::In::parse(&f) else {
            panic!("{f}")
        };
        assert_eq!(it.sh, sh_of(&h.sent[2]));
        let sc = Scene::build([&h.board.strokes[0], &h.board.strokes[1], &it], |_| false);
        let seg = sc.seg(&it.id).unwrap();
        assert!(
            near((seg.p[0], seg.p[1]), (abb[2], abb[3]))
                && near((seg.p[2], seg.p[3]), ((bbb[0] + bbb[2]) / 2.0, bbb[1])),
            "{:?}",
            seg.p
        );
        // twelve px is the reach: from 14 px off the corner the end stays free
        drag(
            &mut h,
            &mut i,
            (abb[2] + 10.0 * px, abb[3] + 10.0 * px),
            (abb[2] + 0.1, abb[3] + 0.1),
        );
        let Some(Shape::Line {
            a: None, b: None, ..
        }) = sh_of(&h.sent[3])
        else {
            panic!("{:?}", h.frames())
        };
    }

    #[test]
    fn the_corners_and_middles_show_at_once_when_a_dragged_end_comes_near_a_shape() {
        for (kind, n) in [
            (BoxKind::Rect, 8),
            (BoxKind::Cyl, 8),
            (BoxKind::Tri, 6),
            (BoxKind::Ellipse, 8),
        ] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            let (x, y) = mid(&h);
            let px = 1.0 / (h.view.bw * h.view.zoom);
            let (name, bb) = node_at(&mut h, &mut i, kind, (x + 0.3, y), (x + 0.4, y + 0.1));
            let quarter = bb[1] + (bb[3] - bb[1]) / 4.0;
            h.pen.tool = Tool::Line;
            let t0 = h.now;
            // the mouse near the shape with nothing pressed shows them all
            let p = at(&h, bb[0] - 20.0 * px, quarter);
            i.moved(&mut h, &p, &[]);
            assert_eq!(h.over.as_ref().map(|o| o.dots.len()), Some(n), "{kind:?}");
            // a line begun well away: 40 px from the shape there is nothing to show
            let p = at(&h, x + 0.1, y - 0.1);
            i.down(&mut h, &p);
            let p = at(&h, bb[0] - 40.0 * px, quarter);
            i.moved(&mut h, &p, &[]);
            assert_eq!(h.over.as_ref().unwrap().dots, vec![], "{kind:?}");
            // 20 px from it, on the very next move: every corner and middle, and none taken yet
            let p = at(&h, bb[0] - 20.0 * px, quarter);
            i.moved(&mut h, &p, &[]);
            let dots = h.over.as_ref().unwrap().dots.clone();
            assert_eq!(
                (dots.len(), dots.iter().filter(|d| d.2).count()),
                (n, 0),
                "{kind:?}"
            );
            // by its first corner: that one dot lights, and a release would attach there
            let (cx, cy) = shape::anchor_point(kind, &bb, 0, 0.0);
            let p = at(&h, cx - 3.0 * px, cy - 3.0 * px);
            i.moved(&mut h, &p, &[]);
            let dots = h.over.as_ref().unwrap().dots.clone();
            assert_eq!(dots.len(), n, "{kind:?}");
            assert_eq!(
                dots.iter()
                    .filter(|d| d.2)
                    .map(|d| (d.0, d.1))
                    .collect::<Vec<_>>(),
                [(cx, cy)],
                "{kind:?}"
            );
            let Some(Gest::Line {
                b: End { at: Some(on), .. },
                ..
            }) = &i.gest
            else {
                panic!("{:?}", i.gest)
            };
            assert_eq!(
                (on.n.as_str(), on.s, on.t),
                (name.as_str(), 0, 0.0),
                "{kind:?}"
            );
            // none of it waited for the clock
            assert_eq!(h.now, t0);
        }
    }

    #[test]
    fn the_drawn_end_glides_onto_an_anchor_and_the_committed_end_is_there_at_once() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        let px = 1.0 / (h.view.bw * h.view.zoom);
        let (b, bb) = node_at(
            &mut h,
            &mut i,
            BoxKind::Rect,
            (x + 0.3, y),
            (x + 0.4, y + 0.1),
        );
        let (corner, middle) = ((bb[0], bb[1]), (bb[0], (bb[1] + bb[3]) / 2.0));
        let part = |from: (f64, f64), to: (f64, f64), k: f64| {
            (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k)
        };
        let rafs = |h: &Rec| h.log.iter().filter(|l| *l == "raf").count();
        h.pen.tool = Tool::Line;
        h.pen.heads = Heads::None;
        h.log.clear();
        let p = at(&h, x + 0.1, y - 0.1);
        i.down(&mut h, &p);
        // a free end is drawn under the pointer and asks for no frame
        let free = (x + 0.25, y - 0.05);
        let p = at(&h, free.0, free.1);
        i.moved(&mut h, &p, &[]);
        assert!(near(ghost_end(&h), free), "{:?}", ghost_end(&h));
        assert_eq!(rafs(&h), 0);
        // within reach of the corner: the end a release would commit is on the corner at once,
        // and its dot is lit. The drawn end has not jumped: it is where it was last drawn.
        let p = at(&h, corner.0 - 6.0 * px, corner.1 - 6.0 * px);
        i.moved(&mut h, &p, &[]);
        let Some(Gest::Line {
            b:
                End {
                    x: bx,
                    y: by,
                    at: Some(on),
                },
            ..
        }) = i.gest.clone()
        else {
            panic!("{:?}", i.gest)
        };
        assert!(near((bx, by), corner));
        assert_eq!((on.n.as_str(), on.s, on.t), (b.as_str(), 0, 0.0));
        assert_eq!(
            h.over
                .as_ref()
                .unwrap()
                .dots
                .iter()
                .filter(|d| d.2)
                .map(|d| (d.0, d.1))
                .collect::<Vec<_>>(),
            [corner]
        );
        assert!(near(ghost_end(&h), free), "{:?}", ghost_end(&h));
        assert_eq!(rafs(&h), 1, "one frame is asked for");
        // half way through the glide it is seven eighths of the way there: fast at first
        h.now += GLIDE_MS / 2.0;
        i.flush(&mut h);
        assert!(
            near(ghost_end(&h), part(free, corner, 0.875)),
            "{:?}",
            ghost_end(&h)
        );
        assert_eq!(
            h.over.as_ref().unwrap().dots.len(),
            8,
            "the dots stay through the frames"
        );
        assert_eq!(rafs(&h), 2, "and the next frame");
        // when the glide is over it is on the corner, and the frames stop
        h.now += GLIDE_MS / 2.0;
        i.flush(&mut h);
        assert!(near(ghost_end(&h), corner), "{:?}", ghost_end(&h));
        assert_eq!(rafs(&h), 2);
        let drawn = h.log.len();
        i.flush(&mut h);
        assert_eq!(
            h.log.len(),
            drawn,
            "a frame with nothing to move draws nothing"
        );
        // a move within reach of the same corner starts nothing new
        h.now += 500.0;
        let p = at(&h, corner.0 - 3.0 * px, corner.1 - 8.0 * px);
        i.moved(&mut h, &p, &[]);
        assert!(near(ghost_end(&h), corner));
        assert_eq!(rafs(&h), 2);
        // on to the middle of that side: committed there at once, drawn from the corner
        let p = at(&h, middle.0 - 5.0 * px, middle.1);
        i.moved(&mut h, &p, &[]);
        let Some(Gest::Line {
            b: End { at: Some(on), .. },
            ..
        }) = i.gest.clone()
        else {
            panic!("{:?}", i.gest)
        };
        assert_eq!((on.s, on.t), (3, 0.5));
        assert!(near(ghost_end(&h), corner), "{:?}", ghost_end(&h));
        assert_eq!(rafs(&h), 3);
        h.now += GLIDE_MS / 2.0;
        i.flush(&mut h);
        assert!(
            near(ghost_end(&h), part(corner, middle, 0.875)),
            "{:?}",
            ghost_end(&h)
        );
        assert_eq!(rafs(&h), 4);
        // off the shape: the drawn end is under the pointer at once, with no easing, and the
        // frame that was already asked for draws nothing
        let p = at(&h, free.0, free.1);
        i.moved(&mut h, &p, &[]);
        assert!(near(ghost_end(&h), free), "{:?}", ghost_end(&h));
        assert_eq!(h.over.as_ref().unwrap().dots, vec![]);
        let drawn = h.log.len();
        i.flush(&mut h);
        assert_eq!(h.log.len(), drawn);
        // back by the corner and released before the glide is over: the line is on the corner
        let p = at(&h, corner.0 - 6.0 * px, corner.1 - 6.0 * px);
        i.moved(&mut h, &p, &[]);
        assert!(near(ghost_end(&h), free), "{:?}", ghost_end(&h));
        i.end(&mut h, &p, true);
        let Some(Shape::Line {
            a: None,
            b: Some(eb),
            ..
        }) = sh_of(&h.sent[1])
        else {
            panic!("{:?}", h.frames())
        };
        assert_eq!((eb.n.as_str(), eb.s, eb.t), (b.as_str(), 0, 0.0));
        let id = h.mine[1].clone();
        let seg = h.scene().seg(&id).unwrap().clone();
        assert!(near((seg.p[2], seg.p[3]), corner), "{:?}", seg.p);
        // the frame it had asked for comes after the release and draws nothing
        let drawn = h.log.len();
        h.now += GLIDE_MS / 2.0;
        i.flush(&mut h);
        assert_eq!(h.log.len(), drawn);
    }

    fn last_line(h: &Rec) -> Item {
        h.board
            .strokes
            .iter()
            .rev()
            .find(|s| matches!(s.sh, Some(Shape::Line { .. })))
            .expect("a line")
            .clone()
    }

    /// Whether a routed line's drawn path enters the box `r` (board units).
    fn path_enters(h: &mut Rec, it: &Item, r: [f64; 4]) -> bool {
        let sg = h.scene().seg(&it.id).expect("drawn").clone();
        let mut p = vec![(sg.p[0], sg.p[1])];
        p.extend(sg.bends.iter().copied());
        p.push((sg.p[2], sg.p[3]));
        p.windows(2).any(|w| {
            w[0].0.min(w[1].0) < r[2]
                && w[0].0.max(w[1].0) > r[0]
                && w[0].1.min(w[1].1) < r[3]
                && w[0].1.max(w[1].1) > r[1]
        })
    }

    #[test]
    fn a_line_drawn_with_a_routing_style_keeps_off_the_box_between_its_ends() {
        use crate::route::RouteKind;
        for kind in [RouteKind::Elbow, RouteKind::Curve, RouteKind::Lazy] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
            h.pen.style.rt = Some(kind);
            h.pen.tool = Tool::Line;
            drag(&mut h, &mut i, (x + 0.05, y + 0.05), (x + 0.45, y + 0.05));
            let ln = last_line(&h);
            assert_eq!(ln.st.rt, Some(kind));
            let Some(Shape::Line { bends, .. }) = &ln.sh else {
                unreachable!()
            };
            assert!(bends.len() >= 2, "{kind:?}: {bends:?}");
            let mid = [x + 0.2, y, x + 0.3, y + 0.1];
            assert!(!path_enters(&mut h, &ln, mid), "{kind:?}");
            // the wire form carries the style
            let j = shape::sh_json(ln.sh.as_ref(), &ln.st, false)
                .unwrap()
                .stringify();
            assert!(j.contains(&format!(r#""rt":"{}""#, kind.key())), "{j}");
        }
    }

    #[test]
    fn the_route_key_restyles_a_selected_line_and_avoid_off_lets_it_cross() {
        use crate::route::RouteKind;
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        h.pen.tool = Tool::Line;
        drag(&mut h, &mut i, (x + 0.05, y + 0.05), (x + 0.45, y + 0.05));
        h.pen.tool = Tool::Select;
        let ln = last_line(&h);
        i.sel = vec![ln.id.clone()];
        assert_eq!(i.sel_value(&mut h, "route").as_deref(), Some("straight"));
        assert!(i.restyle_sel(&mut h, "route", "lazy"));
        let ln = last_line(&h);
        assert_eq!(ln.st.rt, Some(RouteKind::Lazy));
        let mid = [x + 0.2, y, x + 0.3, y + 0.1];
        assert!(!path_enters(&mut h, &ln, mid));
        i.sel = vec![ln.id.clone()];
        assert_eq!(i.sel_value(&mut h, "avoid").as_deref(), Some("on"));
        assert!(i.restyle_sel(&mut h, "avoid", "off"));
        let ln = last_line(&h);
        assert!(ln.st.no_av);
        assert!(path_enters(&mut h, &ln, mid), "off: straight across");
        i.sel = vec![ln.id.clone()];
        assert!(i.restyle_sel(&mut h, "route", "straight"));
        assert_eq!(last_line(&h).st.rt, None);
    }

    #[test]
    fn restyling_or_undoing_a_box_a_routed_arrow_passes_keeps_the_arrow_routed() {
        use crate::route::RouteKind;
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        h.pen.style.rt = Some(RouteKind::Curve);
        h.pen.tool = Tool::Line;
        // box 3 to box 1, round box 2
        drag(&mut h, &mut i, (x + 0.45, y + 0.09), (x + 0.05, y + 0.09));
        let ln = last_line(&h);
        let Some(Shape::Line { a, b, .. }) = &ln.sh else {
            unreachable!()
        };
        assert!(a.is_some() && b.is_some(), "attached at both ends");
        h.pen.tool = Tool::Select;
        let mid = [x + 0.2, y, x + 0.3, y + 0.1];
        let routed = |h: &mut Rec| {
            let ln = h
                .board
                .strokes
                .iter()
                .rev()
                .find(|s| s.st.rt.is_some())
                .expect("the routed arrow keeps its style")
                .clone();
            assert_eq!(ln.st.rt, Some(RouteKind::Curve));
            assert!(!path_enters(h, &ln, mid), "clear of box 2");
        };
        routed(&mut h);
        click(&mut h, &mut i, x + 0.22, y + 0.02, false);
        assert!(i.restyle_sel(&mut h, "fs", "XL"));
        assert!(i.restyle_sel(&mut h, "fill", "#dbeafe"));
        routed(&mut h);
        i.undo(&mut h);
        i.undo(&mut h);
        routed(&mut h);
    }

    /// The anchors of the arrow in the test board, as (side, t, pin) at each end.
    fn line_ends(h: &Rec) -> [(u8, f64, u8); 2] {
        let s = h
            .board
            .strokes
            .iter()
            .rev()
            .find(|s| matches!(s.sh, Some(Shape::Line { .. })))
            .expect("a line");
        let Some(Shape::Line {
            a: Some(a),
            b: Some(b),
            ..
        }) = &s.sh
        else {
            panic!("not attached at both ends")
        };
        [(a.s, a.t, a.pin), (b.s, b.t, b.pin)]
    }

    /// Item 1: dragging a box away re-picks the sides of the arrows on it, as one undo step with
    /// the move; an end the person placed by hand keeps its side.
    #[test]
    fn moving_a_box_picks_the_arrow_sides_again_unless_the_end_is_pinned() {
        for pinned in [false, true] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
            // the arrow runs from the first box to the second, across (free ends or pinned)
            for s in h.board.strokes.iter_mut() {
                if let Some(Shape::Line { a, b, bends, .. }) = &mut s.sh {
                    for (e, side) in [(a, 1), (b, 3)] {
                        let e = e.as_mut().expect("attached");
                        (e.s, e.t, e.pin) = (side, 0.5, if pinned { 2 } else { 0 });
                    }
                    bends.clear();
                    s.pts = vec![x + 0.1, y + 0.05, 0.5, x + 0.2, y + 0.05, 0.5];
                }
            }
            let before = line_ends(&h);
            assert_eq!((before[0].0, before[1].0), (1, 3), "{before:?}");
            let n = h.board.strokes.len();
            // the second box is dragged well below the first
            drag(&mut h, &mut i, (x + 0.22, y + 0.09), (x + 0.02, y + 0.49));
            assert_eq!(h.board.strokes.len(), n, "the arrow is replaced, not added");
            let after = line_ends(&h);
            if pinned {
                assert_eq!(
                    (after[0].0, after[1].0),
                    (1, 3),
                    "pinned ends keep: {after:?}"
                );
            } else {
                assert_eq!((after[0].0, after[1].0), (2, 0), "{after:?}");
                // the stored ends are where the new anchors put them
                let ln = h
                    .board
                    .strokes
                    .iter()
                    .find(|s| matches!(s.sh, Some(Shape::Line { .. })))
                    .unwrap()
                    .clone();
                let seg = h.scene().seg(&ln.id).unwrap().clone();
                assert!(
                    (seg.p[1] - ln.pts[1]).abs() < 1e-3 && (seg.p[3] - ln.pts[4]).abs() < 1e-3,
                    "{:?} {:?}",
                    seg.p,
                    ln.pts
                );
                // the move and the arrow undo together
                i.undo(&mut h);
                let back = line_ends(&h);
                assert_eq!((back[0].0, back[1].0), (1, 3), "{back:?}");
            }
        }
    }

    /// Item 13: with auto-contrast on, an arrow's label colour is its stroke darkened to 4.5:1.
    #[test]
    fn auto_contrast_darkens_an_arrows_label_colour_from_its_stroke() {
        for auto in [true, false] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            i.auto_contrast = auto;
            a_selected_straight_line(&mut h, &mut i, 0.4);
            assert!(i.restyle_sel(&mut h, "stroke", "#fbbf24"));
            let ln = h
                .board
                .strokes
                .iter()
                .rev()
                .find(|s| matches!(s.sh, Some(Shape::Line { .. })))
                .unwrap()
                .clone();
            assert_eq!(ln.c, "#fbbf24");
            if auto {
                let tc = ln.st.tc.clone().expect("a darkened label colour");
                assert_eq!(
                    Some(tc.clone()),
                    crate::colour::arrow_label_colour("#fbbf24")
                );
                assert_ne!(tc, "#fbbf24");
                // a stroke that already reads leaves the label on the stroke
                assert!(i.restyle_sel(&mut h, "stroke", "#1f2937"));
                let ln = h
                    .board
                    .strokes
                    .iter()
                    .rev()
                    .find(|s| s.sh.is_some())
                    .unwrap();
                assert_eq!(ln.st.tc, None);
            } else {
                assert_eq!(ln.st.tc, None, "auto-contrast off: nothing is stored");
            }
        }
    }

    /// Item 5: dragging the label of a selected arrow nudges it, as one undo step; the nudge is
    /// stored on the arrow (`lx`, `ly`) and the label keeps to it.
    #[test]
    fn dragging_an_arrows_label_nudges_it_as_one_edit() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, _y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        // give the arrow a label, as the relay would
        let id = last_line(&h).id;
        for s in h.board.strokes.iter_mut().filter(|s| s.id == id) {
            s.st.l = Some("calls".into());
        }
        let bw = h.view().bw;
        let b = h
            .scene()
            .label_box(&id, bw)
            .expect("a label")
            .map(|v| v / bw);
        let c = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
        let was = h.board.strokes.len();
        // a drag from the middle of the label, 0.1 right and 0.05 down
        drag(&mut h, &mut i, c, (c.0 + 0.1, c.1 + 0.05));
        let ln = last_line(&h);
        assert_eq!(ln.st.l.as_deref(), Some("calls"));
        let (lx, ly) = (ln.st.lx.expect("a nudge"), ln.st.ly.expect("a nudge"));
        let home = h
            .scene()
            .label_home(&ln.id, bw)
            .map(|c| (c.0 / bw, c.1 / bw))
            .unwrap();
        let nb = h.scene().label_box(&ln.id, bw).unwrap().map(|v| v / bw);
        let nc = ((nb[0] + nb[2]) / 2.0, (nb[1] + nb[3]) / 2.0);
        assert!(
            (nc.0 - (c.0 + 0.1)).abs() < 2e-3 && (nc.1 - (c.1 + 0.05)).abs() < 2e-3,
            "{nc:?} {c:?}"
        );
        assert!((home.0 + lx - nc.0).abs() < 1e-3 && (home.1 + ly - nc.1).abs() < 1e-3);
        // the arrow itself did not move; one edit swapped it for the nudged copy
        assert_eq!(h.board.strokes.len(), was);
        assert_eq!(h.scene().seg(&ln.id).unwrap().p[0], x);
        assert_eq!(i.sel, vec![ln.id.clone()]);
        // undo takes the nudge back
        i.key(&mut h, Key::Undo);
        assert_eq!(last_line(&h).st.lx, None);
        // a tap on the label moves nothing
        let n = h.board.strokes.len();
        click(&mut h, &mut i, c.0, c.1, false);
        assert_eq!(h.board.strokes.len(), n);
    }

    /// A selected straight arrow labelled "calls": its id and the centre of the label (board
    /// units).
    fn a_labelled_selected_arrow(h: &mut Rec, i: &mut Input) -> (String, (f64, f64)) {
        a_selected_straight_line(h, i, 0.4);
        let id = last_line(h).id;
        for s in h.board.strokes.iter_mut().filter(|s| s.id == id) {
            s.st.l = Some("calls".into());
        }
        let bw = h.view().bw;
        let b = h
            .scene()
            .label_box(&id, bw)
            .expect("a label")
            .map(|v| v / bw);
        (id, ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0))
    }

    fn label_centre(h: &mut Rec, id: &str) -> (f64, f64) {
        let bw = h.view().bw;
        let b = h.scene().label_box(id, bw).unwrap().map(|v| v / bw);
        ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0)
    }

    #[test]
    fn a_tap_a_cancel_or_a_tiny_drag_on_an_arrows_label_changes_nothing() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (id, c) = a_labelled_selected_arrow(&mut h, &mut i);
        let (n, sent) = (h.board.strokes.len(), h.sent.len());
        let unchanged = |h: &Rec, what: &str| {
            let ln = last_line(h);
            assert_eq!(ln.id, id, "{what}: the same item, not a copy");
            assert_eq!((ln.st.lx, ln.st.ly), (None, None), "{what}");
            assert_eq!(h.board.strokes.len(), n, "{what}");
            assert_eq!(
                h.sent.len(),
                sent,
                "{what}: no edit was sent, so no undo step"
            );
        };
        // a tap
        click(&mut h, &mut i, c.0, c.1, false);
        unchanged(&h, "tap");
        // a drag that is let go as a cancel
        let p = at(&h, c.0, c.1);
        i.down(&mut h, &p);
        let p = at(&h, c.0 + 0.1, c.1 + 0.05);
        i.moved(&mut h, &p, &[]);
        i.end(&mut h, &p, false);
        unchanged(&h, "cancel");
        // a drag of under two pixels
        drag(&mut h, &mut i, c, (c.0 + 0.0003, c.1));
        unchanged(&h, "under 2 px");
    }

    #[test]
    fn a_label_dragged_off_the_board_stays_on_it_and_a_second_drag_builds_on_the_first() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (id, c) = a_labelled_selected_arrow(&mut h, &mut i);
        let (n, sent) = (h.board.strokes.len(), h.sent.len());
        // far past the right and bottom edges of the page: the label is held inside it
        drag(&mut h, &mut i, c, (c.0 + 9.0, c.1 + 9.0));
        let bw = h.view().bw;
        let nid = last_line(&h).id;
        let b = h.scene().label_box(&nid, bw).unwrap().map(|v| v / bw);
        assert!(
            b[2] <= WX + WW + 1e-4
                && b[3] <= WY + WH + 1e-4
                && b[0] >= WX - 1e-4
                && b[1] >= WY - 1e-4,
            "{b:?}"
        );
        assert_eq!((h.board.strokes.len(), h.sent.len()), (n, sent + 1));
        let first = last_line(&h);
        assert_ne!(first.id, id, "one edit swapped it for the nudged copy");
        // a second drag from where the label is now nudges further, as one more edit
        let c1 = label_centre(&mut h, &first.id);
        drag(&mut h, &mut i, c1, (c1.0 - 0.1, c1.1 - 0.05));
        let second = last_line(&h);
        let c2 = label_centre(&mut h, &second.id);
        assert!((c2.0 - (c1.0 - 0.1)).abs() < 2e-3 && (c2.1 - (c1.1 - 0.05)).abs() < 2e-3);
        assert_eq!((h.board.strokes.len(), h.sent.len()), (n, sent + 2));
        // dropped back on its home spot the nudge is gone altogether (None, not zero)
        let home = h.scene().label_home(&second.id, bw).unwrap();
        let home = (home.0 / bw, home.1 / bw);
        drag(&mut h, &mut i, c2, home);
        let ln = last_line(&h);
        assert_eq!((ln.st.lx, ln.st.ly), (None, None));
        // undo takes the nudge back one step at a time
        i.key(&mut h, Key::Undo);
        assert_eq!(last_line(&h).st.lx, second.st.lx);
    }

    #[test]
    fn a_selected_line_shows_two_end_handles_and_one_mid_handle_and_no_box() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        let o = h.over.clone().expect("an overlay");
        assert!(o.sel.is_none(), "no bounding box");
        let kinds: Vec<u8> = o.handles.iter().map(|k| k.2).collect();
        assert_eq!(kinds, vec![0, 0, 1], "{:?}", o.handles);
        let m = o.handles[2];
        assert!(
            (m.0 - (x + 0.2)).abs() < 1e-3 && (m.1 - y).abs() < 1e-3,
            "{m:?}"
        );
        // a click on empty board lets go of the line
        click(&mut h, &mut i, x + 0.2, y + 0.3, false);
        assert!(i.sel.is_empty());
        assert!(h.over.as_ref().is_none_or(|o| o.handles.is_empty()));
    }

    #[test]
    fn dragging_the_mid_handle_bends_a_straight_line_and_sends_a_smart_route_round_the_box() {
        use crate::route::RouteKind;
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = a_selected_straight_line(&mut h, &mut i, 0.4);
        let sel = i.sel.clone();
        drag(&mut h, &mut i, (x + 0.2, y), (x + 0.2, y + 0.12));
        let b = line_bends(&h);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!((b[0].1 - (y + 0.12)).abs() < 1e-3);
        assert_eq!(i.sel.len(), sel.len(), "still selected");
        // a smart route keeps clear of the box it passes when its middle is dragged
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = three_boxes_and_a_line(&mut h, &mut i);
        h.pen.style.rt = Some(RouteKind::Elbow);
        h.pen.tool = Tool::Line;
        drag(&mut h, &mut i, (x + 0.45, y + 0.09), (x + 0.05, y + 0.09));
        h.pen.tool = Tool::Select;
        let ln = last_line(&h);
        i.sel = vec![ln.id.clone()];
        i.show_sel(&mut h, Overlay::default());
        let p = h.scene().seg(&ln.id).unwrap().p;
        let (mx, my) = path_mid(&p, &h.scene().seg(&ln.id).unwrap().bends);
        drag(&mut h, &mut i, (mx, my), (mx, y + 0.3));
        let ln = last_line(&h);
        assert_eq!(ln.st.rt, None, "the nodes are the line's own now");
        let mid = [x + 0.2, y, x + 0.3, y + 0.1];
        assert!(!path_enters(&mut h, &ln, mid), "clear of box 2");
    }

    #[test]
    fn a_line_from_the_bottom_node_of_box_3_round_the_side_into_box_1_is_routed_in_each_style() {
        use crate::route::RouteKind;
        for kind in [RouteKind::Elbow, RouteKind::Curve, RouteKind::Lazy] {
            let (mut h, mut i) = (Rec::new(), Input::default());
            let (x, y) = mid(&h);
            h.pen.tool = Tool::Shape(BoxKind::Rect);
            for k in 0..3 {
                let y0 = y + 0.15 * k as f64;
                drag(&mut h, &mut i, (x, y0), (x + 0.2, y0 + 0.08));
            }
            h.pen.style.rt = Some(kind);
            h.pen.tool = Tool::Line;
            // box 3's bottom node to box 1's top node
            drag(&mut h, &mut i, (x + 0.1, y + 0.38), (x + 0.1, y));
            let ln = last_line(&h);
            let Some(Shape::Line { a, b, bends, .. }) = &ln.sh else {
                unreachable!()
            };
            let (a, b) = (
                a.as_ref().expect("starts on a node"),
                b.as_ref().expect("ends on a node"),
            );
            assert_eq!((a.s, b.s), (2, 0), "{kind:?}: bottom of 3 to top of 1");
            assert!(bends.len() >= 3, "{kind:?}: {bends:?}");
            // it goes round: some node is outside the right edge of the stack
            assert!(bends.iter().any(|n| n.0 > x + 0.2), "{kind:?}: {bends:?}");
            for k in 1..2 {
                let y0 = y + 0.15 * k as f64;
                assert!(
                    !path_enters(&mut h, &ln, [x, y0, x + 0.2, y0 + 0.08]),
                    "{kind:?}: box {}",
                    k + 1
                );
            }
        }
    }

    #[test]
    fn restyling_the_bottom_of_three_overlapping_shapes_keeps_it_at_the_bottom_and_so_does_undo() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        for k in 0..3 {
            let d = 0.03 * k as f64;
            drag(&mut h, &mut i, (x + d, y + d), (x + d + 0.2, y + d + 0.2));
        }
        // the relay has stored them: positions 10, 20, 30
        for (k, s) in h.board.strokes.iter_mut().enumerate() {
            s.q = Some(10.0 * (k + 1) as f64);
        }
        let bottom = h.board.strokes[0].id.clone();
        let xs = |h: &Rec| -> Vec<f64> {
            let mut v: Vec<&Item> = h.board.strokes.iter().collect();
            v.sort_by(|a, b| crate::model::by_q(a, b));
            v.iter().map(|s| s.pts[0]).collect()
        };
        let before = xs(&h);
        i.sel = vec![bottom];
        h.pen.tool = Tool::Select;
        assert!(i.restyle_sel(&mut h, "fill", "#ef4444"));
        assert_eq!(xs(&h), before, "a restyle leaves the stack as it was");
        // a second edit of the same item keeps the place too
        assert!(i.restyle_sel(&mut h, "stroke", "#2563eb"));
        assert_eq!(xs(&h), before);
        i.key(&mut h, Key::Undo);
        assert_eq!(xs(&h), before, "and so does undo");
    }

    #[test]
    fn a_routed_line_to_a_free_end_below_a_box_goes_round_the_box() {
        use crate::route::RouteKind;
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Shape(BoxKind::Rect);
        for k in 0..2 {
            let y0 = y + 0.15 * k as f64;
            drag(&mut h, &mut i, (x, y0), (x + 0.2, y0 + 0.08));
        }
        let (ax, ay) = (x + 0.1, y + 0.08);
        let top = h
            .scene()
            .top_node(ax, ay, 0.02, None)
            .map(|(n, _)| n.to_string());
        let a = Some(Anchor {
            n: top.expect("box 1"),
            s: 2,
            t: 0.5,
            pin: 0,
        });
        for kind in [RouteKind::Elbow, RouteKind::Curve, RouteKind::Lazy] {
            let p = [ax, ay, x + 0.1, y + 0.3];
            let bends = h.scene().route_nodes(kind, false, &a, &None, &p);
            assert!(
                !bends.is_empty(),
                "{kind:?}: not a straight run through box 2"
            );
        }
    }

    #[test]
    fn a_line_weight_pick_restyles_the_selected_shapes_and_lines_and_keeps_their_place() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        three_boxes_and_a_line(&mut h, &mut i);
        click(&mut h, &mut i, 0.0, 0.0, false);
        i.sel = h.board.strokes.iter().map(|s| s.id.clone()).collect();
        assert!(i.restyle_sel(&mut h, "width", "0.009"));
        assert_eq!(h.board.strokes.len(), 4);
        assert!(
            h.board.strokes.iter().all(|s| s.w == 0.009),
            "every item is thick"
        );
    }

    #[test]
    fn a_gradient_set_from_the_colour_menu_reaches_boxes_with_its_middle_as_the_fill() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        three_boxes_and_a_line(&mut h, &mut i);
        i.sel = h.board.strokes.iter().map(|s| s.id.clone()).collect();
        assert_eq!(i.sel_grad(&mut h), Some(None), "flat to begin with");
        assert!(i.restyle_sel(&mut h, "gset", "000000,ffffff,90,0.5"));
        let g = i.sel_grad(&mut h).flatten().expect("now a gradient");
        assert_eq!((g.from, g.to, g.angle, g.hard), (0, 0xffffff, 90.0, 0.5));
        let boxes: Vec<_> = h
            .board
            .strokes
            .iter()
            .filter(|s| !s.sh.as_ref().is_some_and(Shape::is_line))
            .collect();
        assert!(boxes
            .iter()
            .all(|s| s.st.gr == Some(g) && s.st.fc.as_deref() == Some("#808080")));
        assert!(h
            .board
            .strokes
            .iter()
            .filter(|s| s.sh.as_ref().is_some_and(Shape::is_line))
            .all(|s| s.st.gr.is_none()));
        assert!(i.restyle_sel(&mut h, "fill", "#dbeafe"));
        assert_eq!(i.sel_grad(&mut h), Some(None), "a flat fill clears it");
    }

    #[test]
    fn the_toolbar_circles_follow_the_selection_and_return_when_it_is_cleared() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        three_boxes_and_a_line(&mut h, &mut i);
        i.sel = h
            .board
            .strokes
            .iter()
            .filter(|s| !s.sh.as_ref().is_some_and(Shape::is_line))
            .map(|s| s.id.clone())
            .collect();
        assert!(i.restyle_sel(&mut h, "gset", "000000,ffffff,90,0.5"));
        let l = h.look.clone().expect("a look while selected");
        assert_eq!(l.fill.as_deref(), Some("#808080"));
        assert_eq!(l.grad.map(|g| g.angle), Some(90.0));
        i.deselect(&mut h);
        assert_eq!(h.look, None, "tool colours again");
    }

    #[test]
    fn a_shadow_pick_marks_boxes_only_and_survives_the_wire_and_the_svg() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        three_boxes_and_a_line(&mut h, &mut i);
        i.sel = h.board.strokes.iter().map(|s| s.id.clone()).collect();
        assert!(i.restyle_sel(&mut h, "shadow", "on"));
        let boxes: Vec<_> = h
            .board
            .strokes
            .iter()
            .filter(|s| !s.sh.as_ref().is_some_and(Shape::is_line))
            .collect();
        assert!(
            !boxes.is_empty() && boxes.iter().all(|s| s.st.sd),
            "boxes have it"
        );
        assert!(
            h.board
                .strokes
                .iter()
                .filter(|s| s.sh.as_ref().is_some_and(Shape::is_line))
                .all(|s| !s.st.sd),
            "lines do not"
        );
        i.sel = boxes.iter().map(|s| s.id.clone()).collect();
        assert_eq!(i.sel_value(&mut h, "shadow").as_deref(), Some("on"));
        assert!(i.restyle_sel(&mut h, "shadow", "off"));
        assert!(h.board.strokes.iter().all(|s| !s.st.sd));
    }

    #[test]
    fn the_select_tool_lights_the_line_under_the_pointer_along_its_path_and_not_a_selected_one() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Line;
        drag(&mut h, &mut i, (x, y), (x + 0.4, y));
        h.pen.tool = Tool::Select;
        i.deselect(&mut h);
        let hov = |h: &Rec| h.over.as_ref().is_some_and(|o| !o.hover.is_empty());
        let p = at(&h, x + 0.2, y);
        i.moved(&mut h, &p, &[]);
        assert!(hov(&h), "over the line");
        let p = at(&h, x + 0.2, y + 0.3);
        i.moved(&mut h, &p, &[]);
        assert!(!hov(&h), "away from it");
        click(&mut h, &mut i, x + 0.2, y, false);
        assert_eq!(i.sel.len(), 1);
        let p = at(&h, x + 0.3, y);
        i.moved(&mut h, &p, &[]);
        assert!(!hov(&h), "a selected line has its handles instead");
    }

    /// A-297 (syrio unit 2): undoing a delete leaves a Redo that takes the line off again, and a
    /// redo never brings back what someone deleted in between.
    #[test]
    fn redo_follows_an_undone_delete_and_never_resurrects_a_remotely_deleted_item() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Pen;
        drag(&mut h, &mut i, (x, y), (x + 0.2, y + 0.02));
        h.pen.tool = Tool::Select;
        h.now += 1000.0;
        pen_tap(&mut h, &mut i, x + 0.1, y + 0.01, (2.0, -2.0));
        assert_eq!(i.sel.len(), 1);
        i.delete_sel(&mut h);
        assert_eq!(h.board.strokes.len(), 0);
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 1, "undo brings it back");
        assert_eq!(i.redo.len(), 1, "and leaves a redo");
        i.redo(&mut h);
        assert_eq!(h.board.strokes.len(), 0, "redo deletes it again");
        // undo, then the restored item is deleted by someone else: redo brings nothing back
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 1);
        let id = h.board.strokes[0].id.clone();
        h.board.remove(&id);
        i.redo(&mut h);
        assert_eq!(
            h.board.strokes.len(),
            0,
            "a remotely deleted item stays deleted"
        );
    }

    /// A-297 (syrio unit 2): a redone item keeps its place in the stack.
    #[test]
    fn redo_keeps_the_place_in_the_stack() {
        let (mut h, mut i) = (Rec::new(), Input::default());
        let (x, y) = mid(&h);
        h.pen.tool = Tool::Pen;
        drag(&mut h, &mut i, (x, y), (x + 0.2, y + 0.02));
        h.board.strokes[0].q = Some(7.0);
        i.undo(&mut h);
        assert_eq!(h.board.strokes.len(), 0);
        i.redo(&mut h);
        assert_eq!(h.board.strokes.len(), 1);
        assert_eq!(h.board.strokes[0].st.z, Some(7.0), "z carries the old q");
    }
}
