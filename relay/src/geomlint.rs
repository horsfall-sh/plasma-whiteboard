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
use wb_page::label::seg_meets_rect;
use wb_page::proto::Item;
use wb_page::geom::line_w;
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
            let ex_a: Vec<usize> = ports
                .iter()
                .map(|p| end_seg(p.0, a.route.len()))
                .collect();
            let ex_b: Vec<usize> = ports
                .iter()
                .map(|p| end_seg(p.1, b.route.len()))
                .collect();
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

/// The final-run and corner lints.
pub fn end_lints(ar: &[Arrow], scene: &Scene) -> Vec<Value> {
    let mut out = Vec::new();
    for a in ar {
        let n = a.route.len();
        if n < 2 {
            continue;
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
                out.push(json!({"lint":"short_final_run","id":a.name,
                    "end":if e == 1 {"end"} else {"start"},"run":run.round(),"need":a.hl.round()}));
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
        let own: Vec<&str> = a.ends.iter().flatten().map(|e| e.n.as_str()).collect();
        let mut reported: Vec<String> = Vec::new();
        for (name, nd) in &scene.nodes {
            if own.contains(&name.as_str()) {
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
            let outer = [r[0] - w / 2.0, r[1] - w / 2.0, r[2] + w / 2.0, r[3] + w / 2.0];
            let inner = [r[0] + w / 2.0, r[1] + w / 2.0, r[2] - w / 2.0, r[3] - w / 2.0];
            let meets = |x: &[f64; 4]| lb[0] < x[2] && x[0] < lb[2] && lb[1] < x[3] && x[1] < lb[3];
            let inside = lb[0] >= inner[0] && lb[1] >= inner[1] && lb[2] <= inner[2] && lb[3] <= inner[3];
            // a label wholly inside a shape or a frame is on its face, not on its outline
            if meets(&outer) && !inside {
                let fully_in = inner[0] < inner[2] && meets(&inner) && lb[0] >= inner[0] && lb[2] <= inner[2] && lb[1] >= inner[1] && lb[3] <= inner[3];
                if !fully_in {
                    withs.push(format!("outline of {name}"));
                }
            }
        }
        for b in ar {
            let d = b
                .route
                .windows(2)
                .map(|w| seg_rect_dist(w[0], w[1], &lb))
                .fold(f64::MAX, f64::min);
            if std::ptr::eq(a, b) {
                if d < a.lw / 2.0 {
                    withs.push("its own stroke".into());
                }
            } else {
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
