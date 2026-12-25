//! Shapes and lines (A-166): squares, circles and triangles placed by dragging a box, and
//! straight lines whose ends can attach to a shape's anchors.
//!
//! On the wire a shape or line is an ordinary `s` item with a `sh` object (PROTOCOL.md):
//!
//! * a shape: `{"k":"rect"|"ellipse"|"tri","n":<node>,"f":<filled>}`, `pts` = the two corners
//!   of its box. `n` is the shape's **node name**, which stays the same when the shape moves
//!   (a move is an undo of the old item plus a new item with the same `n`).
//! * a line: `{"k":"line","h":"none"|"end"|"start"|"both","a"?:<end>,"b"?:<end>}`, `pts` =
//!   the two ends as drawn. An attached end is `{"n":<node>,"s":<side>,"t":<0..1>}`: side `s`
//!   of the shape and `t` along it, both relative to the shape's box, so the end follows the
//!   shape through a move or a resize. A free end (absent) is the drawn point in `pts`.
//!
//! Everything here is plain geometry over board units; [`Op`]s come out in board px.

use crate::geom::{line_w, Op};
use crate::json::J;
use crate::proto::Item;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::f64::consts::FRAC_PI_2;

/// Sub-anchors on an expanded side sit at `k / SUBS` for `k` in `1..SUBS`: 15 per side, after
/// the corner the side starts at (A-185).
pub const SUBS: u32 = 16;
/// How long the pointer rests on a side's anchor before moving off it expands the side.
pub const DWELL_MS: f64 = 1600.0;
/// How near (screen px) a line end must come to a shape for its anchors to show.
pub const NEAR_PX: f64 = 24.0;
/// How near (screen px) to an anchor a line end snaps to it.
pub const SNAP_PX: f64 = 12.0;
/// Sub-anchors are closer together, so they snap from less far.
pub const SUB_SNAP_PX: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BoxKind {
    Rect,
    Ellipse,
    Tri,
    /// A-249: a can. On the wire it is a `rect` whose node name starts with [`CYL_PREFIX`]
    /// (the relay accepts no other kind); an old client draws it as a plain box.
    Cyl,
    /// A decision: a rhombus whose points are the middles of the box's sides.
    Diamond,
    Hex,
    /// A parallelogram (input or output).
    Para,
    /// A page with a wavy bottom edge.
    Doc,
    /// A labelled container: a box with its title at the top left. It is meant to sit behind
    /// its members.
    Frame,
}

/// The node-name prefix that marks a rect as a cylinder (A-249, ADR 0002).
pub const CYL_PREFIX: &str = "cyl_";

impl BoxKind {
    /// The shape menu's `data-shape` for this kind (the wire key for all but a cylinder).
    pub fn menu_key(self) -> &'static str {
        if self == BoxKind::Cyl {
            "cyl"
        } else {
            self.key()
        }
    }

    /// The kind on the wire. A cylinder used to travel as a `rect` named `cyl_...` and is still
    /// read that way (see [`BoxKind::from_wire`]), but is written as `cyl`.
    pub fn key(self) -> &'static str {
        match self {
            BoxKind::Rect => "rect",
            BoxKind::Cyl => "cyl",
            BoxKind::Ellipse => "ellipse",
            BoxKind::Tri => "tri",
            BoxKind::Diamond => "diamond",
            BoxKind::Hex => "hex",
            BoxKind::Para => "para",
            BoxKind::Doc => "doc",
            BoxKind::Frame => "frame",
        }
    }

    pub fn from_key(k: &str) -> Option<BoxKind> {
        Some(match k {
            "rect" => BoxKind::Rect,
            "ellipse" => BoxKind::Ellipse,
            "tri" => BoxKind::Tri,
            "cyl" => BoxKind::Cyl,
            "diamond" => BoxKind::Diamond,
            "hex" => BoxKind::Hex,
            "para" => BoxKind::Para,
            "doc" => BoxKind::Doc,
            "frame" => BoxKind::Frame,
            _ => return None,
        })
    }

    /// The kind an item's wire `k` and node name `n` mean together.
    pub fn from_wire(k: &str, n: &str) -> Option<BoxKind> {
        match BoxKind::from_key(k)? {
            BoxKind::Rect if n.starts_with(CYL_PREFIX) => Some(BoxKind::Cyl),
            kind => Some(kind),
        }
    }

    /// A fresh node name for a box of this kind, from a fresh id.
    pub fn node_name(self, id: &str) -> String {
        id.to_string()
    }

    /// How many sides carry anchors: a triangle has three.
    pub fn sides(self) -> u8 {
        if self == BoxKind::Tri {
            3
        } else {
            4
        }
    }
}

/// Which ends of a line carry an arrowhead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Heads {
    None,
    #[default]
    End,
    Start,
    Both,
}

impl Heads {
    pub fn key(self) -> &'static str {
        match self {
            Heads::None => "none",
            Heads::End => "end",
            Heads::Start => "start",
            Heads::Both => "both",
        }
    }

    pub fn from_key(k: &str) -> Option<Heads> {
        Some(match k {
            "none" => Heads::None,
            "end" => Heads::End,
            "start" => Heads::Start,
            "both" => Heads::Both,
            _ => return None,
        })
    }

    pub fn at_start(self) -> bool {
        matches!(self, Heads::Start | Heads::Both)
    }

    pub fn at_end(self) -> bool {
        matches!(self, Heads::End | Heads::Both)
    }
}

/// Where a line end is attached: side `s` of node `n`, `t` along that side.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub n: String,
    pub s: u8,
    pub t: f64,
    /// Whether the person or agent chose this anchor (`p` on the wire): 0 not (the router may
    /// pick another side when the shape moves), 1 the side is held, 2 the side and `t` are held.
    /// 3 and 4 hold the same as 1 and 2 but were set by a printed lint fix, so a later fix may
    /// move them.
    pub pin: u8,
}

/// Whether `pin` holds the position along the side too.
pub fn holds_t(pin: u8) -> bool {
    matches!(pin, 2 | 4)
}

impl Anchor {
    fn from_value(v: &Value) -> Option<Anchor> {
        let s = v.get("s")?.as_u64().filter(|s| *s <= 3)? as u8;
        let t = v
            .get("t")?
            .as_f64()
            .filter(|t| t.is_finite())?
            .clamp(0.0, 1.0);
        let pin = match v.get("p").and_then(Value::as_u64) {
            Some(p @ 1..=4) => p as u8,
            _ => 0,
        };
        Some(Anchor {
            n: v.get("n")?.as_str()?.to_string(),
            s,
            t,
            pin,
        })
    }

    fn to_json(&self) -> J {
        let mut f = vec![
            ("n", J::str(&self.n)),
            ("s", J::Num(self.s as f64)),
            ("t", J::Num(self.t)),
        ];
        if self.pin > 0 {
            f.push(("p", J::Num(self.pin as f64)));
        }
        J::obj(f)
    }

    /// The same place on the shape, by value (sub-anchors are kept to 1/SUBS steps, so this
    /// is exact in practice).
    pub fn same(&self, o: &Anchor) -> bool {
        self.n == o.n && self.s == o.s && (self.t - o.t).abs() < 1e-6
    }
}

/// How a line is drawn (`sh.d`): dashes and gaps keep a fixed length in canvas units at any
/// thickness, and dots stay round.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Dash {
    #[default]
    Solid,
    Dash,
    Dot,
}

/// A dash and the gap after it, board units, as they look on the board.
pub const DASH_LEN: f64 = 0.014;
pub const DASH_GAP: f64 = 0.008;
/// The gap between dots, board units.
pub const DOT_GAP: f64 = 0.006;

impl Dash {
    /// The `setLineDash` pattern (board px) for a stroke `lw` board px thick with round caps:
    /// a cap adds lw/2 at each end of a dash, so the pattern takes it back off the dash and
    /// gives it to the gap. What shows is a DASH_LEN dash (never shorter than a dot) and a
    /// DASH_GAP gap at any thickness; a dot is a zero-length dash, a round cap of diameter lw.
    pub fn pattern(self, lw: f64, bw: f64) -> Option<(f64, f64)> {
        match self {
            Dash::Solid => None,
            Dash::Dash => Some(((DASH_LEN * bw - lw).max(0.0), DASH_GAP * bw + lw)),
            Dash::Dot => Some((0.0, DOT_GAP * bw + lw)),
        }
    }

    /// The menu's name for it.
    pub fn menu_key(self) -> &'static str {
        self.key().unwrap_or("solid")
    }
    pub fn from_menu_key(k: &str) -> Option<Dash> {
        [Dash::Solid, Dash::Dash, Dash::Dot]
            .into_iter()
            .find(|d| d.menu_key() == k)
    }

    pub fn key(self) -> Option<&'static str> {
        match self {
            Dash::Solid => None,
            Dash::Dash => Some("dash"),
            Dash::Dot => Some("dot"),
        }
    }
}

/// How a label sits in its box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

impl Align {
    /// The CSS `text-align`.
    pub fn css(self) -> &'static str {
        match self {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Align::Left => "l",
            Align::Center => "c",
            Align::Right => "r",
        }
    }
    pub fn from_key(k: &str) -> Option<Align> {
        Some(match k {
            "l" => Align::Left,
            "c" => Align::Center,
            "r" => Align::Right,
            _ => return None,
        })
    }
}

/// The style and grouping an item carries in its `sh`, apart from its shape: groups (outer
/// first), the line style, a box's fill colour, bold/italic text, and for a shape or an arrow
/// its bound label and how it and the shape look. The default is none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    /// A gradient fill (`gr`); `fc` then holds the colour of its middle band.
    pub gr: Option<Grad>,
    pub g: Vec<String>,
    pub d: Dash,
    pub fc: Option<String>,
    pub b: bool,
    pub i: bool,
    /// The label bound to a shape or an arrow (`l`).
    pub l: Option<String>,
    /// Label colour (`tc`); the outline colour when absent.
    pub tc: Option<String>,
    /// Label font size in board units (`fs`); absent: the default for the kind.
    pub fs: Option<f64>,
    /// Label alignment (`ta`); absent: centred (a frame's title: left).
    pub ta: Option<Align>,
    /// The widest an arrow's label grows before it wraps, board units (`lw`); absent: the
    /// default, widened on a long horizontal run.
    pub lw: Option<f64>,
    /// A hand placement of an arrow's label (`lx`, `ly`): its nudge from where the line puts it,
    /// as shares of the board width. Either one set: the label keeps to that spot and the
    /// placer does not move it.
    pub lx: Option<f64>,
    pub ly: Option<f64>,
    /// Where along an arrow's route its label starts, 0 to 1 (`lt`); absent: the middle.
    pub lt: Option<f64>,
    /// An absolute place for an arrow's label centre, page units (`ax`, `ay`): the label sits
    /// exactly there, no search and no nudge; overlaps are reported, never moved.
    pub ax: Option<f64>,
    pub ay: Option<f64>,
    /// Corner radius of a box, a share of its shorter side (`rr`).
    pub rr: Option<f64>,
    /// Opacity of the whole item (`o`); absent: opaque.
    pub o: Option<f64>,
    /// The stable name an item keeps while edits replace it (`rf`).
    pub rf: Option<String>,
    /// How a line is routed (`rt`); absent: by its own nodes (straight when it has none).
    pub rt: Option<crate::route::RouteKind>,
    /// A routed line that keeps off no shapes but its own (`av` false).
    pub no_av: bool,
    /// An arrow that is a deliberate return path (`rtn`): the flow lint leaves it be.
    pub rtn: bool,
    /// A soft drop shadow under a box (`sd`).
    pub sd: bool,
    /// A box's label keeps its font size and wraps to the shape, which grows taller to hold it
    /// (`wr`).
    pub wr: bool,
    /// Where the item sits in the stack (`z`): the stored position of the item it replaced, so
    /// an edit keeps its place. Absent: its own stored position.
    pub z: Option<f64>,
}

/// A linear gradient fill: two colours, the angle they run at (degrees clockwise from 12
/// o'clock) and how hard the change in the middle is (0 smooth to 1 a step).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grad {
    pub from: u32,
    pub to: u32,
    pub angle: f64,
    pub hard: f64,
}

impl Grad {
    /// The colour of the middle band, which a label has to read against.
    pub fn mid(&self) -> String {
        let ch = |s: u32| {
            let (a, b) = ((self.from >> s) & 255, (self.to >> s) & 255);
            (a + b).div_ceil(2)
        };
        format!("#{:02x}{:02x}{:02x}", ch(16), ch(8), ch(0))
    }

    fn from_value(v: &Value) -> Option<Grad> {
        let c = |k: &str| v.get(k).and_then(Value::as_str).and_then(rgb);
        let n = |k: &str| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite());
        Some(Grad {
            from: c("f")?,
            to: c("t")?,
            angle: n("a").unwrap_or(0.0).rem_euclid(360.0),
            hard: n("h").unwrap_or(0.0).clamp(0.0, 1.0),
        })
    }

    fn to_json(self) -> J {
        J::obj([
            ("f", J::str(format!("#{:06x}", self.from))),
            ("t", J::str(format!("#{:06x}", self.to))),
            ("a", J::Num(self.angle)),
            ("h", J::Num(self.hard)),
        ])
    }
}

/// The deepest a group may nest, as the relay allows.
pub const MAX_GROUP_DEPTH: usize = 8;

impl Style {
    /// Read leniently from an item's `sh`: what is not understood is left at its default.
    pub fn from_value(v: Option<&Value>) -> Style {
        let Some(v) = v else { return Style::default() };
        let g: Vec<String> = v
            .get("g")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .take(MAX_GROUP_DEPTH)
                    .collect()
            })
            .unwrap_or_default();
        let d = match v.get("d").and_then(Value::as_str) {
            Some("dash") => Dash::Dash,
            Some("dot") => Dash::Dot,
            _ => Dash::Solid,
        };
        let fc = v
            .get("fc")
            .and_then(Value::as_str)
            .filter(|c| is_colour(c))
            .map(str::to_ascii_lowercase);
        let flag = |k| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        let colour = |k| {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|c| is_colour(c))
                .map(str::to_ascii_lowercase)
        };
        let num = |k| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite());
        Style {
            g,
            d,
            fc,
            // text says `b` and `i`; a shape or an arrow, whose `b` is an end, says `tb` and `ti`
            b: flag("b") || flag("tb"),
            i: flag("i") || flag("ti"),
            l: v.get("l").and_then(Value::as_str).map(str::to_string),
            tc: colour("tc"),
            fs: num("fs").filter(|x| *x > 0.0),
            ta: v
                .get("ta")
                .and_then(Value::as_str)
                .and_then(Align::from_key),
            lw: num("lw").filter(|x| *x > 0.0).map(|x| x.clamp(0.05, 3.0)),
            lx: num("lx").map(|x| x.clamp(-1.5, 1.5)),
            ly: num("ly").map(|x| x.clamp(-1.5, 1.5)),
            lt: num("lt").map(|x| x.clamp(0.0, 1.0)),
            ax: num("ax").map(|x| x.clamp(-1.0, 2.0)),
            ay: num("ay").map(|x| x.clamp(-0.5625, 1.125)),
            rr: num("rr").map(|x| x.clamp(0.0, 0.5)),
            o: num("o").map(|x| x.clamp(0.05, 1.0)),
            rf: v.get("rf").and_then(Value::as_str).map(str::to_string),
            rt: v
                .get("rt")
                .and_then(Value::as_str)
                .and_then(crate::route::RouteKind::from_key),
            no_av: v.get("av").and_then(Value::as_bool) == Some(false),
            rtn: v.get("rtn").and_then(Value::as_bool) == Some(true),
            sd: v.get("sd").and_then(Value::as_bool) == Some(true),
            wr: flag("wr"),
            gr: v.get("gr").and_then(Grad::from_value),
            z: v.get("z")
                .and_then(Value::as_f64)
                .filter(|z| *z >= 0.0 && z.is_finite()),
        }
    }

    /// The label and look keys of a shape or an arrow, in the relay's canonical order.
    fn look_fields(&self, boxy: bool) -> Vec<(&'static str, J)> {
        let mut f = vec![];
        if let Some(l) = &self.l {
            f.push(("l", J::str(l)));
        }
        if let Some(c) = &self.tc {
            f.push(("tc", J::str(c)));
        }
        if let Some(x) = self.fs {
            f.push(("fs", J::Num(x)));
        }
        if self.b {
            f.push(("tb", J::Bool(true)));
        }
        if self.i {
            f.push(("ti", J::Bool(true)));
        }
        if let Some(a) = self.ta {
            f.push(("ta", J::str(a.key())));
        }
        if let (false, Some(x)) = (boxy, self.lw) {
            f.push(("lw", J::Num(x)));
        }
        for (k, v) in [
            ("lx", self.lx),
            ("ly", self.ly),
            ("lt", self.lt),
            ("ax", self.ax),
            ("ay", self.ay),
        ] {
            if let (false, Some(x)) = (boxy, v) {
                f.push((k, J::Num(x)));
            }
        }
        if let (true, Some(x)) = (boxy, self.rr) {
            f.push(("rr", J::Num(x)));
        }
        if let (false, Some(k)) = (boxy, self.rt) {
            f.push(("rt", J::str(k.key())));
            if self.no_av {
                f.push(("av", J::Bool(false)));
            }
        }
        if let (false, true) = (boxy, self.rtn) {
            f.push(("rtn", J::Bool(true)));
        }
        if let Some(x) = self.o {
            f.push(("o", J::Num(x)));
        }
        if let (true, true) = (boxy, self.sd) {
            f.push(("sd", J::Bool(true)));
        }
        if boxy && self.wr {
            f.push(("wr", J::Bool(true)));
        }
        if let (true, Some(g)) = (boxy, self.gr) {
            f.push(("gr", g.to_json()));
        }
        if let Some(r) = &self.rf {
            f.push(("rf", J::str(r)));
        }
        f
    }

    /// The outermost group, which a click selects.
    pub fn top(&self) -> Option<&str> {
        self.g.first().map(String::as_str)
    }
}

/// `#rrggbb`.
pub fn is_colour(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// An item's `sh` as the relay writes it back (the canonical form), so a round trip is
/// unchanged: a shape or line with its style, text with b/i/g, or ink with groups. `None`
/// when there is nothing to say (plain text or ink).
pub fn sh_json(sh: Option<&Shape>, st: &Style, text: bool) -> Option<J> {
    let g = || ("g", J::Arr(st.g.iter().map(J::str).collect()));
    let mut f = match sh {
        Some(Shape::Box { kind, fill, n }) => {
            let mut f = vec![
                ("k", J::str(kind.key())),
                ("n", J::str(n)),
                ("f", J::Bool(*fill)),
            ];
            if let Some(fc) = &st.fc {
                f.push(("fc", J::str(fc)));
            }
            f.extend(st.look_fields(true));
            f
        }
        Some(Shape::Line { h, a, b, bends }) => {
            let mut f = vec![("k", J::str("line")), ("h", J::str(h.key()))];
            if let Some(a) = a {
                f.push(("a", a.to_json()));
            }
            if let Some(b) = b {
                f.push(("b", b.to_json()));
            }
            if !bends.is_empty() {
                f.push((
                    "w",
                    J::Arr(bends.iter().map(|&(x, y)| J::nums(&[x, y])).collect()),
                ));
            }
            f.extend(st.look_fields(false));
            f
        }
        None if text => {
            if !st.b && !st.i && st.g.is_empty() && st.rf.is_none() && st.z.is_none() {
                return None;
            }
            let mut f = vec![("k", J::str("text"))];
            if st.b {
                f.push(("b", J::Bool(true)));
            }
            if st.i {
                f.push(("i", J::Bool(true)));
            }
            if let Some(r) = &st.rf {
                f.push(("rf", J::str(r)));
            }
            if !st.g.is_empty() {
                f.push(g());
            }
            if let Some(z) = st.z {
                f.push(("z", J::Num(z)));
            }
            return Some(J::obj(f));
        }
        None => {
            if st.g.is_empty() && st.rf.is_none() && st.z.is_none() {
                return None;
            }
            let mut f = vec![("k", J::str("ink"))];
            if !st.g.is_empty() {
                f.push(g());
            }
            if let Some(r) = &st.rf {
                f.push(("rf", J::str(r)));
            }
            if let Some(z) = st.z {
                f.push(("z", J::Num(z)));
            }
            return Some(J::obj(f));
        }
    };
    if let Some(d) = st.d.key() {
        f.push(("d", J::str(d)));
    }
    if !st.g.is_empty() {
        f.push(g());
    }
    if let Some(z) = st.z {
        f.push(("z", J::Num(z)));
    }
    Some(J::obj(f))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Box {
        kind: BoxKind,
        fill: bool,
        n: String,
    },
    Line {
        h: Heads,
        a: Option<Anchor>,
        b: Option<Anchor>,
        /// Bend nodes between the two ends, in order (ADR 0003; wire key `w`). Empty: straight.
        bends: Vec<(f64, f64)>,
    },
}

/// Most bend nodes on a line; the relay refuses more.
pub const MAX_BENDS: usize = 16;

/// The bend nodes of a wire line: 1..=MAX_BENDS finite `[x, y]` pairs. A bad list is `None`.
fn bends_from_value(v: Option<&Value>) -> Option<Vec<(f64, f64)>> {
    let Some(v) = v else { return Some(vec![]) };
    let l = v
        .as_array()
        .filter(|l| !l.is_empty() && l.len() <= MAX_BENDS)?;
    l.iter()
        .map(|p| {
            let p = p.as_array().filter(|p| p.len() == 2)?;
            let (x, y) = (p[0].as_f64()?, p[1].as_f64()?);
            (x.is_finite() && y.is_finite()).then_some((x, y))
        })
        .collect()
}

impl Shape {
    /// The `sh` of an item. A shape this page cannot read is `None`, and the item is then
    /// drawn as the two-point stroke its `pts` make.
    pub fn from_value(v: &Value) -> Option<Shape> {
        match v.get("k")?.as_str()? {
            "line" => {
                let h = match v.get("h") {
                    None => Heads::End,
                    Some(h) => Heads::from_key(h.as_str()?)?,
                };
                let end = |k: &str| match v.get(k) {
                    None => Some(None),
                    Some(e) => Anchor::from_value(e).map(Some),
                };
                Some(Shape::Line {
                    h,
                    a: end("a")?,
                    b: end("b")?,
                    bends: bends_from_value(v.get("w"))?,
                })
            }
            k => {
                let n = v.get("n")?.as_str()?.to_string();
                Some(Shape::Box {
                    kind: BoxKind::from_wire(k, &n)?,
                    fill: v.get("f").and_then(Value::as_bool).unwrap_or(false),
                    n,
                })
            }
        }
    }

    /// As the relay writes it back (the canonical form), with no style.
    pub fn to_json(&self) -> J {
        sh_json(Some(self), &Style::default(), false).expect("a shape always has an sh")
    }

    pub fn node(&self) -> Option<&str> {
        match self {
            Shape::Box { n, .. } => Some(n),
            Shape::Line { .. } => None,
        }
    }

    pub fn is_line(&self) -> bool {
        matches!(self, Shape::Line { .. })
    }

    /// Whether this line has an end on node `n`.
    pub fn touches(&self, n: &str) -> bool {
        match self {
            Shape::Line { a, b, .. } => [a, b].into_iter().flatten().any(|e| e.n == n),
            Shape::Box { .. } => false,
        }
    }
}

/// The box of a shape's `pts`, as `[x0, y0, x1, y1]` with `x0 <= x1` and `y0 <= y1`.
pub fn norm_box(pts: &[f64]) -> Option<[f64; 4]> {
    if pts.len() < 6 {
        return None;
    }
    let (ax, ay, bx, by) = (pts[0], pts[1], pts[3], pts[4]);
    Some([ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)])
}

/// How far a parallelogram leans, a share of its width.
pub const PARA_SKEW: f64 = 0.18;
/// How much of its width a hexagon's corners are cut by, each side.
pub const HEX_CUT: f64 = 0.2;
/// How far above a document's bottom its wavy edge runs, a share of its height.
pub const DOC_WAVE: f64 = 0.08;

/// The point at side `s`, `t` along it, on a shape of `kind` in box `bb`. Sides run
/// clockwise: a box's top, right, bottom, left; an ellipse's quarter arcs around the top,
/// right, bottom and left points; a triangle's right edge, base, left edge (apex at the top
/// centre). `t = 0.5` is the middle of the side.
pub fn anchor_point(kind: BoxKind, bb: &[f64; 4], s: u8, t: f64) -> (f64, f64) {
    let [x0, y0, x1, y1] = *bb;
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let lerp = |a: (f64, f64), b: (f64, f64)| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    match kind {
        BoxKind::Rect | BoxKind::Cyl | BoxKind::Frame => match s % 4 {
            0 => lerp((x0, y0), (x1, y0)),
            1 => lerp((x1, y0), (x1, y1)),
            2 => lerp((x1, y1), (x0, y1)),
            _ => lerp((x0, y1), (x0, y0)),
        },
        BoxKind::Doc => {
            // the bottom edge is a wave about its baseline, a little above the box's bottom
            let yb = y1 - (y1 - y0) * DOC_WAVE;
            match s % 4 {
                0 => lerp((x0, y0), (x1, y0)),
                1 => lerp((x1, y0), (x1, yb)),
                2 => lerp((x1, yb), (x0, yb)),
                _ => lerp((x0, yb), (x0, y0)),
            }
        }
        BoxKind::Diamond => {
            // each side runs through its own vertex (at t 0.5): from the vertex before it,
            // through it, to the vertex after it
            let v = [(cx, y0), (x1, cy), (cx, y1), (x0, cy)];
            let (prev, me, next) = (
                v[(s as usize + 3) % 4],
                v[s as usize % 4],
                v[(s as usize + 1) % 4],
            );
            if t < 0.5 {
                let u = t * 2.0;
                (prev.0 + (me.0 - prev.0) * u, prev.1 + (me.1 - prev.1) * u)
            } else {
                let u = (t - 0.5) * 2.0;
                (me.0 + (next.0 - me.0) * u, me.1 + (next.1 - me.1) * u)
            }
        }
        BoxKind::Para => {
            let k = (x1 - x0) * PARA_SKEW;
            match s % 4 {
                0 => lerp((x0 + k, y0), (x1, y0)),
                1 => lerp((x1, y0), (x1 - k, y1)),
                2 => lerp((x1 - k, y1), (x0, y1)),
                _ => lerp((x0, y1), (x0 + k, y0)),
            }
        }
        BoxKind::Hex => {
            let k = (x1 - x0) * HEX_CUT;
            // top and bottom are single edges; the right and left sides bend at their vertex
            match s % 4 {
                0 => lerp((x0 + k, y0), (x1 - k, y0)),
                1 => {
                    if t < 0.5 {
                        let u = t * 2.0;
                        ((x1 - k) + k * u, y0 + (cy - y0) * u)
                    } else {
                        let u = (t - 0.5) * 2.0;
                        (x1 - k * u, cy + (y1 - cy) * u)
                    }
                }
                2 => lerp((x1 - k, y1), (x0 + k, y1)),
                _ => {
                    if t < 0.5 {
                        let u = t * 2.0;
                        ((x0 + k) - k * u, y1 + (cy - y1) * u)
                    } else {
                        let u = (t - 0.5) * 2.0;
                        (x0 + k * u, cy + (y0 - cy) * u)
                    }
                }
            }
        }
        BoxKind::Ellipse => {
            // y grows downwards, so the top is at -pi/2 and clockwise is increasing angle
            let a = -FRAC_PI_2 + (s % 4) as f64 * FRAC_PI_2 + (t - 0.5) * FRAC_PI_2;
            (
                cx + (x1 - x0) / 2.0 * a.cos(),
                cy + (y1 - y0) / 2.0 * a.sin(),
            )
        }
        BoxKind::Tri => {
            let (ap, br, bl) = ((cx, y0), (x1, y1), (x0, y1));
            match s.min(2) {
                0 => lerp(ap, br),
                1 => lerp(br, bl),
                _ => lerp(bl, ap),
            }
        }
    }
}

/// The anchors a side offers: the corner it starts at and its middle, or that corner and every
/// sub-anchor once it is expanded.
///
/// A-185: a corner is its side's `t` 0, which the wire has always allowed. The side before it
/// ends there, at its own `t` 1, and does not offer it, so a shape shows each corner once. An
/// ellipse has no corners: its sides meet on the diagonals, and those four points stand in.
pub fn side_ts(expanded: bool) -> Vec<f64> {
    if expanded {
        (0..SUBS).map(|k| k as f64 / SUBS as f64).collect()
    } else {
        vec![0.0, 0.5]
    }
}

/// One shape the scene knows: its kind and box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    pub kind: BoxKind,
    pub bb: [f64; 4],
}

/// One line as drawn: its ends after attaching, its width and heads.
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub id: String,
    pub p: [f64; 4],
    pub w: f64,
    pub h: Heads,
    ends: [Option<Anchor>; 2],
    /// Bend nodes, in order from the start to the end (empty: a straight line).
    pub bends: Vec<(f64, f64)>,
    /// The line's label style and ink, when it has a label (for placing it among the others).
    lab: Option<Box<(Style, String)>>,
}

/// Arrow label boxes (board px, by line order) with the view width they were worked out for.
type LabelBoxes = (u64, Vec<Option<[f64; 4]>>);

/// What drawing a line needs to know about the rest of the board: where every shape is, and
/// every line below it (for the ripples where it crosses them). Built from the visible items,
/// in board order (the latest item with a node name wins).
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub nodes: HashMap<String, Node>,
    /// Whether a line is drawn with a small ripple where it crosses a line below it. Off
    /// unless the viewer turns it on (A-185): it is drawing only, so a fresh scene has it off
    /// and whoever builds one for a viewer sets it.
    pub hop: bool,
    /// Node names that exist only on a hidden layer: a line on them hides too.
    hidden_nodes: HashSet<String>,
    /// Each node's place in the board order, for which is on top.
    z: HashMap<String, usize>,
    segs: Vec<Seg>,
    index: HashMap<String, usize>,
    /// Where each arrow's label goes (its text box, board px, by line order) at the view width
    /// it was worked out for: the labels are placed one after the other, each off the ones
    /// before it. Worked out when first asked for.
    label_boxes: std::cell::RefCell<Option<LabelBoxes>>,
    /// How the host measures label text, for the placement of arrow labels.
    measure: crate::label::Measurer,
    /// Set by [`Scene::build_bounded`]: shapes from this place in the board order on are in
    /// nobody's way.
    full: Option<usize>,
    /// The number of lines before that place, when there are lines after it.
    full_segs: Option<usize>,
}

impl Seg {
    /// The route: both ends and the bend nodes, in board px at width `bw`.
    pub fn route(&self, bw: f64) -> Vec<(f64, f64)> {
        let mut r = vec![(self.p[0] * bw, self.p[1] * bw)];
        r.extend(self.bends.iter().map(|&(x, y)| (x * bw, y * bw)));
        r.push((self.p[2] * bw, self.p[3] * bw));
        r
    }

    /// The names of the shapes the line is attached to, at its start and its end.
    pub fn attached(&self) -> [Option<&str>; 2] {
        [
            self.ends[0].as_ref().map(|a| a.n.as_str()),
            self.ends[1].as_ref().map(|a| a.n.as_str()),
        ]
    }
}

impl Scene {
    /// `hidden(item)` says whether the item is on a hidden layer.
    pub fn build<'a>(
        items: impl IntoIterator<Item = &'a Item> + Clone,
        hidden: impl Fn(&Item) -> bool,
    ) -> Scene {
        Self::build_with(items, hidden, None)
    }

    /// [`Scene::build`] for a server, where laying out a big board must cost little more than
    /// laying out its first `full` items: routing and label placement grow with the square of
    /// what is in the way, and more. Every item is in the scene, but only the first `full`, in
    /// the order given, are in anybody's way. An arrow after them keeps the nodes written with
    /// it, is routed round no shape and has its label placed as if it were alone. A board of
    /// up to `full` items comes out as [`Scene::build`] makes it.
    pub fn build_bounded<'a>(
        items: impl IntoIterator<Item = &'a Item> + Clone,
        hidden: impl Fn(&Item) -> bool,
        full: usize,
    ) -> Scene {
        Self::build_with(items, hidden, Some(full))
    }

    fn build_with<'a>(
        items: impl IntoIterator<Item = &'a Item> + Clone,
        hidden: impl Fn(&Item) -> bool,
        full: Option<usize>,
    ) -> Scene {
        let mut sc = Scene {
            full,
            ..Scene::default()
        };
        // A name belongs to the layer that used it first (S1): another layer's box with the
        // same name is drawn but holds no arrows, so it cannot take over someone's lines.
        let mut owner: HashMap<&str, Option<i64>> = HashMap::new();
        for (i, it) in items.clone().into_iter().enumerate() {
            if let (Some(Shape::Box { kind, n, .. }), Some(bb)) = (&it.sh, norm_box(&it.pts)) {
                if *owner.entry(n.as_str()).or_insert(it.l) != it.l {
                    continue;
                }
                if hidden(it) {
                    sc.hidden_nodes.insert(n.clone());
                } else {
                    sc.nodes.insert(n.clone(), Node { kind: *kind, bb });
                    sc.z.insert(n.clone(), i);
                }
            }
        }
        let mut lanes: Vec<(usize, f64)> = Vec::new();
        for (i, it) in items.into_iter().enumerate() {
            if it.sh.as_ref().is_some_and(Shape::is_line) && !hidden(it) {
                let late = full.is_some_and(|f| i >= f);
                if late && sc.full_segs.is_none() {
                    sc.full_segs = Some(sc.segs.len());
                }
                if let Some(seg) = sc.resolve_as(it, |_: &str| None, late) {
                    if !late && it.st.rt.is_some() && !seg.bends.is_empty() {
                        lanes.push((sc.segs.len(), crate::lanes::lane_gap(it.w, it.st.fs)));
                    }
                    sc.index.insert(it.id.clone(), sc.segs.len());
                    sc.segs.push(seg);
                }
            }
        }
        sc.separate_lanes(&lanes);
        sc
    }

    /// Routed lines that run side by side in one channel are moved apart (the least gap is
    /// twice the stroke width plus a line of label text), so no two share a run.
    fn separate_lanes(&mut self, lanes: &[(usize, f64)]) {
        if lanes.len() < 2 {
            return;
        }
        let mut paths: Vec<Vec<(f64, f64)>> = lanes
            .iter()
            .map(|&(i, _)| {
                let s = &self.segs[i];
                let mut p = vec![(s.p[0], s.p[1])];
                p.extend(s.bends.iter().copied());
                p.push((s.p[2], s.p[3]));
                p
            })
            .collect();
        let gaps: Vec<f64> = lanes.iter().map(|l| l.1).collect();
        let boxes: Vec<[f64; 4]> = self
            .nodes
            .iter()
            .filter(|(n, nd)| nd.kind != BoxKind::Frame && self.in_way(n))
            .map(|(_, nd)| nd.bb)
            .collect();
        let mut frames: Vec<[f64; 4]> = self
            .nodes
            .iter()
            .filter(|(n, nd)| nd.kind == BoxKind::Frame && self.in_way(n))
            .map(|(_, nd)| nd.bb)
            .collect();
        // the map's order differs from run to run, and the spreading depends on the order
        frames.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        let before = paths.clone();
        // a run is not spread into a frame its arrow neither starts nor ends in
        crate::lanes::separate_off(&mut paths, &gaps, &boxes, &frames);
        for ((&(i, _), p), q) in lanes.iter().zip(&paths).zip(&before) {
            if p != q {
                self.segs[i].bends = p[1..p.len() - 1].to_vec();
            }
        }
    }

    /// A line's ends: attached ends at their anchor, free ends where they were drawn. `None`
    /// when it is not a line, has too few points, or an end is on a hidden shape.
    pub fn resolve(&self, it: &Item) -> Option<Seg> {
        self.resolve_with(it, None)
    }

    /// [`Scene::resolve`], as if node `moved.0` were at `moved.1` (a shape being dragged).
    pub fn resolve_with(&self, it: &Item, moved: Option<(&str, &Node)>) -> Option<Seg> {
        self.resolve_in(it, |n| moved.filter(|m| m.0 == n).map(|m| *m.1))
    }

    /// [`Scene::resolve`], with the nodes `moved` gives standing where it says (a selection
    /// being dragged).
    pub fn resolve_in(&self, it: &Item, moved: impl Fn(&str) -> Option<Node>) -> Option<Seg> {
        self.resolve_as(it, moved, false)
    }

    /// [`Scene::resolve_in`]; `late` routes the line round no shape ([`Scene::build_bounded`]).
    fn resolve_as(
        &self,
        it: &Item,
        moved: impl Fn(&str) -> Option<Node>,
        late: bool,
    ) -> Option<Seg> {
        let Some(Shape::Line { h, a, b, bends }) = &it.sh else {
            return None;
        };
        if it.pts.len() < 6 {
            return None;
        }
        let end = |e: &Option<Anchor>, x: f64, y: f64| -> Option<(f64, f64)> {
            match e {
                None => Some((x, y)),
                Some(e) => match moved(&e.n).or_else(|| self.nodes.get(&e.n).copied()) {
                    Some(nd) => Some(anchor_point(nd.kind, &nd.bb, e.s, e.t)),
                    None if self.hidden_nodes.contains(&e.n) => None,
                    // the shape is gone (erased by its owner): the end stays where it was drawn
                    None => Some((x, y)),
                },
            }
        };
        let (ax, ay) = end(a, it.pts[0], it.pts[1])?;
        let (bx, by) = end(b, it.pts[3], it.pts[4])?;
        let p = [ax, ay, bx, by];
        // an automatic route follows the ends it is attached to; any other keeps its nodes
        let written = [it.pts[0], it.pts[1], it.pts[3], it.pts[4]];
        let free = it.st.no_av || late;
        let bends = if let Some(kind) = it.st.rt {
            // the nodes written with the line may go round frames and other arrows, which a
            // line routed alone here cannot know of: they are drawn while they still fit
            self.kept(kind, free, a, b, &p, bends, &moved)
                .unwrap_or_else(|| self.routed(kind, free, a, b, &p, &moved))
        } else if is_auto(&written, bends) {
            elbow(&p)
        } else {
            bends.clone()
        };
        Some(Seg {
            id: it.id.clone(),
            p,
            w: it.w,
            h: *h,
            ends: [a.clone(), b.clone()],
            bends,
            lab: it
                .st
                .l
                .as_ref()
                .filter(|t| !t.trim().is_empty())
                .map(|_| Box::new((it.st.clone(), it.c.clone()))),
        })
    }

    /// The written nodes `w` of an elbow or curve route, squared onto the ends `p`, when they
    /// still fit: every piece square, each end left outwards from its side, and (unless
    /// `free`) no shape in the way.
    #[allow(clippy::too_many_arguments)]
    fn kept(
        &self,
        kind: crate::route::RouteKind,
        free: bool,
        a: &Option<Anchor>,
        b: &Option<Anchor>,
        p: &[f64; 4],
        w: &[(f64, f64)],
        moved: &impl Fn(&str) -> Option<Node>,
    ) -> Option<Vec<(f64, f64)>> {
        // written nodes are rounded to four places
        const SLACK: f64 = 2e-4;
        if kind == crate::route::RouteKind::Lazy || w.is_empty() {
            return None;
        }
        let mut q = w.to_vec();
        let last = q.len() - 1;
        for (i, x, y) in [(0, p[0], p[1]), (last, p[2], p[3])] {
            if (q[i].0 - x).abs() <= SLACK {
                q[i].0 = x;
            } else if (q[i].1 - y).abs() <= SLACK {
                q[i].1 = y;
            } else {
                return None;
            }
        }
        let square = q
            .windows(2)
            .all(|s| (s[0].0 - s[1].0).abs() <= SLACK || (s[0].1 - s[1].1).abs() <= SLACK);
        if !square {
            return None;
        }
        let node = |n: &str| moved(n).or_else(|| self.nodes.get(n).copied());
        for (e, at, next) in [(a, (p[0], p[1]), q[0]), (b, (p[2], p[3]), q[last])] {
            let Some(e) = e else { continue };
            let Some(nd) = node(&e.n) else { continue };
            let out = crate::route::normal(nd.kind == BoxKind::Tri, e.s % 4);
            if (next.0 - at.0) * out.0 + (next.1 - at.1) * out.1 <= 0.0 {
                return None;
            }
        }
        if !free {
            let names: Vec<&str> = [a, b]
                .iter()
                .filter_map(|e| e.as_ref().map(|e| e.n.as_str()))
                .collect();
            let others: Vec<[f64; 4]> = self
                .nodes
                .iter()
                .filter(|(n, nd)| {
                    nd.kind != BoxKind::Frame && !names.contains(&n.as_str()) && self.in_way(n)
                })
                .map(|(_, nd)| nd.bb)
                .collect();
            if !crate::route::clear_of((p[0], p[1]), &q, (p[2], p[3]), &others) {
                return None;
            }
            // the end shapes may only be touched by the first and last piece
            let own: Vec<[f64; 4]> = names.iter().filter_map(|n| node(n)).map(|n| n.bb).collect();
            if q.len() > 1 && !crate::route::clear_of(q[0], &q[1..last], q[last], &own) {
                return None;
            }
        }
        Some(q)
    }

    /// The nodes of a routed line (S2-5) from `p[0..2]` to `p[2..4]`: square to the sides it is
    /// attached to, round every shape but its own unless `free`.
    fn routed(
        &self,
        kind: crate::route::RouteKind,
        free: bool,
        a: &Option<Anchor>,
        b: &Option<Anchor>,
        p: &[f64; 4],
        moved: &impl Fn(&str) -> Option<Node>,
    ) -> Vec<(f64, f64)> {
        if kind == crate::route::RouteKind::Smooth {
            return Vec::new();
        }
        let node = |n: &str| moved(n).or_else(|| self.nodes.get(n).copied());
        let end = |e: &Option<Anchor>, at: (f64, f64)| crate::route::End {
            at,
            out: e.as_ref().and_then(|e| {
                node(&e.n).map(|nd| crate::route::normal(nd.kind == BoxKind::Tri, e.s % 4))
            }),
        };
        let own: Vec<[f64; 4]> = [a, b]
            .iter()
            .filter_map(|e| e.as_ref().and_then(|e| node(&e.n)).map(|nd| nd.bb))
            .collect();
        let names: Vec<&str> = [a, b]
            .iter()
            .filter_map(|e| e.as_ref().map(|e| e.n.as_str()))
            .collect();
        let others: Vec<[f64; 4]> = if free {
            Vec::new()
        } else {
            self.nodes
                .iter()
                .filter(|(n, nd)| {
                    nd.kind != BoxKind::Frame && !names.contains(&n.as_str()) && self.in_way(n)
                })
                .map(|(_, nd)| nd.bb)
                .collect()
        };
        crate::route::route(
            kind,
            end(a, (p[0], p[1])),
            end(b, (p[2], p[3])),
            &others,
            &own,
            !free,
        )
    }

    /// The nodes a routed line from `p[0..2]` to `p[2..4]` between the shapes `a` and `b` gets.
    pub fn route_nodes(
        &self,
        kind: crate::route::RouteKind,
        free: bool,
        a: &Option<Anchor>,
        b: &Option<Anchor>,
        p: &[f64; 4],
    ) -> Vec<(f64, f64)> {
        self.routed(kind, free, a, b, p, &|_: &str| None)
    }

    /// Every line as drawn.
    pub fn segs(&self) -> &[Seg] {
        &self.segs
    }

    /// What an arrow's label must stay off, board px at width `bw`: every shape, the borders of
    /// frames, and every other line.
    pub fn obstacles_for(&self, id: &str, bw: f64) -> crate::label::Obstacles {
        let mut o = crate::label::Obstacles::default();
        let at = self.index.get(id).copied();
        if let Some(own) = at.map(|i| &self.segs[i]) {
            o.own_w = line_w(own.w, bw, 0.5);
        }
        if at.is_some_and(|i| self.late_seg(i)) {
            return o;
        }
        for (name, nd) in self.nodes.iter().filter(|(n, _)| self.in_way(n)) {
            let r = nd.bb.map(|v| v * bw);
            if nd.kind == BoxKind::Frame {
                o.frames.push((r, name.clone()));
            } else {
                o.solid.push((r, name.clone()));
            }
        }
        let early = self.full_segs.unwrap_or(self.segs.len());
        for sg in self.segs[..early].iter().filter(|s| s.id != id) {
            let mut pl = vec![(sg.p[0] * bw, sg.p[1] * bw)];
            pl.extend(sg.bends.iter().map(|&(x, y)| (x * bw, y * bw)));
            pl.push((sg.p[2] * bw, sg.p[3] * bw));
            o.lines.push((pl, sg.id.clone()));
        }
        o
    }

    /// The text boxes (board px at width `bw`) of the labels of every arrow, in line order, each
    /// placed off the labels before it. Text is measured with the scene's measure (0.55 em a character unless the host gave one).
    fn label_cache(&self, bw: f64) -> std::cell::Ref<'_, Vec<Option<[f64; 4]>>> {
        let key = bw.to_bits();
        let fresh = self
            .label_boxes
            .borrow()
            .as_ref()
            .is_some_and(|(k, _)| *k == key);
        if !fresh {
            let mut boxes = vec![None; self.segs.len()];
            let mut earlier: Vec<([f64; 4], String)> = Vec::new();
            for (i, sg) in self.segs.iter().enumerate() {
                let Some(lab) = &sg.lab else { continue };
                let mut m = |s: &str| self.measure.width(lab.0.b, lab.0.i, s);
                let mut obs = self.obstacles_for(&sg.id, bw);
                let late = self.late_seg(i);
                if !late {
                    obs.labels = earlier.clone();
                }
                let route = sg.route(bw);
                if let Some(p) = crate::label::on_line(&route, &lab.0, &lab.1, bw, &mut m, &obs) {
                    if !late {
                        earlier.push((p.bounds, sg.id.clone()));
                    }
                    boxes[i] = Some(p.bounds);
                }
            }
            *self.label_boxes.borrow_mut() = Some((key, boxes));
        }
        std::cell::Ref::map(self.label_boxes.borrow(), |c| &c.as_ref().unwrap().1)
    }

    /// Give the scene the host's text measure (the canvas), so labels are placed and nudged with
    /// the widths they are drawn with. Drops the placements worked out so far.
    pub fn set_measure(&mut self, m: crate::label::Measurer) {
        self.measure = m;
        *self.label_boxes.borrow_mut() = None;
    }

    /// The text box of arrow `id`'s label (board px at width `bw`), as the scene places it.
    pub fn label_box(&self, id: &str, bw: f64) -> Option<[f64; 4]> {
        let i = *self.index.get(id)?;
        self.label_cache(bw).get(i).copied().flatten()
    }

    /// Where arrow `id`'s label would sit without a hand placement: its centre in board px.
    pub fn label_home(&self, id: &str, bw: f64) -> Option<(f64, f64)> {
        let sg = self.seg(id)?;
        let lab = sg.lab.as_ref()?;
        let st = Style {
            lx: Some(0.0),
            ly: Some(0.0),
            ax: None,
            ay: None,
            ..lab.0.clone()
        };
        let mut m = |s: &str| self.measure.width(lab.0.b, lab.0.i, s);
        let obs = crate::label::Obstacles {
            own_w: line_w(sg.w, bw, 0.5),
            ..Default::default()
        };
        let p = crate::label::on_line(&sg.route(bw), &st, &lab.1, bw, &mut m, &obs)?;
        Some((
            (p.bounds[0] + p.bounds[2]) / 2.0,
            (p.bounds[1] + p.bounds[3]) / 2.0,
        ))
    }

    /// Whether shape `n` is one that routes and labels keep off.
    fn in_way(&self, n: &str) -> bool {
        self.full
            .is_none_or(|f| self.z.get(n).is_none_or(|&i| i < f))
    }

    /// Whether line `i` (by line order) is one laid out as if it were alone.
    fn late_seg(&self, i: usize) -> bool {
        self.full_segs.is_some_and(|n| i >= n)
    }

    pub fn seg(&self, id: &str) -> Option<&Seg> {
        self.index.get(id).map(|&i| &self.segs[i])
    }

    /// The topmost shape within `near` (board units) of `(x, y)`, other than `except`.
    pub fn top_node(
        &self,
        x: f64,
        y: f64,
        near: f64,
        except: Option<&str>,
    ) -> Option<(&str, &Node)> {
        self.nodes
            .iter()
            .filter(|(n, _)| Some(n.as_str()) != except)
            .filter(|(_, nd)| {
                let [x0, y0, x1, y1] = nd.bb;
                x >= x0 - near && x <= x1 + near && y >= y0 - near && y <= y1 + near
            })
            .max_by_key(|(n, _)| self.z.get(*n).copied().unwrap_or(0))
            .map(|(n, nd)| (n.as_str(), nd))
    }

    /// Whether any visible line is attached to node `n` (moving it means a full redraw).
    pub fn attached(&self, n: &str) -> bool {
        self.segs
            .iter()
            .any(|s| s.ends.iter().flatten().any(|e| e.n == n))
    }

    /// The crossings of line `id`: where it crosses a line below it, as distances (board
    /// units) from its start, sorted. Only the upper line of a crossing ripples, so each
    /// crossing is drawn once. This is where they are; [`Scene::hop`] says whether they are
    /// drawn.
    pub fn hops(&self, id: &str, bw: f64) -> Vec<f64> {
        let Some(&i) = self.index.get(id) else {
            return vec![];
        };
        let me = &self.segs[i];
        let [ax, ay, bx, by] = me.p;
        let len = (bx - ax).hypot(by - ay);
        if len == 0.0 {
            return vec![];
        }
        let r = hop_r(me.w, bw) / bw;
        let (h0, h1) = (
            if me.h.at_start() {
                head_len(me.w, bw) / bw
            } else {
                0.0
            },
            if me.h.at_end() {
                head_len(me.w, bw) / bw
            } else {
                0.0
            },
        );
        let mut out: Vec<f64> = self.segs[..i]
            .iter()
            .filter(|o| !shares_end(me, o))
            .filter_map(|o| cross(&me.p, &o.p))
            .map(|u| u * len)
            .filter(|d| *d > h0 + r && *d < len - h1 - r)
            .collect();
        out.sort_by(f64::total_cmp);
        // ripples that would overlap are drawn as the first of them
        let mut kept: Vec<f64> = Vec::with_capacity(out.len());
        for d in out {
            if kept.last().is_none_or(|k| d - k >= 2.0 * r) {
                kept.push(d);
            }
        }
        kept
    }

    /// A line's box, board units, with room for its heads and ripples.
    pub fn bbox(&self, id: &str, bw: f64) -> Option<[f64; 4]> {
        let s = self.seg(id)?;
        let m = (head_len(s.w, bw).max(hop_r(s.w, bw)) + line_w(s.w, bw, 0.5)) / bw;
        let [ax, ay, bx, by] = s.p;
        let (mut x0, mut y0, mut x1, mut y1) = (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by));
        for &(x, y) in &s.bends {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        Some([x0 - m, y0 - m, x1 + m, y1 + m])
    }
}

/// How far a node may sit from the automatic elbow and still count as on it, board units
/// (0.5% of the board's width). ADR 0003.
pub const AUTO_TOL: f64 = 0.005;

/// The automatic route between the ends `p` (A-251): two nodes, so the line leaves each end
/// straight and turns twice. It runs across first when it is wider than tall, down first when
/// it is taller. Ends in line with each other need no node (empty). Rounded to 4 places, as the
/// wire keeps them.
pub fn elbow(p: &[f64; 4]) -> Vec<(f64, f64)> {
    let [ax, ay, bx, by] = *p;
    let r = |v: f64| (v * 1e4).round() / 1e4;
    let (dx, dy) = ((bx - ax).abs(), (by - ay).abs());
    if dx < 1e-4 || dy < 1e-4 {
        return vec![];
    }
    if dx >= dy {
        let mx = r((ax + bx) / 2.0);
        vec![(mx, r(ay)), (mx, r(by))]
    } else {
        let my = r((ay + by) / 2.0);
        vec![(r(ax), my), (r(bx), my)]
    }
}

/// Whether a line with ends `p` (as last written) and nodes `bends` is on its automatic route:
/// the nodes are the [`elbow`] of its ends, to within [`AUTO_TOL`]. Such a line is routed again
/// when a shape it is attached to moves; one whose node was dragged elsewhere stays put, and
/// one dragged back onto the elbow is automatic again. A straight line (no nodes) is not.
pub fn is_auto(p: &[f64; 4], bends: &[(f64, f64)]) -> bool {
    let e = elbow(p);
    !bends.is_empty()
        && e.len() == bends.len()
        && e.iter()
            .zip(bends)
            .all(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1) <= AUTO_TOL)
}

/// Two lines with an end on the same anchor meet there; that is not a crossing.
fn shares_end(a: &Seg, b: &Seg) -> bool {
    a.ends
        .iter()
        .flatten()
        .any(|x| b.ends.iter().flatten().any(|y| x.same(y)))
}

/// Where segment `a` properly crosses segment `b`, as a fraction along `a`.
fn cross(a: &[f64; 4], b: &[f64; 4]) -> Option<f64> {
    let (rx, ry) = (a[2] - a[0], a[3] - a[1]);
    let (sx, sy) = (b[2] - b[0], b[3] - b[1]);
    let d = rx * sy - ry * sx;
    if d.abs() < 1e-12 {
        return None; // parallel
    }
    let (qx, qy) = (b[0] - a[0], b[1] - a[1]);
    let u = (qx * sy - qy * sx) / d;
    let v = (qx * ry - qy * rx) / d;
    ((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)).then_some(u)
}

/// Half the length of line a ripple takes, in board px: a little more than the line is thick.
pub fn hop_r(w: f64, bw: f64) -> f64 {
    2.0 * line_w(w, bw, 0.5) + 3.0
}

/// How far a ripple rises off its line, in board px: less than half of [`hop_r`], so it reads
/// as a small wave in the line and not as a bubble on it (A-185).
pub fn ripple_h(w: f64, bw: f64) -> f64 {
    0.75 * line_w(w, bw, 0.5) + 1.5
}

/// An arrowhead's length in board px.
/// Capped so a heavy stroke does not get a head bigger than the shapes it joins.
pub const HEAD_MAX: f64 = 30.0;

pub fn head_len(w: f64, bw: f64) -> f64 {
    (3.0 * line_w(w, bw, 0.5) + 8.0).min(HEAD_MAX)
}

/// A shape's path, then fill (and stroke the edge, so a filled shape is the same size as an
/// outlined one) or stroke.
/// A `#rrggbb` colour as 0xrrggbb.
pub fn rgb(c: &str) -> Option<u32> {
    let h = c.strip_prefix('#').filter(|h| h.len() == 6)?;
    u32::from_str_radix(h, 16).ok()
}

/// A shape: its outline, filled with its own colour when `fill`, or with `fc` (a bucket fill,
/// which wins) under the outline.
pub fn box_ops(
    kind: BoxKind,
    bb: &[f64; 4],
    fill: bool,
    fc: Option<&str>,
    d: Dash,
    w: f64,
    bw: f64,
) -> Vec<Op> {
    box_ops_r(kind, bb, fill, fc, d, w, bw, None)
}

/// [`box_ops`] with a corner radius (`rr`, a share of the shorter side) for a box.
#[allow(clippy::too_many_arguments)]
pub fn box_ops_r(
    kind: BoxKind,
    bb: &[f64; 4],
    fill: bool,
    fc: Option<&str>,
    d: Dash,
    w: f64,
    bw: f64,
    rr: Option<f64>,
) -> Vec<Op> {
    let [x0, y0, x1, y1] = bb.map(|v| v * bw);
    let lw = line_w(w, bw, 0.5);
    let mut o = vec![Op::LineWidth(lw), Op::Begin];
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    match kind {
        BoxKind::Rect | BoxKind::Frame => {
            let r = rr.unwrap_or(if kind == BoxKind::Frame { 0.04 } else { 0.0 });
            let r = r.clamp(0.0, 0.5) * (x1 - x0).min(y1 - y0);
            if r > 0.5 {
                o.extend([
                    Op::MoveTo(x0 + r, y0),
                    Op::LineTo(x1 - r, y0),
                    Op::Quad(x1, y0, x1, y0 + r),
                    Op::LineTo(x1, y1 - r),
                    Op::Quad(x1, y1, x1 - r, y1),
                    Op::LineTo(x0 + r, y1),
                    Op::Quad(x0, y1, x0, y1 - r),
                    Op::LineTo(x0, y0 + r),
                    Op::Quad(x0, y0, x0 + r, y0),
                    Op::Close,
                ]);
            } else {
                o.extend([
                    Op::MoveTo(x0, y0),
                    Op::LineTo(x1, y0),
                    Op::LineTo(x1, y1),
                    Op::LineTo(x0, y1),
                    Op::Close,
                ]);
            }
        }
        BoxKind::Diamond => o.extend([
            Op::MoveTo(cx, y0),
            Op::LineTo(x1, cy),
            Op::LineTo(cx, y1),
            Op::LineTo(x0, cy),
            Op::Close,
        ]),
        BoxKind::Hex => {
            let k = (x1 - x0) * HEX_CUT;
            o.extend([
                Op::MoveTo(x0 + k, y0),
                Op::LineTo(x1 - k, y0),
                Op::LineTo(x1, cy),
                Op::LineTo(x1 - k, y1),
                Op::LineTo(x0 + k, y1),
                Op::LineTo(x0, cy),
                Op::Close,
            ]);
        }
        BoxKind::Para => {
            let k = (x1 - x0) * PARA_SKEW;
            o.extend([
                Op::MoveTo(x0 + k, y0),
                Op::LineTo(x1, y0),
                Op::LineTo(x1 - k, y1),
                Op::LineTo(x0, y1),
                Op::Close,
            ]);
        }
        BoxKind::Doc => {
            let a = (y1 - y0) * DOC_WAVE;
            let (yb, bump, l) = (y1 - a, a * 1.33, (x1 - x0) / 2.0);
            o.extend([
                Op::MoveTo(x0, y0),
                Op::LineTo(x1, y0),
                Op::LineTo(x1, yb),
                Op::Bezier(x1 - 0.36 * l, yb + bump, x1 - 0.64 * l, yb + bump, cx, yb),
                Op::Bezier(cx - 0.36 * l, yb - bump, cx - 0.64 * l, yb - bump, x0, yb),
                Op::Close,
            ]);
        }
        BoxKind::Cyl => {
            // a flat ellipse on top, straight sides, a curved bottom edge
            const K: f64 = 0.552_284_749_8;
            let (rx, cx) = ((x1 - x0) / 2.0, (x0 + x1) / 2.0);
            let ry = ((y1 - y0) * 0.15).min(rx).max(0.0);
            let yb = y1 - ry;
            let _ = cy;
            o.extend([
                Op::MoveTo(x0, y0 + ry),
                Op::LineTo(x0, yb),
                Op::Bezier(x0, yb + K * ry, cx - K * rx, y1, cx, y1),
                Op::Bezier(cx + K * rx, y1, x1, yb + K * ry, x1, yb),
                Op::LineTo(x1, y0 + ry),
                // close the body so it fills on its own, then the cap is its own sub-path
                Op::Close,
                Op::Ellipse(cx, y0 + ry, rx, ry),
            ]);
        }
        BoxKind::Ellipse => o.push(Op::Ellipse(cx, cy, (x1 - x0) / 2.0, (y1 - y0) / 2.0)),
        BoxKind::Tri => o.extend([
            Op::MoveTo(cx, y0),
            Op::LineTo(x1, y1),
            Op::LineTo(x0, y1),
            Op::Close,
        ]),
    }
    match fc.and_then(rgb) {
        Some(c) => o.push(Op::FillColor(c)),
        None if fill => o.push(Op::Fill),
        None => {}
    }
    dashed(&mut o, d, lw, bw);
    o
}

/// The stroke, dashed as `d` asks and solid again after it.
fn dashed(o: &mut Vec<Op>, d: Dash, lw: f64, bw: f64) {
    match d.pattern(lw, bw) {
        Some((a, b)) => o.extend([Op::Dash(a, b), Op::Stroke, Op::Dash(0.0, 0.0)]),
        None => o.push(Op::Stroke),
    }
}

/// How far a headless start is drawn in from its end point: a heavy stroke's round cap would
/// otherwise reach half a width back over the border of the shape it leaves (R61). The stroke
/// starts half a width in, so the cap's far edge sits on the border. Thin strokes keep theirs.
fn start_cap(lw: f64) -> f64 {
    if lw >= 4.0 {
        lw / 2.0
    } else {
        0.0
    }
}

/// A line: its stroke with a ripple at each of `hops` (distances from its start, board
/// units), then its heads. A ripple is a low smooth wave, [`hop_r`] to each side of the
/// crossing and [`ripple_h`] high: a hint that the two lines do not connect.
pub fn line_ops(p: &[f64; 4], w: f64, h: Heads, hops: &[f64], d: Dash, bw: f64) -> Vec<Op> {
    let [ax, ay, bx, by] = p.map(|v| v * bw);
    let len = (bx - ax).hypot(by - ay);
    let lw = line_w(w, bw, 0.5);
    let mut o = vec![Op::LineWidth(lw), Op::Begin];
    if len == 0.0 {
        return vec![Op::Disc(ax, ay, lw / 2.0)];
    }
    let (dx, dy) = ((bx - ax) / len, (by - ay) / len);
    let hl = head_len(w, bw);
    // the stroke stops inside a head, so its round cap does not poke out of the tip
    let (s0, s1) = (
        if h.at_start() {
            hl * 0.8
        } else {
            start_cap(lw).min(len)
        },
        if h.at_end() { len - hl * 0.8 } else { len },
    );
    let at = |d: f64| (ax + dx * d, ay + dy * d);
    let (x, y) = at(s0);
    o.push(Op::MoveTo(x, y));
    let r = hop_r(w, bw);
    // the side a ripple rises to: over the top when the line runs left to right
    let (px, py) = (dy * ripple_h(w, bw), -dx * ripple_h(w, bw));
    for &d in hops {
        let d = d * bw;
        let (x, y) = at(d - r);
        o.push(Op::LineTo(x, y));
        // up to the top and down again, level where it leaves the line, at the top and where
        // it comes back, so there is no corner anywhere
        let ((ux, uy), (tx, ty), (vx, vy), (ex, ey)) =
            (at(d - r / 2.0), at(d), at(d + r / 2.0), at(d + r));
        o.push(Op::Bezier(ux, uy, ux + px, uy + py, tx + px, ty + py));
        o.push(Op::Bezier(vx + px, vy + py, vx, vy, ex, ey));
    }
    let (x, y) = at(s1);
    o.push(Op::LineTo(x, y));
    dashed(&mut o, d, lw, bw);
    heads(&mut o, h, hl, (ax, ay), (dx, dy), (bx, by), (dx, dy));
    o
}

/// The arrow heads: the end head points along `(edx, edy)` into `end`, the start head back
/// along `(sdx, sdy)` out of `start` (both unit directions of the line's own run there).
fn heads(
    o: &mut Vec<Op>,
    h: Heads,
    hl: f64,
    start: (f64, f64),
    sd: (f64, f64),
    end: (f64, f64),
    ed: (f64, f64),
) {
    let head = |o: &mut Vec<Op>, tx: f64, ty: f64, ux: f64, uy: f64| {
        let (bx, by) = (tx - ux * hl, ty - uy * hl);
        let hw = hl * 0.45;
        o.extend([
            Op::Begin,
            Op::MoveTo(tx, ty),
            Op::LineTo(bx - uy * hw, by + ux * hw),
            // a small notch in the back, so the head reads as swept and not as a plain wedge
            Op::LineTo(bx + ux * hl * 0.2, by + uy * hl * 0.2),
            Op::LineTo(bx + uy * hw, by - ux * hw),
            Op::Close,
            Op::Fill,
        ]);
    };
    if h.at_end() {
        head(o, end.0, end.1, ed.0, ed.1);
    }
    if h.at_start() {
        head(o, start.0, start.1, -sd.0, -sd.1);
    }
}

/// How round a bend's corner is, in line widths' worth of board px: the corner is cut back by
/// this far along each side (less on a short side).
fn corner_r(w: f64, bw: f64) -> f64 {
    line_w(w, bw, 0.5) * 4.0 + bw * 0.006
}

/// A bent line (A-251): the ends `p` with the bend nodes `bends` between them (board units),
/// drawn as one stroke whose corners are rounded, then its heads. No ripples: a bent line
/// does not hop. With no bends this is [`line_ops`] without hops.
pub fn bent_ops(p: &[f64; 4], bends: &[(f64, f64)], w: f64, h: Heads, d: Dash, bw: f64) -> Vec<Op> {
    bent_ops_as(p, bends, w, h, d, bw, None)
}

/// [`bent_ops`] as a routed line draws (S2-5): `Elbow` keeps its corners square, `Lazy` flows
/// through its nodes as a smooth curve, anything else rounds the corners.
pub fn bent_ops_as(
    p: &[f64; 4],
    bends: &[(f64, f64)],
    w: f64,
    h: Heads,
    d: Dash,
    bw: f64,
    rt: Option<crate::route::RouteKind>,
) -> Vec<Op> {
    use crate::route::RouteKind;
    let smooth = rt == Some(RouteKind::Smooth);
    if bends.is_empty() && !smooth {
        return line_ops(p, w, h, &[], d, bw);
    }
    let lw = line_w(w, bw, 0.5);
    // the polyline, with a node that sits on the one before it dropped
    let mut v: Vec<(f64, f64)> = vec![(p[0] * bw, p[1] * bw)];
    for q in bends
        .iter()
        .copied()
        .chain(std::iter::once((p[2], p[3])))
        .map(|(x, y)| (x * bw, y * bw))
    {
        let l = v[v.len() - 1];
        if (q.0 - l.0).hypot(q.1 - l.1) > 1e-6 {
            v.push(q);
        }
    }
    let mut o = vec![Op::LineWidth(lw), Op::Begin];
    if v.len() < 2 {
        return vec![
            Op::LineWidth(lw),
            Op::Begin,
            Op::Disc(v[0].0, v[0].1, lw / 2.0),
        ];
    }
    let unit = |a: (f64, f64), b: (f64, f64)| {
        let l = (b.0 - a.0).hypot(b.1 - a.1);
        ((b.0 - a.0) / l, (b.1 - a.1) / l, l)
    };
    let hl = head_len(w, bw);
    let n = v.len();
    let (mut d0x, mut d0y, mut l0) = unit(v[0], v[1]);
    let (mut d1x, mut d1y, mut l1) = unit(v[n - 2], v[n - 1]);
    let one = if smooth && n == 2 {
        let [c1, c2, e] = crate::route::s_curve(v[0], v[1]);
        let (a, b) = (unit(v[0], c1), unit(c2, e));
        if a.2 > 1e-9 {
            (d0x, d0y, l0) = a;
        }
        if b.2 > 1e-9 {
            (d1x, d1y, l1) = b;
        }
        Some([c1, c2, e])
    } else {
        None
    };
    // the stroke stops inside a head, as on a straight line
    let cut0 = if h.at_start() {
        (hl * 0.8).min(l0)
    } else {
        start_cap(lw).min(l0)
    };
    let cut1 = if h.at_end() { (hl * 0.8).min(l1) } else { 0.0 };
    o.push(Op::MoveTo(v[0].0 + d0x * cut0, v[0].1 + d0y * cut0));
    if rt == Some(RouteKind::Lazy) || one.is_some() {
        let segs = match one {
            Some(c) => vec![c],
            None => crate::route::spline(v[0], &v[1..n - 1], v[n - 1]),
        };
        let last = segs.len() - 1;
        let (mut e1x, mut e1y) = (d1x, d1y);
        for (k, [c1, c2, e]) in segs.into_iter().enumerate() {
            if k == last {
                let (tx, ty, tl) = unit(c2, e);
                if tl > 1e-9 {
                    (e1x, e1y) = (tx, ty);
                }
                o.push(Op::Bezier(
                    c1.0,
                    c1.1,
                    c2.0,
                    c2.1,
                    e.0 - e1x * cut1,
                    e.1 - e1y * cut1,
                ));
            } else {
                o.push(Op::Bezier(c1.0, c1.1, c2.0, c2.1, e.0, e.1));
            }
        }
        dashed(&mut o, d, lw, bw);
        heads(&mut o, h, hl, v[0], (d0x, d0y), v[n - 1], (e1x, e1y));
        return o;
    }
    let rad = if rt == Some(RouteKind::Elbow) {
        0.0
    } else {
        corner_r(w, bw)
    };
    for i in 1..n - 1 {
        let (ix, iy, il) = unit(v[i - 1], v[i]);
        let (ox, oy, ol) = unit(v[i], v[i + 1]);
        // at most half of each side, so neighbouring corners never overlap
        let r = rad.min(il / 2.0).min(ol / 2.0);
        o.push(Op::LineTo(v[i].0 - ix * r, v[i].1 - iy * r));
        let (ex, ey) = (v[i].0 + ox * r, v[i].1 + oy * r);
        o.push(Op::Bezier(v[i].0, v[i].1, v[i].0, v[i].1, ex, ey));
    }
    o.push(Op::LineTo(v[n - 1].0 - d1x * cut1, v[n - 1].1 - d1y * cut1));
    dashed(&mut o, d, lw, bw);
    heads(&mut o, h, hl, v[0], (d0x, d0y), v[n - 1], (d1x, d1y));
    o
}

/// How to draw item `it` if it is a shape or a line: `None` for anything else, or for a line
/// the scene does not show (an end on a hidden shape). `bb` is where it is, board units.
pub fn item_ops(it: &Item, scene: &Scene, bw: f64) -> Option<(Vec<Op>, Option<[f64; 4]>)> {
    match it.sh.as_ref()? {
        Shape::Box { kind, fill, .. } => {
            let b = norm_box(&it.pts)?;
            let mut ops = box_ops_r(
                *kind,
                &b,
                *fill,
                it.st.fc.as_deref(),
                it.st.d,
                it.w,
                bw,
                it.st.rr,
            );
            if let Some(g) = it.st.gr {
                if let Some(i) = ops
                    .iter()
                    .rposition(|o| matches!(o, Op::FillColor(_) | Op::Fill))
                {
                    ops[i] = Op::Gradient {
                        from: g.from,
                        to: g.to,
                        angle: g.angle,
                        hard: g.hard,
                        bb: b.map(|v| v * bw),
                    };
                }
            }
            Some((ops, None))
        }
        Shape::Line { .. } => {
            let s = scene.seg(&it.id)?;
            let hops = if scene.hop {
                scene.hops(&it.id, bw)
            } else {
                vec![]
            };
            let ops = if s.bends.is_empty() && it.st.rt != Some(crate::route::RouteKind::Smooth) {
                line_ops(&s.p, s.w, s.h, &hops, it.st.d, bw)
            } else {
                bent_ops_as(&s.p, &s.bends, s.w, s.h, it.st.d, bw, it.st.rt)
            };
            Some((ops, scene.bbox(&it.id, bw)))
        }
    }
}

/// Make a box with wrapped text (`wr`) tall enough for it: its bottom moves down, its width
/// stays. Returns whether it grew.
pub fn grow_wrapped(it: &mut crate::proto::Item) -> bool {
    const BW: f64 = 1000.0;
    let Some(Shape::Box { kind, .. }) = it.sh.as_ref() else {
        return false;
    };
    let Some([x0, y0, x1, y1]) = norm_box(&it.pts).filter(|_| it.st.wr) else {
        return false;
    };
    let bb = [x0 * BW, y0 * BW, x1 * BW, y1 * BW];
    let h = crate::label::grown_height(*kind, bb, &it.st, BW);
    if h <= bb[3] - bb[1] + 1e-6 || it.pts.len() != 6 {
        return false;
    }
    let bottom = if it.pts[1] <= it.pts[4] { 4 } else { 1 };
    it.pts[bottom] = ((bb[1] + h) / BW * 1e5).ceil() / 1e5;
    true
}

/// The bound label of a shape or an arrow, laid out in board px for a view `bw` px wide, or
/// `None` when it has none (or an arrow the scene does not show). `measure` is the width of a
/// string in a 100 px font of the label's weight and slant.
pub fn label_of(
    it: &Item,
    scene: &Scene,
    bw: f64,
    measure: &mut dyn FnMut(&str) -> f64,
) -> Option<crate::label::Placed> {
    it.st.l.as_ref()?;
    match it.sh.as_ref()? {
        Shape::Box { kind, .. } => {
            let bb = norm_box(&it.pts)?.map(|v| v * bw);
            crate::label::in_box(*kind, bb, &it.st, &it.c, bw, measure)
        }
        Shape::Line { .. } => {
            let s = scene.seg(&it.id)?;
            let route = s.route(bw);
            let mut obs = scene.obstacles_for(&it.id, bw);
            // the labels of the arrows before this one are in the way too
            if let Some(&i) = scene.index.get(&it.id).filter(|&&i| !scene.late_seg(i)) {
                let ids = scene.label_cache(bw);
                obs.labels = (0..i)
                    .filter_map(|j| ids[j].map(|b| (b, scene.segs[j].id.clone())))
                    .collect();
            }
            crate::label::on_line(&route, &it.st, &it.c, bw, measure, &obs)
        }
    }
}

/// `t` as the wire keeps it: four decimals.
pub fn round_t(t: f64) -> f64 {
    (t * 1e4).round() / 1e4
}

/// Every anchor a shape shows: each side's corner and middle, and the sub-anchors of the side
/// `expanded` names.
pub fn anchors(nd: &Node, expanded: Option<u8>) -> Vec<(u8, f64, (f64, f64))> {
    let mut out = vec![];
    for s in 0..nd.kind.sides() {
        for t in side_ts(expanded == Some(s)) {
            out.push((s, t, anchor_point(nd.kind, &nd.bb, s, t)));
        }
    }
    out
}

/// The anchor nearest `(x, y)` within snap distance (board units), or for a point inside
/// the shape, the nearest anchor whatever the distance (dropping a line on a shape attaches
/// it).
///
/// `grab_inside` false asks only for an anchor within snap distance (resting on one).
///
/// A-185: a corner snaps from the full distance on an expanded side as well. Only that side's
/// sub-anchors, which sit closer together, use the shorter one.
pub fn snap(
    nd: &Node,
    expanded: Option<u8>,
    x: f64,
    y: f64,
    snap: f64,
    sub_snap: f64,
    grab_inside: bool,
) -> Option<(u8, f64)> {
    let [x0, y0, x1, y1] = nd.bb;
    let inside = grab_inside && x >= x0 && x <= x1 && y >= y0 && y <= y1;
    let mut best: Option<(f64, u8, f64)> = None;
    for (s, t, (ax, ay)) in anchors(nd, expanded) {
        let d = (ax - x).hypot(ay - y);
        let lim = if expanded == Some(s) && t > 0.0 {
            sub_snap
        } else {
            snap
        };
        if (inside || d <= lim) && best.is_none_or(|b| d < b.0) {
            best = Some((d, s, t));
        }
    }
    best.map(|(_, s, t)| (s, t))
}

/// A-249: the point of `nd`'s outline nearest `(x, y)`, as the side and `t` that name it, when
/// it is within `within` board units. Sides are sampled, so any kind has outline points.
pub fn outline_point(nd: &Node, x: f64, y: f64, within: f64) -> Option<(u8, f64, (f64, f64))> {
    const STEPS: u32 = 64;
    let mut best: Option<(f64, u8, f64, (f64, f64))> = None;
    for s in 0..nd.kind.sides() {
        for k in 0..=STEPS {
            let t = round_t(k as f64 / STEPS as f64);
            let p = anchor_point(nd.kind, &nd.bb, s, t);
            let d = (p.0 - x).hypot(p.1 - y);
            if d <= within && best.is_none_or(|b| d < b.0) {
                best = Some((d, s, t, p));
            }
        }
    }
    best.map(|(_, s, t, p)| (s, t, p))
}

/// The progressive anchors' state while a line end hovers over shapes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hover {
    /// The side whose middle anchor the end is resting on, and since when.
    pub dwell: Option<(String, u8, f64)>,
    /// The side showing its sub-anchors.
    pub expanded: Option<(String, u8)>,
}

impl Hover {
    /// The expanded side of node `n`, if any.
    pub fn side_of(&self, n: &str) -> Option<u8> {
        self.expanded
            .as_ref()
            .filter(|(e, _)| e == n)
            .map(|(_, s)| *s)
    }

    /// The end moved to `(x, y)` at `now`; `on` is the anchor it is on now, if any. Rest on a
    /// side's middle anchor for [`DWELL_MS`], then move off it, and that side expands.
    pub fn step(&mut self, node: Option<&str>, on: Option<(u8, f64)>, now: f64) {
        let Some(n) = node else {
            *self = Hover::default();
            return;
        };
        if self.expanded.as_ref().is_some_and(|(e, _)| e != n) {
            self.expanded = None;
        }
        let mid = on
            .filter(|(s, t)| (t - 0.5).abs() < 1e-9 && self.side_of(n) != Some(*s))
            .map(|(s, _)| s);
        match (&self.dwell, mid) {
            (Some((dn, ds, _)), Some(s)) if dn == n && *ds == s => {} // still resting
            (Some((dn, ds, since)), _) => {
                if dn == n && now - since >= DWELL_MS {
                    self.expanded = Some((n.to_string(), *ds));
                }
                self.dwell = mid.map(|s| (n.to_string(), s, now));
            }
            (None, Some(s)) => self.dwell = Some((n.to_string(), s, now)),
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, pts: Vec<f64>, sh: Value) -> Item {
        Item {
            id: id.into(),
            l: Some(1),
            q: None,
            c: "#111111".into(),
            w: 0.004,
            pts,
            txt: None,
            sh: Shape::from_value(&sh),
            st: Default::default(),
        }
    }

    #[test]
    fn a_written_route_is_drawn_only_while_it_fits() {
        let drawn = |w: Value, wall: bool| {
            let mut l = item(
                "l",
                vec![0.1, 0.1, 0.5, 0.5, 0.1, 0.5],
                json!({"k": "line", "w": w}),
            );
            l.st.rt = Some(crate::route::RouteKind::Elbow);
            let r = item(
                "r",
                vec![0.2, 0.35, 0.5, 0.4, 0.45, 0.5],
                json!({"k": "rect", "n": "R"}),
            );
            let none = item("n", vec![0.8, 0.8, 0.5, 0.9, 0.9, 0.5], Value::Null);
            let sc = Scene::build([if wall { &r } else { &none }, &l], |_| false);
            sc.segs()[0].bends.clone()
        };
        let detour = json!([[0.1, 0.4], [0.5, 0.4]]);
        assert_eq!(drawn(detour.clone(), false), [(0.1, 0.4), (0.5, 0.4)]);
        // a shape in the way, or an end that has moved off the written nodes
        assert_ne!(drawn(detour, true), [(0.1, 0.4), (0.5, 0.4)]);
        assert_ne!(
            drawn(json!([[0.2, 0.4], [0.5, 0.4]]), false),
            [(0.2, 0.4), (0.5, 0.4)]
        );
    }

    #[test]
    fn shapes_round_trip_in_the_relays_canonical_form() {
        for v in [
            json!({"k": "rect", "n": "nA", "f": true}),
            json!({"k": "ellipse", "n": "nB", "f": false}),
            json!({"k": "tri", "n": "nC", "f": false}),
            json!({"k": "line", "h": "none"}),
            json!({"k": "line", "h": "both", "a": {"n": "nA", "s": 1, "t": 0.5}, "b": {"n": "nB", "s": 3, "t": 0.1875}}),
            json!({"k": "line", "h": "start", "b": {"n": "nB", "s": 0, "t": 0.0625}}),
        ] {
            let sh = Shape::from_value(&v).expect("reads");
            assert_eq!(
                serde_json::from_str::<Value>(&sh.to_json().stringify()).unwrap(),
                v
            );
        }
        // defaults: an outline, a head at the end
        assert_eq!(
            Shape::from_value(&json!({"k": "rect", "n": "a"})),
            Some(Shape::Box {
                kind: BoxKind::Rect,
                fill: false,
                n: "a".into()
            })
        );
        assert_eq!(
            Shape::from_value(&json!({"k": "line"})),
            Some(Shape::Line {
                h: Heads::End,
                a: None,
                b: None,
                bends: vec![],
            })
        );
        // bend nodes (ADR 0003): read, written back as sent, and a bad list is no shape
        let bent = json!({"k": "line", "w": [[0.25, 0.5], [0.5, 0.125]]});
        let Some(Shape::Line { bends, .. }) = Shape::from_value(&bent) else {
            panic!("a line with bend nodes is a line")
        };
        assert_eq!(bends, vec![(0.25, 0.5), (0.5, 0.125)]);
        assert_eq!(
            Shape::from_value(&bent).unwrap().to_json().stringify(),
            r#"{"k":"line","h":"end","w":[[0.25,0.5],[0.5,0.125]]}"#
        );
        for bad in [
            json!([]),
            json!([[0.5]]),
            json!([["a", 1]]),
            json!("x"),
            json!(vec![json!([0.5, 0.5]); MAX_BENDS + 1]),
        ] {
            assert_eq!(Shape::from_value(&json!({"k": "line", "w": bad})), None);
        }
        assert_eq!(Shape::from_value(&json!({"k": "star", "n": "a"})), None);
        assert_eq!(
            Shape::from_value(&json!({"k": "line", "a": {"n": "a", "s": 9, "t": 0.5}})),
            None
        );
    }

    #[test]
    fn styles_and_groups_round_trip_in_the_relays_canonical_form() {
        let st = |v: &Value| Style::from_value(Some(v));
        for (v, text) in [
            (
                json!({"k": "rect", "n": "nA", "f": true, "fc": "#aabbcc", "d": "dot", "g": ["G1", "G2"]}),
                false,
            ),
            (
                json!({"k": "line", "h": "end", "a": {"n": "nA", "s": 0, "t": 0}, "d": "dash"}),
                false,
            ),
            (json!({"k": "text", "b": true, "g": ["G1"]}), true),
            (json!({"k": "text", "i": true}), true),
            (json!({"k": "ink", "g": ["G1"]}), false),
        ] {
            let out = sh_json(Shape::from_value(&v).as_ref(), &st(&v), text).expect("has an sh");
            assert_eq!(serde_json::from_str::<Value>(&out.stringify()).unwrap(), v);
        }
        // nothing to say: plain text and ink carry no sh
        assert!(sh_json(None, &Style::default(), true).is_none());
        assert!(sh_json(None, &Style::default(), false).is_none());
        // read leniently: a bad colour or dash is left at the default
        assert_eq!(
            st(&json!({"k": "rect", "n": "a", "fc": "red", "d": "wavy"})),
            Style::default()
        );
        assert_eq!(st(&json!({"fc": "#ABCDEF"})).fc.as_deref(), Some("#abcdef"));
    }

    #[test]
    fn a_cylinder_is_read_as_a_cyl_or_the_old_rect_named_cyl_and_written_as_a_cyl() {
        let v = serde_json::json!({"k": "rect", "n": "cyl_ab12", "f": true});
        let sh = Shape::from_value(&v).unwrap();
        assert!(matches!(&sh, Shape::Box { kind: BoxKind::Cyl, n, .. } if n == "cyl_ab12"));
        // out again it is a `cyl` that keeps its name
        let j = sh.to_json().stringify();
        assert!(j.contains(r#""k":"cyl""#) && j.contains("cyl_ab12"), "{j}");
        let new = serde_json::json!({"k": "cyl", "n": "db"});
        assert!(matches!(
            Shape::from_value(&new),
            Some(Shape::Box {
                kind: BoxKind::Cyl,
                ..
            })
        ));
        // an ordinary rect stays a rect, and a cylinder's name is its own
        let plain = serde_json::json!({"k": "rect", "n": "ab12"});
        assert!(matches!(
            Shape::from_value(&plain),
            Some(Shape::Box {
                kind: BoxKind::Rect,
                ..
            })
        ));
        assert_eq!(BoxKind::Cyl.node_name("x1"), "x1");
        assert_eq!(BoxKind::Rect.node_name("x1"), "x1");
        // anchors are the box's, and the outline has a top ellipse and curved bottom
        let bb = [0.0, 0.0, 2.0, 2.0];
        assert_eq!(anchor_point(BoxKind::Cyl, &bb, 1, 0.5), (2.0, 1.0));
        let ops = box_ops(BoxKind::Cyl, &bb, false, None, Dash::Solid, 0.5, 100.0);
        assert!(ops.iter().any(|o| matches!(o, Op::Ellipse(..))));
        assert_eq!(
            ops.iter().filter(|o| matches!(o, Op::Bezier(..))).count(),
            2
        );
        // the body is closed before the cap, so a fill covers both (1j)
        let close = ops.iter().position(|o| matches!(o, Op::Close)).unwrap();
        let cap = ops
            .iter()
            .position(|o| matches!(o, Op::Ellipse(..)))
            .unwrap();
        assert!(close < cap);
        let filled = box_ops(
            BoxKind::Cyl,
            &bb,
            true,
            Some("#336699"),
            Dash::Solid,
            0.5,
            100.0,
        );
        assert!(filled.iter().any(|o| matches!(o, Op::FillColor(_))));
    }

    #[test]
    fn a_heavy_headless_start_is_drawn_in_so_its_cap_stays_off_the_border() {
        let bw = 1000.0;
        let p = [0.1, 0.1, 0.5, 0.1];
        let start = |w: f64| {
            let o = line_ops(&p, w, Heads::None, &[], Dash::Solid, bw);
            let lw = o.iter().find_map(|x| match x {
                Op::LineWidth(l) => Some(*l),
                _ => None,
            });
            let m = o.iter().find_map(|x| match x {
                Op::MoveTo(x, _) => Some(*x),
                _ => None,
            });
            (lw.unwrap(), m.unwrap())
        };
        let (lw, x) = start(0.012);
        assert!(
            lw >= 4.0 && (x - (100.0 + lw / 2.0)).abs() < 1e-9,
            "{lw} {x}"
        );
        let (lw, x) = start(0.001);
        assert!(
            lw < 4.0 && (x - 100.0).abs() < 1e-9,
            "a thin start stays put"
        );
    }

    #[test]
    fn a_heavy_arrowhead_is_capped() {
        // 1b: the head grows with the stroke but stops at HEAD_MAX
        assert!(head_len(1.0, 1000.0) <= HEAD_MAX);
        assert!(head_len(0.001, 1000.0) < HEAD_MAX);
        assert!(head_len(3.0, 1000.0) >= head_len(0.5, 1000.0));
    }

    #[test]
    fn a_node_name_belongs_to_the_layer_that_used_it_first() {
        let on = |l, it: Item| Item { l: Some(l), ..it };
        let a = on(
            1,
            item(
                "a1",
                vec![0.0, 0.0, 0.5, 1.0, 1.0, 0.5],
                json!({"k": "rect", "n": "A"}),
            ),
        );
        // another contributor's box with the same name, drawn later and elsewhere
        let b = on(
            2,
            item(
                "b1",
                vec![5.0, 5.0, 0.5, 6.0, 6.0, 0.5],
                json!({"k": "rect", "n": "A"}),
            ),
        );
        let l = on(
            2,
            item(
                "l1",
                vec![0.0, 0.0, 0.5, 9.0, 9.0, 0.5],
                json!({"k": "line", "a": {"n": "A", "s": 1, "t": 0.5}}),
            ),
        );
        let sc = Scene::build([&a, &b, &l], |_| false);
        assert_eq!(
            sc.seg("l1").unwrap().p[..2],
            [1.0, 0.5],
            "the line stays on the first layer's box"
        );
        // and while that layer is hidden, its name stays its own: the line hides with it
        let sc = Scene::build([&a, &b, &l], |it| it.l == Some(1));
        assert!(sc.seg("l1").is_none());
        // the owner moving its box (a later item, same layer, same name) is followed
        let a2 = on(
            1,
            item(
                "a2",
                vec![2.0, 0.0, 0.5, 3.0, 1.0, 0.5],
                json!({"k": "rect", "n": "A"}),
            ),
        );
        let sc = Scene::build([&a, &b, &a2, &l], |_| false);
        assert_eq!(sc.seg("l1").unwrap().p[..2], [3.0, 0.5]);
    }

    #[test]
    fn anchors_sit_on_the_outline_and_stay_relative_to_the_box() {
        let bb = [0.0, 0.0, 2.0, 1.0];
        assert_eq!(anchor_point(BoxKind::Rect, &bb, 0, 0.5), (1.0, 0.0));
        assert_eq!(anchor_point(BoxKind::Rect, &bb, 1, 0.5), (2.0, 0.5));
        assert_eq!(anchor_point(BoxKind::Rect, &bb, 2, 0.25), (1.5, 1.0));
        assert_eq!(anchor_point(BoxKind::Tri, &bb, 1, 0.5), (1.0, 1.0));
        let (x, y) = anchor_point(BoxKind::Ellipse, &bb, 1, 0.5);
        assert!((x - 2.0).abs() < 1e-12 && (y - 0.5).abs() < 1e-12);
        // moved and stretched, the same anchor is at the same relative place
        let moved = [1.0, 1.0, 5.0, 3.0];
        assert_eq!(anchor_point(BoxKind::Rect, &moved, 2, 0.25), (4.0, 3.0));
        assert_eq!(
            anchors(
                &Node {
                    kind: BoxKind::Tri,
                    bb
                },
                None
            )
            .len(),
            3 + 3
        );
        assert_eq!(
            anchors(
                &Node {
                    kind: BoxKind::Rect,
                    bb
                },
                Some(2)
            )
            .len(),
            4 + 3 + 15
        );
    }

    /// A host that measures text wider than chars * 55 places and nudges labels with its own
    /// widths: the scene's box and home agree with `label_of` under the same measure, and differ
    /// from the default estimate.
    #[test]
    fn a_host_measure_places_and_nudges_labels() {
        let mk = |extra: Value| {
            let mut sh = json!({"k": "line", "l": "calls"});
            if let (Some(o), Some(e)) = (sh.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            let mut it = item("l1", vec![0.1, 0.3, 0.8, 0.3, 0.3, 0.5], sh.clone());
            it.st = Style::from_value(Some(&sh));
            it
        };
        let wide = |_b: bool, _i: bool, s: &str| s.chars().count() as f64 * 80.0;
        let l = mk(json!({}));
        let plain = Scene::build([&l], |_| false);
        let mut sc = Scene::build([&l], |_| false);
        sc.set_measure(crate::label::Measurer::new(wide));
        let (a, b) = (
            plain.label_box("l1", 1000.0).unwrap(),
            sc.label_box("l1", 1000.0).unwrap(),
        );
        assert!(b[2] - b[0] > a[2] - a[0], "{a:?} {b:?}");
        let mut m = |s: &str| wide(false, false, s);
        assert_eq!(label_of(&l, &sc, 1000.0, &mut m).unwrap().bounds, b);
        // a nudge lands where the same measure draws it
        let n = mk(json!({"lx": 0.04, "ly": 0.02}));
        let mut sn = Scene::build([&n], |_| false);
        sn.set_measure(crate::label::Measurer::new(wide));
        let home = sn.label_home("l1", 1000.0).unwrap();
        let p = label_of(&n, &sn, 1000.0, &mut m).unwrap().bounds;
        let c = ((p[0] + p[2]) / 2.0, (p[1] + p[3]) / 2.0);
        assert!((c.0 - home.0 - 40.0).abs() < 1e-6 && (c.1 - home.1 - 20.0).abs() < 1e-6);
        assert_eq!(sn.label_box("l1", 1000.0), Some(p));
    }

    /// Item 5: two arrows over one corridor place their labels one after the other, so the
    /// second keeps off the first; a nudge on the second moves it and nothing else.
    #[test]
    fn arrow_labels_keep_off_each_other() {
        let mk = |id: &str, extra: Value| {
            let mut sh = json!({"k": "line", "l": "calls"});
            if let (Some(o), Some(e)) = (sh.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            let mut it = item(id, vec![0.1, 0.3, 0.5, 0.5, 0.3, 0.5], sh.clone());
            it.st = Style::from_value(Some(&sh));
            it
        };
        let (l1, l2) = (mk("l1", json!({})), mk("l2", json!({})));
        let sc = Scene::build([&l1, &l2], |_| false);
        let mut m = crate::label::approx_width;
        let p1 = label_of(&l1, &sc, 1000.0, &mut m).unwrap();
        let p2 = label_of(&l2, &sc, 1000.0, &mut m).unwrap();
        let meet =
            |a: &[f64; 4], b: &[f64; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
        assert!(
            !meet(&p1.bounds, &p2.bounds),
            "{:?} {:?}",
            p1.bounds,
            p2.bounds
        );
        // the second one is reported clear, and the scene's box for it is the same spot
        assert!(
            p2.overlaps.is_empty() || p2.overlaps.iter().all(|o| o.starts_with("line")),
            "{:?}",
            p2.overlaps
        );
        assert_eq!(sc.label_box("l1", 1000.0), Some(p1.bounds));
        // a hand nudge on the first one shifts only it
        let l1n = mk("l1", json!({"lx": 0.05, "ly": -0.03}));
        let sc = Scene::build([&l1n, &l2], |_| false);
        let home = sc.label_home("l1", 1000.0).unwrap();
        let n1 = label_of(&l1n, &sc, 1000.0, &mut m).unwrap();
        let c = (
            (n1.bounds[0] + n1.bounds[2]) / 2.0,
            (n1.bounds[1] + n1.bounds[3]) / 2.0,
        );
        assert!((c.0 - home.0 - 50.0).abs() < 1e-6 && (c.1 - home.1 + 30.0).abs() < 1e-6);
    }

    #[test]
    fn a_line_follows_its_shapes_and_a_free_end_stays_put() {
        let a = item(
            "a1",
            vec![0.0, 0.0, 0.5, 1.0, 1.0, 0.5],
            json!({"k": "rect", "n": "A"}),
        );
        let b = item(
            "b1",
            vec![3.0, 0.0, 0.5, 4.0, 1.0, 0.5],
            json!({"k": "ellipse", "n": "B"}),
        );
        let l = item(
            "l1",
            vec![1.0, 0.5, 0.5, 3.0, 0.5, 0.5],
            json!({"k": "line", "a": {"n": "A", "s": 1, "t": 0.5}, "b": {"n": "B", "s": 3, "t": 0.5}}),
        );
        let free = item(
            "l2",
            vec![9.0, 9.0, 0.5, 8.0, 8.0, 0.5],
            json!({"k": "line", "a": {"n": "A", "s": 2, "t": 0.5}}),
        );
        let near = |p: [f64; 4], q: [f64; 4]| p.iter().zip(q).all(|(a, b)| (a - b).abs() < 1e-9);
        let sc = Scene::build([&a, &b, &l, &free], |_| false);
        assert!(near(sc.seg("l1").unwrap().p, [1.0, 0.5, 3.0, 0.5]));
        // B moves (an undo and a new item with the same node): the line's end goes with it
        let b2 = item(
            "b2",
            vec![3.0, 2.0, 0.5, 4.0, 4.0, 0.5],
            json!({"k": "ellipse", "n": "B"}),
        );
        let sc = Scene::build([&a, &l, &free, &b2], |_| false);
        let p = sc.seg("l1").unwrap().p;
        assert!(
            (p[2] - 3.0).abs() < 1e-12 && (p[3] - 3.0).abs() < 1e-12,
            "{p:?}"
        );
        assert_eq!(sc.seg("l2").unwrap().p, [0.5, 1.0, 8.0, 8.0]);
        assert!(sc.attached("B") && sc.attached("A") && !sc.attached("C"));
        // a shape on a hidden layer hides its lines; an erased one leaves the drawn end
        let sc = Scene::build([&a, &b, &l], |it| it.id == "b1");
        assert!(sc.seg("l1").is_none());
        let sc = Scene::build([&a, &l], |_| false);
        assert_eq!(sc.seg("l1").unwrap().p, [1.0, 0.5, 3.0, 0.5]);
    }

    #[test]
    fn crossing_lines_ripple_once_on_the_upper_one_and_only_when_the_viewer_asks() {
        let h = item(
            "h",
            vec![0.0, 0.5, 0.5, 1.0, 0.5, 0.5],
            json!({"k": "line", "h": "none"}),
        );
        let v = item(
            "v",
            vec![0.5, 0.0, 0.5, 0.5, 1.0, 0.5],
            json!({"k": "line", "h": "none"}),
        );
        let mut sc = Scene::build([&h, &v], |_| false);
        let bw = 1000.0;
        assert!(sc.hops("h", bw).is_empty());
        assert_eq!(sc.hops("v", bw), vec![0.5]);
        let curves = |sc: &Scene, it: &Item| {
            item_ops(it, sc, bw)
                .unwrap()
                .0
                .iter()
                .filter(|o| matches!(o, Op::Bezier(..)))
                .count()
        };
        // off until the viewer turns it on (A-185): a crossing is two plain lines
        assert!(!sc.hop, "a fresh scene draws no ripple");
        assert_eq!((curves(&sc, &h), curves(&sc, &v)), (0, 0));
        let plain = item_ops(&v, &sc, bw).unwrap();
        assert_eq!(
            plain.0,
            line_ops(
                &[0.5, 0.0, 0.5, 1.0],
                v.w,
                Heads::None,
                &[],
                Dash::Solid,
                bw
            )
        );
        // on: the upper line alone ripples, with one rise and one fall, and its box is the same
        sc.hop = true;
        assert_eq!((curves(&sc, &h), curves(&sc, &v)), (0, 2));
        assert_eq!(item_ops(&v, &sc, bw).unwrap().1, plain.1);
        // lines that meet at a shared anchor do not ripple
        let r = item(
            "r",
            vec![0.4, 0.4, 0.5, 0.6, 0.6, 0.5],
            json!({"k": "rect", "n": "R"}),
        );
        let x = item(
            "x",
            vec![0.0, 0.0, 0.5, 0.5, 0.4, 0.5],
            json!({"k": "line", "b": {"n": "R", "s": 0, "t": 0.5}}),
        );
        let y = item(
            "y",
            vec![1.0, 0.0, 0.5, 0.5, 0.4, 0.5],
            json!({"k": "line", "b": {"n": "R", "s": 0, "t": 0.5}}),
        );
        let sc = Scene::build([&r, &x, &y], |_| false);
        assert!(sc.hops("y", bw).is_empty());
    }

    /// The ripple is a small wave in the line, not the bubble it replaces (A-185): this pins
    /// its size and its shape, so a change to either is a decision and not an accident.
    #[test]
    fn a_ripple_is_a_low_smooth_wave_over_the_crossing() {
        let (w, bw) = (0.004, 1000.0);
        let (lw, r, up) = (line_w(w, bw, 0.5), hop_r(w, bw), ripple_h(w, bw));
        assert_eq!((lw, r, up), (4.0, 11.0, 4.5));
        // the bubble rose a whole `hop_r`; the ripple stays under half of that at any thickness
        for w in [0.0005, 0.002, 0.004, 0.02, 0.2] {
            assert!(ripple_h(w, bw) < hop_r(w, bw) / 2.0, "{w}");
            assert!(
                ripple_h(w, bw) > line_w(w, bw, 0.5) / 2.0,
                "it clears the line's own edge, so it shows: {w}"
            );
        }
        // a line running left to right, crossed at its middle: the wave rises towards the top.
        // No corner anywhere: each control point is level with the end it belongs to, so the
        // wave leaves and rejoins along the line and is level at its top.
        let o = line_ops(
            &[0.0, 0.5, 1.0, 0.5],
            w,
            Heads::None,
            &[0.5],
            Dash::Solid,
            bw,
        );
        let i = o
            .iter()
            .position(|op| matches!(op, Op::Bezier(..)))
            .expect("a ripple");
        assert_eq!(
            o[i - 2..i + 3],
            [
                Op::MoveTo(2.0, 500.0), // a heavy start is drawn half a width in (R61)
                Op::LineTo(489.0, 500.0),
                Op::Bezier(494.5, 500.0, 494.5, 495.5, 500.0, 495.5),
                Op::Bezier(505.5, 495.5, 505.5, 500.0, 511.0, 500.0),
                Op::LineTo(1000.0, 500.0),
            ]
        );
        assert_eq!(
            o.iter().filter(|op| matches!(op, Op::Bezier(..))).count(),
            2
        );
        // a line running down ripples to its right, and two crossings make two ripples
        let o = line_ops(
            &[0.5, 0.0, 0.5, 1.0],
            w,
            Heads::None,
            &[0.25, 0.75],
            Dash::Solid,
            bw,
        );
        let waves: Vec<&Op> = o.iter().filter(|op| matches!(op, Op::Bezier(..))).collect();
        assert_eq!(waves.len(), 4);
        assert_eq!(
            *waves[0],
            Op::Bezier(500.0, 244.5, 504.5, 244.5, 504.5, 250.0)
        );
        assert_eq!(
            *waves[3],
            Op::Bezier(504.5, 755.5, 500.0, 755.5, 500.0, 761.0)
        );
        // none without a crossing
        let o = line_ops(&[0.0, 0.5, 1.0, 0.5], w, Heads::None, &[], Dash::Solid, bw);
        assert!(!o.iter().any(|op| matches!(op, Op::Bezier(..))));
    }

    #[test]
    fn a_rested_anchor_expands_its_side_when_left() {
        let mut h = Hover::default();
        h.step(Some("A"), Some((1, 0.5)), 0.0);
        h.step(Some("A"), Some((1, 0.5)), 500.0);
        h.step(Some("A"), None, 900.0); // left too soon
        assert_eq!(h.expanded, None);
        h.step(Some("A"), Some((1, 0.5)), 1000.0);
        h.step(Some("A"), Some((1, 0.5)), 2700.0);
        assert_eq!(h.expanded, None, "not while still on it");
        h.step(Some("A"), None, 2800.0);
        assert_eq!(h.expanded, Some(("A".into(), 1)));
        assert_eq!(h.side_of("A"), Some(1));
        // the sub-anchors snap; another shape resets it
        let nd = Node {
            kind: BoxKind::Rect,
            bb: [0.0, 0.0, 1.0, 1.0],
        };
        assert_eq!(
            snap(&nd, Some(1), 1.0, 0.25, 0.1, 0.05, false),
            Some((1, 0.25))
        );
        h.step(None, None, 2900.0);
        assert_eq!(h, Hover::default());
    }
    #[test]
    fn dashes_and_dots_keep_the_same_gap_at_any_thickness() {
        let bw = 1000.0;
        let pat = |ops: &[Op]| {
            let lw = ops
                .iter()
                .find_map(|o| {
                    if let Op::LineWidth(w) = o {
                        Some(*w)
                    } else {
                        None
                    }
                })
                .unwrap();
            let d = ops.iter().find_map(|o| {
                if let Op::Dash(a, g) = o {
                    Some((*a, *g))
                } else {
                    None
                }
            });
            (lw, d)
        };
        let p = [0.1, 0.1, 0.5, 0.1];
        let mut gaps = vec![];
        for w in [0.002, 0.009] {
            // the small and large pens
            let (lw, d) = pat(&line_ops(&p, w, Heads::None, &[], Dash::Dash, bw));
            let (a, g) = d.unwrap();
            // a round cap adds lw/2 at each end: what shows is dash a + lw, gap g - lw
            assert!((a + lw - DASH_LEN * bw).abs() < 1e-9, "dash {a} at lw {lw}");
            gaps.push(g - lw);
            let (lw, d) = pat(&line_ops(&p, w, Heads::None, &[], Dash::Dot, bw));
            let (a, g) = d.unwrap();
            assert_eq!(a, 0.0, "a dot is a round cap");
            assert!((g - lw - DOT_GAP * bw).abs() < 1e-9);
            // a dashed box: dashed outline, solid again after it
            let ops = box_ops(
                BoxKind::Rect,
                &[0.1, 0.1, 0.3, 0.3],
                false,
                None,
                Dash::Dash,
                w,
                bw,
            );
            let n = ops.len();
            let (a, g) = Dash::Dash.pattern(lw, bw).unwrap();
            assert_eq!(
                &ops[n - 3..],
                &[Op::Dash(a, g), Op::Stroke, Op::Dash(0.0, 0.0)][..]
            );
        }
        assert!(
            (gaps[0] - gaps[1]).abs() < 1e-9 && (gaps[0] - DASH_GAP * bw).abs() < 1e-9,
            "{gaps:?}"
        );
        assert!(
            pat(&line_ops(&p, 0.004, Heads::End, &[], Dash::Solid, bw))
                .1
                .is_none(),
            "solid sets no dash"
        );
        // the heads are drawn after the dash is cleared
        let ops = line_ops(&p, 0.004, Heads::End, &[], Dash::Dot, bw);
        let clear = ops.iter().position(|o| *o == Op::Dash(0.0, 0.0)).unwrap();
        assert!(ops.iter().rposition(|o| *o == Op::Fill).unwrap() > clear);
    }

    #[test]
    fn corners_are_anchors_as_well_as_the_side_middles() {
        let bb = [0.0, 0.0, 2.0, 1.0];
        let of = |kind| {
            anchors(&Node { kind, bb }, None)
                .into_iter()
                .map(|(s, t, p)| ((s, t), p))
                .collect::<Vec<_>>()
        };
        // a square: each side's corner and then its middle, clockwise from the top left
        assert_eq!(
            of(BoxKind::Rect),
            [
                ((0, 0.0), (0.0, 0.0)),
                ((0, 0.5), (1.0, 0.0)),
                ((1, 0.0), (2.0, 0.0)),
                ((1, 0.5), (2.0, 0.5)),
                ((2, 0.0), (2.0, 1.0)),
                ((2, 0.5), (1.0, 1.0)),
                ((3, 0.0), (0.0, 1.0)),
                ((3, 0.5), (0.0, 0.5)),
            ]
        );
        // a triangle: its top, then the two ends of its base
        assert_eq!(
            of(BoxKind::Tri),
            [
                ((0, 0.0), (1.0, 0.0)),
                ((0, 0.5), (1.5, 0.5)),
                ((1, 0.0), (2.0, 1.0)),
                ((1, 0.5), (1.0, 1.0)),
                ((2, 0.0), (0.0, 1.0)),
                ((2, 0.5), (0.5, 0.5))
            ]
        );
        // a circle has no corners: the four points on its diagonals stand in, between the middles
        let e = of(BoxKind::Ellipse);
        assert_eq!(e.len(), 8);
        let r = std::f64::consts::FRAC_1_SQRT_2;
        for (k, (dx, dy)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .into_iter()
            .enumerate()
        {
            let ((s, t), (x, y)) = e[2 * k];
            assert_eq!((s, t), (k as u8, 0.0));
            assert!(
                (x - (1.0 + dx * r)).abs() < 1e-12 && (y - (0.5 + dy * 0.5 * r)).abs() < 1e-12,
                "{k}: {x} {y}"
            );
        }
        // no two anchors of a shape share a point: each corner is offered by one side only
        for kind in [BoxKind::Rect, BoxKind::Tri, BoxKind::Ellipse] {
            let a = of(kind);
            for (i, (_, p)) in a.iter().enumerate() {
                assert!(
                    a[..i]
                        .iter()
                        .all(|(_, q)| (p.0 - q.0).hypot(p.1 - q.1) > 1e-6),
                    "{kind:?} {i}"
                );
            }
        }
        // an expanded side keeps its corner and adds the 15 in between; the other sides stay as they were
        let open = anchors(
            &Node {
                kind: BoxKind::Rect,
                bb,
            },
            Some(1),
        );
        assert_eq!(open.len(), 4 + 3 + 15);
        assert_eq!(open.iter().filter(|(s, _, _)| *s == 1).count(), 16);
        assert_eq!(open[2], (1, 0.0, (2.0, 0.0)));
    }

    #[test]
    fn a_corner_snaps_like_a_middle_and_keeps_its_reach_on_an_expanded_side() {
        let nd = Node {
            kind: BoxKind::Rect,
            bb: [0.0, 0.0, 1.0, 1.0],
        };
        let at = |exp, x, y, inside| snap(&nd, exp, x, y, 0.1, 0.05, inside);
        // just outside the top right corner, and too far from it
        assert_eq!(at(None, 1.04, -0.03, false), Some((1, 0.0)));
        assert_eq!(at(None, 1.2, -0.2, false), None);
        // inside the shape the nearest of them all takes the end, corner or middle
        assert_eq!(at(None, 0.9, 0.2, true), Some((1, 0.0)));
        assert_eq!(at(None, 0.9, 0.45, true), Some((1, 0.5)));
        assert_eq!(at(None, 0.9, 0.2, false), None);
        // the right side expanded: its corner and the next side's corner still snap from the full
        // distance, its sub-anchors from the shorter one
        assert_eq!(at(Some(1), 1.08, 0.0, false), Some((1, 0.0)));
        assert_eq!(at(Some(1), 1.08, 1.0, false), Some((2, 0.0)));
        assert_eq!(at(Some(1), 1.08, 0.5, false), None);
        assert_eq!(at(Some(1), 1.03, 0.0625, false), Some((1, 0.0625)));
        // resting on a corner never expands a side: only a middle does
        let mut h = Hover::default();
        h.step(Some("A"), Some((1, 0.0)), 0.0);
        h.step(Some("A"), Some((1, 0.0)), 5000.0);
        h.step(Some("A"), None, 5100.0);
        assert_eq!(h, Hover::default());
    }

    #[test]
    fn a_line_on_a_corner_stays_on_that_corner_when_its_shape_moves() {
        let a = item(
            "a1",
            vec![0.0, 0.0, 0.5, 2.0, 1.0, 0.5],
            json!({"k": "rect", "n": "A"}),
        );
        let t = item(
            "t1",
            vec![4.0, 0.0, 0.5, 6.0, 2.0, 0.5],
            json!({"k": "tri", "n": "T"}),
        );
        let v = json!({"k": "line", "h": "end", "a": {"n": "A", "s": 2, "t": 0}, "b": {"n": "T", "s": 0, "t": 0}});
        let l = item("l1", vec![2.0, 1.0, 0.5, 5.0, 0.0, 0.5], v.clone());
        // the wire keeps a corner as t 0, as it always could
        assert_eq!(
            serde_json::from_str::<Value>(&l.sh.as_ref().unwrap().to_json().stringify()).unwrap(),
            v
        );
        let sc = Scene::build([&a, &t, &l], |_| false);
        assert_eq!(sc.seg("l1").unwrap().p, [2.0, 1.0, 5.0, 0.0]);
        // both shapes move and change size: the ends are on the same corners
        let a2 = item(
            "a2",
            vec![1.0, 1.0, 0.5, 2.0, 4.0, 0.5],
            json!({"k": "rect", "n": "A"}),
        );
        let t2 = item(
            "t2",
            vec![4.0, 3.0, 0.5, 8.0, 4.0, 0.5],
            json!({"k": "tri", "n": "T"}),
        );
        let sc = Scene::build([&l, &a2, &t2], |_| false);
        assert_eq!(sc.seg("l1").unwrap().p, [2.0, 4.0, 6.0, 3.0]);
    }
    // ---- A-251: bent lines ----

    #[test]
    fn the_elbow_turns_twice_across_first_when_wider_and_down_first_when_taller() {
        assert_eq!(
            elbow(&[0.0, 0.0, 1.0, 0.5]),
            vec![(0.5, 0.0), (0.5, 0.5)],
            "wider than tall"
        );
        assert_eq!(
            elbow(&[0.0, 0.0, 0.2, 0.6]),
            vec![(0.0, 0.3), (0.2, 0.3)],
            "taller than wide"
        );
        assert!(elbow(&[0.1, 0.2, 0.9, 0.2]).is_empty(), "level: no node");
        assert!(elbow(&[0.1, 0.2, 0.1, 0.9]).is_empty(), "plumb: no node");
    }

    #[test]
    fn a_line_is_automatic_only_while_its_nodes_sit_on_the_elbow() {
        let p = [0.0, 0.0, 1.0, 0.5];
        let on = elbow(&p);
        assert!(is_auto(&p, &on));
        // within 0.5% of the board's width still counts; past it does not
        let near = vec![(on[0].0 + 0.004, on[0].1), on[1]];
        let far = vec![(on[0].0 + 0.006, on[0].1), on[1]];
        assert!(is_auto(&p, &near));
        assert!(!is_auto(&p, &far));
        assert!(!is_auto(&p, &[]), "a straight line stays straight");
        assert!(
            !is_auto(&p, &on[..1]),
            "one node is not the two of an elbow"
        );
    }

    #[test]
    fn a_bent_line_draws_one_stroke_with_a_rounded_corner_at_each_node() {
        let bw = 1000.0;
        let p = [0.0, 0.0, 1.0, 0.5];
        let b = elbow(&p);
        let o = bent_ops(&p, &b, 0.004, Heads::None, Dash::Solid, bw);
        let curves = o.iter().filter(|op| matches!(op, Op::Bezier(..))).count();
        assert_eq!(curves, 2, "{o:?}");
        assert_eq!(
            o.iter().filter(|op| matches!(op, Op::Stroke)).count(),
            1,
            "one stroke"
        );
        // no nodes: exactly the straight line
        assert_eq!(
            bent_ops(&p, &[], 0.004, Heads::End, Dash::Solid, bw),
            line_ops(&p, 0.004, Heads::End, &[], Dash::Solid, bw)
        );
        // a node on top of an end is dropped, not a zero-length side
        let o = bent_ops(&p, &[(0.0, 0.0)], 0.004, Heads::None, Dash::Solid, bw);
        assert!(o.iter().all(|op| !matches!(op, Op::Bezier(..))), "{o:?}");
    }

    #[test]
    fn a_smooth_line_with_no_nodes_draws_as_one_bezier_with_heads() {
        use crate::route::RouteKind;
        let bw = 1000.0;
        let p = [0.1, 0.1, 0.5, 0.4];
        let o = bent_ops_as(
            &p,
            &[],
            0.004,
            Heads::End,
            Dash::Solid,
            bw,
            Some(RouteKind::Smooth),
        );
        assert_eq!(
            o.iter().filter(|op| matches!(op, Op::Bezier(..))).count(),
            1,
            "{o:?}"
        );
        let plain = bent_ops_as(
            &p,
            &[],
            0.004,
            Heads::End,
            Dash::Solid,
            bw,
            Some(RouteKind::Elbow),
        );
        assert!(
            plain.iter().all(|op| !matches!(op, Op::Bezier(..))),
            "{plain:?}"
        );
    }

    #[test]
    fn a_gradient_fill_reads_from_the_wire_writes_back_and_draws_as_one_gradient_op() {
        let sh = json!({"k":"rect","n":"a","f":false,"fc":"#808080",
            "gr":{"f":"#000000","t":"#ffffff","a":90,"h":0.5}});
        let mut it = item("g", vec![0.1, 0.1, 1.0, 0.5, 0.3, 1.0], sh.clone());
        it.st = Style::from_value(Some(&sh));
        let g = it.st.gr.expect("gradient");
        assert_eq!((g.from, g.to, g.angle, g.hard), (0, 0xffffff, 90.0, 0.5));
        assert_eq!(g.mid(), "#808080");
        let (ops, _) = item_ops(&it, &Scene::default(), 1000.0).unwrap();
        let n = ops
            .iter()
            .filter(|o| matches!(o, Op::Gradient { .. }))
            .count();
        assert_eq!(n, 1, "{ops:?}");
        assert!(!ops.iter().any(|o| matches!(o, Op::FillColor(_) | Op::Fill)));
        let back = it.st.look_fields(true);
        assert!(back.iter().any(|(k, _)| *k == "gr"));
        // 90 degrees runs left to right across the box's middle
        let ((x0, y0), (x1, y1)) = crate::geom::gradient_line(90.0, [0.0, 0.0, 200.0, 100.0]);
        assert!((x0 - 0.0).abs() < 1e-9 && (x1 - 200.0).abs() < 1e-9);
        assert!((y0 - 50.0).abs() < 1e-9 && (y1 - 50.0).abs() < 1e-9);
    }

    #[test]
    fn the_head_of_a_bent_line_points_along_its_last_side() {
        let bw = 1000.0;
        // across, then down: the end head points down
        let o = bent_ops(
            &[0.0, 0.0, 0.5, 0.5],
            &[(0.5, 0.0)],
            0.004,
            Heads::End,
            Dash::Solid,
            bw,
        );
        let tip = o
            .iter()
            .rposition(|op| matches!(op, Op::MoveTo(..)))
            .unwrap();
        let (Op::MoveTo(tx, ty), Op::LineTo(x1, y1), Op::LineTo(x2, _)) =
            (&o[tip], &o[tip + 1], &o[tip + 3])
        else {
            panic!("{o:?}");
        };
        assert_eq!((*tx, *ty), (500.0, 500.0));
        assert!(*y1 < *ty && (x1 - 500.0) * (x2 - 500.0) < 0.0, "{o:?}");
    }

    #[test]
    fn a_bent_lines_box_holds_its_nodes() {
        let l = item(
            "l",
            vec![0.1, 0.1, 0.5, 0.2, 0.2, 0.5],
            json!({"k": "line", "w": [[0.9, 0.1], [0.9, 0.7]]}),
        );
        let sc = Scene::build([&l], |_| false);
        let bb = sc.bbox("l", 1000.0).unwrap();
        assert!(bb[2] > 0.9 && bb[3] > 0.7 && bb[0] < 0.1, "{bb:?}");
    }

    /// An automatic route follows the shape it is attached to; a line whose node was dragged
    /// away stays put; one dragged back onto the elbow follows again (ADR 0003).
    #[test]
    fn an_automatic_route_follows_a_moved_shape_and_a_dragged_one_does_not() {
        let r = item(
            "r",
            vec![0.6, 0.4, 0.5, 0.8, 0.6, 0.5],
            json!({"k": "rect", "n": "R"}),
        );
        let nd = Node {
            kind: BoxKind::Rect,
            bb: [0.6, 0.4, 0.8, 0.6],
        };
        let at = anchor_point(nd.kind, &nd.bb, 1, 0.5);
        let drawn = [0.0, 0.0, at.0, at.1];
        let on = elbow(&drawn);
        let mk = |bends: &[(f64, f64)]| {
            let w: Vec<Value> = bends.iter().map(|&(x, y)| json!([x, y])).collect();
            // an empty `w` is not readable: a straight line simply has none
            let mut sh = json!({"k": "line", "b": {"n": "R", "s": 1, "t": 0.5}});
            if !w.is_empty() {
                sh["w"] = Value::Array(w);
            }
            item("l", vec![0.0, 0.0, 0.5, at.0, at.1, 0.5], sh)
        };
        let moved = Node {
            kind: BoxKind::Rect,
            bb: [0.6, 0.1, 0.8, 0.3],
        };
        let after = |l: &Item| {
            let sc = Scene::build([&r, l], |_| false);
            sc.resolve_with(l, Some(("R", &moved))).unwrap()
        };
        // automatic: routed again for the new end
        let s = after(&mk(&on));
        assert_eq!(s.bends, elbow(&s.p));
        assert_ne!(s.bends, on);
        // dragged away: stays
        let off = vec![(on[0].0 + 0.1, on[0].1), on[1]];
        assert_eq!(after(&mk(&off)).bends, off);
        // dragged back within tolerance: follows again
        let back = vec![(on[0].0 + 0.003, on[0].1), on[1]];
        let s = after(&mk(&back));
        assert_eq!(s.bends, elbow(&s.p));
        // straight: stays straight
        assert!(after(&mk(&[])).bends.is_empty());
    }

    /// A page written before bent lines (no `w`) reads as straight lines and writes back the same.
    #[test]
    fn a_line_without_nodes_is_straight_and_writes_no_w() {
        let v = json!({"k": "line", "h": "end"});
        let sh = Shape::from_value(&v).unwrap();
        assert!(matches!(&sh, Shape::Line { bends, .. } if bends.is_empty()));
        assert_eq!(
            serde_json::from_str::<Value>(&sh.to_json().stringify()).unwrap(),
            v
        );
    }

    #[test]
    fn a_label_width_read_off_the_wire_is_held_to_the_documented_range() {
        let lw = |v: Value| Style::from_value(Some(&json!({"k":"line","lw":v}))).lw;
        assert_eq!(lw(json!(0.001)), Some(0.05));
        assert_eq!(lw(json!(40.0)), Some(3.0));
        assert_eq!(lw(json!(0.4)), Some(0.4));
        assert_eq!(lw(json!(0.0)), None);
        assert_eq!(lw(json!(-1.0)), None);
    }
}
