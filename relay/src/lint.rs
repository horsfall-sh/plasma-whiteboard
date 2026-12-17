//! A layout check for what an agent drew: the faults a person sees at a glance on the board.
//!
//! It runs the page's own label layout over the stored items (text measured at 0.55 em a
//! character, as the SVG export does), so what it reports is what the page draws. Each fault is
//! `{"lint": kind, "id": item, ...}`:
//! - `text_overflow`: a shape's text is pushed out of its box: cut to end in an ellipsis, taller
//!   than the room even at the smallest size, or not drawn because the box holds no text at all.
//! - `label_overflow`: one word of a label is wider than its room (kept whole, so it runs over).
//! - `label_overlap`: an arrow's label still on a shape, a frame border or another line after
//!   it was moved off as far as it can be (`with` names what it meets: `shape <name>`, `frame border <name>`, `line <id>`).
//! - `text_small`: a label shrunk under a readable size.
//!   `label_overlap` also counts free text, frame titles and shapes' own text.
//! - `arrow_crosses_shape`: an arrow's route passes through a shape it is not attached to.
//! - `arrow_through_frame`: an arrow runs through a frame it has no end in (`frame` names it).
//! - `parallel_segments`: two arrows that run side by side closer than a lane gap for a good
//!   stretch, so they read as one line that splits somewhere (`with` names the other arrow,
//!   `run` its length and `gap` the distance, in board px at 1000 px wide).
//! - `shared_anchor`: two arrows on the same attachment point of a shape (`shape`, `side`).
//! - `crossings`: one entry, no `id`, when arrows cross each other: how many segment pairs cross
//!   (`count`; one pair of arrows can cross more than once) and the first arrow pairs (`pairs`).
//! - `pair_lints_capped`: more than 500 arrows, so the three lints above looked at the first 500. Crossings are not always faults; this is for counting.
//! - `frame_title_covered`: a shape lies over a frame's title text (`with` names it).
//! - `crosses_page_line`: a shape straddles a line between two pages of the board (only when
//!   the board has `set_board {lint_page_lines: true}`).

use crate::readability::{checked, Trial, Tried};
use serde_json::{json, Value};
use wb_page::label::seg_meets_rect;
use wb_page::proto::Item;
use wb_page::shape::{BoxKind, Scene, Shape};
use wb_page::svg::BW;
use wb_page::view::ASPECT;

/// One straight arrow segment and the names of the shapes at its ends.
type Seg<'a> = ([(f64, f64); 2], [&'a str; 2]);

/// An arrow may clip this much of a frame it has no end in (board px at 1000 px wide).
const THROUGH_MIN: f64 = 7.0;

/// The length of the segment `p`-`q` inside the box `r`.
fn within(p: (f64, f64), q: (f64, f64), r: &[f64; 4]) -> f64 {
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for (d, at, min, max) in [(dx, p.0, r[0], r[2]), (dy, p.1, r[1], r[3])] {
        if d.abs() < 1e-9 {
            if at <= min || at >= max {
                return 0.0;
            }
        } else {
            let (s, t) = ((min - at) / d, (max - at) / d);
            lo = lo.max(s.min(t));
            hi = hi.min(s.max(t));
        }
    }
    (hi - lo).max(0.0) * dx.hypot(dy)
}

/// A label under this size (board px at 1000 px wide) cannot be read.
const MIN_TEXT: f64 = 10.0;

/// Where each arrow's label sits, as the scene places it, in page units (three decimals) as
/// `[x0, y0, x1, y1]`, keyed by the id an agent knows the arrow by.
pub fn label_boxes(items: &[Value]) -> std::collections::HashMap<String, [f64; 4]> {
    let its: Vec<Item> = items.iter().filter_map(Item::from_value).collect();
    let scene = Scene::build(its.iter(), |_| false);
    let r = |x: f64| (x / BW * 1000.0).round() / 1000.0;
    its.iter()
        .filter_map(|it| {
            let b = scene.label_box(&it.id, BW)?;
            let id = it.st.rf.clone().unwrap_or_else(|| it.id.clone());
            Some((id, [r(b[0]), r(b[1]), r(b[2]), r(b[3])]))
        })
        .collect()
}

/// The faults in `items` (stored item JSON), at most `max`, every kind.
pub fn lint(items: &[Value], max: usize) -> Vec<Value> {
    lint_with(items, max, true)
}

/// [`lint_with`] as it is shown to a caller: a `jog` line keeps one op, and only one that
/// [`Trial`] accepted.
pub fn printed(items: &[Value], max: usize, page_lines: bool) -> Vec<Value> {
    let mut out = lint_with(items, max, page_lines);
    try_ops(&mut out, &mut Trial::new(items, page_lines));
    out
}

/// The fault lines that carry an op, in the order printed: each op is tried on the board the
/// ones before it leave. A `jog` prints its own ops; `crossings` gets one end of one of its worst
/// arrows moved to another side, or says why each try was refused.
fn try_ops(faults: &mut [Value], trial: &mut Trial) {
    for f in faults.iter_mut() {
        let fix = f["fix"].as_str().unwrap_or_default().to_string();
        if f["lint"] == "crossings" {
            // the arrows with the most crossings, each end moved to each other side
            let worst: Vec<String> = f["worst"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().map(String::from))
                .collect();
            let ops = trial.moves(&worst);
            match trial.pick(&f["lint"], &f["id"], &ops) {
                Tried::Fix(op, n) => {
                    f["fix"] = Value::String(format!("{fix}: {op} (re-routes {n} arrows)"));
                }
                Tried::NoneClears | Tried::Later if !trial.why.is_empty() => {
                    let tried: Vec<String> = trial.why.iter().take(6).cloned().collect();
                    f["fix"] = Value::String(format!(
                        "{fix}; no side move lowers them without new trouble, refused: {}",
                        tried.join("; ")
                    ));
                }
                _ => {}
            }
            continue;
        }
        if f["lint"] != "jog" {
            continue;
        }
        let ops: Vec<(usize, Value)> = fix
            .match_indices("{\"op\"")
            .filter_map(|(at, _)| {
                let op = serde_json::Deserializer::from_str(&fix[at..])
                    .into_iter::<Value>()
                    .next()?;
                Some((at, op.ok()?))
            })
            .collect();
        let Some(&(start, _)) = ops.first() else {
            continue;
        };
        let ops: Vec<Value> = ops.into_iter().map(|(_, op)| op).collect();
        let why = &fix[..start];
        f["fix"] = Value::String(match trial.pick(&f["lint"], &f["id"], &ops) {
            Tried::Fix(op, _) => format!("{why}{op}"),
            Tried::NoneClears => {
                format!("{why}no op clears this without new trouble: move the shapes")
            }
            Tried::Later => format!("{why}fix the faults above first, then lint again"),
        });
    }
}

/// A box's text taller than the room its shape gives it, so it runs out of the shape. (Too
/// wide is `label_overflow`.)
fn spills(it: &Item, sh: &Shape, p: &wb_page::label::Placed) -> bool {
    let Shape::Box { kind, .. } = sh else {
        return false;
    };
    wb_page::shape::norm_box(&it.pts).is_some_and(|bb| {
        let a = wb_page::label::area(*kind, bb.map(|v| v * BW));
        p.bounds[3] - p.bounds[1] > a[3] - a[1] + 0.5
    })
}

/// As [`lint`]; `page_lines` says whether to report `crosses_page_line` (a board that is never
/// printed has no use for it, so a board reports it only when asked).
pub fn lint_with(items: &[Value], max: usize, page_lines: bool) -> Vec<Value> {
    let its: Vec<Item> = items.iter().filter_map(Item::from_value).collect();
    let scene = Scene::build(its.iter(), |_| false);
    let mut m = wb_page::label::approx_width;
    let mut out = Vec::new();
    // the id an agent knows an item by: its stable reference, else its stroke id
    let named = |it: &Item| it.st.rf.clone().unwrap_or_else(|| it.id.clone());
    let names: std::collections::HashMap<String, String> =
        its.iter().map(|i| (i.id.clone(), named(i))).collect();
    // the text an arrow's label must not sit on: free text, frame titles, shapes' own labels;
    // and every frame's outline, named or not
    let mut texts: Vec<([f64; 4], String, String)> = Vec::new();
    let mut outlines: Vec<([f64; 4], String)> = Vec::new();
    for it in &its {
        let id = named(it);
        if let Some(t) = &it.txt {
            let b = wb_page::geom::bbox(&it.pts, it.w, Some(t), wb_page::label::approx_width);
            texts.push((b.map(|v| v * BW), format!("text {id}"), id.clone()));
        }
        let Some(Shape::Box { kind, n, .. }) = &it.sh else {
            continue;
        };
        let name = if n.is_empty() { id } else { n.clone() };
        let frame = *kind == BoxKind::Frame;
        if frame {
            if let Some(b) = wb_page::shape::norm_box(&it.pts) {
                outlines.push((b.map(|v| v * BW), name.clone()));
            }
        }
        if let Some(t) = wb_page::shape::label_of(it, &scene, BW, &mut m) {
            let what = if frame { "title" } else { "shape" };
            texts.push((t.bounds, format!("{what} {name}"), name));
        }
    }
    for it in &its {
        let Some(sh) = it.sh.as_ref() else { continue };
        let id = named(it);
        if let Some(p) = wb_page::shape::label_of(it, &scene, BW, &mut m) {
            if p.cut || spills(it, sh, &p) {
                out.push(json!({"lint":"text_overflow","id":id,"label":it.st.l}));
            }
            if p.over {
                out.push(json!({"lint":"label_overflow","id":id,"label":it.st.l,
                    "fix":"a word is wider than the room: shorten it, widen the shape, or lower label_max_width's pressure"}));
            }
            let mut on = p.overlaps.clone();
            if matches!(sh, Shape::Line { .. }) {
                let b = p.bounds;
                let meets = |r: &[f64; 4]| b[0] < r[2] && r[0] < b[2] && b[1] < r[3] && r[1] < b[3];
                for (r, what, _) in &texts {
                    if meets(r) && !on.contains(what) {
                        on.push(what.clone());
                    }
                }
                for (r, name) in &outlines {
                    let inside = b[0] >= r[0] && b[1] >= r[1] && b[2] <= r[2] && b[3] <= r[3];
                    let what = format!("frame border {name}");
                    if meets(r) && !inside && !on.contains(&what) {
                        on.push(what);
                    }
                }
            }
            if p.size < MIN_TEXT {
                out.push(json!({"lint":"text_small","id":id,"size":p.size.round(),
                    "fix":"too small to read: widen the room or shorten the label"}));
            }
            if !on.is_empty() {
                // lines are named by the id an agent knows them by
                let with: Vec<String> = on
                    .iter()
                    .map(|w| match w.strip_prefix("line ") {
                        Some(l) => format!("line {}", names.get(l).map_or(l, String::as_str)),
                        None => match w.strip_prefix("label ") {
                            Some(l) => format!("label {}", names.get(l).map_or(l, String::as_str)),
                            None => w.clone(),
                        },
                    })
                    .collect();
                out.push(json!({"lint":"label_overlap","id":id,"label":it.st.l,"with":with}));
            }
        } else if matches!(sh, Shape::Box { .. })
            && it.st.l.as_deref().is_some_and(|l| !l.trim().is_empty())
        {
            out.push(json!({"lint":"text_overflow","id":id,"label":it.st.l}));
        }
        match sh {
            Shape::Line { .. } => {
                let Some(s) = scene.seg(&it.id) else { continue };
                let route = s.route(BW);
                let own = s.attached();
                let (Some(&a), Some(&b)) = (route.first(), route.last()) else {
                    continue;
                };
                for (r, name) in &outlines {
                    let holds =
                        |p: (f64, f64)| p.0 >= r[0] && p.0 <= r[2] && p.1 >= r[1] && p.1 <= r[3];
                    let filled = || {
                        scene.nodes.values().any(|nd| {
                            let c = nd.bb.map(|v| v * BW);
                            nd.kind != BoxKind::Frame
                                && holds(((c[0] + c[2]) / 2.0, (c[1] + c[3]) / 2.0))
                        })
                    };
                    let run: f64 = route.windows(2).map(|w| within(w[0], w[1], r)).sum();
                    if !holds(a) && !holds(b) && run > THROUGH_MIN && filled() {
                        out.push(json!({"lint":"arrow_through_frame","id":id,"frame":name}));
                    }
                }
                for (name, nd) in &scene.nodes {
                    if nd.kind == BoxKind::Frame || own.contains(&Some(name.as_str())) {
                        continue;
                    }
                    // shrunk a hair, so grazing the outline is not crossing the shape
                    let b = nd.bb.map(|v| v * BW);
                    let r = [b[0] + 2.0, b[1] + 2.0, b[2] - 2.0, b[3] - 2.0];
                    if route.windows(2).any(|w| seg_meets_rect(w[0], w[1], &r)) {
                        out.push(json!({"lint":"arrow_crosses_shape","id":id,"shape":name}));
                    }
                }
            }
            Shape::Box { kind, .. } => {
                let Some(b) = wb_page::shape::norm_box(&it.pts) else {
                    continue;
                };
                // a frame's title sits at its top left; a shape drawn over it hides the text
                if *kind == BoxKind::Frame {
                    if let Some(t) = wb_page::shape::label_of(it, &scene, BW, &mut m) {
                        for (name, nd) in &scene.nodes {
                            let r = nd.bb.map(|v| v * BW);
                            if nd.kind != BoxKind::Frame
                                && r[0] < t.bounds[2]
                                && r[2] > t.bounds[0]
                                && r[1] < t.bounds[3]
                                && r[3] > t.bounds[1]
                                && r[1] >= b[1] * BW - 1.0
                            {
                                out.push(json!({"lint":"frame_title_covered","id":id,
                                    "with":name,"title":it.st.l}));
                            }
                        }
                    }
                }
                let cuts = |lo: f64, hi: f64, at: f64| lo < at - 1e-3 && hi > at + 1e-3;
                let (vx, hy) = (
                    [0.0, 1.0].iter().any(|&x| cuts(b[0], b[2], x)),
                    [0.0, ASPECT].iter().any(|&y| cuts(b[1], b[3], y)),
                );
                if page_lines && (vx || hy) {
                    out.push(json!({"lint":"crosses_page_line","id":id}));
                }
            }
        }
        if out.len() >= max {
            break;
        }
    }
    // text that cannot be read: its colour is within 1.5:1 of what it sits on
    for v in items {
        if let Some(f) = invisible_text(v) {
            out.push(f);
        }
    }
    // the arrow-pair lints come after the per-item ones, and the cap is applied last so the list
    // is never longer than `max`; the `crossings` count (a summary other tools read) is kept
    let geo = crate::geomlint::arrows(&its, &scene, &names);
    let widths = crate::geomlint::node_widths(&its);
    let mut pair = line_lints(&its, &scene, &names);
    pair.extend(crate::geomlint::end_lints(&geo, &scene));
    pair.extend(crate::geomlint::hug_lints(&geo, &scene, &widths));
    pair.extend(crate::geomlint::label_lints(&geo, &scene, &widths));
    let crossings = pair
        .iter()
        .position(|f| f["lint"] == "crossings")
        .map(|i| pair.remove(i));
    // the `pair_lints_capped` note says the pair lints are partial, so it too keeps its slot
    let capped = pair
        .iter()
        .position(|f| f["lint"] == "pair_lints_capped")
        .map(|i| pair.remove(i));
    out.extend(pair);
    let reserved = usize::from(crossings.is_some()) + usize::from(capped.is_some());
    out.truncate(max.saturating_sub(reserved));
    out.extend(capped);
    out.extend(crossings);
    out.truncate(max);
    out
}

/// The relative luminance of `#rrggbb` (WCAG 2), or `None` for any other colour string.
pub(crate) fn lum(hex: &str) -> Option<f64> {
    let h = hex.strip_prefix('#').filter(|h| h.len() == 6)?;
    let ch = |i: usize| -> Option<f64> {
        let c = f64::from(u8::from_str_radix(&h[i..i + 2], 16).ok()?) / 255.0;
        Some(if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        })
    };
    Some(0.2126 * ch(0)? + 0.7152 * ch(2)? + 0.0722 * ch(4)?)
}

/// `text_invisible`: a free text, or a shape's label, whose colour is under about 1.5:1 against
/// what it sits on (the fill blended over the white board, or the board itself).
fn invisible_text(v: &Value) -> Option<Value> {
    let sh = v.get("sh")?;
    let k = sh.get("k").and_then(Value::as_str)?;
    let (fg, bg, what) = if k == "text" {
        let t = v.get("txt").and_then(Value::as_str).unwrap_or("");
        if t.trim().is_empty() {
            return None;
        }
        (
            v.get("c").and_then(Value::as_str)?.to_string(),
            None,
            "text",
        )
    } else if crate::room::is_box_kind(k)
        && sh
            .get("l")
            .and_then(Value::as_str)
            .is_some_and(|l| !l.is_empty())
    {
        let fg = sh
            .get("tc")
            .and_then(Value::as_str)
            .unwrap_or(crate::look::INK);
        (
            fg.to_string(),
            sh.get("fc").and_then(Value::as_str),
            "label",
        )
    } else {
        return None;
    };
    let o = sh.get("o").and_then(Value::as_f64).unwrap_or(1.0);
    let bg_l = match bg {
        Some(f) => {
            let h = f.strip_prefix('#').filter(|h| h.len() == 6)?;
            let mut blended = String::from("#");
            for i in [0, 2, 4] {
                let c = f64::from(u8::from_str_radix(&h[i..i + 2], 16).ok()?);
                blended.push_str(&format!(
                    "{:02x}",
                    (c * o + 255.0 * (1.0 - o)).round() as u8
                ));
            }
            lum(&blended)?
        }
        None => 1.0,
    };
    let fg_l = lum(&fg)?;
    let (hi, lo) = if fg_l > bg_l {
        (fg_l, bg_l)
    } else {
        (bg_l, fg_l)
    };
    let ratio = (hi + 0.05) / (lo + 0.05);
    if ratio >= 1.5 {
        return None;
    }
    let id = sh
        .get("rf")
        .and_then(Value::as_str)
        .or_else(|| v.get("id").and_then(Value::as_str))
        .unwrap_or("");
    Some(
        json!({"lint":"text_invisible","id":id,"colour":fg,"contrast":(ratio*100.0).round()/100.0,
        "fix":format!("the {what} colour is almost the colour behind it: set a text_color that reads (ink or white)")}),
    )
}

/// The most fault ids `quality` names for one kind (the counts are never capped).
const MAX_QUALITY_IDS: usize = 50;

/// Fault counts for the whole board: `{total, counts:{kind:n}, ids:{kind:[id]}, crossings}`. The
/// counts are not capped, and the
/// `crossings` count and the capped note are not faults, so they are not in `total`.
pub fn quality(items: &[Value], page_lines: bool) -> Value {
    let all = lint_with(items, usize::MAX, page_lines);
    let mut counts = serde_json::Map::new();
    let mut ids = serde_json::Map::new();
    let mut total = 0u64;
    let mut crossings = 0u64;
    for f in &all {
        let k = f["lint"].as_str().unwrap_or("");
        match k {
            "crossings" => crossings = f["count"].as_u64().unwrap_or(0),
            "pair_lints_capped" => {}
            _ => {
                total += 1;
                let n = counts.get(k).and_then(Value::as_u64).unwrap_or(0) + 1;
                counts.insert(k.to_string(), json!(n));
                let list = ids.entry(k).or_insert_with(|| json!([]));
                if let Some(a) = list.as_array_mut().filter(|a| a.len() < MAX_QUALITY_IDS) {
                    a.push(f["id"].clone());
                }
            }
        }
    }
    let mut q = json!({"total":total,"counts":counts,"ids":ids,"crossings":crossings});
    let advice = crate::readability::readability(items);
    if !advice.is_empty() {
        q["readability"] = grouped(items, &all, page_lines, advice);
    }
    q
}

/// Readability advice as `{total, counts, faults}`; advice is apart from the fault total.
fn grouped(items: &[Value], all: &[Value], page_lines: bool, mut advice: Vec<Value>) -> Value {
    let mut counts = serde_json::Map::new();
    for f in &advice {
        let k = f["lint"].as_str().unwrap_or("");
        let n = counts.get(k).and_then(Value::as_u64).unwrap_or(0) + 1;
        counts.insert(k.to_string(), json!(n));
    }
    let total = advice.len();
    advice.truncate(MAX_QUALITY_IDS);
    // the fault lines' fixes come first: advice fixes are tried on the board they leave
    let mut trial = Trial::new(items, page_lines);
    try_ops(&mut all.to_vec(), &mut trial);
    let advice = checked(&mut trial, advice);
    json!({"total":total,"counts":counts,"faults":advice})
}

/// The most arrows the pair lints compare (the pairs grow with the square of this).
const MAX_PAIR_LINES: usize = 500;

/// Where segments `p` and `q` cross strictly inside both (a shared end is not a crossing).
pub(crate) fn crosses(p: &[(f64, f64)], q: &[(f64, f64)]) -> bool {
    let (r, s) = (
        (p[1].0 - p[0].0, p[1].1 - p[0].1),
        (q[1].0 - q[0].0, q[1].1 - q[0].1),
    );
    let den = r.0 * s.1 - r.1 * s.0;
    if den.abs() < 1e-9 {
        return false;
    }
    let w = (q[0].0 - p[0].0, q[0].1 - p[0].1);
    let (t, u) = ((w.0 * s.1 - w.1 * s.0) / den, (w.0 * r.1 - w.1 * r.0) / den);
    let e = 0.002;
    t > e && t < 1.0 - e && u > e && u < 1.0 - e
}

/// How many times the arrows cross when each is drawn straight between the centres of its two
/// shapes, and the (up to 3) shapes whose arrows cross the most that way: the crossings that
/// where the shapes sit decides, whatever the route.
fn positional(lines: &[(&Item, Vec<(f64, f64)>)], scene: &Scene) -> (usize, Vec<String>) {
    let centre = |n: &str| {
        scene.nodes.get(n).map(|nd| {
            (
                (nd.bb[0] + nd.bb[2]) / 2.0 * BW,
                (nd.bb[1] + nd.bb[3]) / 2.0 * BW,
            )
        })
    };
    let mut segs: Vec<Seg> = Vec::new();
    for (i, _) in lines {
        if let Some(Shape::Line {
            a: Some(a),
            b: Some(b),
            ..
        }) = &i.sh
        {
            if let (Some(p), Some(q)) = (centre(&a.n), centre(&b.n)) {
                segs.push(([p, q], [a.n.as_str(), b.n.as_str()]));
            }
        }
    }
    let mut total = 0;
    let mut load: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (x, (p, pn)) in segs.iter().enumerate() {
        for (q, qn) in &segs[x + 1..] {
            if pn.iter().any(|n| qn.contains(n)) || !crosses(p, q) {
                continue;
            }
            total += 1;
            for n in pn.iter().chain(qn.iter()).copied() {
                *load.entry(n).or_default() += 1;
            }
        }
    }
    let mut load: Vec<(&str, usize)> = load.into_iter().collect();
    load.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(y.0)));
    (
        total,
        load.into_iter().take(3).map(|l| l.0.to_string()).collect(),
    )
}

/// The lints that compare arrows with each other.
fn line_lints(
    its: &[Item],
    scene: &Scene,
    names: &std::collections::HashMap<String, String>,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut lines: Vec<(&Item, Vec<(f64, f64)>)> = its
        .iter()
        .filter(|i| matches!(i.sh, Some(Shape::Line { .. })))
        .filter_map(|i| scene.seg(&i.id).map(|s| (i, s.route(BW))))
        .collect();
    if lines.len() > MAX_PAIR_LINES {
        out.push(json!({"lint":"pair_lints_capped","arrows":lines.len(),"compared":MAX_PAIR_LINES,
            "note":"parallel_segments, shared_anchor and crossings looked at the first arrows only"}));
        lines.truncate(MAX_PAIR_LINES);
    }
    let name = |i: &Item| names.get(&i.id).cloned().unwrap_or_else(|| i.id.clone());
    let mut count = 0;
    let mut per: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut pairs = Vec::new();
    let mut anchored = std::collections::HashSet::new();
    for (x, (a, ra)) in lines.iter().enumerate() {
        for (b, rb) in lines.iter().skip(x + 1) {
            // the same attachment point: one fault, instead of two runs on top of each other
            if let (
                Some(Shape::Line { a: a1, b: b1, .. }),
                Some(Shape::Line { a: a2, b: b2, .. }),
            ) = (&a.sh, &b.sh)
            {
                for e1 in [a1, b1].into_iter().flatten() {
                    for e2 in [a2, b2].into_iter().flatten() {
                        if e1.n == e2.n && e1.s == e2.s && (e1.t - e2.t).abs() < 0.02 {
                            // one fault for the two arrows and the place, however many end pairs meet
                            if !anchored.insert((x, b.id.clone(), e1.n.clone(), e1.s)) {
                                continue;
                            }
                            out.push(json!({"lint":"shared_anchor","id":name(a),"with":name(b),
                                "shape":e1.n,"side":e1.s}));
                        }
                    }
                }
            }
            for p in ra.windows(2) {
                for q in rb.windows(2) {
                    if crosses(p, q) {
                        count += 1;
                        *per.entry(name(a)).or_default() += 1;
                        *per.entry(name(b)).or_default() += 1;
                        if pairs.len() < 10 && !pairs.contains(&(name(a), name(b))) {
                            pairs.push((name(a), name(b)));
                        }
                    }
                }
            }
        }
    }
    let geo = crate::geomlint::arrows(its, scene, names);
    out.extend(crate::geomlint::pair_lints(&geo));
    if count > 0 {
        let named: Vec<String> = pairs.iter().map(|(a, b)| format!("{a} x {b}")).collect();
        let mut worst: Vec<(String, usize)> = per.into_iter().collect();
        worst.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
        let worst: Vec<String> = worst.into_iter().take(6).map(|w| w.0).collect();
        let (straight, movers) = positional(&lines, scene);
        let mut fix = format!(
            "a fault: these arrows cross ({}); move a shape or repoint an end",
            named.join(", ")
        );
        if straight * 5 >= count * 4 {
            fix.push_str(&format!(
                "; mostly positional: drawn straight between the shape centres the same arrows cross {straight} times, so no routing removes them: move {} (layout by arrows orders the shapes to cut crossings)",
                movers.join(", ")
            ));
        }
        out.push(
            json!({"lint":"crossings","count":count,"pairs":pairs,"worst":worst,"straight":straight,
            "fix":fix}),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(id: &str, n: &str, k: &str, p: [f64; 4], l: Option<&str>) -> Value {
        let mut sh = json!({"k":k,"n":n,"f":false});
        if let Some(l) = l {
            sh["l"] = json!(l);
        }
        json!({"id":id,"l":1,"q":1,"c":"#1f2937","w":0.003,
            "pts":[p[0],p[1],0.5,p[2],p[3],0.5],"sh":sh})
    }

    fn arrow(id: &str, a: &str, b: &str, p: [f64; 4], l: &str) -> Value {
        json!({"id":id,"l":1,"q":2,"c":"#1f2937","w":0.003,
            "pts":[p[0],p[1],0.5,p[2],p[3],0.5],
            "sh":{"k":"line","h":"end","a":{"n":a,"s":1,"t":0.5},"b":{"n":b,"s":3,"t":0.5},"l":l}})
    }

    fn kinds(v: &[Value]) -> Vec<String> {
        v.iter()
            .map(|f| f["lint"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_clean_board_has_no_faults() {
        let items = vec![
            shape("a", "a", "rect", [0.1, 0.1, 0.25, 0.18], Some("A")),
            shape("b", "b", "rect", [0.5, 0.1, 0.65, 0.18], Some("B")),
            arrow("l", "a", "b", [0.25, 0.14, 0.5, 0.14], "go"),
        ];
        assert!(lint(&items, 50).is_empty(), "{:?}", lint(&items, 50));
    }

    #[test]
    fn a_shape_over_a_frames_title_is_frame_title_covered() {
        let at = |y: f64| {
            vec![
                shape("f", "f", "frame", [0.1, 0.1, 0.5, 0.4], Some("Zone title")),
                shape("m", "m", "rect", [0.12, y, 0.3, y + 0.08], Some("M")),
            ]
        };
        let k = kinds(&lint(&at(0.1), 50));
        assert!(k.iter().any(|x| x == "frame_title_covered"), "{k:?}");
        let k = kinds(&lint(&at(0.2), 50));
        assert!(!k.iter().any(|x| x == "frame_title_covered"), "{k:?}");
    }

    #[test]
    fn overflow_crossing_and_page_lines_are_found() {
        let long = "word ".repeat(80);
        let items = vec![
            shape("a", "a", "rect", [0.1, 0.1, 0.25, 0.18], Some("A")),
            shape("m", "m", "rect", [0.3, 0.1, 0.42, 0.18], Some(long.trim())),
            shape("b", "b", "rect", [0.5, 0.1, 0.65, 0.18], Some("B")),
            // straight through "m"
            arrow("l", "a", "b", [0.25, 0.14, 0.5, 0.14], "go"),
            // straddles the line between two pages
            shape("w", "w", "rect", [0.9, 0.3, 1.1, 0.4], None),
        ];
        let k = kinds(&lint(&items, 50));
        for want in ["text_overflow", "arrow_crosses_shape", "crosses_page_line"] {
            assert!(k.iter().any(|x| x == want), "{want} in {k:?}");
        }
    }

    /// Item 14: merged runs, shared attachment points, crossings and labels on other labels.
    #[test]
    fn parallel_runs_shared_anchors_crossings_and_label_on_label_are_found() {
        // two arrows on one shape's right side at the same point, going to two shapes
        let items = vec![
            shape("a", "a", "rect", [0.1, 0.30, 0.25, 0.40], None),
            shape("b", "b", "rect", [0.6, 0.30, 0.75, 0.38], None),
            shape("c", "c", "rect", [0.6, 0.44, 0.75, 0.52], None),
            arrow("l1", "a", "b", [0.25, 0.35, 0.6, 0.34], ""),
            arrow("l2", "a", "c", [0.25, 0.35, 0.6, 0.48], ""),
        ];
        let f = lint(&items, 50);
        let shared = f
            .iter()
            .find(|x| x["lint"] == "shared_anchor")
            .expect("shared anchor");
        assert_eq!(shared["shape"], "a");
        // two free arrows side by side, 4 px apart, 200 px long: one line that splits
        let free = |id: &str, y: f64| {
            json!({"id":id,"l":1,"q":2,"c":"#1f2937","w":0.003,
                "pts":[0.1,y,0.5,0.4,y,0.5],"sh":{"k":"line","h":"end"}})
        };
        let f = lint(&[free("p", 0.30), free("q", 0.304)], 50);
        let par = f
            .iter()
            .find(|x| x["lint"] == "parallel_segments")
            .expect("parallel");
        assert!(
            par["run"].as_f64().unwrap() > 250.0 && par["gap"].as_f64().unwrap() < 5.0,
            "{par}"
        );
        // far apart is fine; a short overlap is fine
        assert!(lint(&[free("p", 0.30), free("q", 0.34)], 50).is_empty());
        // a crossing is counted once, with the pair
        let x = json!({"id":"x","l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[0.2,0.1,0.5,0.3,0.5,0.5],"sh":{"k":"line","h":"end"}});
        let y = json!({"id":"y","l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[0.2,0.5,0.5,0.3,0.1,0.5],"sh":{"k":"line","h":"end"}});
        let f = lint(&[x, y], 50);
        let c = f
            .iter()
            .find(|x| x["lint"] == "crossings")
            .expect("crossings");
        assert_eq!(c["count"], 1);
        assert_eq!(c["pairs"][0], json!(["x", "y"]));
        // two labels on one corridor are told apart: the second keeps off the first
        let a = json!({"id":"m","l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[0.1,0.3,0.5,0.5,0.3,0.5],"sh":{"k":"line","h":"end","l":"calls"}});
        let b = json!({"id":"n","l":1,"q":3,"c":"#1f2937","w":0.003,"pts":[0.1,0.3,0.5,0.5,0.3,0.5],"sh":{"k":"line","h":"end","l":"calls"}});
        let f = lint(&[a, b], 50);
        assert!(
            !f.iter()
                .any(|x| x["lint"] == "label_overlap" && x["with"].to_string().contains("label")),
            "{f:?}"
        );
    }

    fn free(id: &str, p: [f64; 4]) -> Value {
        json!({"id":id,"l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[p[0],p[1],0.5,p[2],p[3],0.5],
            "sh":{"k":"line","h":"end"}})
    }

    #[test]
    fn a_short_run_and_an_opposite_run_are_judged_by_length_not_direction() {
        // side by side but only 0.02 of the board long: under the 0.03 minimum run
        assert!(lint(
            &[
                free("p", [0.1, 0.3, 0.12, 0.3]),
                free("q", [0.1, 0.304, 0.12, 0.304])
            ],
            50
        )
        .is_empty());
        // the same 0.3-long pair, one drawn the other way, is still a merged run
        let f = lint(
            &[
                free("p", [0.1, 0.3, 0.4, 0.3]),
                free("q", [0.4, 0.304, 0.1, 0.304]),
            ],
            50,
        );
        assert!(
            kinds(&f).contains(&"parallel_segments".to_string()),
            "{f:?}"
        );
    }

    #[test]
    fn a_shared_anchor_hides_the_parallel_run_and_is_reported_once() {
        // two arrows leave one point of one shape and run side by side for a while
        let mut items = vec![shape("a", "a", "rect", [0.1, 0.30, 0.25, 0.40], None)];
        for (id, to, y) in [("l1", "z1", 0.350), ("l2", "z2", 0.352)] {
            items.push(arrow(id, "a", to, [0.25, 0.35, 0.7, y], ""));
        }
        let k = kinds(&lint(&items, 50));
        assert_eq!(
            k.iter().filter(|x| *x == "shared_anchor").count(),
            1,
            "{k:?}"
        );
        assert!(!k.contains(&"parallel_segments".to_string()), "{k:?}");
    }

    #[test]
    fn the_list_never_passes_max_and_keeps_the_crossings_count() {
        // many shapes cut by page lines, plus a crossing pair: capped at 5, crossings kept
        let mut items: Vec<Value> = (0..12)
            .map(|i| {
                shape(
                    &format!("w{i}"),
                    &format!("w{i}"),
                    "rect",
                    [0.9, 0.01 * i as f64, 1.1, 0.01 * i as f64 + 0.008],
                    None,
                )
            })
            .collect();
        items.push(json!({"id":"x","l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[0.2,0.1,0.5,0.3,0.5,0.5],"sh":{"k":"line","h":"end"}}));
        items.push(json!({"id":"y","l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[0.2,0.5,0.5,0.3,0.1,0.5],"sh":{"k":"line","h":"end"}}));
        let f = lint(&items, 5);
        assert_eq!(f.len(), 5, "{f:?}");
        assert!(kinds(&f).contains(&"crossings".to_string()), "{f:?}");
    }

    #[test]
    fn a_board_with_too_many_arrows_says_the_pair_lints_were_capped() {
        let items: Vec<Value> = (0..MAX_PAIR_LINES + 3)
            .map(|i| {
                free(
                    &format!("l{i}"),
                    [0.1, 0.0001 * i as f64, 0.2, 0.0001 * i as f64],
                )
            })
            .collect();
        let f = lint(&items, 50);
        let c = f
            .iter()
            .find(|x| x["lint"] == "pair_lints_capped")
            .expect("capped");
        assert_eq!(c["compared"], MAX_PAIR_LINES);
    }

    #[test]
    fn the_capped_note_keeps_its_slot_when_the_list_is_full() {
        let items: Vec<Value> = (0..MAX_PAIR_LINES + 3)
            .map(|i| {
                free(
                    &format!("l{i}"),
                    [0.1, 0.0001 * i as f64, 0.2, 0.0001 * i as f64],
                )
            })
            .collect();
        // many pair faults, room for one: the note is what stays
        let f = lint(&items, 1);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0]["lint"], "pair_lints_capped");
    }

    #[test]
    fn two_labels_that_cannot_be_apart_are_reported_as_overlapping() {
        // both labels are placed by hand on the same spot of the same route
        let mk = |id: &str| {
            json!({"id":id,"l":1,"q":2,"c":"#1f2937","w":0.003,"pts":[0.1,0.3,0.5,0.5,0.3,0.5],
                "sh":{"k":"line","h":"end","l":"calls","lx":0.0,"ly":0.0,"lt":0.5}})
        };
        let f = lint(&[mk("m"), mk("n")], 50);
        assert!(
            f.iter()
                .any(|x| x["lint"] == "label_overlap" && x["with"].to_string().contains("label")),
            "{f:?}"
        );
        // the lint fires and names both arrows: one is the item, the other is what it overlaps
        assert!(
            f.iter().any(|x| x["lint"] == "label_overlap"
                && ((x["id"] == "m" && x["with"].to_string().contains("label n"))
                    || (x["id"] == "n" && x["with"].to_string().contains("label m")))),
            "{f:?}"
        );
    }
    #[test]
    fn text_the_colour_of_its_background_is_text_invisible() {
        let white = json!({"t":"s","id":"a1","c":"#ffffff","w":0.02,"txt":"hi","sh":{"k":"text"},"pts":[0.1,0.1,0.5]});
        let ink = json!({"t":"s","id":"a2","c":"#1f2937","w":0.02,"txt":"hi","sh":{"k":"text"},"pts":[0.1,0.2,0.5]});
        let on_blue = json!({"t":"s","id":"a3","c":"#000000","w":0.003,"pts":[0.3,0.3,0.5,0.5,0.4,0.5],
            "sh":{"k":"rect","n":"b","f":false,"l":"x","rf":"a3","fc":"#1e3a8a","tc":"#1f2937"}});
        let found = |v: &Value| invisible_text(v).is_some();
        assert!(found(&white));
        assert!(!found(&ink));
        assert!(found(&on_blue));
    }
}
