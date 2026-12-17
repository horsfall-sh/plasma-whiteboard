//! The lints that are computed on the geometry as it is drawn: stroke widths, arrowhead size,
//! label boxes and text measured the way the page measures it. A fault here is one a person sees
//! on the picture, not one found in the numbers of the items alone. The kinds (see
//! [`crate::lint`] for the older ones):
//!
//! - `collinear_overlap`: two arrows' strokes lie on top of each other along a stretch (`shared`
//!   is the length of it, in board px at 1000 px wide), unless the stretch leaves the one port
//!   both arrows share.
//! - `parallel_segments`: two arrows run side by side with less than a lane gap (the stroke widths
//!   plus a pad) between their strokes, for a good stretch.
//! - `short_final_run`: an arrowhead has less straight run behind it than its own length.
//! - `end_at_corner`: an arrowhead lands within its own length of a corner of its shape.
//! - `border_hug`: a route runs along the outline of a shape (or frame) it does not end at,
//!   within the stroke widths plus a pad of it.
//! - `label_clip`: an arrow's label box is over a shape's outline, or over a stroke (its own or
//!   another arrow's), thickness included.
//! - `label_ambiguous`: another arrow runs within a label's height of it, so it is unclear which
//!   line the label names.

use serde_json::{json, Value};
use std::collections::HashMap;
use wb_page::geom::line_w;
use wb_page::label::seg_meets_rect;
use wb_page::proto::Item;
use wb_page::shape::{head_len, Anchor, BoxKind, Scene, Shape};
use wb_page::svg::BW;

/// The clear space beyond touching strokes that two parallel arrows keep, board px.
pub const LANE_PAD: f64 = 5.0;
/// How near a route may run to an outline it does not end at, beyond the strokes, board px.
const HUG_PAD: f64 = 4.0;
/// The least stretch that counts as shared or hugging, board px.
const MIN_SHARED: f64 = 6.0;
const MIN_PARALLEL: f64 = 0.03 * BW;
const MIN_HUG: f64 = 20.0;
/// A straight run under this many degrees off level or plumb is `near_level`.
const NEAR_LEVEL: f64 = 2.0;
/// An elbow whose step between two parallel runs is no more than this (board px) is `near_level`.
const NEAR_STEP: f64 = 6.0;
/// A step of no more than this (board px) does not show at the render scale: no jog, no lint.
const JOG_TOL: f64 = 2.0;
/// The room an end without a head keeps from a corner, board px.
const BARE_MARGIN: f64 = 8.0;
/// sin of the least angle a run may meet a border at: 30 degrees.
const SHALLOW: f64 = 0.5;

pub struct Arrow<'a> {
    pub item: &'a Item,
    pub name: String,
    pub route: Vec<(f64, f64)>,
    /// Stroke width, board px.
    pub lw: f64,
    /// Arrowhead length, board px.
    pub hl: f64,
    pub heads: [bool; 2],
    pub ends: [Option<&'a Anchor>; 2],
    /// The label's text box, board px.
    pub label: Option<[f64; 4]>,
    /// The label's line height, board px.
    pub label_h: f64,
}

pub fn arrows<'a>(
    its: &'a [Item],
    scene: &Scene,
    names: &HashMap<String, String>,
) -> Vec<Arrow<'a>> {
    its.iter()
        .filter_map(|it| {
            let Some(Shape::Line { h, a, b, .. }) = &it.sh else {
                return None;
            };
            let s = scene.seg(&it.id)?;
            Some(Arrow {
                item: it,
                name: names.get(&it.id).cloned().unwrap_or_else(|| it.id.clone()),
                route: s.route(BW),
                lw: line_w(it.w, BW, 0.5),
                hl: head_len(it.w, BW),
                heads: [h.at_start(), h.at_end()],
                ends: [a.as_ref(), b.as_ref()],
                label: scene.label_box(&it.id, BW),
                label_h: it.st.fs.unwrap_or(wb_page::label::EDGE_SIZE) * BW * 1.25,
            })
        })
        .collect()
}

fn dir(a: (f64, f64), b: (f64, f64)) -> ((f64, f64), f64) {
    let l = (b.0 - a.0).hypot(b.1 - a.1);
    if l > 0.0 {
        (((b.0 - a.0) / l, (b.1 - a.1) / l), l)
    } else {
        ((0.0, 0.0), 0.0)
    }
}

/// Where two parallel segments lie: the stretch they share along their direction and the
/// distance between their centre lines. `None` unless they point the same way (or opposite)
/// within about a degree.
fn side_by_side(p: &[(f64, f64)], q: &[(f64, f64)]) -> Option<(f64, f64)> {
    let (d1, l1) = dir(p[0], p[1]);
    let (d2, l2) = dir(q[0], q[1]);
    if l1 <= 0.0 || l2 <= 0.0 || (d1.0 * d2.1 - d1.1 * d2.0).abs() > 0.02 {
        return None;
    }
    let off = ((q[0].0 - p[0].0) * -d1.1 + (q[0].1 - p[0].1) * d1.0).abs();
    let along = |pt: (f64, f64)| (pt.0 - p[0].0) * d1.0 + (pt.1 - p[0].1) * d1.1;
    let (a, b) = (along(q[0]), along(q[1]));
    let run = a.max(b).min(l1) - a.min(b).max(0.0);
    (run > 0.0).then_some((run, off))
}

/// Two collinear segments that do not overlap but meet or nearly meet end to end: the stretch of
/// empty line between them, `None` when they are not on one line (within a stroke) or overlap.
fn end_to_end(p: &[(f64, f64)], q: &[(f64, f64)], touch: f64) -> Option<f64> {
    let (d1, l1) = dir(p[0], p[1]);
    let (d2, l2) = dir(q[0], q[1]);
    if l1 <= 0.0 || l2 <= 0.0 || (d1.0 * d2.1 - d1.1 * d2.0).abs() > 0.02 {
        return None;
    }
    let off = |pt: (f64, f64)| ((pt.0 - p[0].0) * -d1.1 + (pt.1 - p[0].1) * d1.0).abs();
    if off(q[0]) >= touch || off(q[1]) >= touch {
        return None;
    }
    let along = |pt: (f64, f64)| (pt.0 - p[0].0) * d1.0 + (pt.1 - p[0].1) * d1.1;
    let (a, b) = (along(q[0]), along(q[1]));
    let gap = if a.min(b) >= l1 - 1e-9 {
        a.min(b) - l1
    } else if a.max(b) <= 1e-9 {
        -a.max(b)
    } else {
        return None;
    };
    Some(gap)
}

/// The ports the two arrows share, as the indexes (0 start, 1 end) of the ends that meet.
fn shared_ports(a: &Arrow, b: &Arrow) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    for (i, e1) in a.ends.iter().enumerate() {
        for (j, e2) in b.ends.iter().enumerate() {
            if let (Some(e1), Some(e2)) = (e1, e2) {
                if e1.n == e2.n && e1.s == e2.s && (e1.t - e2.t).abs() < 0.02 {
                    v.push((i, j));
                }
            }
        }
    }
    v
}

/// The index of the segment that leaves end `e` (0 start, 1 end) of a route of `n` points.
fn end_seg(e: usize, n: usize) -> usize {
    if e == 0 {
        0
    } else {
        n.saturating_sub(2)
    }
}

pub fn pair_lints(ar: &[Arrow]) -> Vec<Value> {
    let mut out = Vec::new();
    for (x, a) in ar.iter().enumerate() {
        for b in ar.iter().skip(x + 1) {
            let ports = shared_ports(a, b);
            let ex_a: Vec<usize> = ports.iter().map(|p| end_seg(p.0, a.route.len())).collect();
            let ex_b: Vec<usize> = ports.iter().map(|p| end_seg(p.1, b.route.len())).collect();
            let touch = (a.lw + b.lw) / 2.0;
            let mut shared = 0.0;
            let mut tightest: f64 = f64::MAX;
            let mut near: Option<(f64, f64)> = None;
            for (i, p) in a.route.windows(2).enumerate() {
                for (j, q) in b.route.windows(2).enumerate() {
                    if ex_a.contains(&i) && ex_b.contains(&j) && !ports.is_empty() {
                        continue;
                    }
                    let Some((run, off)) = side_by_side(p, q) else {
                        continue;
                    };
                    if off < touch && run >= MIN_SHARED {
                        shared += run;
                        tightest = tightest.min(off);
                    } else if off < touch + LANE_PAD
                        && run >= MIN_PARALLEL
                        && ports.is_empty()
                        && near.is_none_or(|n| run > n.0)
                    {
                        near = Some((run, off));
                    }
                }
            }
            let mut joined: Option<f64> = None;
            if ports.is_empty() && shared == 0.0 {
                for p in a.route.windows(2) {
                    for q in b.route.windows(2) {
                        if let Some(g) = end_to_end(p, q, touch) {
                            if g <= touch * 2.0 && joined.is_none_or(|j| g < j) {
                                joined = Some(g);
                            }
                        }
                    }
                }
            }
            if let Some(g) = joined {
                out.push(json!({"lint":"junction","id":a.name,"with":b.name,
                    "gap":(g * 10.0).round() / 10.0,
                    "fix":"two arrows' runs meet end to end on one line and read as one path: give each its own channel (reroute spreads them), or move one"}));
            }
            if shared > 0.0 {
                out.push(json!({"lint":"collinear_overlap","id":a.name,"with":b.name,
                    "shared":shared.round(),"gap":(tightest * 10.0).round() / 10.0}));
            } else if let Some((run, gap)) = near {
                out.push(json!({"lint":"parallel_segments","id":a.name,"with":b.name,
                    "run":run.round(),"gap":(gap * 10.0).round() / 10.0,
                    "need":(touch + LANE_PAD).round()}));
            }
        }
    }
    out.extend(facing_heads(ar));
    out
}

/// Two arrowheads that point at each other across a gap too small to hold both: each arrow
/// ends at its own shape, on facing borders, and the tips lie within the two head lengths.
fn facing_heads(ar: &[Arrow]) -> Vec<Value> {
    let mut out = Vec::new();
    // (arrow index, tip, unit direction into the tip) for every drawn head
    type Tip = (usize, (f64, f64), (f64, f64));
    let mut tips: Vec<Tip> = Vec::new();
    for (i, a) in ar.iter().enumerate() {
        let n = a.route.len();
        if n < 2 {
            continue;
        }
        if a.heads[1] {
            tips.push((i, a.route[n - 1], dir(a.route[n - 2], a.route[n - 1]).0));
        }
        if a.heads[0] {
            tips.push((i, a.route[0], dir(a.route[1], a.route[0]).0));
        }
    }
    for (x, t) in tips.iter().enumerate() {
        for u in tips.iter().skip(x + 1) {
            if t.0 == u.0 {
                continue;
            }
            let (a, b) = (&ar[t.0], &ar[u.0]);
            let facing = t.2 .0 * u.2 .0 + t.2 .1 * u.2 .1 < -0.9;
            let d = (t.1 .0 - u.1 .0).hypot(t.1 .1 - u.1 .1);
            let reach = a.hl + b.hl;
            // one point is the "two heads at one point" case, not this one
            if facing && d > 0.5 && d < reach {
                out.push(json!({"lint":"facing_heads","id":a.name,"with":b.name,
                    "gap":d.round(),"need":reach.round(),
                    "fix":"widen the gap between the two shapes, or end one arrow elsewhere"}));
            }
        }
    }
    out
}

/// A rectangle's distance to a segment, 0 when they meet.
fn seg_rect_dist(p: (f64, f64), q: (f64, f64), r: &[f64; 4]) -> f64 {
    if seg_meets_rect(p, q, r) {
        return 0.0;
    }
    let pt_seg = |c: (f64, f64)| {
        let (d, l) = dir(p, q);
        let t = ((c.0 - p.0) * d.0 + (c.1 - p.1) * d.1).clamp(0.0, l);
        (c.0 - (p.0 + d.0 * t)).hypot(c.1 - (p.1 + d.1 * t))
    };
    let pt_rect = |c: (f64, f64)| {
        let dx = (r[0] - c.0).max(0.0).max(c.0 - r[2]);
        let dy = (r[1] - c.1).max(0.0).max(c.1 - r[3]);
        dx.hypot(dy)
    };
    [
        pt_seg((r[0], r[1])),
        pt_seg((r[2], r[1])),
        pt_seg((r[0], r[3])),
        pt_seg((r[2], r[3])),
        pt_rect(p),
        pt_rect(q),
    ]
    .into_iter()
    .fold(f64::MAX, f64::min)
}

/// For a two-turn elbow with parallel outer runs: if both ends can slide along their sides to one
/// line that crosses no other shape, the step is a fault and this says the move that removes it.
/// `level` is true when the outer runs are level (the step is in y).
fn jog_fix(a: &Arrow, scene: &Scene, level: bool) -> Option<String> {
    let across = |p: (f64, f64)| if level { p.1 } else { p.0 };
    let along = |p: (f64, f64)| if level { p.0 } else { p.1 };
    let ends = [a.route[0], a.route[3]];
    let mut span = [(0.0, 0.0); 2];
    let mut boxes = [[0.0; 4]; 2];
    for k in 0..2 {
        let nd = scene.nodes.get(&a.ends[k]?.n)?;
        let b = nd.bb.map(|v| v * BW);
        let (lo, hi) = if level { (b[1], b[3]) } else { (b[0], b[2]) };
        let flat = matches!(
            nd.kind,
            BoxKind::Rect | BoxKind::Cyl | BoxKind::Frame | BoxKind::Doc | BoxKind::Para
        );
        // a head needs its own length clear of a corner; a curved or slanted outline only
        // takes an end near the middle of its side
        let m = if !flat {
            0.2 * (hi - lo)
        } else if a.heads[k] {
            a.hl
        } else {
            BARE_MARGIN
        };
        span[k] = (lo + m, hi - m);
        boxes[k] = b;
    }
    let (lo, hi) = (span[0].0.max(span[1].0), span[0].1.min(span[1].1));
    if hi < lo {
        return None;
    }
    let (c0, c1) = (across(ends[0]), across(ends[1]));
    // keep one end where it is if the other can come to it
    let to = if (lo..=hi).contains(&c0) {
        c0
    } else if (lo..=hi).contains(&c1) {
        c1
    } else {
        (lo + hi) / 2.0
    };
    let (p, q) = if level {
        ((along(ends[0]), to), (along(ends[1]), to))
    } else {
        ((to, along(ends[0])), (to, along(ends[1])))
    };
    let own = [a.ends[0]?.n.as_str(), a.ends[1]?.n.as_str()];
    let blocked = scene.nodes.iter().any(|(name, nd)| {
        nd.kind != BoxKind::Frame
            && !own.contains(&name.as_str())
            && seg_meets_rect(p, q, &nd.bb.map(|v| v * BW))
    });
    if blocked {
        return None;
    }
    // one repoint puts every end that is off the line onto it
    let mut set = String::new();
    let mut repoint = true;
    let mut moved = Vec::new();
    for k in 0..2 {
        if (across(ends[k]) - to).abs() <= 0.5 {
            continue;
        }
        let an = a.ends[k]?;
        let b = boxes[k];
        // t runs clockwise: top left to right, right top to bottom, bottom right to left,
        // left bottom to top. It is a plain fraction only on a straight-edged box.
        let straight = matches!(
            scene.nodes.get(&an.n)?.kind,
            BoxKind::Rect | BoxKind::Cyl | BoxKind::Frame
        );
        let (side, t) = match (an.s, level) {
            (1, true) => ("right", (to - b[1]) / (b[3] - b[1])),
            (3, true) => ("left", (b[3] - to) / (b[3] - b[1])),
            (0, false) => ("top", (to - b[0]) / (b[2] - b[0])),
            (2, false) => ("bottom", (b[2] - to) / (b[2] - b[0])),
            _ => ("", 0.0),
        };
        repoint &= straight && !side.is_empty();
        let end = ["from", "to"][k];
        set.push_str(&format!(
            ",\"{end}_side\":\"{side}\",\"{end}_t\":{:.2}",
            t.clamp(0.0, 1.0)
        ));
        moved.push((an.n.clone(), (to - across(ends[k])) / BW));
    }
    let mut ways = Vec::new();
    if repoint && !moved.is_empty() {
        ways.push(format!("{{\"op\":\"repoint\",\"id\":\"{}\"{set}}}", a.name));
    }
    if let [(shape, by)] = moved.as_slice() {
        let axis = if level { "dy" } else { "dx" };
        ways.push(format!(
            "{{\"op\":\"move\",\"id\":\"{shape}\",\"{axis}\":{by:.3}}}"
        ));
    }
    Some(if ways.is_empty() {
        "line the two ends up so the run is straight".into()
    } else {
        format!("make the run straight: {}", ways.join(" or "))
    })
}

/// Whether another arrow ends on a side this one ends on: the steps of a fan-out or fan-in
/// come with sharing the side, and moving a shape for one arrow only bends the other.
fn shares_a_side(a: &Arrow, all: &[Arrow]) -> bool {
    let sides = |x: &Arrow| {
        x.ends
            .iter()
            .flatten()
            .map(|e| (e.n.clone(), e.s))
            .collect::<Vec<_>>()
    };
    let mine = sides(a);
    all.iter()
        .filter(|o| o.name != a.name)
        .any(|o| sides(o).iter().any(|s| mine.contains(s)))
}

/// How far two end shapes overlap across a run, when a straight line in that overlap would
/// meet no third shape: the step between them can go even when the heads leave it no room.
fn overlap_fix(a: &Arrow, scene: &Scene, level: bool) -> Option<String> {
    let (from, to) = (a.ends[0]?.n.as_str(), a.ends[1]?.n.as_str());
    let b = [from, to].map(|n| scene.nodes.get(n).map(|nd| nd.bb.map(|v| v * BW)));
    let (p, q) = (b[0]?, b[1]?);
    let i = usize::from(level);
    let (lo, hi) = (p[i].max(q[i]), p[i + 2].min(q[i + 2]));
    if hi - lo < BARE_MARGIN {
        return None;
    }
    let mid = (lo + hi) / 2.0;
    let (s, e) = (a.route[0], a.route[3]);
    let (s, e) = if level {
        ((s.0, mid), (e.0, mid))
    } else {
        ((mid, s.1), (mid, e.1))
    };
    let blocked = scene.nodes.iter().any(|(name, nd)| {
        nd.kind != BoxKind::Frame
            && name != from
            && name != to
            && seg_meets_rect(s, e, &nd.bb.map(|v| v * BW))
    });
    if blocked {
        return None;
    }
    let by = if level {
        a.route[0].1 - a.route[3].1
    } else {
        a.route[0].0 - a.route[3].0
    } / BW;
    let axis = if level { "dy" } else { "dx" };
    Some(format!(
        "the two shapes overlap across the run: line them up: {{\"op\":\"move\",\"id\":\"{to}\",\"{axis}\":{by:.3}}}"
    ))
}

/// A step of a few pixels inside a longer route: two runs the same way with a short piece
/// across between them.
fn small_step(route: &[(f64, f64)], most: f64) -> Option<f64> {
    route.windows(4).find_map(|w| {
        let d = |i: usize| (w[i + 1].0 - w[i].0, w[i + 1].1 - w[i].1);
        let (a, b, c) = (d(0), d(1), d(2));
        let step = b.0.hypot(b.1);
        let square = |u: (f64, f64)| (u.0 * b.0 + u.1 * b.1).abs() < 0.5;
        (step > 0.5 && step <= most && square(a) && square(c) && a.0 * c.0 + a.1 * c.1 > 0.0)
            .then_some(step)
    })
}

/// The final-run and corner lints.
pub fn end_lints(ar: &[Arrow], scene: &Scene) -> Vec<Value> {
    let mut out = Vec::new();
    for a in ar {
        let n = a.route.len();
        if n < 2 {
            continue;
        }
        // a straight run that is almost level (or plumb): a few pixels off looks like a mistake
        if n == 2 {
            let (dx, dy) = (
                (a.route[1].0 - a.route[0].0).abs(),
                (a.route[1].1 - a.route[0].1).abs(),
            );
            let (long, off) = if dx >= dy { (dx, dy) } else { (dy, dx) };
            if off > 0.5 && long > 0.0 && (off / long).atan().to_degrees() < NEAR_LEVEL {
                out.push(json!({"lint":"near_level","id":a.name,
                    "off":off.round(),
                    "fix":"line the two ends up (same height or same column) so the run is straight"}));
            }
        }
        // one corner with a leg of a few pixels: the two ends are all but in line
        if n == 3 {
            let leg = |i: usize| {
                (
                    (a.route[i + 1].0 - a.route[i].0).abs(),
                    (a.route[i + 1].1 - a.route[i].1).abs(),
                )
            };
            let (l0, l1) = (leg(0), leg(1));
            let corner = (l0.0 < 0.5 && l1.1 < 0.5) || (l0.1 < 0.5 && l1.0 < 0.5);
            let step = (l0.0 + l0.1).min(l1.0 + l1.1);
            let tol = if a.lw > JOG_TOL + 1.0 {
                1.0
            } else {
                JOG_TOL - 0.5
            };
            if corner && step > tol && step <= NEAR_STEP.max(a.lw) {
                out.push(json!({"lint":"near_level","id":a.name,"off":step.round(),
                    "fix":"an elbow with a leg of a few pixels: line the two ends up so the run is straight"}));
            }
        }
        // an elbow whose two runs are parallel and whose end shapes overlap across the run
        // could be one straight line: the jog is a fault
        if n == 4 {
            let seg = |i: usize| {
                (
                    a.route[i + 1].0 - a.route[i].0,
                    a.route[i + 1].1 - a.route[i].1,
                )
            };
            let (s0, s1, s2) = (seg(0), seg(1), seg(2));
            let level = s0.1.abs() < 0.5 && s2.1.abs() < 0.5 && s1.0.abs() < 0.5;
            let plumb = s0.0.abs() < 0.5 && s2.0.abs() < 0.5 && s1.1.abs() < 0.5;
            let step = if level { s1.1.abs() } else { s1.0.abs() };
            let mut jogged = false;
            // a heavy line shows a smaller step
            // under `JOG_TOL` by half a pixel, so that a step of 2 px is one
            let tol = if a.lw > JOG_TOL + 1.0 {
                1.0
            } else {
                JOG_TOL - 0.5
            };
            if (level || plumb) && step > tol {
                let fix = jog_fix(a, scene, level).or_else(|| {
                    (step > NEAR_STEP && !shares_a_side(a, ar))
                        .then(|| overlap_fix(a, scene, level))?
                });
                if let Some(fix) = fix {
                    jogged = true;
                    out.push(json!({"lint":"jog","id":a.name,"jog":step.round(),"fix":fix}));
                }
            }
            if (level || plumb) && !jogged && step > tol && step <= NEAR_STEP.max(a.lw) {
                out.push(json!({"lint":"near_level","id":a.name,"off":step.round(),
                    "fix":"an elbow with a step of a few pixels between its parallel runs: line the two ends up so the run is straight, or move one shape so the step is a real bend"}));
            }
        }
        if n > 4 {
            if let Some(step) = small_step(&a.route, NEAR_STEP.max(a.lw)) {
                out.push(json!({"lint":"near_level","id":a.name,"off":step.round(),
                    "fix":"a step of a few pixels in the route: line the two ends up or move one shape"}));
            }
        }
        for e in 0..2 {
            if !a.heads[e] {
                continue;
            }
            let (p, q) = if e == 1 {
                (a.route[n - 2], a.route[n - 1])
            } else {
                (a.route[1], a.route[0])
            };
            let run = (q.0 - p.0).hypot(q.1 - p.1);
            if run + 0.5 < a.hl {
                let mut f = json!({"lint":"short_final_run","id":a.name,
                    "end":if e == 1 {"end"} else {"start"},"run":run.round(),"need":a.hl.round()});
                // a bend just behind the head: name it, the fix is to take the jog out
                let r2 = if e == 1 {
                    a.route.get(n.wrapping_sub(3))
                } else {
                    a.route.get(2)
                };
                if let Some(&r2) = r2 {
                    let jog = (p.0 - r2.0).hypot(p.1 - r2.1);
                    let turn = (q.0 - p.0) * (p.0 - r2.0) + (q.1 - p.1) * (p.1 - r2.1);
                    if n >= 4 && turn.abs() < 1e-6 && jog > 0.5 {
                        f["jog"] = json!(jog.round());
                        f["cause"] = json!(format!(
                            "a jog of {} px just behind the head; line the ends up so the run is straight",
                            jog.round()
                        ));
                    }
                }
                out.push(f);
            }
            let Some(nd) = a.ends[e].and_then(|an| scene.nodes.get(&an.n)) else {
                continue;
            };
            if !matches!(
                nd.kind,
                BoxKind::Rect | BoxKind::Cyl | BoxKind::Frame | BoxKind::Doc | BoxKind::Para
            ) {
                continue;
            }
            let b = nd.bb.map(|v| v * BW);
            // the last run meets the border at a shallow angle: it should end square to it
            let (d, l) = dir(p, q);
            if l > 0.0 {
                let sides = [
                    ((q.1 - b[1]).abs(), d.1),
                    ((q.0 - b[2]).abs(), d.0),
                    ((q.1 - b[3]).abs(), d.1),
                    ((q.0 - b[0]).abs(), d.0),
                ];
                let (_, cross) =
                    sides
                        .iter()
                        .copied()
                        .fold((f64::MAX, 1.0), |m, x| if x.0 < m.0 { x } else { m });
                if cross.abs() < SHALLOW {
                    out.push(json!({"lint":"shallow_entry","id":a.name,
                        "end":if e == 1 {"end"} else {"start"},
                        "shape":a.ends[e].map(|x| x.n.clone()),
                        "angle":(cross.abs().asin().to_degrees()).round()}));
                }
            }
            let corners = [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])];
            let near = corners
                .iter()
                .map(|c| (q.0 - c.0).hypot(q.1 - c.1))
                .fold(f64::MAX, f64::min);
            if near + 0.5 < a.hl {
                out.push(json!({"lint":"end_at_corner","id":a.name,
                    "end":if e == 1 {"end"} else {"start"},
                    "shape":a.ends[e].map(|x| x.n.clone()),"from_corner":near.round(),"need":a.hl.round()}));
            }
        }
    }
    out
}

/// Routes that run along the outline of a shape or frame they do not end at.
pub fn hug_lints(ar: &[Arrow], scene: &Scene, node_w: &HashMap<String, f64>) -> Vec<Value> {
    let mut out = Vec::new();
    for a in ar {
        let mut reported: Vec<String> = Vec::new();
        for (name, nd) in &scene.nodes {
            // only a box-outlined shape has its outline on its bounding box
            if !matches!(
                nd.kind,
                BoxKind::Rect | BoxKind::Cyl | BoxKind::Frame | BoxKind::Doc | BoxKind::Para
            ) {
                continue;
            }
            let r = nd.bb.map(|v| v * BW);
            let band = a.lw / 2.0 + node_w.get(name).copied().unwrap_or(3.0) / 2.0 + HUG_PAD;
            let mut hug = 0.0f64;
            for w in a.route.windows(2) {
                let (p, q) = (w[0], w[1]);
                if (p.1 - q.1).abs() < 0.5 {
                    // level: near the top or bottom edge, over the same x stretch
                    let (lo, hi) = (p.0.min(q.0).max(r[0]), p.0.max(q.0).min(r[2]));
                    if hi - lo > 0.0 && ((p.1 - r[1]).abs() < band || (p.1 - r[3]).abs() < band) {
                        hug = hug.max(hi - lo);
                    }
                } else if (p.0 - q.0).abs() < 0.5 {
                    let (lo, hi) = (p.1.min(q.1).max(r[1]), p.1.max(q.1).min(r[3]));
                    if hi - lo > 0.0 && ((p.0 - r[0]).abs() < band || (p.0 - r[2]).abs() < band) {
                        hug = hug.max(hi - lo);
                    }
                }
            }
            if hug >= MIN_HUG && !reported.contains(name) {
                reported.push(name.clone());
                out.push(json!({"lint":"border_hug","id":a.name,"shape":name,"run":hug.round()}));
            }
        }
    }
    out
}

/// Labels over outlines or strokes, and labels that could name another line.
pub fn label_lints(ar: &[Arrow], scene: &Scene, node_w: &HashMap<String, f64>) -> Vec<Value> {
    let mut out = Vec::new();
    for a in ar {
        let Some(lb) = a.label else { continue };
        // the text's own box: the page backs it with a halo, the strokes must stay off the text
        let mut withs: Vec<String> = Vec::new();
        for (name, nd) in &scene.nodes {
            let r = nd.bb.map(|v| v * BW);
            let w = node_w.get(name).copied().unwrap_or(3.0);
            let outer = [
                r[0] - w / 2.0,
                r[1] - w / 2.0,
                r[2] + w / 2.0,
                r[3] + w / 2.0,
            ];
            let inner = [
                r[0] + w / 2.0,
                r[1] + w / 2.0,
                r[2] - w / 2.0,
                r[3] - w / 2.0,
            ];
            let meets = |x: &[f64; 4]| lb[0] < x[2] && x[0] < lb[2] && lb[1] < x[3] && x[1] < lb[3];
            // a label wholly inside a shape or a frame is on its face, not on its outline
            let inside =
                lb[0] >= inner[0] && lb[1] >= inner[1] && lb[2] <= inner[2] && lb[3] <= inner[3];
            if meets(&outer) && !inside {
                withs.push(format!("outline of {name}"));
            }
        }
        let mut own_d = f64::MAX;
        let mut nearest: Option<(f64, &str)> = None;
        for b in ar {
            let d = b
                .route
                .windows(2)
                .map(|w| seg_rect_dist(w[0], w[1], &lb))
                .fold(f64::MAX, f64::min);
            if std::ptr::eq(a, b) {
                own_d = d;
                if d < a.lw / 2.0 {
                    withs.push("its own stroke".into());
                }
            } else {
                if nearest.is_none_or(|n| d < n.0) {
                    nearest = Some((d, b.name.as_str()));
                }
                if d < b.lw / 2.0 {
                    withs.push(format!("stroke of {}", b.name));
                }
                if d < a.label_h && d >= b.lw / 2.0 {
                    out.push(json!({"lint":"label_ambiguous","id":a.name,"with":b.name,
                        "distance":d.round(),"label_height":a.label_h.round()}));
                }
            }
        }
        if !withs.is_empty() {
            out.push(json!({"lint":"label_clip","id":a.name,"with":withs}));
        }
        // a label reads as its line's when that is the nearest line and within a text height
        if own_d > a.label_h {
            out.push(
                json!({"lint":"label_detached","id":a.name,"distance":own_d.round(),
                "label_height":a.label_h.round(),"nearest":nearest.map(|n| n.1)}),
            );
        } else if let Some((d, who)) = nearest.filter(|n| n.0 + 0.5 < own_d) {
            out.push(
                json!({"lint":"label_detached","id":a.name,"distance":own_d.round(),
                "label_height":a.label_h.round(),"nearest":who,"nearest_distance":d.round()}),
            );
        }
    }
    out
}

/// The stroke width, board px, of every shape by node name.
pub fn node_widths(its: &[Item]) -> HashMap<String, f64> {
    its.iter()
        .filter_map(|it| match &it.sh {
            Some(Shape::Box { n, .. }) => Some((n.clone(), line_w(it.w, BW, 0.5))),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::lint::{lint, quality};
    use serde_json::{json, Value};

    fn boxi(id: &str, kind: &str, p: [f64; 4]) -> Value {
        json!({"id":id,"l":1,"q":1,"c":"#1f2937","w":0.003,
            "pts":[p[0],p[1],0.5,p[2],p[3],0.5],"sh":{"k":kind,"n":id,"f":false}})
    }

    /// A free arrow from `p[0..2]` to `p[2..4]` of stroke width `w`, with an optional label that
    /// the page places itself.
    fn free(id: &str, w: f64, p: [f64; 4], label: Option<&str>) -> Value {
        let mut sh = json!({"k":"line","h":"end"});
        if let Some(l) = label {
            sh["l"] = json!(l);
        }
        json!({"id":id,"l":1,"q":2,"c":"#1f2937","w":w,
            "pts":[p[0],p[1],0.5,p[2],p[3],0.5],"sh":sh})
    }

    /// As `free`, with the label nudged by hand onto the route: the page puts a one-line label
    /// 15.4 px above a level line (half the line height, plus the gap and the halo), so a nudge
    /// of 0.0154 down brings its centre onto the stroke.
    fn on_route(id: &str, p: [f64; 4], label: &str) -> Value {
        let mut a = free(id, 0.003, p, Some(label));
        a["sh"]["lx"] = json!(0.0);
        a["sh"]["ly"] = json!(0.0154);
        a["sh"]["lt"] = json!(0.5);
        a
    }

    fn has(f: &[Value], kind: &str) -> bool {
        f.iter().any(|x| x["lint"] == kind)
    }

    fn count(f: &[Value], kind: &str) -> usize {
        f.iter().filter(|x| x["lint"] == kind).count()
    }

    #[test]
    fn a_label_on_the_stroke_of_a_frames_border_is_found() {
        // the label's top, `down` px under the frame's top edge at y = 100 px
        let at = |down: f64| {
            let frame = boxi("g", "frame", [0.2, 0.1, 0.8, 0.5]);
            let mut a = free("p", 0.003, [0.35, 0.3, 0.65, 0.3], Some("sends"));
            let top = |a: &Value| {
                let its: Vec<_> = [a]
                    .into_iter()
                    .filter_map(wb_page::proto::Item::from_value)
                    .collect();
                let scene = wb_page::shape::Scene::build(its.iter(), |_| false);
                let mut m = wb_page::label::approx_width;
                wb_page::shape::label_of(&its[0], &scene, 1000.0, &mut m)
                    .expect("a label")
                    .bounds[1]
            };
            let by = (100.0 + down - top(&a)) / 1000.0;
            a["sh"]["lx"] = json!(0.0);
            a["sh"]["ly"] = json!(by);
            lint(&[frame, a], 50)
        };
        assert_eq!(count(&at(0.5), "label_overlap"), 1, "{:?}", at(0.5));
        assert_eq!(count(&at(12.0), "label_overlap"), 0, "{:?}", at(12.0));
    }

    #[test]
    fn a_label_drawn_wider_than_its_box_is_found() {
        let with = |text: &str| {
            let mut b = boxi("a", "rect", [0.1, 0.1, 0.22, 0.16]);
            b["sh"]["l"] = json!(text);
            lint(&[b], 50)
        };
        let wide = with("WWWWWWWWWWW");
        assert_eq!(count(&wide, "label_overflow"), 1, "{wide:?}");
        let fits = with("web servers");
        assert_eq!(count(&fits, "label_overflow"), 0, "{fits:?}");
    }

    #[test]
    fn a_step_of_two_pixels_on_an_elbow_is_found_on_each_arrow() {
        let with = |dy: f64| {
            let elbow = |id: &str, y: f64| {
                let mut a = free(id, 0.003, [0.1, y, 0.5, y + dy], None);
                a["sh"]["rt"] = json!("elbow");
                a
            };
            let f = lint(&[elbow("p", 0.2), elbow("q", 0.4)], 50);
            count(&f, "near_level") + count(&f, "jog")
        };
        assert_eq!(with(0.002), 2);
        assert_eq!(with(0.0), 0);
    }

    #[test]
    fn an_arrow_through_a_frame_that_holds_neither_end_is_found() {
        let with = |y: f64| {
            let frame = boxi("g", "frame", [0.3, 0.1, 0.5, 0.3]);
            lint(&[frame, free("p", 0.003, [0.1, y, 0.8, y], None)], 50)
        };
        assert_eq!(
            count(&with(0.2), "arrow_crosses_frame"),
            1,
            "{:?}",
            with(0.2)
        );
        assert_eq!(count(&with(0.4), "arrow_crosses_frame"), 0);
        // an end inside the frame: the arrow belongs to it
        let into = lint(
            &[
                boxi("g", "frame", [0.3, 0.1, 0.5, 0.3]),
                free("p", 0.003, [0.1, 0.2, 0.4, 0.2], None),
            ],
            50,
        );
        assert_eq!(count(&into, "arrow_crosses_frame"), 0, "{into:?}");
    }

    #[test]
    fn collinear_overlap_is_found_and_a_gap_is_not_one() {
        let f = lint(
            &[
                free("p", 0.003, [0.1, 0.3, 0.5, 0.3], None),
                free("q", 0.003, [0.2, 0.3, 0.6, 0.3], None),
            ],
            50,
        );
        let c = f
            .iter()
            .find(|x| x["lint"] == "collinear_overlap")
            .expect("{f:?}");
        assert!(c["shared"].as_f64().unwrap() > 250.0, "{c}");
        let f = lint(
            &[
                free("p", 0.003, [0.1, 0.3, 0.5, 0.3], None),
                free("q", 0.003, [0.2, 0.34, 0.6, 0.34], None),
            ],
            50,
        );
        assert!(
            !has(&f, "collinear_overlap") && !has(&f, "parallel_segments"),
            "{f:?}"
        );
    }

    #[test]
    fn two_arrows_leaving_one_port_do_not_overlap_on_the_run_out_of_it() {
        let mut items = vec![boxi("a", "rect", [0.1, 0.30, 0.25, 0.40])];
        for (id, x) in [("l1", 0.6), ("l2", 0.7)] {
            let mut l = free(id, 0.003, [0.25, 0.35, x, 0.35], None);
            l["sh"]["a"] = json!({"n":"a","s":1,"t":0.5});
            items.push(l);
        }
        let f = lint(&items, 50);
        assert!(has(&f, "shared_anchor"), "{f:?}");
        assert!(!has(&f, "collinear_overlap"), "{f:?}");
    }

    #[test]
    fn parallel_segments_needs_the_stroke_widths_and_a_pad_between_the_lines() {
        // heavy strokes (12 px) 14 px apart: the gap is under 12 + 5
        let f = lint(
            &[
                free("p", 0.012, [0.1, 0.30, 0.5, 0.30], None),
                free("q", 0.012, [0.1, 0.314, 0.5, 0.314], None),
            ],
            50,
        );
        assert!(has(&f, "parallel_segments"), "{f:?}");
        // the same gap is fine for thin strokes (3 px: needs 8)
        let f = lint(
            &[
                free("p", 0.003, [0.1, 0.30, 0.5, 0.30], None),
                free("q", 0.003, [0.1, 0.314, 0.5, 0.314], None),
            ],
            50,
        );
        assert!(!has(&f, "parallel_segments"), "{f:?}");
    }

    #[test]
    fn two_heads_pointing_at_each_other_across_a_small_gap_are_facing_heads() {
        let at = |tip: f64| {
            lint(
                &[
                    free("p", 0.003, [0.1, 0.3, 0.3, 0.3], None),
                    free("q", 0.003, [0.7, 0.3, tip, 0.3], None),
                ],
                50,
            )
        };
        assert!(has(&at(0.304), "facing_heads"), "{:?}", at(0.304));
        assert!(!has(&at(0.5), "facing_heads"), "{:?}", at(0.5));
    }

    #[test]
    fn an_elbow_between_overlapping_boxes_is_a_jog_and_names_itself_in_short_final_run() {
        let mk = |ay: f64| {
            let mut l = free("l", 0.003, [0.2, 0.3, 0.6, ay], None);
            l["sh"]["a"] = json!({"n":"a","s":1,"t":0.5});
            l["sh"]["b"] = json!({"n":"b","s":3,"t":0.5});
            l["sh"]["rt"] = json!("elbow");
            lint(
                &[
                    boxi("a", "rect", [0.0, 0.25, 0.2, 0.35]),
                    boxi("b", "rect", [0.6, 0.27, 0.8, 0.37]),
                    l,
                ],
                50,
            )
        };
        let f = mk(0.32);
        assert!(has(&f, "jog"), "{f:?}");
    }

    #[test]
    fn a_head_with_too_little_straight_run_behind_it_is_short_final_run() {
        let f = lint(&[free("s", 0.003, [0.1, 0.3, 0.11, 0.3], None)], 50);
        assert!(has(&f, "short_final_run"), "{f:?}");
        let f = lint(&[free("s", 0.003, [0.1, 0.3, 0.2, 0.3], None)], 50);
        assert!(!has(&f, "short_final_run"), "{f:?}");
    }

    #[test]
    fn an_arrowhead_next_to_a_corner_is_end_at_corner() {
        let at = |t: f64| {
            let mut l = free("l", 0.003, [0.05, 0.3, 0.4, 0.3], None);
            l["sh"]["b"] = json!({"n":"b","s":3,"t":t});
            lint(&[boxi("b", "rect", [0.4, 0.25, 0.6, 0.35]), l], 50)
        };
        assert!(has(&at(0.02), "end_at_corner"), "{:?}", at(0.02));
        assert!(!has(&at(0.5), "end_at_corner"), "{:?}", at(0.5));
    }

    #[test]
    fn a_route_along_an_outline_it_does_not_end_at_is_border_hug() {
        let items = |y: f64| {
            vec![
                boxi("h", "rect", [0.3, 0.2, 0.5, 0.4]),
                free("l", 0.003, [0.2, y, 0.6, y], None),
            ]
        };
        let f = lint(&items(0.2), 50);
        assert!(has(&f, "border_hug"), "{f:?}");
        let f = lint(&items(0.1), 50);
        assert!(!has(&f, "border_hug"), "{f:?}");
    }

    #[test]
    fn a_route_along_its_own_end_shape_is_border_hug() {
        let items = |y: f64| {
            let mut l = free("l", 0.003, [0.2, y, 0.48, y], None);
            l["sh"]["b"] = json!({"n":"h","s":0,"t":0.9});
            vec![boxi("h", "rect", [0.3, 0.2, 0.5, 0.4]), l]
        };
        let f = lint(&items(0.2), 50);
        assert!(has(&f, "border_hug"), "{f:?}");
    }

    #[test]
    fn a_run_a_few_pixels_off_level_is_near_level_but_level_and_bent_are_not() {
        let at = |dy: f64| {
            lint(
                &[
                    boxi("a", "rect", [0.1, 0.2, 0.2, 0.4]),
                    boxi("b", "rect", [0.6, 0.2, 0.7, 0.4]),
                    free("l", 0.003, [0.2, 0.3, 0.6, 0.3 + dy], None),
                ],
                50,
            )
        };
        assert!(has(&at(0.006), "near_level"), "{:?}", at(0.006));
        assert!(!has(&at(0.0), "near_level"));
        assert!(!has(&at(0.1), "near_level"));
    }

    /// Item 89: every step an eye sees on this board is reported, and nothing else.
    #[test]
    fn a_board_of_visible_steps_reports_each_one_and_its_fix_removes_it() {
        // (kind of the first box, how far below it the second sits, the second box's height)
        let pairs = [
            ("rect", 0.020, 0.10),
            ("rect", 0.040, 0.10),
            ("rect", 0.004, 0.10),
            ("rect", 0.010, 0.06),
            ("ellipse", 0.015, 0.10),
            ("rect", 0.001, 0.10), // a 1 px step does not show
            ("rect", 0.095, 0.04), // no shared room: a real bend
        ];
        let board = |fixed: &[(usize, String, f64)]| {
            let mut its = Vec::new();
            for (i, (kind, down, h)) in pairs.iter().enumerate() {
                let y = -0.55 + 0.2 * i as f64;
                let top = if i == 3 { 0.04 } else { 0.10 };
                let (a, b, l) = (format!("a{i}"), format!("b{i}"), format!("l{i}"));
                its.push(boxi(&a, kind, [0.0, y, 0.2, y + top]));
                its.push(boxi(&b, "rect", [0.6, y + down, 0.8, y + down + h]));
                let mut r = free(&l, 0.003, [0.2, y + 0.05, 0.6, y + 0.05], None);
                r["sh"]["a"] = json!({"n":a,"s":1,"t":0.5});
                r["sh"]["b"] = json!({"n":b,"s":3,"t":0.5});
                r["sh"]["rt"] = json!("elbow");
                for (at, end, t) in fixed {
                    if *at == i {
                        r["sh"][if end == "from" { "a" } else { "b" }]["t"] = json!(t);
                    }
                }
                its.push(r);
            }
            lint(&its, 200)
        };
        let jogs = |f: &[Value]| -> Vec<Value> {
            f.iter().filter(|v| v["lint"] == "jog").cloned().collect()
        };
        let f = board(&[]);
        let found = jogs(&f);
        assert_eq!(found.len(), 5, "{f:?}");
        // apply each repoint the fix lines offer: the steps are gone
        let mut fixed = Vec::new();
        for (i, v) in found.iter().enumerate() {
            let fix = v["fix"].as_str().unwrap();
            let at = fix.find("{\"op\":\"repoint\"").unwrap();
            let end = at + fix[at..].find('}').unwrap() + 1;
            let op: Value = serde_json::from_str(&fix[at..end]).unwrap();
            for end in ["from", "to"] {
                if let Some(t) = op[format!("{end}_t")].as_f64() {
                    fixed.push((i, end.to_string(), t));
                }
            }
        }
        let f = board(&fixed);
        assert!(jogs(&f).is_empty(), "{f:?}");
    }

    #[test]
    fn labels_on_titles_loose_frames_and_inner_steps_are_named() {
        let mut frame = boxi("f", "frame", [0.0, 0.0, 0.8, 0.5]);
        frame["sh"]["l"] = json!("Payments");
        let mut l = free("l", 0.003, [0.1, 0.3, 0.6, 0.3], Some("pays"));
        l["sh"]["ax"] = json!(0.03);
        l["sh"]["ay"] = json!(0.015);
        let f = lint(&[frame.clone(), l], 50);
        let on = f.iter().find(|x| x["lint"] == "label_overlap");
        assert!(
            on.is_some_and(|x| x["with"].to_string().contains("title f")),
            "{f:?}"
        );
        let f = crate::readability::readability(&[frame, boxi("a", "rect", [0.05, 0.1, 0.2, 0.2])]);
        assert!(has(&f, "frame_size"), "{f:?}");
        let step = [
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 3.0),
            (20.0, 3.0),
            (20.0, 40.0),
        ];
        assert_eq!(super::small_step(&step, 6.0), Some(3.0));
        assert_eq!(super::small_step(&step, 2.0), None);
    }

    #[test]
    fn an_inbound_column_is_no_flow_fault_but_one_return_arrow_is() {
        let board = |back: usize| {
            let mut its = Vec::new();
            for (i, x) in [0.0, 0.3, 0.6, 0.9].iter().enumerate() {
                its.push(boxi(&format!("n{i}"), "rect", [*x, 0.0, x + 0.1, 0.1]));
            }
            its.push(boxi("m", "rect", [0.9, 0.3, 1.0, 0.4]));
            let ends = [
                ("n0", "n1"),
                ("n1", "n2"),
                ("n2", "n3"),
                ("n0", "n2"),
                ("n0", "n3"),
            ];
            let more = [("n1", "n3"), ("n0", "n1"), ("m", "n2"), ("n3", "n2")];
            for (i, (a, b)) in ends.iter().chain(&more[..2 + back]).enumerate() {
                let mut l = free(&format!("l{i}"), 0.003, [0.1, 0.05, 0.3, 0.05], None);
                l["sh"]["a"] = json!({"n":a,"s":1,"t":0.5});
                l["sh"]["b"] = json!({"n":b,"s":3,"t":0.5});
                its.push(l);
            }
            crate::readability::readability(&its)
        };
        assert!(has(&board(1), "flow"));
        assert!(!has(&board(2), "flow"));
    }

    #[test]
    fn a_step_between_overlapping_shapes_is_a_jog_unless_the_side_is_shared() {
        let arrow = |name: &str, to: &str| {
            let mut l = free(name, 0.003, [0.2, 0.05, 0.5, 0.12], None);
            l["sh"]["a"] = json!({"n":"a","s":1,"t":0.5});
            l["sh"]["b"] = json!({"n":to,"s":3,"t":0.5});
            l["sh"]["rt"] = json!("elbow");
            l["sh"]["w"] = json!([[0.35, 0.05], [0.35, 0.12]]);
            l
        };
        let mut its = vec![
            boxi("a", "rect", [0.0, 0.0, 0.2, 0.13]),
            boxi("b", "rect", [0.5, 0.04, 0.7, 0.17]),
            boxi("c", "rect", [0.5, 0.3, 0.7, 0.4]),
            arrow("l", "b"),
        ];
        let jogs = |f: &[Value]| -> Vec<Value> {
            f.iter().filter(|x| x["lint"] == "jog").cloned().collect()
        };
        assert!(!jogs(&lint(&its, 50)).is_empty());
        its.push(arrow("m", "c"));
        let f = lint(&its, 50);
        assert!(
            jogs(&f)
                .iter()
                .all(|j| !j.to_string().contains("overlap across")),
            "{f:?}"
        );
    }

    #[test]
    fn a_small_elbow_step_is_near_level() {
        // the boxes share only a few pixels of height, so there is no jog to name: a 4 px step
        // between the two parallel runs is near_level; a real bend is not
        let at = |by: f64| {
            let mut l = free("l", 0.003, [0.2, 0.298, 0.6, by + 0.002], None);
            l["sh"]["a"] = json!({"n":"a","s":1,"t":0.96});
            l["sh"]["b"] = json!({"n":"b","s":3,"t":0.92});
            l["sh"]["rt"] = json!("elbow");
            lint(
                &[
                    boxi("a", "rect", [0.0, 0.25, 0.2, 0.3]),
                    boxi("b", "rect", [0.6, by - 0.003, 0.8, by + 0.06]),
                    l,
                ],
                50,
            )
        };
        let f = at(0.3);
        assert!(has(&f, "near_level") && !has(&f, "jog"), "{f:?}");
        assert!(!has(&at(0.5), "near_level"));
    }

    #[test]
    fn a_last_run_at_a_shallow_angle_to_the_border_is_shallow_entry() {
        let at = |x: f64| {
            let mut l = free("l", 0.003, [x, 0.1, 0.6, 0.3], None);
            l["sh"]["b"] = json!({"n":"b","s":1,"t":0.5});
            lint(&[boxi("b", "rect", [0.4, 0.25, 0.6, 0.35]), l], 50)
        };
        assert!(has(&at(0.62), "shallow_entry"), "{:?}", at(0.62));
        assert!(!has(&at(0.9), "shallow_entry"), "{:?}", at(0.9));
    }

    #[test]
    fn a_label_far_from_its_line_or_nearer_another_is_label_detached() {
        let lab = |ly: f64| {
            let mut a = free("m", 0.003, [0.1, 0.3, 0.5, 0.3], Some("calls"));
            a["sh"]["lx"] = json!(0.0);
            a["sh"]["ly"] = json!(ly);
            a["sh"]["lt"] = json!(0.5);
            lint(&[a], 50)
        };
        assert!(!has(&lab(-0.0), "label_detached"), "{:?}", lab(0.0));
        assert!(has(&lab(-0.12), "label_detached"), "{:?}", lab(-0.12));
    }

    #[test]
    fn a_label_on_its_own_stroke_or_on_another_one_is_label_clip() {
        let f = lint(&[on_route("m", [0.1, 0.3, 0.5, 0.3], "calls")], 50);
        let c = f.iter().find(|x| x["lint"] == "label_clip").expect("{f:?}");
        assert!(c["with"].to_string().contains("its own stroke"), "{c}");
        let f = lint(
            &[
                on_route("m", [0.1, 0.3, 0.5, 0.3], "calls"),
                free("n", 0.003, [0.3, 0.1, 0.3, 0.5], None),
            ],
            50,
        );
        let c = f.iter().find(|x| x["lint"] == "label_clip").expect("{f:?}");
        assert!(c["with"].to_string().contains("stroke of n"), "{c}");
        // a label the page places by itself, on a clean arrow, clips nothing
        let f = lint(&[free("m", 0.003, [0.1, 0.3, 0.5, 0.3], Some("calls"))], 50);
        assert!(!has(&f, "label_clip"), "{f:?}");
    }

    #[test]
    fn a_label_wholly_inside_a_frame_is_not_clipped_by_its_outline() {
        let f = lint(
            &[
                boxi("fr", "frame", [0.1, 0.1, 0.9, 0.6]),
                free("m", 0.003, [0.2, 0.3, 0.7, 0.3], Some("calls")),
            ],
            50,
        );
        assert!(!has(&f, "label_clip"), "{f:?}");
    }

    #[test]
    fn a_label_with_another_line_within_its_height_is_label_ambiguous() {
        let near = lint(
            &[
                on_route("m", [0.1, 0.3, 0.5, 0.3], "calls"),
                free("n", 0.003, [0.1, 0.314, 0.5, 0.314], None),
            ],
            50,
        );
        assert!(has(&near, "label_ambiguous"), "{near:?}");
        let far = lint(
            &[
                on_route("m", [0.1, 0.3, 0.5, 0.3], "calls"),
                free("n", 0.003, [0.1, 0.4, 0.5, 0.4], None),
            ],
            50,
        );
        assert!(!has(&far, "label_ambiguous"), "{far:?}");
    }

    #[test]
    fn the_quality_summary_counts_every_kind_and_the_crossings() {
        let items = vec![
            free("p", 0.003, [0.1, 0.3, 0.5, 0.3], None),
            free("q", 0.003, [0.2, 0.3, 0.6, 0.3], None),
            free("x", 0.003, [0.3, 0.1, 0.3, 0.5], None),
        ];
        let q = quality(&items, true);
        assert_eq!(q["counts"]["collinear_overlap"], 1, "{q}");
        assert_eq!(q["crossings"], 2, "{q}");
        assert_eq!(
            q["total"],
            q["counts"]
                .as_object()
                .unwrap()
                .values()
                .map(|v| v.as_u64().unwrap())
                .sum::<u64>(),
            "{q}"
        );
        // a clean board: zero total, and the crossings key is still there
        let q = quality(&[free("p", 0.003, [0.1, 0.3, 0.5, 0.3], None)], true);
        assert_eq!(q["total"], 0, "{q}");
        assert_eq!(q["crossings"], 0, "{q}");
    }
}
