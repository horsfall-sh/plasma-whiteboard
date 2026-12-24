//! Readability advice (A-281): what makes a diagram hard to follow although nothing in it is
//! broken. Every entry is advice. It never refuses a write, never caps how big a diagram may
//! be and is not counted in the `quality` total.
//!
//! Each entry is `{"lint": kind, "id": item, "fix": line}`: `crossing_angle`, `detour`,
//! `bends`, `frame_size`, `colour`, `flow`, `mixed_edge_style`, `decoration`,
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
/// The empty width or height (board px) a frame may keep before it counts as oversize.
const SPARE: f64 = 200.0;
/// The most fix ops one [`Trial`] tries (each is a whole edit).
const MAX_TRIED: usize = 12;
/// The most ops a `crossings` fault tries.
const MAX_TRIED_X: usize = 16;
/// The tries the label faults may use, kept apart from the others (A-270 r8 139).
const MAX_TRIED_L: usize = 30;
/// A frame with more shapes than this, or a frameless board with more than `MAX_LOOSE`.
const MAX_IN_FRAME: usize = 7;
const MAX_LOOSE: usize = 20;
const MAX_FILLS: usize = 5;
/// The name of a shape in a diagram's colour key starts with this (`wb_diagram` `colours`).
pub(crate) const KEY_PREFIX: &str = "colourkey-";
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

/// Advice whose fix is an edit op: `_why` and `_ops` (best first) are for `checked`.
fn op_advice(lint: &str, id: &str, why: String, ops: Vec<Value>, after: &str) -> Value {
    let fix = match ops.first() {
        Some(op) => format!("{why}: {op}{after}"),
        None => format!("{why}{after}"),
    };
    json!({"lint":lint,"id":id,"fix":fix,"_why":why,"_ops":ops})
}

/// An id prefix no item on the board was made with, so ops applied one after another never
/// give two items the same stroke id.
pub(crate) fn nonce(items: &[Value], tag: char) -> String {
    let next = items
        .iter()
        .filter_map(|v| {
            v["id"]
                .as_str()?
                .strip_prefix(tag)?
                .split_once('x')?
                .0
                .parse()
                .ok()
        })
        .max()
        .map_or(0, |n: u64| n + 1);
    format!("{tag}{next}x")
}

/// The board as it would be after `op`, if the op changes anything.
pub(crate) fn applied(items: &[Value], op: &Value) -> Option<Vec<Value>> {
    let stored: Vec<crate::edit::Item> = items
        .iter()
        .filter_map(|v| {
            Some(crate::edit::Item {
                id: v.get("id")?.as_str()?.to_string(),
                json: v.to_string(),
            })
        })
        .collect();
    let ops = if op.is_array() {
        op.clone()
    } else {
        json!([op])
    };
    let p = crate::edit::plan(&stored, &ops, &nonce(items, 'v'), &Default::default(), true).ok()?;
    let mut after: Vec<Value> = items
        .iter()
        .filter(|v| {
            v.get("id")
                .and_then(Value::as_str)
                .is_none_or(|id| !p.undo.iter().any(|u| u == id))
        })
        .cloned()
        .collect();
    after.extend(p.frames);
    Some(after)
}

/// How many times each fault (lint, id) is on a board, and its crossings.
struct Tally {
    faults: HashMap<(String, String), usize>,
    crossings: u64,
}

fn key(lint: &Value, id: &Value) -> (String, String) {
    (
        lint.as_str().unwrap_or_default().to_string(),
        id.to_string(),
    )
}

fn tally(items: &[Value], page_lines: bool) -> Tally {
    let mut t = Tally {
        faults: HashMap::new(),
        crossings: 0,
    };
    let faults = crate::lint::lint_with(items, usize::MAX, page_lines);
    for f in faults.into_iter().chain(readability(items)) {
        match f["lint"].as_str() {
            Some("crossings") => t.crossings = f["count"].as_u64().unwrap_or(0),
            Some("pair_lints_capped") => {}
            _ => *t.faults.entry(key(&f["lint"], &f["id"])).or_default() += 1,
        }
    }
    t
}

/// What [`Trial::pick`] found for one fault.
pub(crate) enum Tried {
    /// The op to print, and how many arrows it re-routes.
    Fix(Value, usize),
    NoneClears,
    Later,
}

/// Fix ops are tried on a copy of the board before they are printed, on the routes they really
/// give. An op is kept only if it clears its own fault (for `crossings`, lowers the count), no
/// item gets a kind of fault it did not have, and neither the faults nor the crossings rise in
/// total. Kept ops stack, so pasting all of them in order does what was tried,
/// and no arrow is given two.
pub(crate) struct Trial {
    board: Vec<Value>,
    now: Option<Tally>,
    used: HashSet<String>,
    page_lines: bool,
    left: usize,
    /// The tries a `crossings` fault may use, kept apart so the other faults cannot spend them.
    left_x: usize,
    /// The tries a label fault may use.
    left_l: usize,
    /// Why each op of the last `pick` was refused.
    pub(crate) why: Vec<String>,
    /// The op printed for each fault last time (`lint::fault_key`), tried first.
    pub(crate) prior: HashMap<String, Value>,
}

impl Trial {
    pub(crate) fn new(items: &[Value], page_lines: bool) -> Trial {
        Trial {
            board: items.to_vec(),
            now: None,
            used: HashSet::new(),
            page_lines,
            left: MAX_TRIED,
            left_x: MAX_TRIED_X,
            left_l: MAX_TRIED_L,
            why: Vec::new(),
            prior: HashMap::new(),
        }
    }

    /// Whether no accepted op has taken the item `id` yet.
    pub(crate) fn free(&self, id: &str) -> bool {
        !self.used.contains(id)
    }

    /// Whether the caller pinned a side of the arrow `name`.
    pub(crate) fn pinned(&self, name: &str) -> bool {
        self.board.iter().any(|v| {
            (v["id"] == name || v["sh"]["rf"] == name || v["st"]["rf"] == name)
                && ["a", "b"].iter().any(|k| {
                    v["sh"][k]["p"]
                        .as_u64()
                        .is_some_and(|p| caller_pin(u8::try_from(p).unwrap_or(0)))
                })
        })
    }

    /// `f` with `n` crossing tries of its own, leaving the shared ones as they were.
    pub(crate) fn with_budget<T>(&mut self, n: usize, f: impl FnOnce(&mut Trial) -> T) -> T {
        let left = std::mem::replace(&mut self.left_x, n);
        let out = f(self);
        self.left_x = left;
        out
    }

    /// The side moves of the named arrows on the board as the fixes so far leave it.
    pub(crate) fn moves(&self, names: &[String]) -> Vec<Value> {
        side_moves(&self.board, names)
    }

    /// The first of `ops` that may be printed for the fault `lint` on `id`.
    pub(crate) fn pick(&mut self, lint: &Value, id: &Value, ops: &[Value]) -> Tried {
        let fault = key(lint, id);
        let crossing = fault.0 == "crossings";
        let label = matches!(
            fault.0.as_str(),
            "label_overlap" | "label_clip" | "label_detached" | "label_ambiguous"
        );
        self.why.clear();
        for op in ops {
            let mut ids: Vec<&str> = id.as_str().into_iter().collect();
            ids.extend(op["id"].as_str());
            ids.extend(
                op["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            let left = if crossing {
                self.left_x
            } else if label {
                self.left_l
            } else {
                self.left
            };
            if left == 0 {
                return Tried::Later;
            }
            if ids.iter().any(|i| self.used.contains(*i)) {
                if crossing {
                    continue;
                }
                return Tried::Later;
            }
            if crossing {
                self.left_x -= 1;
            } else if label {
                self.left_l -= 1;
            } else {
                self.left -= 1;
            }
            let Some(after) = applied(&self.board, op) else {
                continue;
            };
            let now = self
                .now
                .get_or_insert_with(|| tally(&self.board, self.page_lines));
            let had = now.faults.get(&fault).copied().unwrap_or(0);
            if had == 0 && !crossing {
                return Tried::Later;
            }
            let then = tally(&after, self.page_lines);
            let new = then.faults.keys().find(|k| !now.faults.contains_key(*k));
            let total = (
                then.faults.values().sum::<usize>(),
                now.faults.values().sum::<usize>(),
            );
            let cleared = if crossing {
                then.crossings < now.crossings
            } else {
                then.faults.get(&fault).copied().unwrap_or(0) < had
            };
            let refusal = if !cleared {
                Some(if crossing {
                    format!("crossings stay {} -> {}", now.crossings, then.crossings)
                } else {
                    "its own fault stays".to_string()
                })
            } else if let Some(k) = new {
                Some(format!("adds {} on {}", k.0, k.1))
            } else if total.0 > total.1 {
                Some(format!("faults rise {} -> {}", total.1, total.0))
            } else if then.crossings > now.crossings {
                Some(format!(
                    "crossings rise {} -> {}",
                    now.crossings, then.crossings
                ))
            } else {
                None
            };
            if let Some(r) = refusal {
                self.why.push(format!("{}: {r}", describe(op)));
                continue;
            }
            let moved = rerouted(&self.board, &after);
            self.used.extend(ids.iter().map(|i| i.to_string()));
            self.board = after;
            self.now = Some(then);
            return Tried::Fix(op.clone(), moved);
        }
        Tried::NoneClears
    }
}

/// An op in a few words, for the reason it was refused.
fn describe(op: &Value) -> String {
    let id = op["id"]
        .as_str()
        .or_else(|| op["ids"][0].as_str())
        .unwrap_or("?");
    let side = |k: &str| {
        op[k]
            .as_str()
            .map(|s| format!(" {k} {s}"))
            .unwrap_or_default()
    };
    format!("{id}{}{}", side("from_side"), side("to_side"))
}

/// How many arrows have another route on `after` than on `before`.
fn rerouted(before: &[Value], after: &[Value]) -> usize {
    after
        .iter()
        .filter(|v| v["sh"]["k"] == "line")
        .filter(|v| {
            !before
                .iter()
                .any(|b| b["id"] == v["id"] && b["pts"] == v["pts"] && b["sh"] == v["sh"])
        })
        .count()
}

/// For each of the arrows named, a `repoint` that puts one end on each other side of its shape.
/// An end the caller pinned stays where it is.
pub fn side_moves(items: &[Value], names: &[String]) -> Vec<Value> {
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !crate::ribbon::is_ribbon_line(v))
        .filter_map(Item::from_value)
        .collect();
    let scene = Scene::build(its.iter(), |_| false);
    let rf: HashMap<String, String> = its
        .iter()
        .map(|i| {
            (
                i.id.clone(),
                i.st.rf.clone().unwrap_or_else(|| i.id.clone()),
            )
        })
        .collect();
    let lines = arrows(&its, &scene, &rf);
    let mut per: Vec<Vec<Value>> = Vec::new();
    for name in names {
        let Some(a) = lines.iter().find(|a| &a.name == name) else {
            continue;
        };
        let mut out = Vec::new();
        for (k, key) in ["from_side", "to_side"].into_iter().enumerate() {
            let Some(end) = a.ends[k] else {
                continue;
            };
            if caller_pin(end.pin) {
                continue;
            }
            for (s, side) in SIDES.iter().enumerate() {
                if s != usize::from(end.s) {
                    out.push(json!({"op":"repoint","id":a.name,"soft":true,key:side}));
                }
            }
        }
        per.push(out);
    }
    // one move of each arrow in turn, so a short try budget reaches every worst arrow
    let mut out = Vec::new();
    for i in 0..per.iter().map(Vec::len).max().unwrap_or(0) {
        out.extend(per.iter().filter_map(|v| v.get(i).cloned()));
    }
    out
}

/// Try each advice op with `trial` before it is printed; with none left the advice says why.
pub(crate) fn checked(trial: &mut Trial, mut list: Vec<Value>) -> Vec<Value> {
    for f in &mut list {
        let Some(o) = f.as_object_mut() else {
            continue;
        };
        let (Some(why), Some(ops)) = (o.remove("_why"), o.remove("_ops")) else {
            continue;
        };
        let why = why.as_str().unwrap_or_default();
        let mut ops = ops.as_array().cloned().unwrap_or_default();
        if o["lint"] == "bends" || o["lint"] == "detour" {
            ops.push(json!({"op":"reroute","ids":[o["id"]]}));
        }
        let fix = match trial.pick(&o["lint"], &o["id"], &ops) {
            Tried::Fix(op, n) => format!("{why}: {op} (re-routes {n} arrows)"),
            Tried::NoneClears => {
                format!("{why}: no op clears this without new trouble: move the shapes")
            }
            Tried::Later => format!("{why}: fix the faults above first, then lint again"),
        };
        o.insert("fix".into(), Value::String(fix));
    }
    list
}

/// The id an agent knows each item by: its stable reference, else its stroke id.
fn names_of(its: &[Item]) -> HashMap<String, String> {
    its.iter()
        .map(|i| {
            (
                i.id.clone(),
                i.st.rf.clone().unwrap_or_else(|| i.id.clone()),
            )
        })
        .collect()
}

fn boxes_of<'a>(its: &'a [Item], names: &HashMap<String, String>) -> Vec<Bx<'a>> {
    its.iter()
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
        .collect()
}

/// The `contrast` entries. They are faults, not advice: `lint` lists and counts them.
pub(crate) fn contrast_faults(items: &[Value]) -> Vec<Value> {
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !crate::ribbon::is_ribbon_line(v))
        .filter_map(Item::from_value)
        .collect();
    let names = names_of(&its);
    let mut out = Vec::new();
    contrast(&its, &boxes_of(&its, &names), &names, &mut out);
    out
}

/// Every readability entry for `items` (stored item JSON).
pub fn readability(items: &[Value]) -> Vec<Value> {
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !crate::ribbon::is_ribbon_line(v))
        .filter_map(Item::from_value)
        .collect();
    let scene = Scene::build(its.iter(), |_| false);
    let names = names_of(&its);
    let boxes = boxes_of(&its, &names);
    let mut lines = arrows(&its, &scene, &names);
    let mut out = Vec::new();
    decoration(&boxes, &mut out);
    frames(&boxes, &mut out);
    fills(&its, &boxes, &mut out);
    label_style(&boxes, &mut out);
    alignment(&boxes, &mut out);
    edge_style(&lines, &mut out);
    flow(&boxes, &lines, &mut out);
    flow_layout(&boxes, &lines, &mut out);
    flow_backward(&boxes, &lines, &mut out);
    lines.truncate(MAX_PAIRS);
    crossing_angle(&lines, &mut out);
    paths(&boxes, &lines, &mut out);
    out
}

/// One line per fix, not one per pair: the arrows that are not elbows share one op (50 ids at
/// most), and pairs already square-routed, which no restyle can help, share one line.
fn crossing_angle(lines: &[Arrow], out: &mut Vec<Value>) {
    let mut restyle: Vec<&str> = Vec::new();
    let mut stuck: Vec<(&str, &str)> = Vec::new();
    for (x, a) in lines.iter().enumerate() {
        for b in &lines[x + 1..] {
            let shallow = a.route.windows(2).any(|p| {
                b.route.windows(2).any(|q| {
                    if !crosses(p, q) {
                        return false;
                    }
                    let (u, v) = (
                        (p[1].0 - p[0].0, p[1].1 - p[0].1),
                        (q[1].0 - q[0].0, q[1].1 - q[0].1),
                    );
                    let cos = (u.0 * v.0 + u.1 * v.1).abs() / (u.0.hypot(u.1) * v.0.hypot(v.1));
                    cos.min(1.0).acos().to_degrees() < MIN_ANGLE
                })
            });
            if !shallow {
                continue;
            }
            let mut square = true;
            for l in [a, b] {
                if l.item.st.rt != Some(RouteKind::Elbow) {
                    square = false;
                    if !restyle.contains(&l.name.as_str()) {
                        restyle.push(&l.name);
                    }
                }
            }
            if square {
                stuck.push((&a.name, &b.name));
            }
        }
    }
    for ids in restyle.chunks(50) {
        let mut e = op_advice(
            "crossing_angle",
            ids[0],
            format!("arrows cross at under {MIN_ANGLE:.0} degrees"),
            vec![json!({"op":"set_style","ids":ids,"route":"elbow"})],
            " crosses square",
        );
        e["ids"] = json!(ids);
        out.push(e);
    }
    if !stuck.is_empty() {
        let named: Vec<String> = stuck
            .iter()
            .take(10)
            .map(|(a, b)| format!("{a} x {b}"))
            .collect();
        let mut e = advice(
            "crossing_angle",
            stuck[0].0,
            format!(
                "{} pairs of elbow arrows cross at a shallow angle ({}): move a shape so they do not cross",
                stuck.len(),
                named.join(", ")
            ),
        );
        e["pairs"] = json!(stuck.len());
        out.push(e);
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

/// The sides (`from`, `to`) of the straight or one-bend paths between two shapes that keep off
/// every other shape, best first.
fn simpler(boxes: &[Bx], a: &Bx, b: &Bx) -> Vec<(&'static str, &'static str)> {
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
    let mut out = Vec::new();
    // straight: the shapes face each other with room to run level or plumb
    let (lo, hi) = (a.r[1].max(b.r[1]), a.r[3].min(b.r[3]));
    if hi - lo > 8.0 && (a.r[2] < b.r[0] || b.r[2] < a.r[0]) {
        let y = (lo + hi) / 2.0;
        if clear((ca.0, y), (cb.0, y)) {
            out.push((across(east), across(!east)));
        }
    }
    let (lo, hi) = (a.r[0].max(b.r[0]), a.r[2].min(b.r[2]));
    if hi - lo > 8.0 && (a.r[3] < b.r[1] || b.r[3] < a.r[1]) {
        let x = (lo + hi) / 2.0;
        if clear((x, ca.1), (x, cb.1)) {
            out.push((down(south), down(!south)));
        }
    }
    // one bend: level out of `a` and plumb into `b`, or the other way round
    let level_first = (cb.0, ca.1);
    if !inside(&a.r, level_first)
        && !inside(&b.r, level_first)
        && clear(ca, level_first)
        && clear(level_first, cb)
    {
        out.push((across(east), down(!south)));
    }
    let plumb_first = (ca.0, cb.1);
    if !inside(&a.r, plumb_first)
        && !inside(&b.r, plumb_first)
        && clear(ca, plumb_first)
        && clear(plumb_first, cb)
    {
        out.push((down(south), across(!east)));
    }
    out
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Whether the caller, not a printed fix, pinned an end.
fn caller_pin(pin: u8) -> bool {
    matches!(pin, 1 | 2)
}

/// The `repoint` ops for `sides`. With `keep`, every side the caller pinned stays as it is, and
/// the flag says that a pin ruled one of them out.
fn repoints(a: &Arrow, sides: &[(&str, &str)], keep: bool) -> (Vec<Value>, bool) {
    let mut ops = Vec::new();
    let mut held = false;
    'next: for &(from, to) in sides {
        let mut op = json!({"op":"repoint","id":a.name,"soft":true});
        let mut changes = false;
        for (k, (key, side)) in [("from_side", from), ("to_side", to)]
            .into_iter()
            .enumerate()
        {
            let Some(end) = a.ends[k] else {
                continue 'next;
            };
            let same = SIDES.get(usize::from(end.s)) == Some(&side);
            if keep && caller_pin(end.pin) {
                if !same {
                    held = true;
                    continue 'next;
                }
            } else {
                op[key] = json!(side);
                changes |= !same;
            }
        }
        if changes {
            ops.push(op);
        }
    }
    (ops, held)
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
        let end = |k: usize| a.ends[k].and_then(|n| nodes.get(n.n.as_str()).copied());
        let sides = match (end(0), end(1)) {
            (Some(from), Some(to)) => simpler(boxes, from, to),
            _ => Vec::new(),
        };
        let (repoint, held) = repoints(a, &sides, true);
        let pinned = a.ends.iter().flatten().any(|e| caller_pin(e.pin));
        let unpin = json!({"op":"reroute","ids":[a.name],"unpin":true});
        if length > DETOUR * straight && length - straight > 60.0 {
            let mut why = format!(
                "its path is {:.1} times the straight distance",
                length / straight.max(1.0)
            );
            if pinned {
                why.push_str(" (a side the caller gave is pinned and may be the cause)");
            }
            let mut ops = vec![unpin.clone()];
            ops.extend(repoint.iter().cloned());
            out.push(op_advice(
                "detour",
                &a.name,
                why,
                ops,
                ", or move its two shapes closer",
            ));
        }
        if a.item.st.rt == Some(RouteKind::Lazy) || turns(&a.route) < 2 || sides.is_empty() {
            continue;
        }
        let mut why = format!(
            "it turns {} times where a path with one bend or none is clear",
            turns(&a.route)
        );
        let mut ops = repoint;
        if held && ops.is_empty() {
            why = format!(
                "it turns {} times because of a side the caller pinned: keep it, or change it",
                turns(&a.route)
            );
            ops = repoints(a, &sides, false).0;
            ops.push(unpin);
        }
        if !ops.is_empty() {
            out.push(op_advice("bends", &a.name, why, ops, ""));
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
            let why = format!(
                "{} shapes in one frame: split it into frames of about 4 to {MAX_IN_FRAME}",
                k.len()
            );
            // one op: it cuts the frame along its fewest arrows
            let ops: Vec<Value> =
                vec![json!([{"op":"split_frame","id":boxes[*f].id,"by":"arrows"}])];
            out.push(op_advice("frame_size", &boxes[*f].id, why, ops, ""));
        }
    }
    // a frame far bigger than what it holds reads as empty space
    for (f, k) in &kids {
        let (first, rest) = (&boxes[k[0]].r, &k[1..]);
        let c = rest.iter().fold(*first, |c, &i| {
            let r = &boxes[i].r;
            [
                c[0].min(r[0]),
                c[1].min(r[1]),
                c[2].max(r[2]),
                c[3].max(r[3]),
            ]
        });
        let r = &boxes[*f].r;
        let loose = |i: usize| {
            let (all, held) = (r[i + 2] - r[i], c[i + 2] - c[i]);
            all > 2.0 * held && all - held > SPARE
        };
        if loose(0) || loose(1) {
            let members: Vec<String> = k
                .iter()
                .take(50)
                .map(|&i| format!("\"{}\"", boxes[i].id))
                .collect();
            let id = &boxes[*f].id;
            out.push(advice(
                "frame_size",
                id,
                format!(
                    "over twice the size of what it holds: {{\"op\":\"fit_frame\",\"id\":\"{id}\",\"members\":[{}]}}",
                    members.join(",")
                ),
            ));
        }
    }
    let frames: Vec<usize> = (0..boxes.len())
        .filter(|&i| boxes[i].kind == BoxKind::Frame)
        .collect();
    let loose = boxes.len() - frames.len();
    if frames.is_empty() && loose > MAX_LOOSE {
        let tags = if boxes.iter().any(|b| !b.item.st.g.is_empty()) {
            " (group tags draw none; wb_diagram group_frames: true does)"
        } else {
            ""
        };
        out.push(advice(
            "frame_size",
            &boxes[0].id,
            format!(
                "{loose} shapes and no frames{tags}: group related ones: {{\"op\":\"add_shape\",\"name\":\"group-1\",\"kind\":\"frame\"}} then {{\"op\":\"fit_frame\",\"id\":\"group-1\",\"members\":[related shapes]}}"
            ),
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
                let (ra, rb) = (&boxes[a].r, &boxes[b].r);
                let (p, q) = (centre(ra), centre(rb));
                let more = (usual - between) / BW;
                let (axis, by) = if (q.0 - p.0).abs() >= (q.1 - p.1).abs() {
                    ("dx", more.copysign(q.0 - p.0))
                } else {
                    ("dy", more.copysign(q.1 - p.1))
                };
                // the frame and all it holds move together
                let ids: Vec<String> = std::iter::once(b)
                    .chain((0..boxes.len()).filter(|&i| i != b && inside(rb, centre(&boxes[i].r))))
                    .take(50)
                    .map(|i| format!("\"{}\"", boxes[i].id))
                    .collect();
                out.push(advice(
                    "group_gap",
                    &boxes[a].id,
                    format!(
                        "it is {between:.0} px from frame {} while shapes inside are {usual:.0} px apart: {{\"op\":\"move\",\"ids\":[{}],\"{axis}\":{by:.3}}}",
                        boxes[b].id,
                        ids.join(",")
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

/// Whether a free text on the board speaks of its colours: a key written by hand.
fn speaks_of_colour(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "colour",
        "colours",
        "color",
        "colors",
        "legend",
        "blue",
        "green",
        "amber",
        "red",
        "purple",
        "teal",
        "grey",
        "gray",
        "orange",
        "yellow",
        "sky",
        "vermillion",
    ];
    text.split(|c: char| !c.is_ascii_alphabetic())
        .any(|w| WORDS.iter().any(|k| w.eq_ignore_ascii_case(k)))
}

/// `colour`.
fn fills(its: &[Item], boxes: &[Bx], out: &mut Vec<Value>) {
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for b in boxes {
        if let Some(f) = b.item.st.fc.as_deref() {
            if f != "#ffffff" && !seen.iter().any(|s| s.0 == f) {
                seen.push((f, &b.id));
            }
        }
    }
    let keyed = boxes.iter().any(|b| b.node.starts_with(KEY_PREFIX))
        || its
            .iter()
            .any(|i| i.txt.as_deref().is_some_and(speaks_of_colour));
    if seen.len() > 1 && !keyed {
        out.push(advice(
            "colour",
            seen[1].1,
            format!(
                "{} fill colours and no key says what they mean (fine if every box says its kind in words): give wb_diagram colours: {{meaning: fill}} or add a small key, then lint again",
                seen.len()
            ),
        ));
    }
    if seen.len() > MAX_FILLS {
        out.push(advice(
            "colour",
            seen[MAX_FILLS].1,
            format!(
                "{} fill colours: keep to {MAX_FILLS} or fewer, one for each kind of thing: {{\"op\":\"set_style\",\"ids\":[\"{}\"],\"fill\":\"{}\"}}",
                seen.len(),
                seen[MAX_FILLS].1,
                seen[0].0
            ),
        ));
    }
    for (i, a) in seen.iter().enumerate() {
        if let Some(b) = seen[i + 1..].iter().find(|b| hue_only(a.0, b.0)) {
            out.push(advice(
                "colour",
                b.1,
                format!(
                    "fills {} and {} differ only in hue: make one lighter or darker ({{\"op\":\"set_style\",\"ids\":[\"{}\"],\"fill\":\"light-grey\"}}), or tell them apart by shape or label",
                    a.0, b.0, b.1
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

/// The luminance of the smallest filled shape bigger than `size` that holds `p`; `None` for
/// the bare board.
fn behind(under: &[(Rect, f64)], p: P, size: f64) -> Option<f64> {
    under
        .iter()
        .filter(|u| area(&u.0) > size && inside(&u.0, p))
        .min_by(|a, b| area(&a.0).total_cmp(&area(&b.0)))
        .map(|u| u.1)
}

/// The darker step of `colour`'s own hue when it reads at `need`:1 on `back`, else `ink`.
fn step_or_ink(colour: &str, o: f64, back: f64, need: f64) -> &'static str {
    crate::look::darker(colour)
        .filter(|step| over_white(step.1, o).is_some_and(|l| ratio(l, back) >= need))
        .map_or("ink", |step| step.0)
}

/// `contrast`: text under 4.5:1 (3:1 when large), a line or border under 3:1, against what is
/// behind it. Text under 1.5:1 on its own fill or the board is already the `text_invisible`
/// fault, which does not look further back; one that vanishes into a shape behind it is said here.
fn contrast(its: &[Item], boxes: &[Bx], names: &HashMap<String, String>, out: &mut Vec<Value>) {
    let under: Vec<(Rect, f64)> = boxes
        .iter()
        .filter_map(|b| {
            let o = b.item.st.o.unwrap_or(1.0);
            Some((b.r, over_white(b.item.st.fc.as_deref()?, o)?))
        })
        .collect();
    for it in its {
        let id = &names[&it.id];
        let o = it.st.o.unwrap_or(1.0);
        let text = |fg: &str, bg: f64, far: bool, size: f64, bold: bool, out: &mut Vec<Value>| {
            let need = if size >= 0.024 || (bold && size >= 0.019) {
                3.0
            } else {
                4.5
            };
            let Some(r) = over_white(fg, o).map(|l| ratio(l, bg)) else {
                return;
            };
            let least = if far { 1.0 } else { 1.5 };
            if (least..need).contains(&r) {
                out.push(advice(
                    "contrast",
                    id,
                    format!(
                        "its text is {r:.1}:1 and needs {need}:1: {{\"op\":\"set_style\",\"ids\":[\"{id}\"],\"text_color\":\"{}\"}} (or \"white\" on a dark fill)",
                        step_or_ink(fg, o, bg, need)
                    ),
                ));
            }
        };
        let stroke = |fill: Option<f64>, back: f64, out: &mut Vec<Value>| {
            let Some(l) = over_white(&it.c, o) else {
                return;
            };
            // a shape whose fill already stands out from what is behind it needs no border
            let r = ratio(l, back).max(fill.map_or(1.0, |f| ratio(f, back)));
            if r < 3.0 {
                out.push(advice(
                    "contrast",
                    id,
                    format!(
                        "its line is {r:.1}:1 against what is behind it and needs 3:1: {{\"op\":\"set_style\",\"ids\":[\"{id}\"],\"stroke\":\"{}\"}}",
                        step_or_ink(&it.c, o, back, 3.0)
                    ),
                ));
            }
        };
        let size = it.st.fs.unwrap_or(LABEL_SIZE);
        let labelled = it.st.l.as_deref().is_some_and(|l| !l.trim().is_empty());
        let fg = it.st.tc.as_deref().unwrap_or(&it.c);
        let px = |k: usize| {
            let x = it.pts.get(3 * k)?;
            let y = it.pts.get(3 * k + 1)?;
            Some((x * BW, y * BW))
        };
        match &it.sh {
            Some(Shape::Box { .. }) => {
                let (Some(p), Some(q)) = (px(0), px(1)) else {
                    continue;
                };
                let r = [p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)];
                let back = behind(&under, centre(&r), area(&r));
                let fill = it.st.fc.as_deref().and_then(|f| over_white(f, o));
                if labelled {
                    let far = fill.is_none() && back.is_some();
                    text(fg, fill.or(back).unwrap_or(1.0), far, size, it.st.b, out);
                }
                stroke(fill, back.unwrap_or(1.0), out);
            }
            Some(Shape::Line { .. }) => {
                // only a shape that holds both ends is behind the whole line
                let (from, to) = (px(0), px(it.pts.len() / 3 - 1));
                let back = from.zip(to).and_then(|(p, q)| {
                    let at = behind(&under, p, 0.0)?;
                    (behind(&under, q, 0.0) == Some(at)).then_some(at)
                });
                if labelled {
                    text(fg, back.unwrap_or(1.0), back.is_some(), size, it.st.b, out);
                }
                stroke(None, back.unwrap_or(1.0), out);
            }
            None => {
                if it.txt.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                    let back = px(0).and_then(|p| behind(&under, p, 0.0));
                    text(
                        &it.c,
                        back.unwrap_or(1.0),
                        back.is_some(),
                        it.w,
                        it.st.b,
                        out,
                    );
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
                Some(RouteKind::Curve | RouteKind::Lazy | RouteKind::Smooth) => curved,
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

/// The arrows that start in the last column (row) in the main direction and point back.
fn inbound<'a>(nodes: &HashMap<&str, &Bx>, lines: &'a [Arrow], main: usize) -> HashSet<&'a str> {
    let axis = main / 2;
    let sign = if main.is_multiple_of(2) { 1.0 } else { -1.0 };
    let at = |r: &Rect| if axis == 0 { centre(r).0 } else { centre(r).1 } * sign;
    let last = nodes
        .values()
        .filter(|b| b.kind != BoxKind::Frame)
        .map(|b| at(&b.r))
        .fold(f64::MIN, f64::max);
    lines
        .iter()
        .filter(|a| a.heads == [false, true])
        .filter(|a| {
            let (Some(from), Some(to)) = (a.ends[0], a.ends[1]) else {
                return false;
            };
            let (Some(from), Some(to)) = (nodes.get(from.n.as_str()), nodes.get(to.n.as_str()))
            else {
                return false;
            };
            let half = (from.r[axis + 2] - from.r[axis]) / 2.0;
            at(&from.r) + half >= last && at(&to.r) < at(&from.r)
        })
        .map(|a| a.name.as_str())
        .collect()
}

/// The arrows between frames that can run along the flow (A-270 r9): arrows that close a cycle
/// are left out, the rest are ranked by longest path and counted by the way they go.
struct Forward {
    nframes: usize,
    first: usize,
    total: usize,
    along: usize,
    way: usize,
    /// (from frame, to frame, arrows) of the forward arrows that do not run the main way.
    against: Vec<(usize, usize, usize)>,
}

fn flow_forward(boxes: &[Bx], lines: &[Arrow]) -> Option<Forward> {
    let up: Vec<Option<usize>> = (0..boxes.len()).map(|i| parent(boxes, i)).collect();
    let mut of: HashMap<&str, usize> = HashMap::new();
    for (i, b) in boxes.iter().enumerate() {
        if let (Some(f), false) = (up[i], b.node.is_empty()) {
            of.insert(b.node, f);
        }
    }
    let mut frames: Vec<usize> = up.iter().flatten().copied().collect();
    frames.sort_unstable();
    frames.dedup();
    let n = frames.len();
    if n < 2 {
        return None;
    }
    let pos = |f: usize| frames.binary_search(&f).ok();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for a in lines {
        let (Some(x), Some(y)) = (a.ends[0], a.ends[1]) else {
            continue;
        };
        let (x, y) = match a.heads {
            [false, true] => (x, y),
            [true, false] => (y, x),
            _ => continue,
        };
        let (Some(&fa), Some(&fb)) = (of.get(x.n.as_str()), of.get(y.n.as_str())) else {
            continue;
        };
        if let (Some(u), Some(v)) = (pos(fa), pos(fb)) {
            if u != v {
                edges.push((u, v));
            }
        }
    }
    let mut out_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, &(u, _)) in edges.iter().enumerate() {
        out_of[u].push(k);
    }
    // depth-first from the lowest frame first: an edge into a frame still open closes a cycle
    let mut state = vec![0u8; n];
    let mut back = vec![false; edges.len()];
    let mut order: Vec<usize> = Vec::new();
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        state[root] = 1;
        while let Some(&(u, i)) = stack.last() {
            if let Some(&k) = out_of[u].get(i) {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                let v = edges[k].1;
                match state[v] {
                    0 => {
                        state[v] = 1;
                        stack.push((v, 0));
                    }
                    1 => back[k] = true,
                    _ => {}
                }
            } else {
                state[u] = 2;
                order.push(u);
                stack.pop();
            }
        }
    }
    let mut rank = vec![0usize; n];
    for &u in order.iter().rev() {
        for &k in &out_of[u] {
            if !back[k] {
                rank[edges[k].1] = rank[edges[k].1].max(rank[u] + 1);
            }
        }
    }
    let way_of = |u: usize, v: usize| {
        let (a, b) = (centre(&boxes[frames[u]].r), centre(&boxes[frames[v]].r));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        if dx.abs() >= dy.abs() {
            usize::from(dx < 0.0)
        } else {
            2 + usize::from(dy < 0.0)
        }
    };
    let mut count = [0usize; 4];
    let mut fwd: Vec<(usize, usize)> = Vec::new();
    for (k, &(u, v)) in edges.iter().enumerate() {
        if !back[k] && rank[u] < rank[v] {
            count[way_of(u, v)] += 1;
            fwd.push((u, v));
        }
    }
    let total = fwd.len();
    let way = (0..4).max_by_key(|&w| (count[w], 4 - w))?;
    let mut against: Vec<(usize, usize, usize)> = Vec::new();
    for &(u, v) in &fwd {
        if way_of(u, v) != way {
            match against
                .iter_mut()
                .find(|e| e.0 == frames[u] && e.1 == frames[v])
            {
                Some(e) => e.2 += 1,
                None => against.push((frames[u], frames[v], 1)),
            }
        }
    }
    against.sort_by_key(|b| std::cmp::Reverse(b.2));
    Some(Forward {
        nframes: n,
        first: frames[0],
        total,
        along: count[way],
        way,
        against,
    })
}

/// `flow` on a layout that runs against itself (A-270 r9): of the arrows between frames that
/// are not closing a cycle, too many do not go the way most of them go. Advice only.
fn flow_backward(boxes: &[Bx], lines: &[Arrow], out: &mut Vec<Value>) {
    let Some(f) = flow_forward(boxes, lines) else {
        return;
    };
    if f.nframes < 3 || f.total < 4 || (f.total - f.along) * 10 <= f.total * 4 {
        return;
    }
    if out.iter().any(|v| {
        v["lint"] == "flow"
            && v["fix"]
                .as_str()
                .is_some_and(|s| s.contains("packed in a grid"))
    }) {
        return;
    }
    let names = ["right", "left", "down", "up"];
    let pairs: Vec<String> = f
        .against
        .iter()
        .take(3)
        .map(|&(u, v, c)| format!("{} to {} ({c})", boxes[u].id, boxes[v].id))
        .collect();
    out.push(advice(
        "flow",
        &boxes[f.first].id,
        format!(
            "only {} of {} arrows between frames, not counting cycles, run {}, the way most go; the rest: {}. Order the frames by arrow rank, sources first, in one direction (wb_diagram direction, group_frames true)",
            f.along,
            f.total,
            names[f.way],
            pairs.join(", ")
        ),
    ));
}

/// (forward arrows between frames, of them those running the main way, the main way 0 right 1 left
/// 2 down 3 up) of stored items, for the golden report.
#[cfg(test)]
pub(crate) fn flow_forward_of(items: &[Value]) -> Option<(usize, usize, usize)> {
    let its: Vec<Item> = items
        .iter()
        .filter(|v| !crate::ribbon::is_ribbon_line(v))
        .filter_map(Item::from_value)
        .collect();
    let scene = Scene::build(its.iter(), |_| false);
    let names = names_of(&its);
    let boxes = boxes_of(&its, &names);
    let lines = arrows(&its, &scene, &names);
    let f = flow_forward(&boxes, &lines)?;
    Some((f.total, f.along, f.way))
}

/// `flow` again, on the layout (A-270 r8 135): frames packed in a grid that the arrows between
/// them do not follow, and a route that runs out to the page edge and back.
fn flow_layout(boxes: &[Bx], lines: &[Arrow], out: &mut Vec<Value>) {
    let nodes = by_node(boxes);
    let up: Vec<Option<usize>> = (0..boxes.len()).map(|i| parent(boxes, i)).collect();
    let mut frame_of: HashMap<&str, usize> = HashMap::new();
    for (i, b) in boxes.iter().enumerate() {
        if let (Some(f), false) = (up[i], b.node.is_empty()) {
            frame_of.insert(b.node, f);
        }
    }
    let mut frames: Vec<usize> = up.iter().flatten().copied().collect();
    frames.sort_unstable();
    frames.dedup();
    if frames.len() >= 4 {
        let mid: Vec<P> = frames.iter().map(|&f| centre(&boxes[f].r)).collect();
        // rows and columns: centres more than half a frame apart are in different ones
        let lanes = |axis: usize| {
            let mut v: Vec<(f64, f64)> = frames
                .iter()
                .map(|&f| {
                    let r = &boxes[f].r;
                    ((r[axis] + r[axis + 2]) / 2.0, r[axis + 2] - r[axis])
                })
                .collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut n = 1;
            for w in v.windows(2) {
                if w[1].0 - w[0].0 > w[0].1.min(w[1].1) / 2.0 {
                    n += 1;
                }
            }
            n
        };
        let mut count = [0usize; 4];
        for a in lines {
            let (Some(x), Some(y)) = (a.ends[0], a.ends[1]) else {
                continue;
            };
            let (Some(&fa), Some(&fb)) = (frame_of.get(x.n.as_str()), frame_of.get(y.n.as_str()))
            else {
                continue;
            };
            if fa == fb {
                continue;
            }
            let (from, to) = (centre(&boxes[fa].r), centre(&boxes[fb].r));
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let way = if dx.abs() >= dy.abs() {
                usize::from(dx < 0.0)
            } else {
                2 + usize::from(dy < 0.0)
            };
            count[way] += 1;
        }
        let between: usize = count.iter().sum();
        let main = count.iter().copied().max().unwrap_or(0);
        if mid.len() == frames.len()
            && lanes(0) >= 2
            && lanes(1) >= 2
            && between >= 4
            && main * 10 < between * 6
        {
            out.push(advice(
                "flow",
                &boxes[frames[0]].id,
                format!(
                    "{} frames are packed in a grid and only {main} of {between} arrows between them run one way: lay the frames in one direction by arrow rank, sources first (wb_diagram direction, group_frames true), so the arrows between them run along it",
                    frames.len()
                ),
            ));
        }
    }
    // a route that goes out to the page edge and back, while neither of its shapes is near it
    let edge = 0.02 * BW;
    let page = [
        crate::edit::PAGE_X.0 * BW,
        crate::edit::PAGE_Y.0 * BW,
        crate::edit::PAGE_X.1 * BW,
        crate::edit::PAGE_Y.1 * BW,
    ];
    for a in lines {
        let near = |r: &Rect| {
            [
                r[0] - page[0] < 5.0 * edge,
                r[1] - page[1] < 5.0 * edge,
                page[2] - r[2] < 5.0 * edge,
                page[3] - r[3] < 5.0 * edge,
            ]
        };
        let ends: Vec<Rect> = a
            .ends
            .iter()
            .flatten()
            .filter_map(|e| nodes.get(e.n.as_str()).map(|b| b.r))
            .collect();
        if ends.len() != 2 || a.route.len() < 3 {
            continue;
        }
        let (n0, n1) = (near(&ends[0]), near(&ends[1]));
        let hit = a.route.iter().any(|p| {
            [
                p.0 - page[0] < edge && !n0[0] && !n1[0],
                p.1 - page[1] < edge && !n0[1] && !n1[1],
                page[2] - p.0 < edge && !n0[2] && !n1[2],
                page[3] - p.1 < edge && !n0[3] && !n1[3],
            ]
            .contains(&true)
        });
        if hit {
            out.push(advice(
                "flow",
                &a.name,
                "it loops out to the page edge and back: move its shapes so the two face each other, or repoint an end to the side that faces the other"
                    .to_string(),
            ));
        }
    }
}

/// `flow`: arrows that point against the way most of them point.
fn flow(boxes: &[Bx], lines: &[Arrow], out: &mut Vec<Value>) {
    let nodes = by_node(boxes);
    let ways: Vec<(&str, usize)> = lines
        .iter()
        .filter(|a| a.heads == [false, true] && !a.item.st.rtn)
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
    // two or more arrows coming back out of the last column are a deliberate inbound column
    let inbound = inbound(&nodes, lines, main);
    for (id, w) in &ways {
        if *w == main ^ 1 && !(inbound.len() > 1 && inbound.contains(id)) {
            out.push(advice(
                "flow",
                id,
                format!(
                    "it points against the flow ({way}); keep it if it is a return path, else move the shapes"
                ),
            ));
        }
    }
}
