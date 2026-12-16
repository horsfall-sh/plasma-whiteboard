//! Arrow lanes: which side of a shape each arrow uses, where along that side it meets it, and
//! how far apart parallel routes run. Page and relay share it, so an arrow moved in the browser
//! and one moved over MCP are laid out the same way.
//!
//! - [`replan`] re-picks the sides of every arrow whose shape moved or was resized (an end the
//!   person or agent pinned keeps its side, and with `pin` 2 its `t`), then spreads the arrows
//!   that share a side along it, ordered by where their other end lies so they do not cross.
//! - [`separate`] moves the middle run of parallel orthogonal routes apart so they never share a
//!   channel.

use crate::shape::{anchor_point, holds_t, BoxKind, Node};
use std::collections::HashMap;

/// One end of an arrow as stored: the shape, the side, `t` along it and how far it is pinned
/// (0 free, 1 side held, 2 side and `t` held).
#[derive(Clone, Debug, PartialEq)]
pub struct LEnd {
    pub n: String,
    pub s: u8,
    pub t: f64,
    pub pin: u8,
}

/// An arrow with both ends on shapes. `p` is where its ends were stored (`x1, y1, x2, y2`),
/// which tells whether a shape has moved since. `force` re-picks the free sides whatever.
#[derive(Clone, Debug)]
pub struct Ln {
    pub id: String,
    pub a: LEnd,
    pub b: LEnd,
    pub p: [f64; 4],
    pub force: bool,
}

/// What [`replan`] decided for one arrow.
#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub id: String,
    pub a: (u8, f64),
    pub b: (u8, f64),
    /// Whether either end differs from what was stored (or the arrow was forced).
    pub changed: bool,
}

/// Which sides to leave `a` by and enter `b` by, from where the two lie. Level shapes (their
/// heights overlap) meet across; otherwise the line leaves the face toward the other shape and
/// enters the face toward this one. A triangle's sides run right edge, base, left edge.
pub fn auto_sides(a: &Node, b: &Node) -> (u8, u8) {
    let (ba, bb) = (&a.bb, &b.bb);
    let (dx, dy) = (
        (bb[0] + bb[2] - ba[0] - ba[2]) / 2.0,
        (bb[1] + bb[3] - ba[1] - ba[3]) / 2.0,
    );
    let vgap = if dy >= 0.0 {
        bb[1] - ba[3]
    } else {
        ba[1] - bb[3]
    };
    let xgap = if dx >= 0.0 {
        bb[0] - ba[2]
    } else {
        ba[0] - bb[2]
    };
    // Shapes that overlap across the run meet across it. Shapes apart on both axes (a column
    // to the side) use the facing sides and one elbow when the side gap is the wider; the top
    // and bottom are for shapes in one column.
    let xover = ba[0] < bb[2] && bb[0] < ba[2];
    let level = (ba[1] < bb[3] && bb[1] < ba[3]) || (!xover && xgap > vgap.max(0.0));
    let (s, t) = if level {
        if dx >= 0.0 {
            (1, 3)
        } else {
            (3, 1)
        }
    } else if dy >= 0.0 {
        (2, 0)
    } else {
        (0, 2)
    };
    let tri = |k: BoxKind, s: u8| {
        if k == BoxKind::Tri {
            match s {
                1 => 0,
                3 => 2,
                _ => 1,
            }
        } else {
            s
        }
    };
    (tri(a.kind, s), tri(b.kind, t))
}

/// `t` along `side` of a box for the page coordinate `c` along that side. `t` runs clockwise:
/// the top and right sides with the axes, the bottom and left sides against them.
fn t_at(side: u8, bb: &[f64; 4], c: f64) -> f64 {
    let (i0, i1) = if side % 2 == 1 { (1, 3) } else { (0, 2) };
    let f = (c - bb[i0]) / (bb[i1] - bb[i0]);
    if side % 4 >= 2 {
        1.0 - f
    } else {
        f
    }
}

/// The least distance from a corner, as a fraction of a side `span` long, for an end of a run
/// between `node`s that face each other: a head length, and at least a tenth of the side. When
/// the two sides' safe spans do not meet (the boxes overlap only a little), no straight run can
/// keep that distance on both, so both ends may come as near as half the overlap; held off their
/// own corners instead, the run would keep a step. Only for plain rectangles, and only used for
/// an arrow that is alone on both of its sides.
fn safe_edge(node: &[Node; 2], i0: usize, i1: usize, span: f64) -> f64 {
    let full = (0.032 / span).max(0.1);
    let (a, b) = (&node[0].bb, &node[1].bb);
    let inset = |r: &[f64; 4]| 0.032_f64.max(0.1 * (r[i1] - r[i0]));
    let meet = (a[i0] + inset(a)).max(b[i0] + inset(b)) <= (a[i1] - inset(a)).min(b[i1] - inset(b));
    let over = a[i1].min(b[i1]) - a[i0].max(b[i0]);
    let short = [a, b].iter().any(|r| r[i1] - r[i0] <= 2.0 * inset(r));
    if meet || short || over <= 0.0 || node.iter().any(|n| n.kind != BoxKind::Rect) {
        return full;
    }
    ((over / 2.0).min(0.032) / span).max(0.1)
}

/// The page coordinate (along the side) a free end should sit at to run level with its partner:
/// where the partner's centre falls inside this side's span (or this end's centre inside the
/// partner's), otherwise the middle of the overlap. None when the sides do not face, the
/// shapes do not overlap across the run, or a triangle is involved.
fn level_at(sd: &[u8; 2], node: &[Node; 2], k: usize) -> Option<f64> {
    let o = 1 - k;
    if (sd[k] + 2) % 4 != sd[o] % 4 || node.iter().any(|n| n.kind != BoxKind::Rect) {
        return None;
    }
    let (i0, i1) = if sd[k] % 2 == 1 { (1, 3) } else { (0, 2) };
    let (a, b) = (&node[k].bb, &node[o].bb);
    let (ca, cb) = ((a[i0] + a[i1]) / 2.0, (b[i0] + b[i1]) / 2.0);
    let inside = |c: f64, r: &[f64; 4]| c >= r[i0] && c <= r[i1];
    let (lo, hi) = (a[i0].max(b[i0]), a[i1].min(b[i1]));
    if hi <= lo {
        return None;
    }
    Some(match (inside(cb, a), inside(ca, b)) {
        (true, true) => (lo + hi) / 2.0,
        (true, false) => cb,
        (false, true) => ca,
        _ => (lo + hi) / 2.0,
    })
}

/// Two free ends on facing sides of shapes that overlap across the run (heights for left and
/// right sides, widths for top and bottom): put both ends at the middle of the overlap, so the
/// arrow runs level and straight. Ends that are pinned, and triangles, keep their `t`.
fn level_run(t: &mut [f64; 2], s: &[u8; 2], pin: &[u8; 2], node: &[Node; 2]) {
    if pin.contains(&2) || node.iter().any(|n| n.kind == BoxKind::Tri) {
        return;
    }
    // which axis the run goes along: sides 1 and 3 run across x
    let across_x = match (s[0] % 4, s[1] % 4) {
        (1, 3) | (3, 1) => true,
        (0, 2) | (2, 0) => false,
        _ => return,
    };
    let (i0, i1) = if across_x { (1, 3) } else { (0, 2) };
    let (a, b) = (&node[0].bb, &node[1].bb);
    let (lo, hi) = (a[i0].max(b[i0]), a[i1].min(b[i1]));
    if hi <= lo {
        return;
    }
    let mid = (lo + hi) / 2.0;
    for k in 0..2 {
        let bb = &node[k].bb;
        let span = bb[i1] - bb[i0];
        if span > 0.0 {
            // stay clear of the corners, or keep the old spot
            let edge = safe_edge(node, i0, i1, span);
            if edge >= 0.5 {
                continue;
            }
            t[k] = t_at(s[k], bb, mid).clamp(edge, 1.0 - edge);
        }
    }
}

/// Two pinned ends on facing sides that were meant to run level but sit a few pixels apart (a
/// shape was moved or resized and the pinned `t` stayed): move the second end's `t` so the run
/// is level again. Only a slope under `SLOPE` of the page width is snapped; a real bend stays.
const SLOPE: f64 = 0.012;
fn snap_level(t: &mut [f64; 2], s: &[u8; 2], pin: &[u8; 2], node: &[Node; 2]) {
    if pin != &[2, 2] || node.iter().any(|n| n.kind != BoxKind::Rect) {
        return;
    }
    let (i0, i1) = match (s[0] % 4, s[1] % 4) {
        (1, 3) | (3, 1) => (1, 3),
        (0, 2) | (2, 0) => (0, 2),
        _ => return,
    };
    let (a, b) = (&node[0].bb, &node[1].bb);
    let (sa, sb) = (a[i1] - a[i0], b[i1] - b[i0]);
    if sa <= 0.0 || sb <= 0.0 {
        return;
    }
    let coord = |bb: &[f64; 4], side: u8, t: f64| {
        let f = if side % 4 >= 2 { 1.0 - t } else { t };
        bb[i0] + f * (bb[i1] - bb[i0])
    };
    let (ca, cb) = (coord(a, s[0], t[0]), coord(b, s[1], t[1]));
    let off = (ca - cb).abs();
    if off > 1e-9 && off <= SLOPE {
        let want = t_at(s[1], b, ca);
        if (0.05..=0.95).contains(&want) {
            t[1] = want;
        }
    }
}

/// The coordinate that orders arrow ends along `side`: x for top and bottom, else y.
fn along(side: u8, p: (f64, f64)) -> f64 {
    if side == 1 || side == 3 {
        p.1
    } else {
        p.0
    }
}

/// Ends on one side of one shape: the (shape, side) and the (line, end) pairs on it.
type SideGroup = ((String, u8), Vec<(usize, usize)>);

/// An arrow being planned: its sides, `t`s and pins, the shapes at its ends, and whether
/// anything about it moved.
struct W {
    s: [u8; 2],
    t: [f64; 2],
    pin: [u8; 2],
    node: [Node; 2],
    name: [String; 2],
    touched: bool,
    /// alone on its side at both ends
    lone: bool,
}

/// The least distance, in page units, between two ends on one side: a head length and a little.
const END_GAP: f64 = 0.036;

/// Ends sharing one side: put each free end level with its partner (a straight run) where the
/// partner lies across the side, and move apart only the ends that then collide, by the least
/// gap that clears them. Ends with nothing to level with keep the even slots they were given.
/// Gives up (keeping the even slots) when the ends cannot fit at that gap.
fn level_spread(ws: &mut [Option<W>], g: &[(usize, usize)]) {
    let (i0, k0) = g[0];
    let (side, bb) = {
        let w = ws[i0].as_ref().expect("grouped");
        (w.s[k0], w.node[k0].bb)
    };
    let (a0, a1) = if side % 2 == 1 { (1, 3) } else { (0, 2) };
    let span = bb[a1] - bb[a0];
    if span <= 0.0 {
        return;
    }
    let edge = (0.032 / span).max(0.1);
    let gap = END_GAP / span;
    if edge >= 0.5 || gap * (g.len() as f64 - 1.0) > 1.0 - 2.0 * edge {
        return;
    }
    // (t now, can move, end, how close to a corner it may sit)
    let mut ends: Vec<(f64, bool, (usize, usize), f64)> = Vec::new();
    let mut any = false;
    for &(i, k) in g {
        let w = ws[i].as_ref().expect("grouped");
        let want = if holds_t(w.pin[k]) {
            None
        } else {
            level_at(&w.s, &w.node, k)
        };
        any |= want.is_some();
        let (t, near) = match want {
            Some(c) => {
                let near = if w.lone {
                    safe_edge(&w.node, a0, a1, span)
                } else {
                    edge
                };
                if near < edge {
                    // `level_run` already put both ends on one line: do not move one of them
                    (w.t[k], near)
                } else {
                    (t_at(side, &bb, c).clamp(near, 1.0 - near), near)
                }
            }
            None => (w.t[k], edge),
        };
        ends.push((t, !holds_t(w.pin[k]), (i, k), near));
    }
    if !any {
        return;
    }
    ends.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
    for _ in 0..2 {
        for j in 1..ends.len() {
            let floor = ends[j - 1].0 + gap;
            if ends[j].1 && ends[j].0 < floor {
                ends[j].0 = floor;
            }
        }
        for j in (0..ends.len() - 1).rev() {
            let ceil = ends[j + 1].0 - gap;
            if ends[j].1 && ends[j].0 > ceil {
                ends[j].0 = ceil;
            }
        }
    }
    if ends
        .iter()
        .any(|e| e.1 && !(e.3 - 1e-9..=1.0 - e.3 + 1e-9).contains(&e.0))
        || ends.windows(2).any(|p| p[1].0 - p[0].0 < gap - 1e-9)
    {
        return;
    }
    for (t, movable, (i, k), _) in ends {
        if movable {
            ws[i].as_mut().expect("grouped").t[k] = t;
        }
    }
}

/// A run whose ends face each other across overlapping rects, with one end alone on its side and
/// the other moved off the middle (it shares its side and was pushed clear of a neighbour): the
/// lone end follows, so the run stays straight. Pinned ends and ends that would leave the safe
/// span of their side stay where they are.
fn follow(w: &mut W, alone: [bool; 2]) {
    if w.node.iter().any(|n| n.kind != BoxKind::Rect) {
        return;
    }
    let facing = (w.s[0] + 2) % 4 == w.s[1] % 4;
    if !facing {
        return;
    }
    let (i0, i1) = if w.s[0] % 2 == 1 { (1, 3) } else { (0, 2) };
    let coord = [0, 1].map(|k| {
        let bb = &w.node[k].bb;
        let f = if w.s[k] % 4 >= 2 {
            1.0 - w.t[k]
        } else {
            w.t[k]
        };
        bb[i0] + f * (bb[i1] - bb[i0])
    });
    if (coord[0] - coord[1]).abs() < 1e-9 {
        return;
    }
    // move the lone, free end onto the other end's line when that stays clear of the corners
    for k in [1, 0] {
        if !alone[k] || holds_t(w.pin[k]) {
            continue;
        }
        let bb = &w.node[k].bb;
        let span = bb[i1] - bb[i0];
        if span <= 0.0 {
            continue;
        }
        let edge = (0.032 / span).max(0.1);
        let want = t_at(w.s[k], bb, coord[1 - k]);
        if edge < 0.5 && (edge - 1e-9..=1.0 - edge + 1e-9).contains(&want) {
            w.t[k] = want;
            return;
        }
    }
}

/// Re-pick sides and spread the arrows on a shared side. `lines` are the arrows with both ends
/// on a shape in `nodes`; an arrow whose ends are not where its stored sides put them (a shape
/// moved or was resized) or that is forced gets its free sides picked again. Ends on one side of
/// a shape are spread at 1/(n+1), 2/(n+1) ... in the order that keeps them from crossing,
/// but only where something moved, so a board nobody touched is laid out as it was.
pub fn replan(nodes: &HashMap<String, Node>, lines: &[Ln]) -> Vec<Done> {
    let mut ws: Vec<Option<W>> = Vec::new();
    for l in lines {
        let (Some(na), Some(nb)) = (nodes.get(&l.a.n), nodes.get(&l.b.n)) else {
            ws.push(None);
            continue;
        };
        let pa = anchor_point(na.kind, &na.bb, l.a.s, l.a.t);
        let pb = anchor_point(nb.kind, &nb.bb, l.b.s, l.b.t);
        let off = |q: (f64, f64), x: f64, y: f64| (q.0 - x).hypot(q.1 - y) > 1e-3;
        let touched = l.force || off(pa, l.p[0], l.p[1]) || off(pb, l.p[2], l.p[3]);
        let mut w = W {
            s: [l.a.s, l.b.s],
            t: [l.a.t, l.b.t],
            pin: [l.a.pin, l.b.pin],
            node: [*na, *nb],
            name: [l.a.n.clone(), l.b.n.clone()],
            touched,
            lone: false,
        };
        if touched {
            let (sa, sb) = auto_sides(na, nb);
            for (k, auto) in [(0, sa), (1, sb)] {
                if w.pin[k] == 0 {
                    w.s[k] = auto;
                }
                if !holds_t(w.pin[k]) {
                    w.t[k] = 0.5;
                }
            }
        }
        ws.push(Some(w));
    }
    // ends on one side of one shape
    let mut groups: Vec<SideGroup> = Vec::new();
    for (i, w) in ws.iter().enumerate() {
        let Some(w) = w else { continue };
        for k in 0..2 {
            let key = (w.name[k].clone(), w.s[k]);
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.1.push((i, k)),
                None => groups.push((key, vec![(i, k)])),
            }
        }
    }
    // a run is levelled only when both of its ends are alone on their side
    for (i, w) in ws.iter_mut().enumerate() {
        let Some(w) = w else { continue };
        if !w.touched {
            continue;
        }
        let alone = |k: usize| {
            groups
                .iter()
                .any(|g| g.0 == (w.name[k].clone(), w.s[k]) && g.1.len() == 1 && g.1[0] == (i, k))
        };
        w.lone = alone(0) && alone(1);
        if w.lone {
            level_run(&mut w.t, &w.s, &w.pin, &w.node);
            snap_level(&mut w.t, &w.s, &w.pin, &w.node);
        }
    }
    for (_, g) in &groups {
        let live = |&(i, _): &(usize, usize)| ws[i].as_ref().is_some_and(|w| w.touched);
        if g.len() == 1 && live(&g[0]) {
            level_spread(&mut ws, g);
            continue;
        }
        if g.len() < 2 || !g.iter().any(live) {
            continue;
        }
        // where the other end lies across this side
        let key = |&(i, k): &(usize, usize)| {
            let w = ws[i].as_ref().expect("grouped");
            let o = 1 - k;
            let at = anchor_point(w.node[o].kind, &w.node[o].bb, w.s[o], 0.5);
            along(w.s[k], at)
        };
        let side = ws[g[0].0].as_ref().expect("grouped").s[g[0].1];
        let pinned = |&(i, k): &(usize, usize)| ws[i].as_ref().is_some_and(|w| holds_t(w.pin[k]));
        let n = g.len() as f64 + 1.0;
        let mut slots: Vec<f64> = (1..g.len() + 1).map(|k| k as f64 / n).collect();
        for e in g.iter().filter(|e| pinned(e)) {
            let t = ws[e.0].as_ref().expect("grouped").t[e.1];
            if let Some(at) = slots
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1 - t).abs().total_cmp(&(b.1 - t).abs()))
                .map(|x| x.0)
            {
                slots.remove(at);
            }
        }
        let mut free: Vec<(usize, usize)> = g.iter().copied().filter(|e| !pinned(e)).collect();
        free.sort_by(|a, b| key(a).total_cmp(&key(b)).then(a.cmp(b)));
        // sides 2 and 3 run against the axes
        if matches!(side % 4, 2 | 3) {
            free.reverse();
        }
        for (e, t) in free.iter().zip(slots) {
            ws[e.0].as_mut().expect("grouped").t[e.1] = t;
        }
        level_spread(&mut ws, g);
    }
    // a lone end follows its partner when the partner was pushed off the middle
    for (i, w) in ws.iter_mut().enumerate() {
        let Some(w) = w else { continue };
        if !w.touched {
            continue;
        }
        let alone = [0, 1].map(|k| {
            groups
                .iter()
                .any(|g| g.0 == (w.name[k].clone(), w.s[k]) && g.1.len() == 1 && g.1[0] == (i, k))
        });
        if alone[0] != alone[1] {
            follow(w, alone);
        }
    }
    lines
        .iter()
        .zip(ws)
        .filter_map(|(l, w)| {
            let w = w?;
            let same = |a: &LEnd, s: u8, t: f64| a.s == s && (a.t - t).abs() < 1e-6;
            Some(Done {
                id: l.id.clone(),
                a: (w.s[0], w.t[0]),
                b: (w.s[1], w.t[1]),
                changed: w.touched && !(same(&l.a, w.s[0], w.t[0]) && same(&l.b, w.s[1], w.t[1])),
            })
        })
        .collect()
}

/// The least gap between two parallel runs of arrows: twice the stroke width plus the height of
/// one line of label text.
pub fn lane_gap(stroke_w: f64, label_size: Option<f64>) -> f64 {
    2.0 * stroke_w + label_size.unwrap_or(crate::label::EDGE_SIZE) * crate::geom::LINE_HEIGHT
}

/// Move the middle runs of orthogonal routes apart. `paths` are whole routes (end, nodes,
/// end), `gaps` the least gap each wants. Runs that are parallel, closer than the gap and
/// overlapping are spread about their common middle, ordered so the routes do not cross. A run
/// is moved only where that keeps it clear of `obstacles` and on the same side of the pieces
/// before and after it.
pub fn separate(paths: &mut [Vec<(f64, f64)>], gaps: &[f64], obstacles: &[[f64; 4]]) {
    separate_off(paths, gaps, obstacles, &[]);
}

/// [`separate`] that also moves a middle run off the borders of `frames`.
pub fn separate_off(
    paths: &mut [Vec<(f64, f64)>],
    gaps: &[f64],
    obstacles: &[[f64; 4]],
    frames: &[[f64; 4]],
) {
    // (path, first point of the run, vertical?)
    let mut runs: Vec<(usize, usize, bool)> = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        if p.len() < 4 {
            continue;
        }
        for k in 1..p.len() - 2 {
            let (a, b) = (p[k], p[k + 1]);
            if (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() > 1e-6 {
                runs.push((i, k, true));
            } else if (a.1 - b.1).abs() < 1e-6 && (a.0 - b.0).abs() > 1e-6 {
                runs.push((i, k, false));
            }
        }
    }
    let coord = |paths: &[Vec<(f64, f64)>], r: &(usize, usize, bool)| {
        let q = paths[r.0][r.1];
        if r.2 {
            q.0
        } else {
            q.1
        }
    };
    let span = |paths: &[Vec<(f64, f64)>], r: &(usize, usize, bool)| {
        let (a, b) = (paths[r.0][r.1], paths[r.0][r.1 + 1]);
        if r.2 {
            (a.1.min(b.1), a.1.max(b.1))
        } else {
            (a.0.min(b.0), a.0.max(b.0))
        }
    };
    let mut group: Vec<usize> = (0..runs.len()).collect();
    fn root(g: &mut [usize], i: usize) -> usize {
        let mut r = i;
        while g[r] != r {
            r = g[r];
        }
        g[i] = r;
        r
    }
    for i in 0..runs.len() {
        for j in i + 1..runs.len() {
            if runs[i].2 != runs[j].2 || runs[i].0 == runs[j].0 {
                continue;
            }
            let gap = gaps[runs[i].0].max(gaps[runs[j].0]);
            let (ci, cj) = (coord(paths, &runs[i]), coord(paths, &runs[j]));
            let (si, sj) = (span(paths, &runs[i]), span(paths, &runs[j]));
            let overlap = si.1.min(sj.1) - si.0.max(sj.0);
            // runs that meet end to end on one line read as one path: they are spread too
            let meets = overlap > -gap && (ci - cj).abs() < 1e-3;
            if (ci - cj).abs() < gap - 1e-6 && (overlap > 1e-4 || meets) {
                let (ri, rj) = (root(&mut group, i), root(&mut group, j));
                group[ri] = rj;
            }
        }
    }
    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..runs.len() {
        let r = root(&mut group, i);
        clusters.entry(r).or_default().push(i);
    }
    let mut order: Vec<Vec<usize>> = clusters.into_values().filter(|c| c.len() > 1).collect();
    order.sort();
    for mut c in order {
        let vertical = runs[c[0]].2;
        // the order along the cross axis that keeps the routes from crossing
        let sgn = |a: f64, b: f64| if b >= a { 1.0 } else { -1.0 };
        let key = |paths: &[Vec<(f64, f64)>], r: &(usize, usize, bool)| {
            let p = &paths[r.0];
            let (s, e) = (p[0], p[p.len() - 1]);
            let (sx, sy) = (sgn(s.0, e.0), sgn(s.1, e.1));
            if vertical {
                -sx * sy * s.1
            } else {
                -sx * sy * s.0
            }
        };
        c.sort_by(|&a, &b| {
            key(paths, &runs[a])
                .total_cmp(&key(paths, &runs[b]))
                .then(a.cmp(&b))
        });
        let m = c.len() as f64;
        let gap = c.iter().map(|&i| gaps[runs[i].0]).fold(0.0, f64::max);
        let mid = c.iter().map(|&i| coord(paths, &runs[i])).sum::<f64>() / m;
        for (n, &i) in c.iter().enumerate() {
            let (pi, k, v) = runs[i];
            let was = coord(paths, &runs[i]);
            let mut to = mid + (n as f64 - (m - 1.0) / 2.0) * gap;
            // stay on the side of the pieces before and after the run that it was on
            let around: Vec<f64> = [k - 1, k + 2]
                .iter()
                .map(|&q| if v { paths[pi][q].0 } else { paths[pi][q].1 })
                .collect();
            for o in around {
                if was > o + 1e-6 {
                    to = to.max(o + 0.004);
                } else if was < o - 1e-6 {
                    to = to.min(o - 0.004);
                }
            }
            if (to - was).abs() < 1e-6 {
                continue;
            }
            shift(&mut paths[pi], k, v, to, obstacles, frames);
        }
    }
    keep_off_end_runs(paths, gaps, obstacles, frames);
}

/// How much of an elbow path runs inside the frames it has no end in.
fn through(frames: &[[f64; 4]], obstacles: &[[f64; 4]], p: &[(f64, f64)]) -> f64 {
    let foreign = crate::route::foreign(frames, obstacles, p[0], p[p.len() - 1]);
    let mut sum = 0.0;
    for r in foreign {
        for w in p.windows(2) {
            let (a, b) = (w[0], w[1]);
            let cut =
                |lo: f64, hi: f64, x: f64, y: f64| (x.max(y).min(hi) - x.min(y).max(lo)).max(0.0);
            if (a.0 - b.0).abs() < 1e-6 && a.0 > r[0] && a.0 < r[2] {
                sum += cut(r[1], r[3], a.1, b.1);
            } else if (a.1 - b.1).abs() < 1e-6 && a.1 > r[1] && a.1 < r[3] {
                sum += cut(r[0], r[2], a.0, b.0);
            }
        }
    }
    sum
}

/// Moves the run at `k` of `path` towards the cross coordinate `to`. A move that would take it
/// further into a foreign frame is tried at half and a quarter of the way instead.
fn shift(
    path: &mut Vec<(f64, f64)>,
    k: usize,
    vertical: bool,
    to: f64,
    obstacles: &[[f64; 4]],
    frames: &[[f64; 4]],
) {
    let was = if vertical { path[k].0 } else { path[k].1 };
    let inside = through(frames, obstacles, path);
    for part in [1.0, 0.5, 0.25] {
        let at = was + (to - was) * part;
        let mut moved = path.clone();
        for q in [k, k + 1] {
            if vertical {
                moved[q].0 = at;
            } else {
                moved[q].1 = at;
            }
        }
        let mid = &moved[1..moved.len() - 1];
        if !crate::route::clear_of(moved[0], mid, moved[moved.len() - 1], obstacles) {
            return;
        }
        if through(frames, obstacles, &moved) <= inside + 1e-9 {
            *path = moved;
            return;
        }
    }
}

/// The first and last run of a route hold its end points and cannot move; a middle run of
/// another route that lies closer to one than the gap is moved away from it, on the side it
/// was already on.
fn keep_off_end_runs(
    paths: &mut [Vec<(f64, f64)>],
    gaps: &[f64],
    obstacles: &[[f64; 4]],
    frames: &[[f64; 4]],
) {
    // (path, vertical?, cross coordinate, span); a frame border belongs to no path
    let mut fixed: Vec<(usize, bool, f64, (f64, f64))> = Vec::new();
    for r in frames {
        fixed.push((usize::MAX, true, r[0], (r[1], r[3])));
        fixed.push((usize::MAX, true, r[2], (r[1], r[3])));
        fixed.push((usize::MAX, false, r[1], (r[0], r[2])));
        fixed.push((usize::MAX, false, r[3], (r[0], r[2])));
    }
    for (i, p) in paths.iter().enumerate() {
        if p.len() < 3 {
            continue;
        }
        for k in [0, p.len() - 2] {
            let (a, b) = (p[k], p[k + 1]);
            if (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() > 1e-6 {
                fixed.push((i, true, a.0, (a.1.min(b.1), a.1.max(b.1))));
            } else if (a.1 - b.1).abs() < 1e-6 && (a.0 - b.0).abs() > 1e-6 {
                fixed.push((i, false, a.1, (a.0.min(b.0), a.0.max(b.0))));
            }
        }
    }
    for pi in 0..paths.len() {
        if paths[pi].len() < 4 {
            continue;
        }
        for k in 1..paths[pi].len() - 2 {
            let (a, b) = (paths[pi][k], paths[pi][k + 1]);
            let v = if (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() > 1e-6 {
                true
            } else if (a.1 - b.1).abs() < 1e-6 && (a.0 - b.0).abs() > 1e-6 {
                false
            } else {
                continue;
            };
            let (was, span) = if v {
                (a.0, (a.1.min(b.1), a.1.max(b.1)))
            } else {
                (a.1, (a.0.min(b.0), a.0.max(b.0)))
            };
            let mut to = was;
            for f in fixed.iter().filter(|f| f.0 != pi && f.1 == v) {
                let gap = gaps
                    .get(f.0)
                    .map_or(crate::route::KEEP, |g| gaps[pi].max(*g));
                let overlap = span.1.min(f.3 .1) - span.0.max(f.3 .0);
                if (to - f.2).abs() < gap - 1e-6 && overlap > 1e-4 {
                    to = if to >= f.2 { f.2 + gap } else { f.2 - gap };
                }
            }
            let around: Vec<f64> = [k - 1, k + 2]
                .iter()
                .map(|&q| if v { paths[pi][q].0 } else { paths[pi][q].1 })
                .collect();
            for o in around {
                if was > o + 1e-6 {
                    to = to.max(o + 0.004);
                } else if was < o - 1e-6 {
                    to = to.min(o - 0.004);
                }
            }
            if (to - was).abs() < 1e-6 {
                continue;
            }
            shift(&mut paths[pi], k, v, to, obstacles, frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(bb: [f64; 4]) -> Node {
        Node {
            kind: BoxKind::Rect,
            bb,
        }
    }

    fn nodes(v: &[(&str, [f64; 4])]) -> HashMap<String, Node> {
        v.iter().map(|(n, b)| (n.to_string(), node(*b))).collect()
    }

    fn ln(id: &str, a: &str, b: &str, n: &HashMap<String, Node>, sa: u8, sb: u8) -> Ln {
        let pa = anchor_point(BoxKind::Rect, &n[a].bb, sa, 0.5);
        let pb = anchor_point(BoxKind::Rect, &n[b].bb, sb, 0.5);
        Ln {
            id: id.into(),
            a: LEnd {
                n: a.into(),
                s: sa,
                t: 0.5,
                pin: 0,
            },
            b: LEnd {
                n: b.into(),
                s: sb,
                t: 0.5,
                pin: 0,
            },
            p: [pa.0, pa.1, pb.0, pb.1],
            force: false,
        }
    }

    #[test]
    fn an_untouched_board_is_left_exactly_as_it_was() {
        let n = nodes(&[("a", [0.1, 0.1, 0.2, 0.2]), ("b", [0.5, 0.1, 0.6, 0.2])]);
        let l = [ln("x", "a", "b", &n, 2, 0)];
        let d = replan(&n, &l);
        assert_eq!(d[0].a, (2, 0.5));
        assert!(!d[0].changed);
    }

    #[test]
    fn free_ends_on_shapes_that_overlap_across_the_run_meet_level() {
        // a is tall, b is short and sits low: the run goes at the middle of the overlap
        let n = nodes(&[("a", [0.1, 0.1, 0.2, 0.3]), ("b", [0.5, 0.2, 0.6, 0.3])]);
        let mut l = [ln("x", "a", "b", &n, 1, 3)];
        l[0].force = true;
        let d = replan(&n, &l);
        assert_eq!((d[0].a.0, d[0].b.0), (1, 3));
        let (ya, yb) = (0.1 + 0.2 * d[0].a.1, 0.2 + 0.1 * d[0].b.1);
        assert!((ya - yb).abs() < 1e-9 && (ya - 0.25).abs() < 1e-9, "{d:?}");
    }

    #[test]
    fn side_by_side_shapes_with_a_tiny_vertical_gap_are_joined_across_the_side_gap() {
        // b is up and to the right, 0.03 above a's top: a top-to-bottom run has no room
        let n = nodes(&[("a", [0.1, 0.4, 0.2, 0.5]), ("b", [0.4, 0.25, 0.5, 0.37])]);
        let mut l = [ln("x", "a", "b", &n, 0, 2)];
        l[0].force = true;
        let d = replan(&n, &l);
        assert_eq!((d[0].a.0, d[0].b.0), (1, 3), "{d:?}");
        // with room above, the vertical pair stays
        let n = nodes(&[("a", [0.1, 0.5, 0.2, 0.6]), ("b", [0.4, 0.2, 0.5, 0.3])]);
        let mut l = [ln("x", "a", "b", &n, 0, 2)];
        l[0].force = true;
        let d = replan(&n, &l);
        assert_eq!((d[0].a.0, d[0].b.0), (0, 2), "{d:?}");
    }

    #[test]
    fn neighbours_apart_on_both_axes_use_the_facing_sides_when_the_side_gap_is_wider() {
        // b is right of and 0.1 below a: the side gap (0.3) is wider than the vertical (0.1)
        let n = nodes(&[("a", [0.1, 0.1, 0.2, 0.2]), ("b", [0.5, 0.3, 0.6, 0.4])]);
        let (sa, sb) = auto_sides(&n["a"], &n["b"]);
        assert_eq!((sa, sb), (1, 3));
        // in one column (overlapping across) the top and bottom stay
        let n = nodes(&[("a", [0.1, 0.1, 0.2, 0.2]), ("b", [0.12, 0.5, 0.22, 0.6])]);
        assert_eq!(auto_sides(&n["a"], &n["b"]), (2, 0));
        // a wider vertical gap keeps top and bottom
        let n = nodes(&[("a", [0.1, 0.1, 0.2, 0.2]), ("b", [0.25, 0.6, 0.35, 0.7])]);
        assert_eq!(auto_sides(&n["a"], &n["b"]), (2, 0));
    }

    #[test]
    fn a_moved_shape_gets_new_sides_unless_the_end_is_pinned() {
        let before = nodes(&[("a", [0.1, 0.1, 0.2, 0.2]), ("b", [0.5, 0.1, 0.6, 0.2])]);
        let mut l = [ln("x", "a", "b", &before, 1, 3)];
        // b moves far below a
        let after = nodes(&[("a", [0.1, 0.1, 0.2, 0.2]), ("b", [0.1, 0.5, 0.2, 0.6])]);
        let d = replan(&after, &l);
        assert_eq!((d[0].a.0, d[0].b.0), (2, 0), "{d:?}");
        assert!(d[0].changed);
        l[0].a.pin = 1;
        let d = replan(&after, &l);
        assert_eq!((d[0].a.0, d[0].b.0), (1, 0), "a's side is held: {d:?}");
        l[0].b.pin = 2;
        l[0].b.t = 0.25;
        let d = replan(&after, &l);
        assert_eq!(d[0].b, (3, 0.25), "b's side and t are held: {d:?}");
    }

    #[test]
    fn arrows_on_one_side_spread_in_the_order_of_their_far_ends() {
        let n = nodes(&[
            ("hub", [0.4, 0.0, 0.5, 0.5]),
            ("hi", [0.0, 0.0, 0.1, 0.05]),
            ("mid", [0.0, 0.22, 0.1, 0.27]),
            ("lo", [0.0, 0.45, 0.1, 0.5]),
        ]);
        let mut ls = vec![];
        for (id, from) in [("l1", "lo"), ("l2", "hi"), ("l3", "mid")] {
            let mut l = ln(id, from, "hub", &n, 1, 3);
            l.force = true;
            ls.push(l);
        }
        let d = replan(&n, &ls);
        let t = |id: &str| d.iter().find(|x| x.id == id).unwrap().b;
        assert_eq!(t("l2").0, 3);
        // top-to-bottom sources land top-to-bottom on the left side (t runs bottom to top)
        assert!(t("l1").1 < t("l3").1 && t("l3").1 < t("l2").1, "{d:?}");
        let ts: Vec<f64> = ["l1", "l3", "l2"].iter().map(|i| t(i).1).collect();
        assert!(ts.windows(2).all(|w| w[1] - w[0] > 0.2), "spread: {ts:?}");
    }

    #[test]
    fn a_pinned_t_keeps_its_place_and_the_others_take_the_free_slots() {
        let n = nodes(&[
            ("hub", [0.4, 0.0, 0.5, 0.5]),
            ("u", [0.0, 0.0, 0.1, 0.05]),
            ("v", [0.0, 0.45, 0.1, 0.5]),
        ]);
        let mut a = ln("a", "u", "hub", &n, 1, 3);
        let mut b = ln("b", "v", "hub", &n, 1, 3);
        a.force = true;
        b.force = true;
        b.b.pin = 2;
        b.b.t = 0.9;
        let d = replan(&n, &[a, b]);
        assert_eq!(d[1].b, (3, 0.9));
        // it wants the top of the hub's side, where the pinned end is, and clears it by a head
        assert!((d[0].b.1 - 0.9).abs() > 0.07, "{d:?}");
    }

    #[test]
    fn a_pinned_run_that_was_level_stays_level_after_a_small_move_but_a_real_bend_stays() {
        let run = |dy: f64| {
            let n = nodes(&[("a", [0.0, 0.0, 0.1, 0.1]), ("b", [0.5, dy, 0.6, 0.1 + dy])]);
            let mut l = ln("x", "a", "b", &n, 1, 3);
            l.force = true;
            l.a.pin = 2;
            l.b.pin = 2;
            replan(&n, &[l])[0].b
        };
        let (s, t) = run(0.004);
        assert_eq!(s, 3);
        // the end now sits at y 0.05, level with the other end
        assert!((0.004 + (1.0 - t) * 0.1 - 0.05).abs() < 1e-9, "{t}");
        // a slope of 5 percent of the page is a bend somebody drew: it is left alone
        assert_eq!(run(0.05), (3, 0.5));
    }

    #[test]
    fn ends_sharing_a_side_run_level_with_their_partners_and_only_collisions_are_spread() {
        let n = nodes(&[
            ("hub", [0.4, 0.0, 0.5, 0.5]),
            ("u", [0.0, 0.05, 0.1, 0.15]),
            ("v", [0.0, 0.3, 0.1, 0.4]),
            ("w", [0.0, 0.31, 0.1, 0.41]),
        ]);
        let go = |names: &[&str]| {
            let l: Vec<Ln> = names
                .iter()
                .map(|x| {
                    let mut l = ln(x, x, "hub", &n, 1, 3);
                    l.force = true;
                    l
                })
                .collect();
            replan(&n, &l)
        };
        // t runs up the left side: the end is at y = 0.5 - t * 0.5
        let y = |d: &Done| 0.5 - 0.5 * d.b.1;
        let d = go(&["u", "v"]);
        assert!(
            (y(&d[0]) - 0.1).abs() < 1e-9 && (y(&d[1]) - 0.35).abs() < 1e-9,
            "{d:?}"
        );
        // the partner's own end is level with it too: a straight run
        assert!((0.05 + 0.1 * d[0].a.1 - 0.1).abs() < 1e-9, "{d:?}");
        // v and w are 0.01 apart: they are pushed apart by the gap, about their middle
        let d = go(&["v", "w"]);
        let (yv, yw) = (y(&d[0]), y(&d[1]));
        assert!((yv - yw).abs() >= END_GAP - 1e-9, "{d:?}");
        assert!(((yv + yw) / 2.0 - 0.355).abs() < 0.03, "{d:?}");
    }

    #[test]
    fn parallel_runs_in_one_channel_are_pulled_apart_and_do_not_cross() {
        // two Z routes that share the vertical run at x 0.5
        let mut p = vec![
            vec![(0.2, 0.1), (0.5, 0.1), (0.5, 0.4), (0.8, 0.4)],
            vec![(0.2, 0.2), (0.5, 0.2), (0.5, 0.5), (0.8, 0.5)],
        ];
        separate(&mut p, &[0.025, 0.025], &[]);
        let (x0, x1) = (p[0][1].0, p[1][1].0);
        assert!((x0 - x1).abs() >= 0.025 - 1e-9, "{x0} {x1}");
        // both go down and left to right: the one that starts lower takes the left channel
        assert!(x1 < x0, "no crossing: {x0} {x1}");
        // the pieces stay square
        for q in &p {
            assert!(q
                .windows(2)
                .all(|w| (w[0].0 - w[1].0).abs() < 1e-9 || (w[0].1 - w[1].1).abs() < 1e-9));
        }
    }

    #[test]
    fn runs_that_do_not_overlap_or_are_already_apart_stay_put() {
        let mut p = vec![
            vec![(0.2, 0.1), (0.5, 0.1), (0.5, 0.2), (0.8, 0.2)],
            vec![(0.2, 0.3), (0.5, 0.3), (0.5, 0.4), (0.8, 0.4)],
        ];
        let q = p.clone();
        separate(&mut p, &[0.025, 0.025], &[]);
        assert_eq!(p, q);
        let mut p = vec![
            vec![(0.2, 0.1), (0.4, 0.1), (0.4, 0.4), (0.8, 0.4)],
            vec![(0.2, 0.2), (0.6, 0.2), (0.6, 0.5), (0.8, 0.5)],
        ];
        let q = p.clone();
        separate(&mut p, &[0.025, 0.025], &[]);
        assert_eq!(p, q);
    }

    #[test]
    fn a_run_is_not_moved_into_a_shape() {
        let mut p = vec![
            vec![(0.2, 0.1), (0.5, 0.1), (0.5, 0.4), (0.8, 0.4)],
            vec![(0.2, 0.2), (0.5, 0.2), (0.5, 0.5), (0.8, 0.5)],
        ];
        // a box hugging the channel on both sides
        let wall = [[0.47, 0.0, 0.49, 0.6], [0.51, 0.0, 0.53, 0.6]];
        let q = p.clone();
        separate(&mut p, &[0.025, 0.025], &wall);
        assert_eq!(p, q);
    }

    #[test]
    fn a_middle_run_keeps_off_another_routes_end_run() {
        // route 0 comes down into its end on x = 0.5; route 1 has a middle run on the same x
        let mut p = vec![
            vec![(0.3, 0.2), (0.5, 0.2), (0.5, 0.3)],
            vec![(0.1, 0.1), (0.5, 0.1), (0.5, 0.28), (0.9, 0.28)],
        ];
        separate(&mut p, &[0.025, 0.025], &[]);
        assert!((p[1][1].0 - 0.5).abs() >= 0.025 - 1e-9, "{:?}", p[1]);
        assert_eq!(p[1][1].0, p[1][2].0);
    }
}
