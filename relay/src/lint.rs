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
//! - `frame_title_covered`: a shape or an arrow's stroke lies over a frame's title text (`with`
//!   names it).
//! - `shape_over_free`: a shape's outline crosses a free line or free text (`with` names them,
//!   `count` how many), as when a wrapped box grows onto a key's sample lines.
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
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !crate::ribbon::is_ribbon_line(v))
        .filter_map(Item::from_value)
        .collect();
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

/// The lines the arrow lints leave out, for they are not the arrows of a graph: the strands of a
/// ribbon and what a sequence diagram is drawn with (its messages, lifelines and activations).
pub(crate) fn drawn_apart(v: &Value) -> bool {
    crate::ribbon::is_ribbon_line(v) || crate::seq::is_seq_part(v)
}

/// The faults in `items` (stored item JSON), at most `max`, every kind.
pub fn lint(items: &[Value], max: usize) -> Vec<Value> {
    lint_with(items, max, true)
}

/// A run of an arrow through a frame's title: the title's box and the run's two ends.
pub(crate) type TitleRun = ([f64; 4], (f64, f64), (f64, f64));

/// The run of an arrow through frame `id`'s title, in page units.
pub(crate) fn title_run(items: &[Value], id: &str) -> Option<TitleRun> {
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !drawn_apart(v))
        .filter_map(Item::from_value)
        .collect();
    let scene = Scene::build(its.iter(), |_| false);
    let mut m = wb_page::label::approx_width;
    let frame = its.iter().find(|i| i.id == id)?;
    let t = wb_page::shape::label_of(frame, &scene, BW, &mut m)?;
    let b = t.bounds;
    let inner = [b[0] + 2.0, b[1] + 2.0, b[2] - 2.0, b[3] - 2.0];
    its.iter()
        .filter(|i| matches!(i.sh, Some(Shape::Line { .. })))
        .filter_map(|i| scene.seg(&i.id))
        .find_map(|s| {
            let route = s.route(BW);
            let w = route
                .windows(2)
                .find(|w| seg_meets_rect(w[0], w[1], &inner))?;
            let page = |p: (f64, f64)| (p.0 / BW, p.1 / BW);
            Some((b.map(|v| v / BW), page(w[0]), page(w[1])))
        })
}

/// The least coordinate `1 - axis` of the segment `p`-`q` where its `axis` coordinate is within
/// `lo..hi`.
fn low_in_band(p: (f64, f64), q: (f64, f64), axis: usize, lo: f64, hi: f64) -> f64 {
    let at = |v: (f64, f64)| {
        if axis == 0 {
            (v.0, v.1)
        } else {
            (v.1, v.0)
        }
    };
    let ((u, a), (v, b)) = (at(p), at(q));
    if (v - u).abs() < 1e-9 {
        return a.min(b);
    }
    let in_band = |w: f64| a + (b - a) * ((w - u) / (v - u)).clamp(0.0, 1.0);
    in_band(lo).min(in_band(hi))
}

/// The box of frame `id`, `fitted`, grown left or up until no arrow of `items` runs through its
/// title: the way the run asks for first, else the other. `fitted` again when both take more
/// than three steps, leave the page, or give a box that `blocked` refuses.
pub(crate) fn title_clear(
    mut items: Vec<Value>,
    id: &str,
    fitted: [f64; 4],
    blocked: impl Fn([f64; 4]) -> bool,
) -> [f64; 4] {
    const AIR: f64 = 0.008;
    let Some(f) = items.iter().position(|v| v["id"] == id) else {
        return fitted;
    };
    items[f]["pts"] = json!([fitted[0], fitted[1], 0.5, fitted[2], fitted[3], 0.5]);
    let Some((_, p, q)) = title_run(&items, id) else {
        return fitted;
    };
    // growing left leaves a steep or slanted run behind without taking the room above the
    // frame; only a flat one asks for up first
    let steep = (p.0 - q.0).abs() < 2.0 * (p.1 - q.1).abs();
    for left in [steep, !steep] {
        let mut bx = fitted;
        for _ in 0..4 {
            items[f]["pts"] = json!([bx[0], bx[1], 0.5, bx[2], bx[3], 0.5]);
            let Some((t, p, q)) = title_run(&items, id) else {
                return bx;
            };
            if left {
                bx[0] -= t[2] - low_in_band(p, q, 1, t[1], t[3]) + AIR;
            } else {
                bx[1] -= t[3] - low_in_band(p, q, 0, t[0], t[2]) + AIR;
            }
            if blocked(bx) || bx[0] < -1.0 || bx[1] < -0.5625 {
                break;
            }
        }
    }
    fitted
}

/// How far inside its own end shape a run must be to count as crossing it, board px.
const OWN_INSET: f64 = 4.0;

/// The most ops tried to find one that removes a crossing.
const MAX_CROSS_TRIED: usize = 64;

/// The faults on the board (the crossing line and the capped note apart) and the crossings.
#[cfg(test)]
pub(crate) fn tally(items: &[Value], page_lines: bool) -> (usize, u64) {
    let (mut faults, mut crossings) = (0, 0);
    for f in lint_with(items, usize::MAX, page_lines) {
        match f["lint"].as_str() {
            Some("crossings") => crossings = f["count"].as_u64().unwrap_or(0),
            Some("pair_lints_capped") => {}
            _ => faults += 1,
        }
    }
    (faults, crossings)
}

/// Puts an op on the `crossings` line that lowers the count and that `trial` accepts: a reroute
/// of a named arrow first, then other sides for an end nobody pinned. Else says none does.
fn uncross(f: &mut Value, trial: &mut Trial) {
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    let mut arrows: Vec<String> = Vec::new();
    for p in f["pairs"].as_array().into_iter().flatten() {
        for a in p.as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !arrows.iter().any(|x| x == a) && trial.free(a) {
                arrows.push(a.to_string());
            }
        }
    }
    let mut ops: Vec<Value> = arrows
        .iter()
        .map(|a| json!({"op":"reroute","ids":[a]}))
        .collect();
    // the arrows with the most crossings, each end moved to each other side
    let worst: Vec<String> = f["worst"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str().map(String::from))
        .collect();
    ops.extend(trial.moves(&worst));
    for a in arrows.iter().filter(|a| !trial.pinned(a)) {
        for from in SIDES {
            for to in SIDES {
                ops.push(json!({"op":"repoint","id":a,"from_side":from,"to_side":to,"soft":true}));
            }
        }
    }
    let named = f["fix"].as_str().unwrap_or_default();
    let (head, tail) = named
        .split_once("; move a shape or repoint an end")
        .unwrap_or((named.split("; move a shape").next().unwrap_or_default(), ""));
    let why = format!("{head}{tail}");
    let all = ops.len() <= MAX_CROSS_TRIED;
    ops.truncate(MAX_CROSS_TRIED);
    let line = match trial.with_budget(MAX_CROSS_TRIED, |t| t.pick(&f["lint"], &f["id"], &ops)) {
        Tried::Fix(op, n) => format!("{why}: {op} (re-routes {n} arrows)"),
        Tried::NoneClears if all && !arrows.is_empty() => {
            let tried: Vec<String> = trial.why.iter().take(6).cloned().collect();
            format!(
                "{why}; no single op removes a crossing, refused: {}; move a shape",
                tried.join("; ")
            )
        }
        _ => format!("{why}; no op tried removes a crossing: move a shape"),
    };
    f["fix"] = Value::String(line);
}

/// [`lint_with`] as it is shown to a caller: a `jog` line keeps one op, and only one that
/// [`Trial`] accepted.
pub fn printed(items: &[Value], max: usize, page_lines: bool) -> Vec<Value> {
    let mut out = lint_with(items, max, page_lines);
    try_ops(&mut out, &mut Trial::new(items, page_lines));
    no_gate(&mut out);
    out
}

/// Every fault in `list` ends with a fix line, and none points at ops "above" unless an op is
/// printed above it (A-270 r9 151).
fn no_gate(list: &mut [Value]) {
    let mut seen_op = false;
    for f in list.iter_mut() {
        let fix = f["fix"].as_str().unwrap_or_default().to_string();
        let mut line = fix.clone();
        if line.trim().is_empty() {
            line = format!(
                "no op for {}: move or resize the shapes it names",
                f["lint"].as_str().unwrap_or("this")
            );
        } else if !seen_op {
            for gate in [
                "fix the faults above first, then lint again",
                "apply the ops above, then lint again",
            ] {
                line = line.replace(gate, "no op clears this yet: move the shapes it names");
            }
        }
        seen_op |= line.contains("{\"op\"");
        if line != fix {
            f["fix"] = Value::String(line);
        }
    }
}

/// One page of the fault list (A-270 r8 131): every fault is reachable. `kinds` and `ids` keep
/// only those faults; entries that carry a printed op come first; `from` and `max` cut the page.
/// Gives `(entries, total, next)`: `total` counts the faults after the filter, `next` is the
/// `from` of the next page, or `None` when the page reaches the end.
pub fn printed_page(
    items: &[Value],
    page_lines: bool,
    kinds: Option<&[&str]>,
    ids: Option<&[&str]>,
    from: usize,
    max: usize,
    memo: &mut std::collections::HashMap<String, Value>,
) -> (Vec<Value>, usize, Option<usize>) {
    let mut all = lint_with(items, usize::MAX, page_lines);
    all.retain(|f| {
        kinds.is_none_or(|k| f["lint"].as_str().is_some_and(|l| k.contains(&l)))
            && ids.is_none_or(|want| {
                let has = |v: &Value| v.as_str().is_some_and(|s| want.contains(&s));
                has(&f["id"]) || f["ids"].as_array().is_some_and(|a| a.iter().any(has))
            })
    });
    let with_op = |f: &Value| f["fix"].as_str().is_some_and(|x| x.contains("{\"op\""));
    // the crossings summary first, then the faults with an op, then the rest
    all.sort_by_key(|f| match (f["lint"] == "crossings", with_op(f)) {
        (true, _) => 0,
        (_, true) => 1,
        _ => 2,
    });
    let first = all;
    let total = first.len();
    let start = from.min(total);
    let end = start.saturating_add(max).min(total);
    let mut page: Vec<Value> = first[start..end].to_vec();
    let mut trial = Trial::new(items, page_lines);
    trial.prior = memo.clone();
    try_ops(&mut page, &mut trial);
    no_gate(&mut page);
    for f in &page {
        if let Some(op) = first_op(f["fix"].as_str().unwrap_or_default()) {
            memo.insert(fault_key(f), op);
        }
    }
    (page, total, (end < total).then_some(end))
}

/// The fault lines that carry an op, in the order printed: each op is tried on the board the
/// ones before it leave. A `jog` prints its own ops; `crossings` gets one end of one of its worst
/// arrows moved to another side, or says why each try was refused.
/// The key under which a fault's last printed op is remembered.
fn fault_key(f: &Value) -> String {
    format!("{}\u{1}{}", f["lint"], f["id"])
}

/// The first op in a fix line.
fn first_op(fix: &str) -> Option<Value> {
    let at = fix.find("{\"op\"")?;
    serde_json::Deserializer::from_str(&fix[at..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// `ops` with the op printed for `f` last time first, so that the same geometry gives the same text.
fn prior_first(f: &Value, trial: &Trial, ops: &mut Vec<Value>) {
    if let Some(p) = trial.prior.get(&fault_key(f)) {
        ops.retain(|o| o != p);
        ops.insert(0, p.clone());
    }
}

fn try_ops(faults: &mut [Value], trial: &mut Trial) {
    for f in faults.iter_mut() {
        let fix = f["fix"].as_str().unwrap_or_default().to_string();
        if f["lint"] == "crossings" {
            uncross(f, trial);
            continue;
        }
        if matches!(
            f["lint"].as_str(),
            Some("label_overlap" | "label_clip" | "label_detached" | "label_ambiguous")
        ) {
            label_fix(f, trial);
            continue;
        }
        if f["lint"] != "jog" && f["lint"] != "group_gap" {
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
        let mut ops: Vec<Value> = ops.into_iter().map(|(_, op)| op).collect();
        if f["lint"] == "jog" {
            ops.push(json!({"op":"reroute","ids":[f["id"]]}));
        }
        prior_first(f, trial, &mut ops);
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

/// The places along its arrow a label is tried at, best first (A-270 r8 139).
const LABEL_SPOTS: [f64; 5] = [0.5, 0.3, 0.7, 0.2, 0.8];

/// A label fault's fix: the first `label_t` that clears it without a new fault, or the line
/// `no clear spot` when none of the spots does.
fn label_fix(f: &mut Value, trial: &mut Trial) {
    let mut ops: Vec<Value> = LABEL_SPOTS
        .iter()
        .map(|t| json!({"op":"set_style","id":f["id"],"label_t":t}))
        .collect();
    prior_first(f, trial, &mut ops);
    f["fix"] = Value::String(match trial.pick(&f["lint"], &f["id"], &ops) {
        Tried::Fix(op, _) => format!("move the label: {op}"),
        Tried::NoneClears => format!(
            "no clear spot within {} tries along the arrow: shorten the label, or move its shapes",
            LABEL_SPOTS.len()
        ),
        Tried::Later => "no clear spot found yet: apply the ops above, then lint again".to_string(),
    });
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

/// The width of `s` in em as a real sans draws it, by class of glyph. Labels are laid out at
/// 0.55 em a character, which capitals, `m`, `W` and CJK exceed.
fn drawn_em(s: &str) -> f64 {
    s.chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.26,
            ' ' | 'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '-' | 'I' | '/' => 0.34,
            'M' | 'W' | '@' | '%' => 0.9,
            'm' | 'w' => 0.82,
            'A'..='Z' => 0.68,
            c if c >= '\u{2e80}' => 1.0,
            _ => 0.56,
        })
        .sum()
}

/// Whether a box's label, its lines at `size` px as drawn, is wider than the box itself.
fn wider_than_shape(it: &Item, p: &wb_page::label::Placed) -> bool {
    let Some(Shape::Box { .. }) = &it.sh else {
        return false;
    };
    let Some(b) = wb_page::shape::norm_box(&it.pts) else {
        return false;
    };
    let width = (b[2] - b[0]) * BW;
    let bold = if it.st.b { 1.06 } else { 1.0 };
    p.lines
        .iter()
        .any(|l| drawn_em(&l.0) * p.size * bold > width + 1.0)
}

/// As [`lint`]; `page_lines` says whether to report `crosses_page_line` (a board that is never
/// printed has no use for it, so a board reports it only when asked).
pub fn lint_with(items: &[Value], max: usize, page_lines: bool) -> Vec<Value> {
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !drawn_apart(v))
        .filter_map(Item::from_value)
        .collect();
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
    let mut outlines: Vec<([f64; 4], String, f64)> = Vec::new();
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
                // half the stroke: the border is that much wider than the outline
                outlines.push((b.map(|v| v * BW), name.clone(), it.w * BW / 2.0));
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
            if p.over || wider_than_shape(it, &p) {
                out.push(json!({"lint":"label_overflow","id":id,"label":it.st.l,
                    "fix":"the text is wider than its shape: shorten it, widen the shape, or lower label_max_width's pressure"}));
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
                for (r, name, half) in &outlines {
                    let grown = [r[0] - half, r[1] - half, r[2] + half, r[3] + half];
                    let inside = b[0] >= r[0] + half
                        && b[1] >= r[1] + half
                        && b[2] <= r[2] - half
                        && b[3] <= r[3] - half;
                    let what = format!("frame border {name}");
                    if meets(&grown) && !inside && !on.contains(&what) {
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
                for (r, name, _) in &outlines {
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
                    if own.contains(&Some(name.as_str())) {
                        // A-270 r9 147: a run through the inside of its own end shape, well past
                        // the border it starts or ends on, is the arrow crossing its own box
                        if nd.kind == BoxKind::Rect {
                            let b = nd.bb.map(|v| v * BW);
                            let r = [
                                b[0] + OWN_INSET,
                                b[1] + OWN_INSET,
                                b[2] - OWN_INSET,
                                b[3] - OWN_INSET,
                            ];
                            if r[0] < r[2]
                                && r[1] < r[3]
                                && route.windows(2).any(|w| seg_meets_rect(w[0], w[1], &r))
                            {
                                out.push(json!({"lint":"arrow_crosses_shape","id":id,"shape":name,"own":true}));
                            }
                        }
                        continue;
                    }
                    if nd.kind == BoxKind::Frame {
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
                        let b = t.bounds;
                        let inner = [b[0] + 2.0, b[1] + 2.0, b[2] - 2.0, b[3] - 2.0];
                        for line in &its {
                            if !matches!(line.sh, Some(Shape::Line { .. })) {
                                continue;
                            }
                            let Some(s) = scene.seg(&line.id) else {
                                continue;
                            };
                            let route = s.route(BW);
                            if route.windows(2).any(|w| seg_meets_rect(w[0], w[1], &inner)) {
                                out.push(json!({"lint":"frame_title_covered","id":id,
                                    "with":named(line),"title":it.st.l}));
                            }
                        }
                    }
                }
                // a shape's outline over a free line or free text (a wrapped box grown onto them)
                if *kind != BoxKind::Frame {
                    let r = b.map(|v| v * BW);
                    let inner = [r[0] + 2.0, r[1] + 2.0, r[2] - 2.0, r[3] - 2.0];
                    let mut over: Vec<String> = Vec::new();
                    // how far the free items must drop to sit under the outline (None: one is not below)
                    let mut drop: Option<f64> = Some(0.0);
                    let mut under = |top: f64, bot: f64| {
                        let mid = (top + bot) / 2.0;
                        let d = b[3] - top + 0.01;
                        drop = drop.and_then(|m| (mid > (b[1] + b[3]) / 2.0).then(|| m.max(d)));
                    };
                    for o in &its {
                        match &o.sh {
                            Some(Shape::Line {
                                a: None, b: None, ..
                            }) => {
                                let Some(s) = scene.seg(&o.id) else {
                                    continue;
                                };
                                let route = s.route(BW);
                                let held = route.iter().all(|p| {
                                    p.0 >= inner[0]
                                        && p.0 <= inner[2]
                                        && p.1 >= inner[1]
                                        && p.1 <= inner[3]
                                });
                                if !held && route.windows(2).any(|w| seg_meets_rect(w[0], w[1], &r))
                                {
                                    let ys = route.iter().map(|p| p.1 / BW);
                                    under(
                                        ys.clone().fold(f64::MAX, f64::min),
                                        ys.fold(f64::MIN, f64::max),
                                    );
                                    over.push(named(o));
                                }
                            }
                            None => {
                                let Some(t) = &o.txt else { continue };
                                let tb = wb_page::geom::bbox(
                                    &o.pts,
                                    o.w,
                                    Some(t),
                                    wb_page::label::approx_width,
                                )
                                .map(|v| v * BW);
                                let meets =
                                    tb[0] < r[2] && r[0] < tb[2] && tb[1] < r[3] && r[1] < tb[3];
                                let held = tb[0] >= inner[0]
                                    && tb[2] <= inner[2]
                                    && tb[1] >= inner[1]
                                    && tb[3] <= inner[3];
                                if meets && !held {
                                    under(tb[1] / BW, tb[3] / BW);
                                    over.push(named(o));
                                }
                            }
                            _ => {}
                        }
                    }
                    if !over.is_empty() {
                        let fix = match drop {
                            Some(d) if d > 0.0 => format!(
                                "the outline crosses {} free item(s): {{\"op\":\"move\",\"ids\":{},\"dy\":{}}}",
                                over.len(),
                                json!(over),
                                (d * 1000.0).ceil() / 1000.0
                            ),
                            _ => "the outline crosses a free line or free text: move or resize the shape, or the line or text".into(),
                        };
                        out.push(json!({"lint":"shape_over_free","id":id,"count":over.len(),
                            "with":over,"fix":fix}));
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
    // weak contrast, strokes included; what is already `text_invisible` is not said twice
    let weak: Vec<Value> = crate::readability::contrast_faults(items)
        .into_iter()
        .filter(|f| {
            !out.iter()
                .any(|g| g["lint"] == "text_invisible" && g["id"] == f["id"])
        })
        .collect();
    out.extend(weak);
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
    name_frames(&its, &scene, &names, &mut out);
    out
}

/// A fault about a frame names it by its title as well (A-270 r8 136): `title` on the fault, and
/// `frame` on an `arrow_through_frame` reads `name ("title")`.
fn name_frames(
    its: &[Item],
    scene: &Scene,
    names: &std::collections::HashMap<String, String>,
    out: &mut [Value],
) {
    let mut titles: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for i in its {
        let name = names.get(&i.id).cloned().unwrap_or_else(|| i.id.clone());
        let framed = scene
            .nodes
            .get(&name)
            .is_some_and(|n| n.kind == BoxKind::Frame);
        if let (true, Some(l)) = (framed, i.st.l.as_deref().map(str::trim)) {
            if !l.is_empty() {
                titles.insert(i.id.clone(), l.to_string());
                titles.insert(name, l.to_string());
            }
        }
    }
    if titles.is_empty() {
        return;
    }
    for f in out.iter_mut() {
        if f["lint"] == "arrow_through_frame" {
            if let Some(t) = f["frame"].as_str().and_then(|n| titles.get(n)) {
                f["frame"] =
                    Value::String(format!("{} (\"{t}\")", f["frame"].as_str().unwrap_or("")));
            }
        } else if let Some(t) = f["id"].as_str().and_then(|n| titles.get(n)) {
            f["title"] = Value::String(t.clone());
        }
    }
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

const HEADLINE: [&str; 4] = [
    "arrow_crosses_shape",
    "arrow_through_frame",
    "label_overlap",
    "label_overflow",
];

/// Fault counts for the whole board: `{total, counts:{kind:n}, ids:{kind:[id]}, crossings}`. The
/// counts are not capped, and the
/// `crossings` count and the capped note are not faults, so they are not in `total`.
pub fn quality(items: &[Value], page_lines: bool) -> Value {
    let all = lint_with(items, usize::MAX, page_lines);
    let mut counts = serde_json::Map::new();
    // the faults a reader looks for first are listed even when there are none
    for k in HEADLINE {
        counts.insert(k.to_string(), json!(0));
    }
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
    // the one verdict: no fault and no advice
    q["clean"] = json!(total == 0 && advice.is_empty());
    if !advice.is_empty() {
        q["readability"] = grouped(items, &all, page_lines, advice);
    }
    q
}

/// Entries of one kind with the same fix line become one, with their ids (50 at most).
fn one_per_fix(all: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut at = std::collections::HashMap::new();
    for f in all {
        let key = (f["lint"].to_string(), f["fix"].to_string());
        let Some(&i) = at.get(&key) else {
            at.insert(key, out.len());
            out.push(f);
            continue;
        };
        let e: &mut Value = &mut out[i];
        if e.get("ids").is_none() {
            e["ids"] = json!([e["id"]]);
        }
        if let Some(a) = e["ids"].as_array_mut() {
            if a.len() < MAX_QUALITY_IDS && !a.contains(&f["id"]) {
                a.push(f["id"].clone());
            }
        }
    }
    out
}

/// Readability advice as `{total, counts, faults}`; advice is apart from the fault total.
fn grouped(items: &[Value], all: &[Value], page_lines: bool, advice: Vec<Value>) -> Value {
    let mut advice = one_per_fix(advice);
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

/// `route` (board px) without the points it passes all but straight through, a step of under
/// half a pixel included: a crossing at one of those is inside a run, not at the end of two.
fn without_passes(route: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(route.len());
    for p in route {
        if let [.., a, b] = out[..] {
            let (u, v) = ((b.0 - a.0, b.1 - a.1), (p.0 - b.0, p.1 - b.1));
            let off = (u.0 * v.1 - u.1 * v.0).abs();
            if off <= 0.5 * (p.0 - a.0).hypot(p.1 - a.1) && u.0 * v.0 + u.1 * v.1 >= 0.0 {
                out.pop();
            }
        }
        out.push(p);
    }
    out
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
        .filter_map(|i| scene.seg(&i.id).map(|s| (i, without_passes(s.route(BW)))))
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

    #[test]
    fn one_line_for_each_distinct_fix() {
        let e = |id: &str, fix: &str| json!({"lint":"x","id":id,"fix":fix});
        let out = one_per_fix(vec![e("a", "f"), e("b", "f"), e("c", "g")]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["ids"], json!(["a", "b"]));
    }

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
    fn a_shape_outline_over_a_free_line_or_free_text_is_shape_over_free() {
        let key = shape("key", "key", "rect", [0.1, 0.1, 0.4, 0.2], Some("Key"));
        let line = |y: f64| {
            json!({"id":"s1","l":1,"q":2,"c":"#1f2937","w":0.003,
                "pts":[0.12,y,0.5,0.35,y,0.5],"sh":{"k":"line","h":"none"}})
        };
        let count = |items: &[Value]| {
            lint(items, 50)
                .iter()
                .find(|x| x["lint"] == "shape_over_free")
                .map(|x| x["count"].as_u64().unwrap())
        };
        // the line sits on the bottom outline: flagged; below the box: clean
        assert_eq!(count(&[key.clone(), line(0.2)]), Some(1));
        // and the fix is a move of what is under the outline, by enough to clear it
        let f = lint(&[key.clone(), line(0.2)], 50)
            .into_iter()
            .find(|x| x["lint"] == "shape_over_free")
            .unwrap();
        let fix = f["fix"].as_str().unwrap();
        assert!(
            fix.contains("\"op\":\"move\"") && fix.contains("\"dy\":0.01"),
            "{fix}"
        );
        assert_eq!(count(&[key.clone(), line(0.25)]), None);
        // inside the box it is the box's own business
        assert_eq!(count(&[key, line(0.15)]), None);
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
