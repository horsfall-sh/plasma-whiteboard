//! Readability advice (A-281): what makes a diagram hard to follow although nothing in it is
//! broken. Every entry is advice. It never refuses a write, never caps how big a diagram may
//! be and is not counted in the `quality` total.
//!
//! Each entry is `{"lint": kind, "id": item, "fix": line}`: `crossing_angle`, `detour`,
//! `bends`, `frame_size`, `colour`, `contrast`, `flow`, `mixed_edge_style`, `decoration`,
//! `label_style`, `group_gap`, `peer_alignment`.

use crate::geomlint::{arrows, Arrow};
use crate::lint::{crosses, lum};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use wb_page::label::seg_meets_rect;
use wb_page::proto::Item;
use wb_page::route::RouteKind;
use wb_page::shape::{BoxKind, Scene, Shape};
use wb_page::svg::BW;

/// Crossings under this many degrees are hard to follow.
const MIN_ANGLE: f64 = 60.0;
/// A route this much longer than the straight line between its ends is a detour.
const DETOUR: f64 = 1.5;
/// A frame with more shapes than this, or a frameless board with more than `MAX_LOOSE`.
const MAX_IN_FRAME: usize = 7;
const MAX_LOOSE: usize = 20;
const MAX_FILLS: usize = 7;
/// The default label size of a shape, board units.
const LABEL_SIZE: f64 = 0.018;
/// The most arrows compared with each other.
const MAX_PAIRS: usize = 500;

type P = (f64, f64);
type Rect = [f64; 4];

struct Bx<'a> {
    item: &'a Item,
    id: String,
    /// The name arrows attach by; empty for none.
    node: &'a str,
    kind: BoxKind,
    r: Rect,
}

fn centre(r: &Rect) -> P {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}

fn inside(r: &Rect, p: P) -> bool {
    p.0 > r[0] && p.0 < r[2] && p.1 > r[1] && p.1 < r[3]
}

fn area(r: &Rect) -> f64 {
    (r[2] - r[0]) * (r[3] - r[1])
}

/// The clear distance between two boxes; 0 when they touch or overlap.
fn gap(a: &Rect, b: &Rect) -> f64 {
    let dx = (b[0] - a[2]).max(a[0] - b[2]).max(0.0);
    let dy = (b[1] - a[3]).max(a[1] - b[3]).max(0.0);
    dx.hypot(dy)
}

fn advice(lint: &str, id: &str, fix: String) -> Value {
    json!({"lint":lint,"id":id,"fix":fix})
}

/// Every readability entry for `items` (stored item JSON).
pub fn readability(items: &[Value]) -> Vec<Value> {
    let its: Vec<Item> = items.iter().filter_map(Item::from_value).collect();
    let scene = Scene::build(its.iter(), |_| false);
    let names: HashMap<String, String> = its
        .iter()
        .map(|i| {
            (
                i.id.clone(),
                i.st.rf.clone().unwrap_or_else(|| i.id.clone()),
            )
        })
        .collect();
    let boxes: Vec<Bx> = its
        .iter()
        .filter_map(|it| {
            let Some(Shape::Box { kind, n, .. }) = &it.sh else {
                return None;
            };
            let p = &it.pts;
            if p.len() < 6 {
                return None;
            }
            let (x0, y0, x1, y1) = (p[0] * BW, p[1] * BW, p[3] * BW, p[4] * BW);
            Some(Bx {
                item: it,
                id: names[&it.id].clone(),
                node: n,
                kind: *kind,
                r: [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)],
            })
        })
        .collect();
    let mut lines = arrows(&its, &scene, &names);
    let mut out = Vec::new();
    decoration(&boxes, &mut out);
    frames(&boxes, &mut out);
    fills(&boxes, &mut out);
    contrast(&its, &names, &mut out);
    label_style(&boxes, &mut out);
    alignment(&boxes, &mut out);
    edge_style(&lines, &mut out);
    flow(&boxes, &lines, &mut out);
    lines.truncate(MAX_PAIRS);
    crossing_angle(&lines, &mut out);
    paths(&boxes, &lines, &mut out);
    out
}

fn crossing_angle(lines: &[Arrow], out: &mut Vec<Value>) {
    for (x, a) in lines.iter().enumerate() {
        for b in &lines[x + 1..] {
            let worst = a
                .route
                .windows(2)
                .flat_map(|p| b.route.windows(2).map(move |q| (p, q)))
                .filter(|(p, q)| crosses(p, q))
                .map(|(p, q)| {
                    let (u, v) = (
                        (p[1].0 - p[0].0, p[1].1 - p[0].1),
                        (q[1].0 - q[0].0, q[1].1 - q[0].1),
                    );
                    let cos = (u.0 * v.0 + u.1 * v.1).abs() / (u.0.hypot(u.1) * v.0.hypot(v.1));
                    cos.min(1.0).acos().to_degrees()
                })
                .fold(f64::MAX, f64::min);
            if worst < MIN_ANGLE {
                out.push(advice(
                    "crossing_angle",
                    &a.name,
                    format!(
                        "it crosses {} at {worst:.0} degrees: {{\"op\":\"set_style\",\"ids\":[\"{}\",\"{}\"],\"route\":\"elbow\"}} crosses square, or move a shape so they do not cross",
                        b.name, a.name, b.name
                    ),
                ));
            }
        }
    }
}

/// How many times a route turns by more than 30 degrees.
fn turns(route: &[P]) -> usize {
    let dirs: Vec<f64> = route
        .windows(2)
        .filter(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1) > 1.0)
        .map(|w| (w[1].1 - w[0].1).atan2(w[1].0 - w[0].0))
        .collect();
    dirs.windows(2)
        .filter(|d| {
            let t = (d[1] - d[0]).abs();
            t.min(std::f64::consts::TAU - t) > std::f64::consts::PI / 6.0
        })
        .count()
}

/// The sides (`from`, `to`) of a straight or one-bend path between two shapes that keeps off
/// every other shape, if there is one.
fn simpler(boxes: &[Bx], a: &Bx, b: &Bx) -> Option<(&'static str, &'static str)> {
    let clear = |p: P, q: P| {
        !boxes.iter().any(|o| {
            o.kind != BoxKind::Frame
                && o.item.id != a.item.id
                && o.item.id != b.item.id
                && seg_meets_rect(p, q, &o.r)
        })
    };
    let (ca, cb) = (centre(&a.r), centre(&b.r));
    let across = |east: bool| if east { "right" } else { "left" };
    let down = |south: bool| if south { "bottom" } else { "top" };
    let (east, south) = (cb.0 > ca.0, cb.1 > ca.1);
    // straight: the shapes face each other with room to run level or plumb
    let (lo, hi) = (a.r[1].max(b.r[1]), a.r[3].min(b.r[3]));
    if hi - lo > 8.0 && (a.r[2] < b.r[0] || b.r[2] < a.r[0]) {
        let y = (lo + hi) / 2.0;
        if clear((ca.0, y), (cb.0, y)) {
            return Some((across(east), across(!east)));
        }
    }
    let (lo, hi) = (a.r[0].max(b.r[0]), a.r[2].min(b.r[2]));
    if hi - lo > 8.0 && (a.r[3] < b.r[1] || b.r[3] < a.r[1]) {
        let x = (lo + hi) / 2.0;
        if clear((x, ca.1), (x, cb.1)) {
            return Some((down(south), down(!south)));
        }
    }
    // one bend: level out of `a` and plumb into `b`, or the other way round
    let level_first = (cb.0, ca.1);
    if !inside(&a.r, level_first)
        && !inside(&b.r, level_first)
        && clear(ca, level_first)
        && clear(level_first, cb)
    {
        return Some((across(east), down(!south)));
    }
    let plumb_first = (ca.0, cb.1);
    if !inside(&a.r, plumb_first)
        && !inside(&b.r, plumb_first)
        && clear(ca, plumb_first)
        && clear(plumb_first, cb)
    {
        return Some((down(south), across(!east)));
    }
    None
}

fn by_node<'a, 'b>(boxes: &'a [Bx<'b>]) -> HashMap<&'a str, &'a Bx<'b>> {
    boxes
        .iter()
        .filter(|b| !b.node.is_empty())
        .map(|b| (b.node, b))
        .collect()
}

/// `detour` and `bends`.
fn paths(boxes: &[Bx], lines: &[Arrow], out: &mut Vec<Value>) {
    let nodes = by_node(boxes);
    for a in lines {
        let (Some(&s), Some(&e)) = (a.route.first(), a.route.last()) else {
            continue;
        };
        let straight = (e.0 - s.0).hypot(e.1 - s.1);
        let length: f64 = a
            .route
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            .sum();
        if length > DETOUR * straight && length - straight > 60.0 {
            out.push(advice(
                "detour",
                &a.name,
                format!(
                    "its path is {:.1} times the straight distance: {{\"op\":\"reroute\",\"ids\":[\"{}\"],\"unpin\":true}}, or move its two shapes closer",
                    length / straight.max(1.0),
                    a.name
                ),
            ));
        }
        if a.item.st.rt == Some(RouteKind::Lazy) || turns(&a.route) < 2 {
            continue;
        }
        let end = |k: usize| a.ends[k].and_then(|n| nodes.get(n.n.as_str()).copied());
        let (Some(from), Some(to)) = (end(0), end(1)) else {
            continue;
        };
        if let Some((fs, ts)) = simpler(boxes, from, to) {
            out.push(advice(
                "bends",
                &a.name,
                format!(
                    "it turns {} times where a path with one bend or none is clear: {{\"op\":\"repoint\",\"id\":\"{}\",\"from_side\":\"{fs}\",\"to_side\":\"{ts}\"}}",
                    turns(&a.route),
                    a.name
                ),
            ));
        }
    }
}

/// The smallest frame that holds box `i`'s centre and is bigger than it.
fn parent(boxes: &[Bx], i: usize) -> Option<usize> {
    let c = centre(&boxes[i].r);
    (0..boxes.len())
        .filter(|&j| {
            j != i
                && boxes[j].kind == BoxKind::Frame
                && inside(&boxes[j].r, c)
                && area(&boxes[j].r) > area(&boxes[i].r)
        })
        .min_by(|&x, &y| area(&boxes[x].r).total_cmp(&area(&boxes[y].r)))
}

/// `frame_size` and `group_gap`.
fn frames(boxes: &[Bx], out: &mut Vec<Value>) {
    let up: Vec<Option<usize>> = (0..boxes.len()).map(|i| parent(boxes, i)).collect();
    let mut kids: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, p) in up.iter().enumerate() {
        if let Some(p) = p {
            kids.entry(*p).or_default().push(i);
        }
    }
    for (f, k) in &kids {
        if k.len() > MAX_IN_FRAME {
            out.push(advice(
                "frame_size",
                &boxes[*f].id,
                format!(
                    "{} shapes in one frame: split it into frames of about 4 to {MAX_IN_FRAME}",
                    k.len()
                ),
            ));
        }
    }
    let frames: Vec<usize> = (0..boxes.len())
        .filter(|&i| boxes[i].kind == BoxKind::Frame)
        .collect();
    let loose = boxes.len() - frames.len();
    if frames.is_empty() && loose > MAX_LOOSE {
        out.push(advice(
            "frame_size",
            &boxes[0].id,
            format!("{loose} shapes and no frames: group related ones in frame shapes"),
        ));
    }
    // the usual space between neighbours inside a frame
    let inner = |f: usize| -> Option<f64> {
        let k = kids.get(&f)?;
        let mut near: Vec<f64> = k
            .iter()
            .filter_map(|&i| {
                k.iter()
                    .filter(|&&j| j != i)
                    .map(|&j| gap(&boxes[i].r, &boxes[j].r))
                    .min_by(f64::total_cmp)
            })
            .collect();
        near.sort_by(f64::total_cmp);
        near.get(near.len() / 2).copied()
    };
    for (x, &a) in frames.iter().enumerate() {
        for &b in &frames[x + 1..] {
            if up[a] != up[b] || up[a] == Some(b) || up[b] == Some(a) {
                continue;
            }
            let Some(usual) = [inner(a), inner(b)]
                .into_iter()
                .flatten()
                .max_by(f64::total_cmp)
            else {
                continue;
            };
            let between = gap(&boxes[a].r, &boxes[b].r);
            if between + 1.0 < usual {
                out.push(advice(
                    "group_gap",
                    &boxes[a].id,
                    format!(
                        "it is {between:.0} px from frame {} while shapes inside are {usual:.0} px apart: move the groups further apart",
                        boxes[b].id
                    ),
                ));
            }
        }
    }
}

/// Hue apart but not lightness apart: the pair reads as one colour to some eyes.
fn hue_only(a: &str, b: &str) -> bool {
    let (Some(x), Some(y)) = (lum(a), lum(b)) else {
        return false;
    };
    // pale tints are meant as quiet backgrounds and are left alone
    x < 0.6 && y < 0.6 && (x.max(y) + 0.05) / (x.min(y) + 0.05) < 1.1
}

/// `colour`.
fn fills(boxes: &[Bx], out: &mut Vec<Value>) {
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for b in boxes {
        if let Some(f) = b.item.st.fc.as_deref() {
            if f != "#ffffff" && !seen.iter().any(|s| s.0 == f) {
                seen.push((f, &b.id));
            }
        }
    }
    if seen.len() > MAX_FILLS {
        out.push(advice(
            "colour",
            seen[MAX_FILLS].1,
            format!(
                "{} fill colours: keep to {MAX_FILLS} or fewer, one for each kind of thing",
                seen.len()
            ),
        ));
    }
    for (i, a) in seen.iter().enumerate() {
        if let Some(b) = seen[i + 1..].iter().find(|b| hue_only(a.0, b.0)) {
            out.push(advice(
                "colour",
                b.1,
                format!(
                    "fills {} and {} differ only in hue: make one lighter or darker, or tell them apart by shape or label",
                    a.0, b.0
                ),
            ));
        }
    }
}

/// `#rrggbb` at opacity `o` over the white board.
fn over_white(hex: &str, o: f64) -> Option<f64> {
    let h = hex.strip_prefix('#').filter(|h| h.len() == 6)?;
    let mut mixed = String::from("#");
    for i in [0, 2, 4] {
        let c = f64::from(u8::from_str_radix(h.get(i..i + 2)?, 16).ok()?);
        mixed.push_str(&format!(
            "{:02x}",
            (c * o + 255.0 * (1.0 - o)).round() as u8
        ));
    }
    lum(&mixed)
}

fn ratio(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `contrast`: text under 4.5:1 (3:1 when large), a line or border under 3:1. Text under
/// 1.5:1 is already the `text_invisible` fault.
fn contrast(its: &[Item], names: &HashMap<String, String>, out: &mut Vec<Value>) {
    for it in its {
        let id = &names[&it.id];
        let o = it.st.o.unwrap_or(1.0);
        let text = |fg: &str, bg: f64, size: f64, bold: bool, out: &mut Vec<Value>| {
            let need = if size >= 0.024 || (bold && size >= 0.019) {
                3.0
            } else {
                4.5
            };
            let Some(r) = over_white(fg, o).map(|l| ratio(l, bg)) else {
                return;
            };
            if (1.5..need).contains(&r) {
                out.push(advice(
                    "contrast",
                    id,
                    format!(
                        "its text is {r:.1}:1 and needs {need}:1: {{\"op\":\"set_style\",\"ids\":[\"{id}\"],\"text_color\":\"ink\"}} (or \"white\" on a dark fill)"
                    ),
                ));
            }
        };
        let stroke = |bg: Option<f64>, out: &mut Vec<Value>| {
            let Some(l) = over_white(&it.c, o) else {
                return;
            };
            // a shape whose fill already stands out from the board needs no border
            let r = ratio(l, 1.0).max(bg.map_or(1.0, |b| ratio(b, 1.0)));
            if r < 3.0 {
                out.push(advice(
                    "contrast",
                    id,
                    format!(
                        "its line is {r:.1}:1 on the board and needs 3:1: {{\"op\":\"set_style\",\"ids\":[\"{id}\"],\"stroke\":\"ink\"}}"
                    ),
                ));
            }
        };
        let size = it.st.fs.unwrap_or(LABEL_SIZE);
        let labelled = it.st.l.as_deref().is_some_and(|l| !l.trim().is_empty());
        let fg = it.st.tc.as_deref().unwrap_or(&it.c);
        match &it.sh {
            Some(Shape::Box { .. }) => {
                let fill = it.st.fc.as_deref().and_then(|f| over_white(f, o));
                if labelled {
                    text(fg, fill.unwrap_or(1.0), size, it.st.b, out);
                }
                stroke(fill, out);
            }
            Some(Shape::Line { .. }) => {
                if labelled {
                    text(fg, 1.0, size, it.st.b, out);
                }
                stroke(None, out);
            }
            None => {
                if it.txt.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                    text(&it.c, 1.0, it.w, it.st.b, out);
                }
            }
        }
    }
}

/// `decoration`.
fn decoration(boxes: &[Bx], out: &mut Vec<Value>) {
    for b in boxes {
        let mut drop = Vec::new();
        if b.item.st.gr.is_some() {
            drop.push("\"gradient\":false");
        }
        if b.item.st.sd {
            drop.push("\"shadow\":false");
        }
        if !drop.is_empty() {
            out.push(advice(
                "decoration",
                &b.id,
                format!(
                    "a gradient or shadow says nothing: {{\"op\":\"set_style\",\"ids\":[\"{}\"],{}}}",
                    b.id,
                    drop.join(",")
                ),
            ));
        }
    }
}

/// (frame, kind) -> the (label size, id) of each box in it.
type Peers<'a> = HashMap<(Option<usize>, u8), Vec<(u32, &'a str)>>;

/// `label_style`: peers (same kind, same frame) whose label sizes differ from the usual one.
fn label_style(boxes: &[Bx], out: &mut Vec<Value>) {
    let mut peers: Peers = HashMap::new();
    for (i, b) in boxes.iter().enumerate() {
        if b.kind == BoxKind::Frame || b.item.st.l.as_deref().is_none_or(str::is_empty) {
            continue;
        }
        let size = (b.item.st.fs.unwrap_or(LABEL_SIZE) * 1000.0).round() as u32;
        peers
            .entry((parent(boxes, i), b.kind as u8))
            .or_default()
            .push((size, &b.id));
    }
    let mut odd: Vec<(&str, u32)> = Vec::new();
    for list in peers.values() {
        let mut count: BTreeMap<u32, usize> = BTreeMap::new();
        for (s, _) in list {
            *count.entry(*s).or_default() += 1;
        }
        let Some((&usual, _)) = count.iter().max_by_key(|c| c.1) else {
            continue;
        };
        odd.extend(
            list.iter()
                .filter(|p| p.0.abs_diff(usual) > 1)
                .map(|p| (p.1, usual)),
        );
    }
    odd.sort_unstable();
    for (id, usual) in odd {
        out.push(advice(
            "label_style",
            id,
            format!(
                "its label size differs from its peers': {{\"op\":\"set_style\",\"ids\":[\"{id}\"],\"font_size\":{}}}",
                f64::from(usual) / 1000.0
            ),
        ));
    }
}

/// `peer_alignment`: two shapes of one size, side by side, a few pixels off one line.
fn alignment(boxes: &[Bx], out: &mut Vec<Value>) {
    let mut said: HashSet<usize> = HashSet::new();
    for (i, a) in boxes.iter().enumerate() {
        for (j, b) in boxes.iter().enumerate().skip(i + 1) {
            let size = |r: &Rect| (r[2] - r[0], r[3] - r[1]);
            let (sa, sb) = (size(&a.r), size(&b.r));
            if a.kind == BoxKind::Frame
                || b.kind == BoxKind::Frame
                || (sa.0 - sb.0).abs() > 1.0
                || (sa.1 - sb.1).abs() > 1.0
                || gap(&a.r, &b.r) > 2.0 * sa.0.max(sa.1)
            {
                continue;
            }
            let (ca, cb) = (centre(&a.r), centre(&b.r));
            for (off, axis) in [(ca.0 - cb.0, "dx"), (ca.1 - cb.1, "dy")] {
                if off.abs() > 2.0 && off.abs() <= 12.0 && said.insert(j) {
                    out.push(advice(
                        "peer_alignment",
                        &b.id,
                        format!(
                            "it is {:.0} px off the line of {}: {{\"op\":\"move\",\"id\":\"{}\",\"{axis}\":{:.3}}}",
                            off.abs(),
                            a.id,
                            b.id,
                            off / BW
                        ),
                    ));
                }
            }
        }
    }
}

/// `mixed_edge_style`: square corners and curves in one diagram.
fn edge_style(lines: &[Arrow], out: &mut Vec<Value>) {
    let of = |curved: bool| -> Vec<&str> {
        lines
            .iter()
            .filter(|a| match a.item.st.rt {
                Some(RouteKind::Elbow) => !curved,
                Some(RouteKind::Curve | RouteKind::Lazy) => curved,
                _ => false,
            })
            .map(|a| a.name.as_str())
            .collect()
    };
    let (square, curved) = (of(false), of(true));
    if square.is_empty() || curved.is_empty() {
        return;
    }
    let (few, to) = if curved.len() <= square.len() {
        (curved, "elbow")
    } else {
        (square, "curve")
    };
    let ids: Vec<String> = few.iter().take(50).map(|i| format!("\"{i}\"")).collect();
    out.push(advice(
        "mixed_edge_style",
        few[0],
        format!(
            "curved and square arrows in one diagram: {{\"op\":\"set_style\",\"ids\":[{}],\"route\":\"{to}\"}}",
            ids.join(",")
        ),
    ));
}

/// `flow`: arrows that point against the way most of them point.
fn flow(boxes: &[Bx], lines: &[Arrow], out: &mut Vec<Value>) {
    let nodes = by_node(boxes);
    let ways: Vec<(&str, usize)> = lines
        .iter()
        .filter(|a| a.heads == [false, true])
        .filter_map(|a| {
            let from = centre(&nodes.get(a.ends[0]?.n.as_str())?.r);
            let to = centre(&nodes.get(a.ends[1]?.n.as_str())?.r);
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            // 0 right, 1 left, 2 down, 3 up
            let way = if dx.abs() >= dy.abs() {
                usize::from(dx < 0.0)
            } else {
                2 + usize::from(dy < 0.0)
            };
            Some((a.name.as_str(), way))
        })
        .collect();
    let mut count = [0usize; 4];
    for w in &ways {
        count[w.1] += 1;
    }
    let Some(main) = (0..4).max_by_key(|&w| count[w]) else {
        return;
    };
    if ways.len() < 4 || count[main] * 10 < ways.len() * 7 {
        return;
    }
    let way = ["right", "left", "down", "up"][main];
    for (id, w) in &ways {
        if *w == main ^ 1 {
            out.push(advice(
                "flow",
                id,
                format!(
                    "it points against the flow ({way}): move its shapes so it points {way} too, or keep it if it is a return path"
                ),
            ));
        }
    }
}
