//! A-248 step 10: the edit tool's pure half. An agent names what to change (`ops`); this turns
//! it into one atomic batch for the agent's OWN layer: the old items go (`u` frames) and their
//! changed copies come (`s` frames, new stroke ids, the same node names, so arrows stay
//! attached). The board's items are immutable, so what stays the same across an edit is the
//! item's `rf` (its stable reference, in `sh`): it is the id the agent is told and names.
//! Nothing here touches a room. Items of other layers are never in `items`, so they cannot be
//! named: the board's own rules for people (layers, node names, limits) apply on top.

use crate::keys::{valid_group, valid_id};
use crate::look;
use serde_json::{json, Value};

/// Most ops one call may carry.
pub const MAX_OPS: usize = 100;
/// Longest text an agent may set.
pub const MAX_TEXT: usize = 200;
const FONT: f64 = 0.02;
const INK: &str = look::INK;
const LINE_W: f64 = look::LINE_W;
const FAR: f64 = 4.0;

/// The page an agent may draw on, as the board keeps it: x from `PAGE_X.0` to `PAGE_X.1`, y from
/// `PAGE_Y.0` to `PAGE_Y.1` (the centre page is x 0 to 1, y 0 to 0.5625).
pub const PAGE_X: (f64, f64) = (-1.0, 2.0);
pub const PAGE_Y: (f64, f64) = (-0.5625, 1.125);

/// The words that name the page bounds, for an error and for the tool descriptions.
pub fn page_words() -> String {
    format!("x {}..{}, y {}..{}", PAGE_X.0, PAGE_X.1, PAGE_Y.0, PAGE_Y.1)
}

/// Refuse a frame that lies past the page. The board would clamp it silently and flatten a shape
/// to no size, so say which item and where the page ends. `frames` are `s` frames.
pub fn check_bounds(frames: &[Value]) -> Result<(), String> {
    const EPS: f64 = 1e-6;
    for f in frames {
        let p = pts(f);
        let who = f
            .pointer("/sh/n")
            .and_then(Value::as_str)
            .or_else(|| f.pointer("/sh/rf").and_then(Value::as_str))
            .or_else(|| f.get("id").and_then(Value::as_str))
            .unwrap_or("item");
        let mut x = (f64::MAX, f64::MIN);
        let mut y = (f64::MAX, f64::MIN);
        for q in p.chunks(3) {
            if let [px, py, _] = q {
                x = (x.0.min(*px), x.1.max(*px));
                y = (y.0.min(*py), y.1.max(*py));
            }
        }
        if x.0 < PAGE_X.0 - EPS
            || x.1 > PAGE_X.1 + EPS
            || y.0 < PAGE_Y.0 - EPS
            || y.1 > PAGE_Y.1 + EPS
        {
            return Err(format!(
                "{who}: x {:.3}..{:.3}, y {:.3}..{:.3} is past the page ({}); nothing was changed. Move it inside the page",
                x.0, x.1, y.0, y.1, page_words()
            ));
        }
    }
    Ok(())
}

/// One live item of the agent's own layer: its id and stored JSON.
pub struct Item {
    pub id: String,
    pub json: String,
}

/// What the last edit did, for `undo`: the ids it added and the JSON of what it took away.
#[derive(Clone, Default)]
pub struct Last {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

pub struct Plan {
    /// Old ids to undo, first in the batch.
    pub undo: Vec<String>,
    /// New items, as `s` frames.
    pub frames: Vec<Value>,
    pub last: Last,
    pub said: Value,
}

#[derive(Clone)]
struct E {
    orig: Option<String>,
    old: Option<String>,
    v: Value,
    dirty: bool,
    dead: bool,
    /// Stored again by an order op: it takes its new place and keeps no `z`.
    placed: bool,
}

/// An item a call rewrote with the content it already had: not one to report as changed.
fn untouched(e: &E) -> bool {
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
            }
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
            }
            // points are kept to four decimals
            (Value::Number(x), Value::Number(y)) => {
                (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() < 2e-4
            }
            _ => a == b,
        }
    }
    let was = e
        .old
        .as_deref()
        .and_then(|j| serde_json::from_str::<Value>(j).ok());
    !e.placed
        && was.is_some_and(|was| {
            ["c", "w", "pts", "txt", "sh"]
                .iter()
                .all(|k| same(&was[*k], &e.v[*k]))
        })
}

fn kind(v: &Value) -> Option<&str> {
    v.pointer("/sh/k").and_then(Value::as_str)
}
fn node(v: &Value) -> Option<&str> {
    v.pointer("/sh/n").and_then(Value::as_str)
}
fn is_shape(v: &Value) -> bool {
    kind(v).is_some_and(crate::room::is_box_kind)
}
/// The id an agent knows an item by: its stable `rf`, else its stroke id.
fn reported(v: &Value) -> &str {
    v.pointer("/sh/rf")
        .and_then(Value::as_str)
        .or_else(|| v.get("id").and_then(Value::as_str))
        .unwrap_or("")
}
fn pts(v: &Value) -> Vec<f64> {
    v.get("pts")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}
fn set_pts(v: &mut Value, p: &[f64]) {
    v["pts"] = Value::Array(p.iter().map(|x| json!(r(*x))).collect());
}
fn r(x: f64) -> f64 {
    (x * 10000.0).round() / 10000.0
}
fn bbox(v: &Value) -> Option<(f64, f64, f64, f64)> {
    let p = pts(v);
    (p.len() >= 6).then(|| {
        (
            p[0].min(p[3]),
            p[1].min(p[4]),
            p[0].max(p[3]),
            p[1].max(p[4]),
        )
    })
}

/// Which sides to leave `a` by and enter `b` by, from where they lie (the page's own rule).
fn auto_sides(a: &Value, b: &Value) -> (u8, u8) {
    use wb_page::shape::{BoxKind, Node};
    let node_of = |v: &Value| {
        bbox(v).map(|b| Node {
            kind: kind(v).and_then(BoxKind::from_key).unwrap_or(BoxKind::Rect),
            bb: [b.0, b.1, b.2, b.3],
        })
    };
    match (node_of(a), node_of(b)) {
        (Some(x), Some(y)) => wb_page::lanes::auto_sides(&x, &y),
        _ => (1, 3),
    }
}

fn num(o: &Value, k: &str) -> Result<Option<f64>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && x.abs() <= FAR => Ok(Some(x)),
            _ => Err(format!("{k}: give a number between -{FAR} and {FAR}")),
        },
    }
}
fn need(o: &Value, k: &str) -> Result<f64, String> {
    num(o, k)?.ok_or_else(|| format!("{k}: needed (a number in page units)"))
}
fn text_of(o: &Value, k: &str) -> Result<Option<String>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) if t.chars().count() <= MAX_TEXT && !t.trim().is_empty() => {
            Ok(Some(t.clone()))
        }
        _ => Err(format!("{k}: give text of 1 to {MAX_TEXT} characters")),
    }
}

struct Ctx {
    es: Vec<E>,
    nonce: String,
    k: usize,
    /// Arrows to route once every shape is in place: (item, `straight` or `elbow`).
    routes: Vec<(usize, String)>,
    /// Z-order changes to apply last: (items, `front|back|forward|backward`).
    orders: Vec<(Vec<usize>, String)>,
    /// The board's auto-contrast setting: a fill or opacity change stores a label colour.
    auto: bool,
    /// Arrows a `reroute` of this call names: their free ends pick their sides again whether or
    /// not anything moved.
    forced: std::collections::HashSet<usize>,
}

impl Ctx {
    fn fresh(&mut self) -> String {
        self.k += 1;
        format!("{}{}", self.nonce, self.k)
    }
    /// A live item of yours by its id: the stable one `wb_read` gives, or a stroke id.
    /// The one live arrow from shape `from` to shape `to`, for an id written `from>to`.
    fn between(&self, from: &str, to: &str) -> Result<usize, String> {
        let is = |v: &Value, k: &str, name: &str| {
            v.pointer(k)
                .and_then(Value::as_str)
                .is_some_and(|n| n == name || n.strip_prefix("cyl_") == Some(name))
        };
        let hit: Vec<usize> = (0..self.es.len())
            .filter(|&i| {
                let e = &self.es[i];
                !e.dead
                    && kind(&e.v) == Some("line")
                    && is(&e.v, "/sh/a/n", from)
                    && is(&e.v, "/sh/b/n", to)
            })
            .collect();
        match hit.as_slice() {
            [i] => Ok(*i),
            [] => Err(format!(
                "{from}>{to}: no arrow of yours from {from} to {to}"
            )),
            _ => {
                let ids: Vec<&str> = hit.iter().map(|&i| reported(&self.es[i].v)).collect();
                Err(format!(
                    "{from}>{to}: {} arrows; give one id: {}",
                    ids.len(),
                    ids.join(", ")
                ))
            }
        }
    }
    fn find(&self, id: &str) -> Result<usize, String> {
        if let Some((from, to)) = id.split_once('>') {
            return self.between(from.trim(), to.trim());
        }
        let hit = |by_ref: bool| {
            self.es.iter().position(|e| {
                !e.dead
                    && if by_ref {
                        e.v.pointer("/sh/rf").and_then(Value::as_str) == Some(id)
                    } else {
                        e.v.get("id").and_then(Value::as_str) == Some(id)
                    }
            })
        };
        hit(true)
            .or_else(|| hit(false))
            .or_else(|| self.shape_idx(id))
            .ok_or_else(|| {
                format!(
                    "{id}: not one of your items (or already gone); {}",
                    self.known()
                )
            })
    }
    /// A live shape of yours by its name (a cylinder of the old kind, a rect named `cyl_...`,
    /// is also found by the name without the prefix).
    fn shape(&self, name: &str) -> Result<usize, String> {
        self.shape_idx(name)
            .or_else(|| {
                self.es.iter().position(|e| {
                    !e.dead
                        && is_shape(&e.v)
                        && (e.v.get("id").and_then(Value::as_str) == Some(name)
                            || e.v.pointer("/sh/rf").and_then(Value::as_str) == Some(name))
                })
            })
            .ok_or_else(|| format!("{name}: not a shape of yours; {}", self.known()))
    }
    fn shape_idx(&self, name: &str) -> Option<usize> {
        let cyl = format!("cyl_{name}");
        self.es.iter().position(|e| {
            !e.dead && is_shape(&e.v) && node(&e.v).is_some_and(|n| n == name || n == cyl)
        })
    }
    /// What a name or id may be, for an error: the first few shape names.
    fn known(&self) -> String {
        let names: Vec<&str> = self
            .es
            .iter()
            .filter(|e| !e.dead && is_shape(&e.v))
            .filter_map(|e| node(&e.v))
            .take(12)
            .collect();
        format!(
            "expected a name or an id; known shapes: {}",
            names.join(", ")
        )
    }
    fn name_free(&self, name: &str) -> Result<(), String> {
        if !valid_id(name) {
            return Err(format!("{name}: a name is 1 to 40 letters, digits, - or _"));
        }
        if name.starts_with("cyl_") {
            return Err(format!("{name}: a name may not start with cyl_"));
        }
        if self.es.iter().any(|e| !e.dead && node(&e.v) == Some(name)) {
            return Err(format!("{name}: a shape of yours already has that name"));
        }
        if self
            .es
            .iter()
            .any(|e| !e.dead && kind(&e.v) == Some("line") && reported(&e.v) == name)
        {
            return Err(format!("{name}: an arrow of yours already has that name"));
        }
        Ok(())
    }
    /// Add a new item of yours. It gets a fresh id, which is also its stable reference.
    fn add(&mut self, mut v: Value) -> usize {
        let id = self.fresh();
        v["id"] = json!(id);
        if v["sh"].is_object() {
            v["sh"]["rf"] = json!(id);
        }
        self.push(v)
    }
    /// Add an item that keeps the stable reference it had (an undone delete).
    fn push(&mut self, v: Value) -> usize {
        self.es.push(E {
            orig: None,
            old: None,
            v,
            dirty: true,
            dead: false,
            placed: false,
        });
        self.es.len() - 1
    }
    fn edit(&mut self, i: usize) -> &mut Value {
        self.es[i].dirty = true;
        &mut self.es[i].v
    }
}

fn ids_of(o: &Value) -> Result<Vec<String>, String> {
    if let Some(a) = o.get("ids").and_then(Value::as_array) {
        let v: Vec<String> = a
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect();
        if v.len() == a.len() && !v.is_empty() && v.len() <= 50 {
            return Ok(v);
        }
        return Err("ids: give 1 to 50 item ids".into());
    }
    match o.get("id").and_then(Value::as_str) {
        Some(i) => Ok(vec![i.to_string()]),
        None => Err("id: needed".into()),
    }
}

/// A label for a shape or an arrow: `text` (or `label`), 1 to 200 characters.
fn label_of(o: &Value) -> Result<Option<String>, String> {
    match text_of(o, "text")? {
        Some(t) => Ok(Some(t)),
        None => text_of(o, "label"),
    }
}

/// Lay the style an op asks for over item `i`, and note a route to apply once all is placed.
fn style_item(c: &mut Ctx, i: usize, o: &Value) -> Result<(), String> {
    let st = look::requested(o)?;
    if st.is_empty() {
        return Ok(());
    }
    look::apply(c.edit(i), &st)?;
    if c.auto {
        look::contrast(c.edit(i), &st);
    }
    if let Some(rt) = st.get("route") {
        if kind(&c.es[i].v) == Some("line") {
            let rt = rt
                .as_str()
                .filter(|x| matches!(*x, "straight" | "elbow" | "curve" | "lazy" | "smooth"))
                .ok_or("route: straight, elbow, curve, lazy or smooth")?;
            c.routes.push((i, rt.to_string()));
        }
    }
    Ok(())
}

/// Most points one `add_stroke` takes: the page pen stops at the same count.
pub const MAX_STROKE_PTS: usize = 60_000;

/// The flat `[x, y, pressure, ..]` of an `add_stroke`'s `points: [[x, y]..]`, on the page.
fn stroke_points(o: &Value) -> Result<Vec<Value>, String> {
    let a = o
        .get("points")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
        .ok_or("points: needed, [[x, y], ..] of at least 2 points")?;
    if a.len() > MAX_STROKE_PTS {
        return Err(format!(
            "points: {} given, at most {MAX_STROKE_PTS} in one stroke (add_stroke again for the rest)",
            a.len()
        ));
    }
    let mut out = Vec::with_capacity(a.len() * 3);
    for (n, p) in a.iter().enumerate() {
        let xy = p
            .as_array()
            .filter(|p| p.len() == 2)
            .and_then(|p| Some((p[0].as_f64()?, p[1].as_f64()?)))
            .filter(|(x, y)| (PAGE_X.0..=PAGE_X.1).contains(x) && (PAGE_Y.0..=PAGE_Y.1).contains(y))
            .ok_or_else(|| {
                format!(
                    "points[{n}]: [x, y] on the page (x {} to {}, y {} to {})",
                    PAGE_X.0, PAGE_X.1, PAGE_Y.0, PAGE_Y.1
                )
            })?;
        out.extend([json!(r(xy.0)), json!(r(xy.1)), json!(0.5)]);
    }
    Ok(out)
}

fn heads_of(o: &Value) -> Result<Option<&str>, String> {
    match o.get("heads") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(h)) if matches!(h.as_str(), "end" | "start" | "both" | "none") => {
            Ok(Some(h))
        }
        _ => Err("heads: end, start, both or none".into()),
    }
}

/// A side as an agent may give it: 0 top, 1 right, 2 bottom, 3 left, or the word.
pub(crate) fn side_val(v: &Value, what: &str) -> Result<u8, String> {
    let bad = || format!("{what}: 0 top, 1 right, 2 bottom, 3 left (or top, right, bottom, left)");
    match v {
        Value::String(w) => match w.as_str() {
            "top" => Ok(0),
            "right" => Ok(1),
            "bottom" => Ok(2),
            "left" => Ok(3),
            _ => Err(bad()),
        },
        _ => v
            .as_u64()
            .filter(|s| *s <= 3)
            .map(|s| s as u8)
            .ok_or_else(bad),
    }
}

fn t_val(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64()
        .filter(|t| (0.0..=1.0).contains(t))
        .ok_or(format!("{what}: a number from 0 to 1 along the side"))
}

/// One end of an arrow in `add_line` or `repoint`: `key` (`from` or `to`) is a shape name or
/// `{n, s, t}`, and `{key}_side` and `{key}_t` give the side and the position along it flat.
/// Gives the shape name, the side and the position along it when they were asked for, and
/// whether the op said anything about this end at all. A side or position that is asked for is
/// pinned: a later move of a shape does not pick it again.
#[allow(clippy::type_complexity)]
fn end_spec(
    o: &Value,
    key: &str,
    current: Option<String>,
) -> Result<(String, Option<u8>, Option<f64>, bool), String> {
    let (fside, ft) = (format!("{key}_side"), format!("{key}_t"));
    let flat = |k: &str| o.get(k).filter(|v| !v.is_null());
    let mut given = flat(&fside).is_some() || flat(&ft).is_some();
    let mut s = flat(&fside).map(|v| side_val(v, &fside)).transpose()?;
    let mut t = flat(&ft).map(|v| t_val(v, &ft)).transpose()?;
    let n = match o.get(key) {
        None | Some(Value::Null) => current.ok_or(format!("{key}: needed"))?,
        Some(Value::String(n)) => {
            given = true;
            n.clone()
        }
        Some(Value::Object(m)) => {
            given = true;
            if let Some(k) = m
                .keys()
                .find(|k| !matches!(k.as_str(), "n" | "s" | "t" | "at"))
            {
                return Err(format!(
                    "{key}: {k} is not a key of an end; use n, s, t, at"
                ));
            }
            if let Some(v) = m.get("s").filter(|v| !v.is_null()) {
                s = Some(side_val(v, &format!("{key}.s"))?);
            }
            if let Some(v) = m.get("t").filter(|v| !v.is_null()) {
                t = Some(t_val(v, &format!("{key}.t"))?);
            }
            // `at` reads left to right and top to bottom on every side; `t` goes clockwise
            if let Some(v) = m.get("at").filter(|v| !v.is_null()) {
                let at = t_val(v, &format!("{key}.at"))?;
                if t.is_some() {
                    return Err(format!("{key}: give t or at, not both"));
                }
                t = Some(match s {
                    Some(2 | 3) => 1.0 - at,
                    Some(_) => at,
                    None => return Err(format!("{key}.at: needs a side, s")),
                });
            }
            match m.get("n") {
                None | Some(Value::Null) => current.ok_or(format!("{key}.n: needed"))?,
                Some(Value::String(n)) => n.clone(),
                _ => return Err(format!("{key}.n: a shape name")),
            }
        }
        _ => return Err(format!("{key}: a shape name or {{n, s, t}}")),
    };
    Ok((n, s, t, given))
}

/// How far an end is pinned: 2 when a position along the side was asked for, 1 for a side only.
fn pin_of(s: Option<u8>, t: Option<f64>) -> u8 {
    if t.is_some() {
        2
    } else {
        u8::from(s.is_some())
    }
}

fn end_json(n: &str, s: u8, t: f64, pin: u8) -> Value {
    let mut e = json!({"n":n,"s":s,"t":r(t)});
    if pin > 0 {
        e["p"] = json!(pin);
    }
    e
}

/// Refuse a key an op does not take, naming the valid ones: a dropped key must not pass
/// silently (`group` once did).
fn only_keys(o: &Value, op: &str) -> Result<(), String> {
    let (Some(own), Some(m)) = (own_keys(op), o.as_object()) else {
        return Ok(());
    };
    let bad: Vec<&str> = m
        .keys()
        .map(String::as_str)
        .filter(|k| *k != "op" && !own.contains(k) && !look::STYLE_KEYS.contains(k))
        .collect();
    let what = match bad.len() {
        0 => return Ok(()),
        1 => "is not a key",
        _ => "are not keys",
    };
    let valid: Vec<&str> = own.iter().chain(look::STYLE_KEYS).copied().collect();
    let hint = if bad.iter().any(|k| matches!(*k, "color" | "colour")) {
        " (colours are stroke, fill and text_color)"
    } else {
        ""
    };
    Err(format!(
        "{op}: `{}` {what} of this op{hint}; valid keys: {}",
        bad.join("`, `"),
        valid.join(", ")
    ))
}

/// The keys an op takes besides the style keys, for the ops that refuse any other.
fn own_keys(op: &str) -> Option<&'static [&'static str]> {
    Some(match op {
        "set_group" => &["id", "ids", "group"],
        "fit_frame" => &["id", "members", "pad", "title_pad"],
        "split_frame" => &["id", "by"],
        "add_shape" => &[
            "name",
            "kind",
            "x",
            "y",
            "w",
            "h",
            "text",
            "label",
            "group",
            "style",
            "level_with",
        ],
        "add_line" => &["from", "to", "heads", "label", "text", "style", "group"],
        "add_stroke" => &["points", "style"],
        _ => return None,
    })
}

/// What can be told about an op without running it, every fault at once: [`one`] stops at its
/// first.
fn faults(o: &Value) -> Vec<String> {
    let op = o.get("op").and_then(Value::as_str).unwrap_or("");
    let mut out: Vec<String> = only_keys(o, op).err().into_iter().collect();
    if matches!(
        op,
        "add_shape" | "add_text" | "add_line" | "add_stroke" | "set_style"
    ) {
        out.extend(look::style_errors(o));
    }
    let needed: &[&str] = match op {
        "add_shape" if o.get("level_with").is_some_and(|v| !v.is_null()) => &["x"],
        "add_shape" | "add_text" => &["x", "y"],
        "resize" => &["w", "h"],
        _ => &[],
    };
    out.extend(needed.iter().filter_map(|k| need(o, k).err()));
    out
}

/// The names an op refers to.
fn refers_to(o: &Value) -> Vec<&str> {
    let mut out: Vec<&str> = ["from", "to", "id", "level_with"]
        .iter()
        .filter_map(|k| {
            let v = o.get(k)?;
            v.as_str().or_else(|| v.get("n")?.as_str())
        })
        .collect();
    if let Some(a) = o.get("ids").and_then(Value::as_array) {
        out.extend(a.iter().filter_map(Value::as_str));
    }
    out
}

/// All the faults of a call in one reply, the first twelve written out.
pub(crate) fn all_faults(mut errs: Vec<String>) -> String {
    const SHOWN: usize = 12;
    let more = errs.len().saturating_sub(SHOWN);
    errs.truncate(SHOWN);
    if more > 0 {
        errs.push(format!("and {more} more"));
    }
    errs.join("\n")
}

/// A group tag from an op: 1 to 40 letters, digits, - or _; null clears it.
fn group_of(o: &Value) -> Result<Option<Option<String>>, String> {
    match o.get("group") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(g)) if valid_group(g) => Ok(Some(Some(g.clone()))),
        Some(_) => Err("group: letters, digits, space, - _ ( ), up to 40 (null clears)".into()),
    }
}

/// An `add_shape` of a frame with no x and y whose box a later `fit_frame` of the same call
/// gives: it gets a stand-in corner, so the caller need not make one up.
fn fitted_later(o: &Value, later: &[Value]) -> Option<Value> {
    let is = |o: &Value, k: &str, v: &str| o.get(k).and_then(Value::as_str) == Some(v);
    let name = o.get("name").and_then(Value::as_str)?;
    let boxless = is(o, "op", "add_shape")
        && is(o, "kind", "frame")
        && o.get("x").is_none()
        && o.get("y").is_none()
        && later
            .iter()
            .any(|l| is(l, "op", "fit_frame") && is(l, "id", name));
    boxless.then(|| {
        let mut f = o.clone();
        f["x"] = json!(0.0);
        f["y"] = json!(0.0);
        f
    })
}

/// Frame `f`'s box, grown clear of the arrows through its title, but never over a shape that
/// was outside it and is not a member (frames may nest).
fn title_clear(c: &Ctx, f: usize, members: &[&str], fitted: [f64; 4]) -> [f64; 4] {
    let Some(id) = c.es[f].v.get("id").and_then(Value::as_str) else {
        return fitted;
    };
    let mine: Vec<usize> = members.iter().filter_map(|n| c.shape(n).ok()).collect();
    let meets =
        |a: [f64; 4], b: (f64, f64, f64, f64)| a[0] < b.2 && b.0 < a[2] && a[1] < b.3 && b.1 < a[3];
    let live: Vec<Value> =
        c.es.iter()
            .filter(|e| !e.dead)
            .map(|e| e.v.clone())
            .collect();
    crate::lint::title_clear(live, id, fitted, |bx| {
        c.es.iter().enumerate().any(|(i, e)| {
            i != f
                && !e.dead
                && !mine.contains(&i)
                && is_shape(&e.v)
                && kind(&e.v) != Some("frame")
                && bbox(&e.v).is_some_and(|b| meets(bx, b) && !meets(fitted, b))
        })
    })
}

/// The most shapes a frame made by `split_frame` holds.
const SPLIT_MAX: usize = 7;

/// `split_frame {id, by: "arrows"}`: the shapes inside a frame are cut into frames of at most
/// `SPLIT_MAX`, along the clear line (between columns or between rows) that the fewest arrows
/// cross. The shapes from each line on move along to leave room, each later part gets a frame
/// of its own, and every frame is fitted to its members.
fn split_frame(c: &mut Ctx, o: &Value) -> Result<(), String> {
    const PAD: f64 = 0.02;
    const TITLE: f64 = 0.04;
    only_keys(o, "split_frame")?;
    if o.get("by")
        .and_then(Value::as_str)
        .is_some_and(|b| b != "arrows")
    {
        return Err("by is \"arrows\" (the only cut there is)".into());
    }
    let f = c.find(o.get("id").and_then(Value::as_str).unwrap_or(""))?;
    if kind(&c.es[f].v) != Some("frame") {
        return Err("id must be a frame".into());
    }
    let who = reported(&c.es[f].v).to_string();
    let fb = bbox(&c.es[f].v).ok_or(format!("frame {who} has no box"))?;
    let members: Vec<usize> = (0..c.es.len())
        .filter(|&i| {
            i != f
                && !c.es[i].dead
                && is_shape(&c.es[i].v)
                && kind(&c.es[i].v) != Some("frame")
                && bbox(&c.es[i].v).is_some_and(|b| {
                    let (cx, cy) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
                    fb.0 <= cx && cx <= fb.2 && fb.1 <= cy && cy <= fb.3
                })
        })
        .collect();
    if members.len() <= SPLIT_MAX {
        return Err(format!(
            "frame {who}: {} shapes in it; {SPLIT_MAX} or fewer is already a frame of its size",
            members.len()
        ));
    }
    let names: Vec<(usize, String)> = members
        .iter()
        .filter_map(|&i| node(&c.es[i].v).map(|n| (i, n.to_string())))
        .collect();
    let arrows: Vec<(String, String)> =
        c.es.iter()
            .filter(|e| !e.dead && kind(&e.v) == Some("line"))
            .filter_map(|e| {
                Some((
                    e.v.pointer("/sh/a/n")?.as_str()?.to_string(),
                    e.v.pointer("/sh/b/n")?.as_str()?.to_string(),
                ))
            })
            .collect();
    let edge = |c: &Ctx, i: usize, axis: usize, high: bool| {
        let b = bbox(&c.es[i].v).unwrap_or_default();
        match (axis, high) {
            (0, false) => b.0,
            (0, true) => b.2,
            (_, false) => b.1,
            (_, true) => b.3,
        }
    };
    let mut leaves: Vec<Vec<usize>> = Vec::new();
    let mut work: Vec<(Vec<usize>, usize)> =
        vec![(members.clone(), members.len().div_ceil(SPLIT_MAX))];
    while let Some((set, parts)) = work.pop() {
        if parts <= 1 {
            leaves.push(set);
            continue;
        }
        let (left_parts, right_parts) = (parts / 2, parts - parts / 2);
        let n = set.len();
        // (arrows cut, imbalance, axis, order, cut index)
        let mut best: Option<(usize, usize, usize, Vec<usize>, usize)> = None;
        for axis in [0usize, 1] {
            let mut k = set.clone();
            k.sort_by(|&a, &b| {
                (edge(c, a, axis, false) + edge(c, a, axis, true))
                    .total_cmp(&(edge(c, b, axis, false) + edge(c, b, axis, true)))
            });
            for cut in 1..n {
                if cut > left_parts * SPLIT_MAX || n - cut > right_parts * SPLIT_MAX {
                    continue;
                }
                let top = k[..cut]
                    .iter()
                    .map(|&i| edge(c, i, axis, true))
                    .fold(f64::MIN, f64::max);
                let bottom = k[cut..]
                    .iter()
                    .map(|&i| edge(c, i, axis, false))
                    .fold(f64::MAX, f64::min);
                if top > bottom {
                    continue;
                }
                let side = |name: &str| -> Option<bool> {
                    let i = names.iter().find(|(_, m)| m == name)?.0;
                    set.contains(&i).then(|| k[..cut].contains(&i))
                };
                let across = arrows
                    .iter()
                    .filter(|(a, b)| matches!((side(a), side(b)), (Some(x), Some(y)) if x != y))
                    .count();
                let skew = (cut * right_parts).abs_diff((n - cut) * left_parts);
                if best.as_ref().is_none_or(|b| (across, skew) < (b.0, b.1)) {
                    best = Some((across, skew, axis, k.clone(), cut));
                }
            }
        }
        let Some((_, _, axis, k, cut)) = best else {
            return Err(format!("frame {who}: no clear line between the shapes gives parts of 7 or fewer: move the shapes apart first"));
        };
        let top = k[..cut]
            .iter()
            .map(|&i| edge(c, i, axis, true))
            .fold(f64::MIN, f64::max);
        let line = k[cut..]
            .iter()
            .map(|&i| edge(c, i, axis, false))
            .fold(f64::MAX, f64::min);
        let need = 2.0 * PAD + if axis == 1 { TITLE } else { 0.0 } + 0.05;
        let more = ((need - (line - top)).max(0.0) * 1000.0).ceil() / 1000.0;
        if more > 0.0 {
            let ids: Vec<String> = (0..c.es.len())
                .filter(|&i| {
                    i != f
                        && !c.es[i].dead
                        && is_shape(&c.es[i].v)
                        && edge(c, i, axis, false) >= line
                })
                .map(|i| reported(&c.es[i].v).to_string())
                .collect();
            let dim = ["dx", "dy"][axis];
            for chunk in ids.chunks(50) {
                one(c, &json!({"op":"move","ids":chunk,dim:more}))?;
            }
        }
        work.push((k[cut..].to_vec(), right_parts));
        work.push((k[..cut].to_vec(), left_parts));
    }
    // reading order: the frame keeps the first part
    let corner = |c: &Ctx, s: &[usize]| {
        s.iter()
            .filter_map(|&i| bbox(&c.es[i].v))
            .fold((f64::MAX, f64::MAX), |m, b| (m.0.min(b.0), m.1.min(b.1)))
    };
    leaves.sort_by(|a, b| {
        let (x, y) = (corner(c, a), corner(c, b));
        (x.1, x.0)
            .partial_cmp(&(y.1, y.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let base = reported(&c.es[f].v).to_string();
    if base.starts_with("cyl_") {
        return Err(format!(
            "frame {base}: the new frames are named after it, and a name may not start with cyl_"
        ));
    }
    let title = c.es[f]
        .v
        .pointer("/sh/l")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut number = 2;
    let mut fits: Vec<Value> = Vec::new();
    for (j, leaf) in leaves.iter().enumerate() {
        let members: Vec<String> = leaf
            .iter()
            .map(|&i| reported(&c.es[i].v).to_string())
            .collect();
        if j == 0 {
            fits.push(json!({"op":"fit_frame","id":base,"members":members}));
            continue;
        }
        let name;
        (number, name) = numbered_name(c, &base, number)?;
        let at = corner(c, leaf);
        let mut add = json!({"op":"add_shape","name":name,"kind":"frame","x":r(at.0),"y":r(at.1)});
        if !title.is_empty() {
            add["text"] = json!(format!("{title} {number}"));
        }
        one(c, &add)?;
        fits.push(json!({"op":"fit_frame","id":name,"members":members}));
        number += 1;
    }
    for op in &fits {
        one(c, op)?;
    }
    Ok(())
}

/// The first free name `base-N` from `from` on, and its `N`. `base` is cut so that the whole
/// stays within the 40 characters of a name. An item holds at most two names, so a free one is
/// among that many numbers and one; none means `base` cannot be numbered at all.
fn numbered_name(c: &Ctx, base: &str, from: usize) -> Result<(usize, String), String> {
    (from..=from + 2 * c.es.len())
        .map(|n| {
            let tail = format!("-{n}");
            let head: String = base.chars().take(40 - tail.len()).collect();
            (n, head + &tail)
        })
        .find(|(_, name)| c.name_free(name).is_ok())
        .ok_or(format!(
            "frame {base}: no free name for a new frame after it"
        ))
}

/// Make entry `i`'s wrapped text fit its box. A box that would grow over a neighbour (another
/// shape, a free line or free text it did not touch before) grows upward instead when that
/// clears them; otherwise it grows down, and the `shape_over_free` lint counts what it covers.
fn grow_clear(c: &mut Ctx, i: usize) {
    let old = c.es[i].v.clone();
    look::grow_wrapped(&mut c.es[i].v);
    let (Some(was), Some(now)) = (bbox(&old), bbox(&c.es[i].v)) else {
        return;
    };
    if now.3 <= was.3 + 1e-9 {
        return;
    }
    let hits = |c: &Ctx, b: (f64, f64, f64, f64)| {
        (0..c.es.len())
            .filter(|&j| j != i && !c.es[j].dead)
            .filter(|&j| {
                let v = &c.es[j].v;
                let near =
                    |o: (f64, f64, f64, f64)| b.0 < o.2 && o.0 < b.2 && b.1 < o.3 && o.1 < b.3;
                match kind(v) {
                    Some("frame") => false,
                    Some("line") => {
                        let free = v.pointer("/sh/a").is_none() && v.pointer("/sh/b").is_none();
                        free && bbox(v).is_some_and(|o| {
                            near((o.0, o.1 - 1e-4, o.2.max(o.0 + 1e-4), o.3.max(o.1) + 1e-4))
                        })
                    }
                    Some(k) if crate::room::is_box_kind(k) => bbox(v).is_some_and(near),
                    _ => {
                        let p = pts(v);
                        v.get("txt").is_some()
                            && p.len() >= 2
                            && b.0 <= p[0]
                            && p[0] <= b.2
                            && b.1 <= p[1]
                            && p[1] <= b.3
                    }
                }
            })
            .count()
    };
    let before = hits(c, was);
    if hits(c, now) <= before {
        return;
    }
    let up = (now.0, was.1 - (now.3 - was.3), now.2, was.3);
    if up.1 >= -0.5625 && hits(c, up) <= before {
        set_pts(c.edit(i), &[up.0, up.1, 0.5, up.2, up.3, 0.5]);
    }
}

fn one(c: &mut Ctx, o: &Value) -> Result<(), String> {
    let op = o.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "set_group" => {
            only_keys(o, op)?;
            let g = group_of(o)?.ok_or("group: needed (a name, or null to clear)")?;
            for id in ids_of(o)? {
                let i = c.find(&id)?;
                match &g {
                    Some(g) => c.edit(i)["sh"]["g"] = json!([g]),
                    None => {
                        if let Some(sh) = c.edit(i)["sh"].as_object_mut() {
                            sh.remove("g");
                        }
                    }
                }
            }
        }
        "split_frame" => split_frame(c, o)?,
        "fit_frame" => {
            only_keys(o, op)?;
            let f = c.find(o.get("id").and_then(Value::as_str).unwrap_or(""))?;
            if kind(&c.es[f].v) != Some("frame") {
                return Err("fit_frame: id must be a frame".into());
            }
            let pad = num(o, "pad")?.unwrap_or(0.02);
            let title = num(o, "title_pad")?.unwrap_or(0.04);
            if !(0.0..=0.5).contains(&pad) || !(0.0..=0.5).contains(&title) {
                return Err("pad, title_pad: 0 to 0.5 (page units)".into());
            }
            let names: Vec<&str> = match o.get("members").and_then(Value::as_array) {
                Some(a) if !a.is_empty() && a.len() <= 50 => {
                    a.iter().filter_map(Value::as_str).collect()
                }
                _ => return Err("members: give 1 to 50 shape names or ids".into()),
            };
            let mut u: Option<(f64, f64, f64, f64)> = None;
            for n in &names {
                let m = c.shape(n)?;
                if m == f {
                    return Err("members: a frame cannot contain itself".into());
                }
                let b = bbox(&c.es[m].v).ok_or("members: a shape without a box")?;
                u = Some(match u {
                    None => b,
                    Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
                });
            }
            let (x0, y0, x1, y1) = u.ok_or("members: none")?;
            let (nx0, ny0, nx1, ny1) = (x0 - pad, y0 - pad - title, x1 + pad, y1 + pad);
            // air or a title band that would pass the page stops at its edge; the members are on
            // the page, so they stay inside
            let fitted = [
                nx0.max(-1.0),
                ny0.max(-0.5625),
                nx1.min(2.0),
                ny1.min(1.125),
            ];
            let at = |b: [f64; 4]| [b[0], b[1], 0.5, b[2], b[3], 0.5];
            set_pts(c.edit(f), &at(fitted));
            let clear = title_clear(c, f, &names, fitted);
            set_pts(c.edit(f), &at(clear));
        }
        "add_shape" => {
            only_keys(o, op)?;
            let name = o.get("name").and_then(Value::as_str).unwrap_or("");
            let kname = o.get("kind").and_then(Value::as_str).unwrap_or("rect");
            let (k, rr) = look::kind(kname).ok_or(format!("kind: {}", look::KINDS))?;
            c.name_free(name)?;
            let w = num(o, "w")?.unwrap_or(0.15);
            let h = num(o, "h")?.unwrap_or(0.08);
            if w <= 0.0 || h <= 0.0 {
                return Err("w and h: more than 0".into());
            }
            // level_with: the name of a shape already on the board; this shape's middle goes to the
            // height of that shape's middle, so y is not given (x still is)
            let (x, y) = match o.get("level_with") {
                None | Some(Value::Null) => (need(o, "x")?, need(o, "y")?),
                Some(Value::String(other)) => {
                    if num(o, "y")?.is_some() {
                        return Err("add_shape: give y or level_with, not both".into());
                    }
                    let j = shape_by(c, other)
                        .map_err(|_| format!("level_with: no shape named {other:?} on the board"))?;
                    let (_, y0, _, y1) = bbox(&c.es[j].v).unwrap_or_default();
                    (need(o, "x")?, (y0 + y1) / 2.0 - h / 2.0)
                }
                _ => return Err("level_with: the name of a shape on the board".into()),
            };
            let mut sh = json!({"k":k,"n":name,"f":false});
            if let Some(r) = rr {
                sh["rr"] = json!(r);
            }
            if let Some(t) = label_of(o)? {
                sh["l"] = json!(t);
            }
            if let Some(Some(g)) = group_of(o)? {
                sh["g"] = json!([g]);
            }
            let i = c.add(
                json!({"c":INK,"w":LINE_W,"pts":[r(x),r(y),0.5,r(x+w),r(y+h),0.5],"sh":sh}),
            );
            style_item(c, i, o)?;
        }
        "add_stroke" => {
            only_keys(o, op)?;
            let pts = stroke_points(o)?;
            let i = c.add(json!({"c":INK,"w":LINE_W,"pts":pts}));
            style_item(c, i, o)?;
        }
        "add_text" => {
            let (x, y) = (need(o, "x")?, need(o, "y")?);
            let t = text_of(o, "text")?.ok_or("text: needed")?;
            let mut sh = json!({"k":"text"});
            if let Some(Some(g)) = group_of(o)? {
                sh["g"] = json!([g]);
            }
            let i = c.add(json!({"c":INK,"w":FONT,"txt":t,"sh":sh,
                "pts":[r(x), r(y), 0.5]}));
            style_item(c, i, o)?;
        }
        "add_line" => {
            only_keys(o, op)?;
            let name = |k: &str| match o.get(k) {
                Some(Value::Object(m)) => m.get("n").and_then(Value::as_str).unwrap_or(""),
                v => v.and_then(Value::as_str).unwrap_or(""),
            };
            let point = |k: &str| -> Result<Option<(f64, f64)>, String> {
                let Some(m) = o.get(k).and_then(Value::as_object) else {
                    return Ok(None);
                };
                if !m.contains_key("x") && !m.contains_key("y") {
                    return Ok(None);
                }
                if m.keys().any(|k| k != "x" && k != "y") {
                    return Err(format!("{k}: a free end takes x and y only"));
                }
                Ok(Some((need(&o[k], "x")?, need(&o[k], "y")?)))
            };
            match (point("from")?, point("to")?) {
                (None, None) => {}
                (Some((x0, y0)), Some((x1, y1))) => {
                    let ends = ["from_side", "from_t", "to_side", "to_t"];
                    if ends.iter().any(|k| o.get(*k).is_some()) {
                        return Err("a free line takes no side or t".into());
                    }
                    let heads = heads_of(o)?.unwrap_or("none");
                    let mut sh = json!({"k":"line","h":heads});
                    if let Some(t) = label_of(o)? {
                        sh["l"] = json!(t);
                    }
                    let i = c.add(json!({"c":INK,"w":LINE_W,
                        "pts":[r(x0),r(y0),0.5,r(x1),r(y1),0.5],"sh":sh}));
                    style_item(c, i, o)?;
                    return Ok(());
                }
                _ => return Err("a free line takes {x, y} at both ends".into()),
            }
            let from = c.shape(name("from"))?;
            let to = c.shape(name("to"))?;
            let (a, b) = (c.es[from].v.clone(), c.es[to].v.clone());
            let (fa, ta) = (
                end_spec(o, "from", node(&a).map(String::from))?,
                end_spec(o, "to", node(&b).map(String::from))?,
            );
            let (sa, sb) = auto_sides(&a, &b);
            let heads = heads_of(o)?.unwrap_or("end");
            let mut sh = json!({"k":"line","h":heads,
                "a":end_json(node(&a).unwrap_or(""), fa.1.unwrap_or(sa), fa.2.unwrap_or(0.5), pin_of(fa.1, fa.2)),
                "b":end_json(node(&b).unwrap_or(""), ta.1.unwrap_or(sb), ta.2.unwrap_or(0.5), pin_of(ta.1, ta.2))});
            if let Some(t) = label_of(o)? {
                sh["l"] = json!(t);
            }
            if let Some(Some(g)) = group_of(o)? {
                sh["g"] = json!([g]);
            }
            let i = c.add(json!({"c":INK,"w":LINE_W,"pts":[0,0,0.5,0,0,0.5],"sh":sh}));
            c.forced.insert(i);
            style_item(c, i, o)?;
        }
        "set_style" => {
            let heads = heads_of(o)?;
            for id in ids_of(o)? {
                let i = c.find(&id)?;
                style_item(c, i, o)?;
                if let Some(h) = heads {
                    if kind(&c.es[i].v) == Some("line") {
                        c.edit(i)["sh"]["h"] = json!(h);
                    }
                }
            }
        }
        "order" => {
            let to = o.get("to").and_then(Value::as_str).unwrap_or("");
            if !matches!(to, "front" | "back" | "forward" | "backward") {
                return Err("order: to is front, back, forward or backward".into());
            }
            let mut is = Vec::new();
            for id in ids_of(o)? {
                is.push(c.find(&id)?);
            }
            c.orders.push((is, to.to_string()));
        }
        "move" | "move_by" => {
            let (dx, dy) = (num(o, "dx")?.unwrap_or(0.0), num(o, "dy")?.unwrap_or(0.0));
            for id in ids_of(o)? {
                let i = c.find(&id)?;
                let mut p = pts(&c.es[i].v);
                for (j, x) in p.iter_mut().enumerate() {
                    if j % 3 == 0 {
                        *x += dx;
                    } else if j % 3 == 1 {
                        *x += dy;
                    }
                }
                set_pts(c.edit(i), &p);
                // a free arrow's bends move with it
                if let Some(w) = c.es[i].v["sh"].get_mut("w").and_then(Value::as_array_mut) {
                    for b in w {
                        if let Some(xy) = b.as_array_mut() {
                            if let (Some(x), Some(y)) = (
                                xy.first().and_then(Value::as_f64),
                                xy.get(1).and_then(Value::as_f64),
                            ) {
                                *xy = vec![json!(r(x + dx)), json!(r(y + dy))];
                            }
                        }
                    }
                }
            }
        }
        "resize" => {
            let i = c.find(o.get("id").and_then(Value::as_str).unwrap_or(""))?;
            if !is_shape(&c.es[i].v) {
                return Err("resize: only shapes".into());
            }
            let (w, h) = (need(o, "w")?, need(o, "h")?);
            if w <= 0.0 || h <= 0.0 {
                return Err("w and h: more than 0".into());
            }
            let (x0, y0, _, _) = bbox(&c.es[i].v).unwrap_or_default();
            set_pts(c.edit(i), &[x0, y0, 0.5, x0 + w, y0 + h, 0.5]);
        }
        "repoint" => {
            let i = c.find(o.get("id").and_then(Value::as_str).unwrap_or(""))?;
            if kind(&c.es[i].v) != Some("line") {
                return Err("repoint: only arrows".into());
            }
            let cur = |e: &Value, k: &str| {
                e.pointer(&format!("/sh/{k}/n"))
                    .and_then(Value::as_str)
                    .map(String::from)
            };
            // each end: a shape name, or {n, s?, t?} (n a shape name, s the side 0 top, 1 right,
            // 2 bottom, 3 left, t 0-1 along that side), or from_side/from_t flat; names resolve
            // in op order, so a shape added earlier in the same call can be named. A side or
            // position given here is pinned: a later move keeps it. An end the op does not
            // mention stays as it was.
            let (from, fs, ft, fg) = end_spec(o, "from", cur(&c.es[i].v, "a"))?;
            let (to, ts, tt, tg) = end_spec(o, "to", cur(&c.es[i].v, "b"))?;
            let (a, b) = (c.shape(&from)?, c.shape(&to)?);
            let (va, vb) = (c.es[a].v.clone(), c.es[b].v.clone());
            let (sa, sb) = auto_sides(&va, &vb);
            // `soft` marks a printed lint fix: what it holds is not the caller's pin
            let soft = if o.get("soft").and_then(Value::as_bool) == Some(true) {
                2
            } else {
                0
            };
            let held = |s, t| match pin_of(s, t) {
                0 => 0,
                p => p + soft,
            };
            let sh = &mut c.edit(i)["sh"];
            if fg {
                sh["a"] = end_json(node(&va).unwrap_or(""), fs.unwrap_or(sa), ft.unwrap_or(0.5), held(fs, ft));
            }
            if tg {
                sh["b"] = end_json(node(&vb).unwrap_or(""), ts.unwrap_or(sb), tt.unwrap_or(0.5), held(ts, tt));
            }
            c.forced.insert(i);
        }
        "reroute" => {
            // pick the sides and the lanes of arrows again: `ids` are arrows, or shapes (every
            // arrow on them), or `all`; `unpin` also frees ends that were pinned
            let all = o.get("all").and_then(Value::as_bool) == Some(true)
                || o.get("ids").and_then(Value::as_str) == Some("all");
            let unpin = o.get("unpin").and_then(Value::as_bool) == Some(true);
            let mut hit: Vec<usize> = Vec::new();
            if all {
                hit = (0..c.es.len())
                    .filter(|&i| !c.es[i].dead && kind(&c.es[i].v) == Some("line"))
                    .collect();
            } else {
                for id in ids_of(o)? {
                    let i = c.find(&id)?;
                    if kind(&c.es[i].v) == Some("line") {
                        hit.push(i);
                    } else if let Some(n) = node(&c.es[i].v).map(String::from) {
                        for (j, e) in c.es.iter().enumerate() {
                            let on = |k: &str| {
                                e.v.pointer(&format!("/sh/{k}/n")).and_then(Value::as_str)
                                    == Some(n.as_str())
                            };
                            if !e.dead && kind(&e.v) == Some("line") && (on("a") || on("b")) {
                                hit.push(j);
                            }
                        }
                    } else {
                        return Err(format!("{id}: not an arrow or a shape"));
                    }
                }
            }
            for i in hit {
                if unpin {
                    for k in ["a", "b"] {
                        if let Some(e) = c.es[i].v["sh"].get_mut(k).and_then(Value::as_object_mut) {
                            if e.remove("p").is_some() {
                                c.es[i].dirty = true;
                            }
                        }
                    }
                }
                c.forced.insert(i);
            }
        }
        "layout" => layout(c, o)?,
        "copy" => {
            let i = c.find(o.get("id").and_then(Value::as_str).unwrap_or(""))?;
            let (dx, dy) = (num(o, "dx")?.unwrap_or(0.05), num(o, "dy")?.unwrap_or(0.05));
            let mut v = c.es[i].v.clone();
            let mut p = pts(&v);
            for (j, x) in p.iter_mut().enumerate() {
                if j % 3 == 0 {
                    *x += dx;
                } else if j % 3 == 1 {
                    *x += dy;
                }
            }
            set_pts(&mut v, &p);
            if is_shape(&v) {
                let name = o.get("name").and_then(Value::as_str).unwrap_or("");
                c.name_free(name)?;
                v["sh"]["n"] = json!(name);
            } else if kind(&v) == Some("line") {
                // A copy of an arrow is a free one: it joins nothing.
                if let Some(sh) = v["sh"].as_object_mut() {
                    sh.remove("a");
                    sh.remove("b");
                    sh.remove("w");
                }
            }
            c.add(v);
        }
        "delete" => {
            for id in ids_of(o)? {
                let i = c.find(&id)?;
                c.es[i].dead = true;
                // Arrows of yours that joined this shape are left free, not dangling.
                if let Some(n) = node(&c.es[i].v).map(String::from) {
                    for e in c.es.iter_mut().filter(|e| !e.dead) {
                        for end in ["a", "b"] {
                            if e.v.pointer(&format!("/sh/{end}/n")).and_then(Value::as_str)
                                == Some(&n)
                            {
                                if let Some(sh) = e.v["sh"].as_object_mut() {
                                    sh.remove(end);
                                }
                                e.dirty = true;
                            }
                        }
                    }
                }
            }
        }
        "set_text" => {
            let i = c.find(o.get("id").and_then(Value::as_str).unwrap_or(""))?;
            let t = text_of(o, "text")?;
            match kind(&c.es[i].v) {
                Some("text") => c.edit(i)["txt"] = json!(t.ok_or("text: needed")?),
                Some(k) if is_shape(&c.es[i].v) || k == "line" => match t {
                    Some(t) => c.edit(i)["sh"]["l"] = json!(t),
                    // text null or missing clears the label
                    None => {
                        if let Some(sh) = c.edit(i)["sh"].as_object_mut() {
                            sh.remove("l");
                        }
                    }
                },
                _ => return Err("set_text: only shapes, arrows and text items".into()),
            }
        }
        "undo" => return Err("undo: only as the FIRST op of a call".into()),
        _ => {
            return Err(format!(
                "unknown op {op:?}; the ops are add_shape add_text add_line add_stroke set_style set_text move move_by resize fit_frame split_frame repoint reroute layout copy delete order set_board undo (undo only as the first op)"
            ))
        }
    }
    Ok(())
}

/// A shape a layout may move: a shape of yours, not a frame (a frame is a container, laid out
/// by what it holds).
fn layout_shape(c: &Ctx, key: &str) -> Result<usize, String> {
    let i = shape_by(c, key)?;
    if kind(&c.es[i].v) == Some("frame") {
        return Err(format!(
            "{key}: a frame cannot be laid out; lay out the shapes in it"
        ));
    }
    Ok(i)
}

/// A shape of yours by its id or its name.
fn shape_by(c: &Ctx, key: &str) -> Result<usize, String> {
    let i = c.find(key).or_else(|_| c.shape(key))?;
    if is_shape(&c.es[i].v) {
        Ok(i)
    } else {
        Err(format!("{key}: not a shape"))
    }
}

/// The `layout` op: put shapes into tiers, each tier a column (`mode` columns: tiers run left to
/// right, a tier's shapes stack top to bottom) or a row (`mode` tiers or rows: tiers run top to
/// bottom, a tier's shapes run left to right). Sizes are kept. The tiers come from, in order:
/// `tiers` (lists of shape names or ids), `by: "group"` (a shape's innermost group; `tier_order`
/// lists the group names in the order wanted), or else the arrows between the shapes (a layered
/// layout: each shape one tier after what points at it, ordered in each tier to cut crossings).
/// `order` (shape names) fixes the order inside a tier; otherwise it is the order the shapes
/// stand in now. `gap` is between shapes of a tier, `tier_gap` between tiers, `x` and `y` the
/// top-left of the result (default: round the middle of the shapes as they are now), `align`
/// start|center|end places each tier against the longest one. The result is kept inside the
/// page (gaps shrink to fit; if the shapes cannot fit at all it is refused, naming the page).
/// The arrows on the shapes are re-routed afterwards, like after any move.
fn layout(c: &mut Ctx, o: &Value) -> Result<(), String> {
    let columns = match o.get("mode").and_then(Value::as_str).unwrap_or("columns") {
        "columns" => true,
        "tiers" | "rows" => false,
        m => {
            return Err(format!(
                "mode {m:?}: columns, rows or tiers (tiers are rows)"
            ))
        }
    };
    // how the tiers are found when none are given: by `group` or by `arrows` (the default)
    let by_group = match o.get("by") {
        None => false,
        Some(v) => match v.as_str() {
            Some("group") => true,
            Some("arrows") => false,
            _ => return Err(format!("by {v}: group or arrows (or leave it out)")),
        },
    };
    let gap = num(o, "gap")?.unwrap_or(0.04);
    let tier_gap = num(o, "tier_gap")?.unwrap_or((gap * 2.5).max(0.08));
    if !(0.0..=1.0).contains(&gap) || !(0.0..=2.0).contains(&tier_gap) {
        return Err("gap and tier_gap: 0 to 1 (board units)".into());
    }
    // `partners`: centred in the tier, then each shape moves level with the middle of the shapes
    // it is joined to in the tiers before it (the order of wb_diagram's align: partners)
    let partners = o.get("align").and_then(Value::as_str) == Some("partners");
    let align = match o.get("align").and_then(Value::as_str).unwrap_or("center") {
        "start" => 0.0,
        "center" | "centre" | "partners" => 0.5,
        "end" => 1.0,
        a => return Err(format!("align {a:?}: start, center, end or partners")),
    };
    let names = |k: &str| -> Result<Vec<String>, String> {
        match o.get(k) {
            None => Ok(vec![]),
            Some(a) => a
                .as_array()
                .and_then(|a| a.iter().map(|x| x.as_str().map(String::from)).collect())
                .ok_or_else(|| format!("{k}: a list of names")),
        }
    };
    // the shapes
    let mut sel: Vec<usize> = Vec::new();
    let mut tiers: Vec<Vec<usize>> = Vec::new();
    if let Some(t) = o.get("tiers") {
        for tier in t
            .as_array()
            .ok_or("tiers: a list of lists of shape names")?
        {
            let mut row = Vec::new();
            for k in tier
                .as_array()
                .ok_or("tiers: a list of lists of shape names")?
            {
                let i = layout_shape(c, k.as_str().unwrap_or(""))?;
                if sel.contains(&i) {
                    return Err(format!("{}: in two tiers", k.as_str().unwrap_or("")));
                }
                sel.push(i);
                row.push(i);
            }
            if !row.is_empty() {
                tiers.push(row);
            }
        }
    }
    let given = !tiers.is_empty();
    if o.get("all").and_then(Value::as_bool) == Some(true) {
        if given {
            return Err("all: not with tiers (the tiers name the shapes)".into());
        }
        for (i, e) in c.es.iter().enumerate() {
            // a diagram's colour key stays where it is
            let key = node(&e.v).is_some_and(|n| n.starts_with(crate::readability::KEY_PREFIX));
            if !e.dead && is_shape(&e.v) && kind(&e.v) != Some("frame") && !key {
                sel.push(i);
            }
        }
        if sel.len() > MAX_LAYOUT_SHAPES {
            return Err(format!(
                "all: {} shapes is more than a layout takes ({MAX_LAYOUT_SHAPES}): name the ones to lay out with ids or tiers",
                sel.len()
            ));
        }
    } else if o.get("ids").is_some() {
        for id in names("ids")? {
            let i = layout_shape(c, &id)?;
            if given && !sel.contains(&i) {
                return Err(format!("{id}: named in ids but in no tier"));
            }
            if !sel.contains(&i) {
                sel.push(i);
            }
        }
    }
    if sel.len() > MAX_LAYOUT_SHAPES {
        return Err(format!(
            "layout: {} shapes is more than a layout takes ({MAX_LAYOUT_SHAPES})",
            sel.len()
        ));
    }
    if sel.is_empty() {
        return Err("layout: name the shapes with ids or tiers, or give all: true".into());
    }
    let size = |c: &Ctx, i: usize| {
        let b = bbox(&c.es[i].v).unwrap_or_default();
        (b.0, b.1, b.2 - b.0, b.3 - b.1)
    };
    let here = |c: &Ctx, i: usize| {
        let (x, y, w, h) = size(c, i);
        (x + w / 2.0, y + h / 2.0)
    };
    // the shapes as they stand: the order inside a tier starts from it
    let stand = |c: &Ctx, i: usize| {
        let (cx, cy) = here(c, i);
        if columns {
            (cy, cx)
        } else {
            (cx, cy)
        }
    };
    if !given {
        if by_group {
            let key = |c: &Ctx, i: usize| -> String {
                c.es[i]
                    .v
                    .pointer("/sh/g")
                    .and_then(Value::as_array)
                    .and_then(|g| g.last())
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let mut keys: Vec<String> = names("tier_order")?;
            for &i in &sel {
                let k = key(c, i);
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            // shapes with no group are the last tier
            if let Some(p) = keys.iter().position(String::is_empty) {
                let e = keys.remove(p);
                keys.push(e);
            }
            for k in &keys {
                let row: Vec<usize> = sel.iter().copied().filter(|&i| key(c, i) == *k).collect();
                if !row.is_empty() {
                    tiers.push(row);
                }
            }
        } else {
            tiers = layered(c, &sel, columns);
        }
    }
    // order inside a tier: `order` names first, then barycentre (layered) or the current order
    let order = names("order")?;
    let rank_of = |c: &Ctx, i: usize| {
        order
            .iter()
            .position(|n| node(&c.es[i].v) == Some(n.as_str()) || reported(&c.es[i].v) == n)
    };
    for t in tiers.iter_mut() {
        if !given && order.is_empty() {
            continue; // layered already ordered them
        }
        if given && order.is_empty() {
            continue; // an explicit list keeps its own order
        }
        t.sort_by(|&a, &b| match (rank_of(c, a), rank_of(c, b)) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            _ => stand(c, a)
                .partial_cmp(&stand(c, b))
                .unwrap_or(std::cmp::Ordering::Equal),
        });
    }
    if by_group && order.is_empty() {
        for t in tiers.iter_mut() {
            t.sort_by(|&a, &b| {
                stand(c, a)
                    .partial_cmp(&stand(c, b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
    }
    // sizes: along the tiers (`across`) and inside one (`along`)
    let dims = |c: &Ctx, i: usize| {
        let (_, _, w, h) = size(c, i);
        if columns {
            (w, h)
        } else {
            (h, w)
        }
    };
    let thick: Vec<f64> = tiers
        .iter()
        .map(|t| t.iter().map(|&i| dims(c, i).0).fold(0.0, f64::max))
        .collect();
    let used: Vec<f64> = tiers
        .iter()
        .map(|t| t.iter().map(|&i| dims(c, i).1).sum::<f64>())
        .collect();
    let (lo, hi) = if columns {
        (PAGE_X, PAGE_Y)
    } else {
        (PAGE_Y, PAGE_X)
    };
    // lo: the span the tiers run along; hi: the span inside a tier
    let (span_a, span_b) = (lo.1 - lo.0, hi.1 - hi.0);
    let nt = tiers.len() as f64;
    let longest = tiers
        .iter()
        .zip(&used)
        .map(|(t, u)| u + gap * (t.len() as f64 - 1.0))
        .fold(0.0, f64::max);
    let (mut gap, mut tier_gap) = (gap, tier_gap);
    // shrink the gaps to fit the page; refuse if the sizes alone do not
    let need_a = thick.iter().sum::<f64>();
    let need_b = used.iter().cloned().fold(0.0, f64::max);
    let widest = tiers.iter().map(Vec::len).max().unwrap_or(1) as f64;
    let (tot_a, tot_b) = (need_a + tier_gap * (nt - 1.0), longest);
    if tot_a > span_a {
        tier_gap = ((span_a - need_a) / (nt - 1.0).max(1.0)).max(0.0);
    }
    if tot_b > span_b {
        gap = ((span_b - need_b) / (widest - 1.0).max(1.0)).max(0.0);
    }
    let across = need_a + tier_gap * (nt - 1.0);
    let inside = tiers
        .iter()
        .zip(&used)
        .map(|(t, u)| u + gap * (t.len() as f64 - 1.0))
        .fold(0.0, f64::max);
    if across > span_a + 1e-9 || inside > span_b + 1e-9 {
        return Err(format!(
            "layout: the shapes need {:.2} x {:.2} even with no gaps; the page is {}",
            if columns { across } else { inside },
            if columns { inside } else { across },
            page_words()
        ));
    }
    // where it starts: x and y of the top-left, else round the middle of the shapes now
    let (mut mx, mut my, mut n) = (0.0, 0.0, 0.0);
    for &i in &sel {
        let (cx, cy) = here(c, i);
        mx += cx;
        my += cy;
        n += 1.0;
    }
    let (w, h) = if columns {
        (across, inside)
    } else {
        (inside, across)
    };
    let x0 = match num(o, "x")? {
        Some(x) => x,
        None => mx / n - w / 2.0,
    };
    let y0 = match num(o, "y")? {
        Some(y) => y,
        None => my / n - h / 2.0,
    };
    let x0 = x0.clamp(PAGE_X.0, (PAGE_X.1 - w).max(PAGE_X.0));
    let y0 = y0.clamp(PAGE_Y.0, (PAGE_Y.1 - h).max(PAGE_Y.0));
    let (origin_a, origin_b) = if columns { (x0, y0) } else { (y0, x0) };
    let mut a = origin_a;
    // where each shape goes: (across, along) of its top-left corner
    let mut put: Vec<(usize, f64, f64)> = Vec::new();
    let mut tier_of: Vec<(usize, usize)> = Vec::new();
    for (k, t) in tiers.iter().enumerate() {
        let len = used[k] + gap * (t.len() as f64 - 1.0);
        let mut b = origin_b + (inside - len) * align;
        for &i in t {
            let (d_across, d_along) = dims(c, i);
            // each shape is centred across its tier
            put.push((i, a + (thick[k] - d_across) / 2.0, b));
            tier_of.push((i, k));
            b += d_along + gap;
        }
        a += thick[k] + tier_gap;
    }
    if partners {
        let lo_b = if columns { PAGE_Y.0 } else { PAGE_X.0 };
        let hi_b = if columns { PAGE_Y.1 } else { PAGE_X.1 };
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for e in
            c.es.iter()
                .filter(|e| !e.dead && kind(&e.v) == Some("line"))
        {
            let end = |k: &str| {
                let n = e.v.pointer(&format!("/sh/{k}/n")).and_then(Value::as_str)?;
                sel.iter().copied().find(|&i| node(&c.es[i].v) == Some(n))
            };
            if let (Some(x), Some(y)) = (end("a"), end("b")) {
                pairs.push((x, y));
            }
        }
        let tier = |i: usize| tier_of.iter().find(|t| t.0 == i).map(|t| t.1);
        for (k, t) in tiers.iter().enumerate().skip(1) {
            let mut want: Vec<(f64, usize)> = Vec::new();
            for &i in t {
                let nb = put
                    .iter()
                    .find(|p| p.0 == i)
                    .map(|p| p.2)
                    .unwrap_or_default();
                let mut centre = nb + dims(c, i).1 / 2.0;
                let ps: Vec<f64> = pairs
                    .iter()
                    .filter_map(|&(x, y)| match (x == i, y == i) {
                        (true, false) => Some(y),
                        (false, true) => Some(x),
                        _ => None,
                    })
                    .filter(|&j| tier(j).is_some_and(|tj| tj < k))
                    .filter_map(|j| {
                        put.iter()
                            .find(|p| p.0 == j)
                            .map(|p| p.2 + dims(c, j).1 / 2.0)
                    })
                    .collect();
                if !ps.is_empty() {
                    centre = ps.iter().sum::<f64>() / ps.len() as f64;
                }
                want.push((centre, i));
            }
            want.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
            let mut edge = f64::MIN;
            let mut tops: Vec<(usize, f64)> = Vec::new();
            for (centre, i) in want {
                let d = dims(c, i).1;
                let top = (centre - d / 2.0).max(edge);
                edge = top + d + gap;
                tops.push((i, top));
            }
            // keep the tier on the page: lift it if it runs off the far end, lower it if off the near
            let first = tops.iter().map(|x| x.1).fold(f64::MAX, f64::min);
            let last = tops
                .iter()
                .map(|x| x.1 + dims(c, x.0).1)
                .fold(f64::MIN, f64::max);
            let mut shift = 0.0;
            if last > hi_b {
                shift = hi_b - last;
            }
            if first + shift < lo_b {
                shift = lo_b - first;
            }
            for (i, top) in tops {
                if let Some(p) = put.iter_mut().find(|p| p.0 == i) {
                    p.2 = top + shift;
                }
            }
        }
    }
    for (i, na, nb) in put {
        let (nx, ny) = if columns { (na, nb) } else { (nb, na) };
        let (ox, oy, _, _) = size(c, i);
        let (dx, dy) = (nx - ox, ny - oy);
        let mut p = pts(&c.es[i].v);
        for (j, v) in p.iter_mut().enumerate() {
            if j % 3 == 0 {
                *v += dx;
            } else if j % 3 == 1 {
                *v += dy;
            }
        }
        if dx.abs() > 1e-9 || dy.abs() > 1e-9 {
            set_pts(c.edit(i), &p);
        }
    }
    Ok(())
}

/// The most shapes one `layout` places (it works the shapes, arrows and tiers in loops).
const MAX_LAYOUT_SHAPES: usize = 500;
/// The deepest the layered layout's cycle-finding walk goes before it stops descending.
const MAX_WALK_DEPTH: usize = 200;

/// The layered layout's tiers: a shape sits one tier after the arrows that point at it (arrows
/// that would close a loop are ignored), and each tier is ordered by where its neighbours stand
/// in the tier before and after it, so arrows cross less.
fn layered(c: &Ctx, sel: &[usize], columns: bool) -> Vec<Vec<usize>> {
    let pos = |i: usize| {
        let b = bbox(&c.es[i].v).unwrap_or_default();
        let (cx, cy) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
        if columns {
            (cy, cx)
        } else {
            (cx, cy)
        }
    };
    let idx = |name: &str| sel.iter().position(|&i| node(&c.es[i].v) == Some(name));
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut seen: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    for e in
        c.es.iter()
            .filter(|e| !e.dead && kind(&e.v) == Some("line"))
    {
        let end = |k: &str| {
            e.v.pointer(&format!("/sh/{k}/n"))
                .and_then(Value::as_str)
                .and_then(idx)
        };
        if let (Some(a), Some(b)) = (end("a"), end("b")) {
            if a != b && seen.insert((a, b)) {
                edges.push((a, b));
            }
        }
    }
    let n = sel.len();
    // break cycles: a depth-first walk from the shapes in their present order; an edge to a
    // shape still on the walk is a back edge
    let mut start: Vec<usize> = (0..n).collect();
    start.sort_by(|&a, &b| {
        pos(sel[a])
            .partial_cmp(&pos(sel[b]))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let (mut state, mut keep) = (vec![0u8; n], edges.clone());
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b) in &edges {
        out_edges[a].push(b);
    }
    fn walk(
        u: usize,
        depth: usize,
        out_edges: &[Vec<usize>],
        state: &mut [u8],
        keep: &mut Vec<(usize, usize)>,
    ) {
        state[u] = 1;
        for &b in &out_edges[u] {
            match state[b] {
                0 if depth < MAX_WALK_DEPTH => walk(b, depth + 1, out_edges, state, keep),
                1 => keep.retain(|e| *e != (u, b)),
                _ => {}
            }
        }
        state[u] = 2;
    }
    for &u in &start {
        if state[u] == 0 {
            walk(u, 0, &out_edges, &mut state, &mut keep);
        }
    }
    let mut rank = vec![0usize; n];
    for _ in 0..n {
        for &(a, b) in &keep {
            rank[b] = rank[b].max(rank[a] + 1);
        }
    }
    let depth = rank.iter().max().copied().unwrap_or(0) + 1;
    let mut tiers: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for &u in &start {
        tiers[rank[u]].push(u);
    }
    // barycentre sweeps, down then up
    let slot = |tiers: &Vec<Vec<usize>>, u: usize| {
        tiers
            .iter()
            .find_map(|t| t.iter().position(|&x| x == u).map(|p| p as f64))
    };
    for pass in 0..4 {
        let order: Vec<usize> = if pass % 2 == 0 {
            (1..depth).collect()
        } else {
            (0..depth.saturating_sub(1)).rev().collect()
        };
        for r in order {
            let toward = if pass % 2 == 0 { r - 1 } else { r + 1 };
            let snapshot = tiers.clone();
            let mut keyed: Vec<(f64, usize)> = tiers[r]
                .iter()
                .enumerate()
                .map(|(k, &u)| {
                    let nb: Vec<f64> = keep
                        .iter()
                        .filter_map(|&(a, b)| {
                            let other = if a == u {
                                b
                            } else if b == u {
                                a
                            } else {
                                return None;
                            };
                            (rank[other] == toward)
                                .then(|| slot(&snapshot, other))
                                .flatten()
                        })
                        .collect();
                    (
                        if nb.is_empty() {
                            k as f64
                        } else {
                            nb.iter().sum::<f64>() / nb.len() as f64
                        },
                        u,
                    )
                })
                .collect();
            keyed.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
            tiers[r] = keyed.into_iter().map(|(_, u)| u).collect();
        }
    }
    tiers
        .into_iter()
        .filter(|t| !t.is_empty())
        .map(|t| t.into_iter().map(|u| sel[u]).collect())
        .collect()
}

/// The board as the lints read it.
fn lint_board(c: &Ctx) -> Vec<Value> {
    c.es.iter()
        .filter(|e| !e.dead)
        .map(|e| {
            let v = &e.v;
            let mut f = json!({"t":"s","id":v["id"],"c":v["c"],"w":v["w"],"pts":v["pts"]});
            if let Some(t) = v.get("txt") {
                f["txt"] = t.clone();
            }
            if let Some(sh) = v.get("sh") {
                f["sh"] = sh.clone();
            }
            f
        })
        .collect()
}

/// Crossings, and the border_hug runs per arrow, of `items`.
fn reroute_score(items: &[Value]) -> (u64, std::collections::HashMap<String, u64>) {
    let said = crate::lint::lint_with(items, 100_000, false);
    let mut crossings = 0;
    let mut hug: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for f in &said {
        match f["lint"].as_str() {
            Some("crossings") => crossings = f["count"].as_u64().unwrap_or(0),
            Some("border_hug") => {
                *hug.entry(f["id"].as_str().unwrap_or_default().to_string())
                    .or_default() += 1;
            }
            _ => {}
        }
    }
    (crossings, hug)
}

/// Whether the call itself changed which shape an end of this arrow is on, a pinned end's place,
/// or its kind of route: its old route then belongs to an arrow the caller no longer asks for.
fn asked_anew(e: &E) -> bool {
    let Some(was) = e
        .old
        .as_deref()
        .and_then(|o| serde_json::from_str::<Value>(o).ok())
    else {
        return false;
    };
    let differs = |k: String| was.pointer(&k) != e.v.pointer(&k);
    differs("/sh/rt".into())
        || ["a", "b"].iter().any(|end| {
            let pinned = e.v.pointer(&format!("/sh/{end}/p")).is_some();
            differs(format!("/sh/{end}/n"))
                || (pinned
                    && ["s", "t", "p"]
                        .iter()
                        .any(|k| differs(format!("/sh/{end}/{k}"))))
        })
}

/// A reroute is scored (item 134): an arrow it redrew whose route now runs along an outline it
/// did not run along before goes back to the route it had, and when the board still has more
/// crossings than before, every arrow whose shapes did not move in this call goes back. Arrows
/// whose shapes moved must follow them and are never put back, and neither is one whose end or
/// route this call changed.
fn keep_reroute_honest(c: &mut Ctx, snap: &[(Value, bool)]) {
    if snap.len() != c.es.len() {
        return;
    }
    let board = |c: &Ctx| lint_board(c);
    let before: Vec<Value> = {
        // the board as it was before the reroute: swap the snapshot in, read, swap back
        let now: Vec<Value> = c.es.iter().map(|e| e.v.clone()).collect();
        for (e, (v, _)) in c.es.iter_mut().zip(snap) {
            e.v = v.clone();
        }
        let b = board(c);
        for (e, v) in c.es.iter_mut().zip(now) {
            e.v = v;
        }
        b
    };
    let moved: Vec<usize> = (0..c.es.len())
        .filter(|&i| {
            c.es[i].v != snap[i].0 && kind(&c.es[i].v) == Some("line") && c.es[i].orig.is_some()
        })
        .collect();
    let free = |c: &Ctx, i: usize| {
        ["a", "b"].iter().all(|k| {
            c.es[i]
                .v
                .pointer(&format!("/sh/{k}/n"))
                .and_then(Value::as_str)
                .and_then(|n| c.shape(n).ok())
                .is_none_or(|j| !c.es[j].dirty)
        })
    };
    let back: Vec<usize> = moved
        .into_iter()
        .filter(|&i| free(c, i) && !asked_anew(&c.es[i]))
        .collect();
    if back.is_empty() {
        return;
    }
    let (x0, h0) = reroute_score(&before);
    let (x1, h1) = reroute_score(&board(c));
    let hug_of = |h: &std::collections::HashMap<String, u64>| h.values().sum::<u64>();
    if x1 <= x0 && hug_of(&h1) <= hug_of(&h0) {
        return;
    }
    // only a crowded board is guarded: a small one is left to the reroute as it always was
    if x0 < 50 {
        return;
    }
    let name = |v: &Value| {
        v.pointer("/sh/rf")
            .and_then(Value::as_str)
            .or_else(|| v["id"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let restore = |c: &mut Ctx, i: usize| {
        c.es[i].v = snap[i].0.clone();
        c.es[i].dirty = snap[i].1;
    };
    for &i in &back {
        let n = name(&c.es[i].v);
        if h1.get(&n).copied().unwrap_or(0) > h0.get(&n).copied().unwrap_or(0) {
            restore(c, i);
        }
    }
    let (x2, h2) = reroute_score(&board(c));
    if x2 > x0 || hug_of(&h2) > hug_of(&h0) {
        for &i in &back {
            restore(c, i);
        }
    }
}

/// Keep arrows joined. Each arrow of yours whose two ends name shapes of yours is redrawn
/// between the sides it names. An arrow whose shape moved or was resized (or that a `reroute`
/// or a new end names) picks the sides of its free ends again, and arrows that share a side of
/// a shape are spread along it in the order that keeps them from crossing (the page's own
/// planner, `wb_page::lanes`). An end an agent or the page pinned (`p`) keeps its side, and
/// its position when that was pinned too. An arrow on the automatic elbow route stays on it.
/// Then the routes asked for in this call are applied, and parallel runs of routed arrows are
/// pulled apart.
fn reroute(c: &mut Ctx) {
    use wb_page::lanes::{self, LEnd, Ln};
    use wb_page::shape::{BoxKind, Node};
    let mut nodes: std::collections::HashMap<String, Node> = std::collections::HashMap::new();
    for e in c.es.iter().filter(|e| !e.dead && is_shape(&e.v)) {
        if let (Some(n), Some(b), Some(k)) = (
            node(&e.v),
            bbox(&e.v),
            kind(&e.v).and_then(BoxKind::from_key),
        ) {
            nodes.insert(
                n.to_string(),
                Node {
                    kind: k,
                    bb: [b.0, b.1, b.2, b.3],
                },
            );
        }
    }
    let mut lns: Vec<Ln> = Vec::new();
    let mut at: Vec<usize> = Vec::new();
    for i in 0..c.es.len() {
        if c.es[i].dead || kind(&c.es[i].v) != Some("line") {
            continue;
        }
        let p = pts(&c.es[i].v);
        let end = |k: &str| -> Option<LEnd> {
            let n = c.es[i].v.pointer(&format!("/sh/{k}/n"))?.as_str()?;
            nodes.get(n)?;
            Some(LEnd {
                n: n.to_string(),
                s: u8::try_from(c.es[i].v.pointer(&format!("/sh/{k}/s"))?.as_u64()?)
                    .ok()
                    .filter(|s| *s <= 3)?,
                t: c.es[i]
                    .v
                    .pointer(&format!("/sh/{k}/t"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.5),
                pin: c.es[i]
                    .v
                    .pointer(&format!("/sh/{k}/p"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(2) as u8,
            })
        };
        if let (Some(a), Some(b)) = (end("a"), end("b")) {
            // an arrow with no stored points yet is placed as if it had moved
            let (placed, p) = if p.len() == 6 {
                (true, [p[0], p[1], p[3], p[4]])
            } else {
                (false, [f64::MAX; 4])
            };
            lns.push(Ln {
                id: i.to_string(),
                a,
                b,
                p,
                force: !placed || c.forced.contains(&i),
            });
            at.push(i);
        }
    }
    for ((l, &i), d) in lns.iter().zip(&at).zip(lanes::replan(&nodes, &lns)) {
        let (na, nb) = (&nodes[&l.a.n], &nodes[&l.b.n]);
        let kname = |n: &str| {
            c.shape(n)
                .ok()
                .and_then(|j| kind(&c.es[j].v).map(String::from))
                .unwrap_or_else(|| "rect".into())
        };
        let (ka, kb) = (kname(&l.a.n), kname(&l.b.n));
        let (pa, pb) = (
            wb_page::shape::anchor_point(na.kind, &na.bb, d.a.0, d.a.1),
            wb_page::shape::anchor_point(nb.kind, &nb.bb, d.b.0, d.b.1),
        );
        let new = [pa.0, pa.1, 0.5, pb.0, pb.1, 0.5];
        let old = pts(&c.es[i].v);
        let far = old.len() != 6 || old.iter().zip(&new).any(|(x, y)| (x - y).abs() > 1e-3);
        if !(d.changed || far) {
            continue;
        }
        let was_auto = old.len() == 6 && {
            let bends: Vec<(f64, f64)> = c.es[i].v["sh"]["w"]
                .as_array()
                .map(|w| {
                    w.iter()
                        .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
                        .collect()
                })
                .unwrap_or_default();
            // the old route was automatic if it was for the old end points and old sides
            look::is_auto_sides(
                (old[0], old[1]),
                look::horizontal(&ka, l.a.s),
                (old[3], old[4]),
                look::horizontal(&kb, l.b.s),
                &bends,
            )
        };
        let sides_changed = (l.a.s, l.b.s) != (d.a.0, d.b.0);
        let horiz = (look::horizontal(&ka, d.a.0), look::horizontal(&kb, d.b.0));
        let has_bends = c.es[i].v.pointer("/sh/w").is_some();
        let routed = c.es[i].v.pointer("/sh/rt").is_some();
        let v = c.edit(i);
        v["sh"]["a"]["s"] = json!(d.a.0);
        v["sh"]["a"]["t"] = json!(r(d.a.1));
        v["sh"]["b"]["s"] = json!(d.b.0);
        v["sh"]["b"]["t"] = json!(r(d.b.1));
        set_pts(v, &new);
        // bends dragged for other sides would meet the new ones at odd angles
        if was_auto || (sides_changed && has_bends && !routed) {
            let _ = look::route(v, "elbow", Some(horiz));
        }
    }
    // the routes asked for, and every routed line again (anything it keeps off may have moved)
    let mut todo: Vec<(usize, String)> = Vec::new();
    for (i, how) in std::mem::take(&mut c.routes) {
        // asked twice in one call, the later word holds
        todo.retain(|(j, _)| *j != i);
        todo.push((i, how));
    }
    let asked = todo.len();
    for (i, e) in c.es.iter().enumerate() {
        if !e.dead && kind(&e.v) == Some("line") && !todo.iter().any(|(j, _)| *j == i) {
            if let Some(h) = e.v.pointer("/sh/rt").and_then(Value::as_str) {
                todo.push((i, h.to_string()));
            }
        }
    }
    type Path = (usize, String, Vec<(f64, f64)>);
    let mut paths: Vec<Path> = Vec::new();
    // on a dense board a line nobody asked about keeps its route while it still holds, so one
    // change does not move dozens of arrows
    let dense = todo.len() > DENSE_ROUTED;
    for (n, (i, how)) in todo.into_iter().enumerate() {
        if c.es[i].dead {
            continue;
        }
        if how == "straight" || how == "smooth" {
            rt_route(c, i, Some(&how));
        } else if let Some(w) = rt_held(c, i).filter(|_| dense && n >= asked && how == "elbow") {
            paths.push((i, how, w));
        } else if let Some(w) = rt_compute(c, i) {
            paths.push((i, how, w));
        }
    }
    // runs of routed arrows that share a channel are pulled apart
    let mut runs: Vec<Vec<(f64, f64)>> = paths
        .iter()
        .map(|(i, _, w)| {
            let p = pts(&c.es[*i].v);
            let mut v = vec![(p[0], p[1])];
            v.extend(w.iter().copied());
            v.push((p[3], p[4]));
            v
        })
        .collect();
    let gaps: Vec<f64> = paths
        .iter()
        .map(|(i, _, _)| {
            lanes::lane_gap(
                c.es[*i]
                    .v
                    .get("w")
                    .and_then(Value::as_f64)
                    .unwrap_or(LINE_W),
                None,
            )
        })
        .collect();
    let boxes: Vec<[f64; 4]> =
        c.es.iter()
            .filter(|e| !e.dead && is_shape(&e.v) && kind(&e.v) != Some("frame"))
            .filter_map(|e| bbox(&e.v).map(|b| [b.0, b.1, b.2, b.3]))
            .collect();
    lanes::separate_off(&mut runs, &gaps, &boxes, &borders(c));
    for ((i, how, _), run) in paths.into_iter().zip(runs) {
        let w: Vec<(f64, f64)> = run[1..run.len() - 1]
            .iter()
            .map(|&(x, y)| (r(x), r(y)))
            .collect();
        rt_write(c, i, &how, w);
    }
}

/// Route line `i` (S2-5): `how` is straight|elbow|curve|lazy|smooth, or None to keep the line's own
/// `rt`. A routed line keeps its ends square to the shapes it joins and, unless `av` is false,
/// off every other shape. Edits the line only when its nodes change.
fn rt_route(c: &mut Ctx, i: usize, how: Option<&str>) {
    let how = match how {
        Some(h) => h.to_string(),
        None => match c.es[i].v.pointer("/sh/rt").and_then(Value::as_str) {
            Some(h) => h.to_string(),
            None => return,
        },
    };
    if how == "straight" {
        let v = &c.es[i].v;
        if v.pointer("/sh/rt").is_none() && v.pointer("/sh/w").is_none() {
            return;
        }
        if let Some(sh) = c.edit(i)["sh"].as_object_mut() {
            sh.remove("w");
            sh.remove("rt");
            sh.remove("av");
        }
        return;
    }
    if how == "smooth" {
        rt_write(c, i, &how, Vec::new());
        return;
    }
    if let Some(w) = rt_compute(c, i) {
        rt_write(c, i, &how, w);
    }
}

/// The boxes of the frames, whose borders a route should not run along.
fn borders(c: &Ctx) -> Vec<[f64; 4]> {
    c.es.iter()
        .filter(|e| !e.dead && is_shape(&e.v) && kind(&e.v) == Some("frame"))
        .filter_map(|e| bbox(&e.v).map(|b| [b.0, b.1, b.2, b.3]))
        .collect()
}

/// Over this many routed lines a route also minds the others, and holds while it can.
const DENSE_ROUTED: usize = 40;

/// The bends the route `how` (elbow, curve or lazy) gives line `i` now.
fn rt_compute(c: &Ctx, i: usize) -> Option<Vec<(f64, f64)>> {
    let p = pts(&c.es[i].v);
    if p.len() < 6 {
        return None;
    }
    let mut own: Vec<[f64; 4]> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut end = |k: &str, at: (f64, f64)| {
        let out = (|| {
            let n = c.es[i].v.pointer(&format!("/sh/{k}/n"))?.as_str()?;
            let s = u8::try_from(c.es[i].v.pointer(&format!("/sh/{k}/s"))?.as_u64()?)
                .ok()
                .filter(|s| *s <= 3)?;
            let j = c.shape(n).ok()?;
            let b = bbox(&c.es[j].v)?;
            own.push([b.0, b.1, b.2, b.3]);
            names.push(node(&c.es[j].v)?.to_string());
            Some(wb_page::route::normal(kind(&c.es[j].v) == Some("tri"), s))
        })();
        wb_page::route::End { at, out }
    };
    let (a, b) = (end("a", (p[0], p[1])), end("b", (p[3], p[4])));
    let avoid = c.es[i].v.pointer("/sh/av").and_then(Value::as_bool) != Some(false);
    let others: Vec<[f64; 4]> =
        c.es.iter()
            .filter(|e| {
                !e.dead
                    && is_shape(&e.v)
                    && kind(&e.v) != Some("frame")
                    && !node(&e.v).is_some_and(|n| names.iter().any(|m| m == n))
            })
            .filter_map(|e| bbox(&e.v).map(|b| [b.0, b.1, b.2, b.3]))
            .collect();
    let borders = borders(c);
    let mut shapes = others.clone();
    shapes.extend(own.iter().copied());
    let foreign = wb_page::route::foreign(&borders, &shapes, a.at, b.at);
    let routed: Vec<usize> = (0..c.es.len())
        .filter(|&j| !c.es[j].dead && kind(&c.es[j].v) == Some("line"))
        .filter(|&j| c.es[j].v.pointer("/sh/rt").is_some())
        .collect();
    let runs: Vec<[(f64, f64); 2]> = if routed.len() > DENSE_ROUTED {
        routed
            .into_iter()
            .filter(|&j| j != i)
            .flat_map(|j| {
                let path = rt_path(&c.es[j].v);
                path.windows(2).map(|w| [w[0], w[1]]).collect::<Vec<_>>()
            })
            .collect()
    } else {
        Vec::new()
    };
    let wish = wb_page::route::Wish {
        frames: &borders,
        foreign: &foreign,
        runs: &runs,
    };
    Some(wb_page::route::route_wished(
        a, b, &others, &own, avoid, wish,
    ))
}

/// Line `v` as it is drawn: its ends and the bends between them.
fn rt_path(v: &Value) -> Vec<(f64, f64)> {
    let p = pts(v);
    if p.len() < 6 {
        return Vec::new();
    }
    let mut out = vec![(p[0], p[1])];
    if let Some(w) = v.pointer("/sh/w").and_then(Value::as_array) {
        out.extend(
            w.iter()
                .filter_map(|q| Some((q.get(0)?.as_f64()?, q.get(1)?.as_f64()?))),
        );
    }
    out.push((p[3], p[4]));
    out
}

/// The bends line `i` has, when they still make a route: every run level or upright and no
/// shape in the way.
fn rt_held(c: &Ctx, i: usize) -> Option<Vec<(f64, f64)>> {
    let path = rt_path(&c.es[i].v);
    let square =
        |w: &[(f64, f64)]| (w[0].0 - w[1].0).abs() < 2e-3 || (w[0].1 - w[1].1).abs() < 2e-3;
    if path.len() < 3 || !path.windows(2).all(square) {
        return None;
    }
    let shapes: Vec<[f64; 4]> =
        c.es.iter()
            .filter(|e| !e.dead && is_shape(&e.v) && kind(&e.v) != Some("frame"))
            .filter_map(|e| bbox(&e.v).map(|b| [b.0, b.1, b.2, b.3]))
            .collect();
    let (a, b) = (path[0], path[path.len() - 1]);
    let w = path[1..path.len() - 1].to_vec();
    wb_page::route::clear_of(a, &w, b, &shapes).then_some(w)
}

/// Store the bends `w` as line `i`'s route `how`, when they differ from what it has.
fn rt_write(c: &mut Ctx, i: usize, how: &str, w: Vec<(f64, f64)>) {
    // a bend on the line between its neighbours is no bend (an elbow levelled out straight)
    let w = match c.es[i].v["pts"].as_array().map(|p| {
        let g = |k: usize| p.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        ((g(0), g(1)), (g(3), g(4)))
    }) {
        Some((a, b)) if how == "elbow" => {
            let mut kept: Vec<(f64, f64)> = Vec::new();
            for k in 0..w.len() {
                let p = kept.last().copied().unwrap_or(a);
                let n = w.get(k + 1).copied().unwrap_or(b);
                let q = w[k];
                let cross = (q.0 - p.0) * (n.1 - q.1) - (q.1 - p.1) * (n.0 - q.0);
                if cross.abs() > 5e-4 * (n.0 - p.0).hypot(n.1 - p.1) {
                    kept.push(q);
                }
            }
            kept
        }
        _ => w,
    };
    // a detour never leaves the page; a clamp keeps the runs orthogonal (they share a coordinate)
    let w: Vec<(f64, f64)> = w
        .into_iter()
        .map(|(x, y)| {
            (
                x.clamp(PAGE_X.0 + 0.002, PAGE_X.1 - 0.002),
                y.clamp(PAGE_Y.0 + 0.002, PAGE_Y.1 - 0.002),
            )
        })
        .collect();
    let old: Vec<(f64, f64)> = c.es[i].v["sh"]["w"]
        .as_array()
        .map(|w| {
            w.iter()
                .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
                .collect()
        })
        .unwrap_or_default();
    let same_rt = c.es[i].v.pointer("/sh/rt").and_then(Value::as_str) == Some(how);
    let same = same_rt
        && old.len() == w.len()
        && old
            .iter()
            .zip(&w)
            .all(|(x, y)| (x.0 - y.0).abs() < 1e-4 && (x.1 - y.1).abs() < 1e-4);
    if same {
        return;
    }
    if let Some(sh) = c.edit(i)["sh"].as_object_mut() {
        sh.insert("rt".into(), json!(how));
        if w.is_empty() {
            sh.remove("w");
        } else {
            sh.insert(
                "w".into(),
                json!(w.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>()),
            );
        }
    }
}

/// Reorder the stack: items are drawn in the order they are stored, so an item moves by being
/// stored again after the ones it now sits in front of. Arrows follow their shapes' layer, and
/// frames stay behind everything whatever the order says.
fn apply_orders(c: &mut Ctx) {
    let mut orders = std::mem::take(&mut c.orders);
    for n in 0..orders.len() {
        let (sel, to) = orders[n].clone();
        let live: Vec<usize> = (0..c.es.len()).filter(|&i| !c.es[i].dead).collect();
        let picked = |i: &usize| sel.contains(i);
        let mut order = live.clone();
        match to.as_str() {
            "front" => {
                order.sort_by_key(|i| picked(i));
            }
            "back" => {
                order.sort_by_key(|i| !picked(i));
            }
            "forward" => {
                for k in (0..order.len().saturating_sub(1)).rev() {
                    if picked(&order[k]) && !picked(&order[k + 1]) {
                        order.swap(k, k + 1);
                    }
                }
            }
            _ => {
                for k in 1..order.len() {
                    if picked(&order[k]) && !picked(&order[k - 1]) {
                        order.swap(k, k - 1);
                    }
                }
            }
        }
        let Some(first) = (0..live.len()).find(|&k| order[k] != live[k]) else {
            continue;
        };
        let moved: Vec<E> = order.iter().map(|&i| c.es[i].clone()).collect();
        for (k, e) in moved.into_iter().enumerate() {
            c.es[live[k]] = e;
        }
        // the later ops name items by where they were: follow them
        for i in orders[n + 1..].iter_mut().flat_map(|o| o.0.iter_mut()) {
            if let Some(k) = order.iter().position(|&was| was == *i) {
                *i = live[k];
            }
        }
        // everything from the first change on is stored again, in the new order
        for &i in &live[first..] {
            c.es[i].dirty = true;
            c.es[i].placed = true;
        }
    }
}

/// Plan the edit. `items` are the agent's own live items; `ops` the call's list; `nonce` makes
/// the new ids; `last` is what its previous edit did (for `undo`).
pub fn plan(
    items: &[Item],
    ops: &Value,
    nonce: &str,
    last: &Last,
    auto: bool,
) -> Result<Plan, String> {
    plan_cap(items, ops, nonce, last, auto, MAX_OPS)
}

/// `plan` with a larger operation cap, for a call the relay builds itself (a ribbon).
pub fn plan_cap(
    items: &[Item],
    ops: &Value,
    nonce: &str,
    last: &Last,
    auto: bool,
    cap: usize,
) -> Result<Plan, String> {
    let ops = ops
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= cap)
        .ok_or_else(|| format!("ops: give 1 to {cap} operations"))?;
    let mut c = Ctx {
        es: items
            .iter()
            .filter_map(|it| {
                let v: Value = serde_json::from_str(&it.json).ok()?;
                Some(E {
                    orig: Some(it.id.clone()),
                    old: Some(it.json.clone()),
                    v,
                    dirty: false,
                    dead: false,
                    placed: false,
                })
            })
            .collect(),
        nonce: nonce.to_string(),
        k: 0,
        routes: Vec::new(),
        orders: Vec::new(),
        auto,
        forced: std::collections::HashSet::new(),
    };
    // the stack, as the board draws it: an edited item sits at its `z`, not at its new seq
    let key = |e: &E| {
        e.v.pointer("/sh/z")
            .and_then(Value::as_u64)
            .or_else(|| e.v.get("q").and_then(Value::as_u64))
            .unwrap_or(u64::MAX)
    };
    c.es.sort_by_key(key);
    let undoing = ops[0].get("op").and_then(Value::as_str) == Some("undo");
    if undoing {
        if last.added.is_empty() && last.removed.is_empty() {
            return Err("undo: nothing of yours to undo".into());
        }
        for id in &last.added {
            if let Ok(i) = c.find(id) {
                c.es[i].dead = true;
            }
        }
        for j in &last.removed {
            if let Ok(v) = serde_json::from_str::<Value>(j) {
                if let Some(n) = node(&v) {
                    c.name_free(n).or_else(|e| {
                        // an old cylinder still has its prefix; that is not a clash
                        if n.starts_with("cyl_") && c.shape(n).is_err() {
                            Ok(())
                        } else {
                            Err(e)
                        }
                    })?;
                }
                let mut v = v;
                v["id"] = json!(c.fresh());
                c.push(v);
            }
        }
    }
    // an `undo` first, then any further ops of the same call on what is left
    // every op is tried, so one reply reports every fault; nothing is written if any failed
    let mut errs = Vec::new();
    let mut lost: Vec<(&str, usize)> = Vec::new();
    for (n, o) in ops.iter().enumerate().skip(usize::from(undoing)) {
        let name = o.get("op").and_then(Value::as_str).unwrap_or("?");
        let filled = fitted_later(o, &ops[n + 1..]);
        let asked = filled.as_ref().unwrap_or(o);
        let mut here = faults(asked);
        let done = one(&mut c, asked);
        // now, so a later op of the call (a layout) places the shape at its grown height
        let todo: Vec<usize> = (0..c.es.len())
            .filter(|&i| !c.es[i].dead && (c.es[i].orig.is_none() || c.es[i].dirty))
            .collect();
        for i in todo {
            grow_clear(&mut c, i);
        }
        if let Err(e) = done {
            if !here.contains(&e) {
                // a shape an earlier, refused op should have added is not a fault of its own
                let after = lost.iter().find(|l| refers_to(o).contains(&l.0));
                here.push(match after {
                    Some((_, k)) => format!("{e} (may follow from op {k})"),
                    None => e,
                });
            }
        }
        if !here.is_empty() {
            if name == "add_shape" {
                if let Some(s) = o.get("name").and_then(Value::as_str) {
                    lost.push((s, n + 1));
                }
            }
            errs.extend(here.iter().map(|e| format!("op {} ({name}): {e}", n + 1)));
        }
    }
    if !errs.is_empty() {
        return Err(all_faults(errs));
    }
    if ops.len() > usize::from(undoing) {
        let snap: Vec<(Value, bool)> = if c.forced.is_empty() {
            Vec::new()
        } else {
            c.es.iter().map(|e| (e.v.clone(), e.dirty)).collect()
        };
        reroute(&mut c);
        keep_reroute_honest(&mut c, &snap);
        apply_orders(&mut c);
    }
    let mut undo = Vec::new();
    let mut frames = Vec::new();
    let mut now = Last::default();
    // per frame: Some(true) new, Some(false) changed, None stored again as it was
    let mut is_new: Vec<Option<bool>> = Vec::new();
    for e in &c.es {
        let make = |e: &E| {
            let v = &e.v;
            let mut f = json!({"t":"s","id":v["id"],"c":v["c"],"w":v["w"],"pts":v["pts"]});
            if let Some(t) = v.get("txt") {
                f["txt"] = t.clone();
            }
            if let Some(sh) = v.get("sh") {
                f["sh"] = sh.clone();
            }
            f
        };
        match (&e.orig, e.dead, e.dirty) {
            (Some(o), true, _) => {
                undo.push(o.clone());
                now.removed.extend(e.old.clone());
            }
            (Some(o), false, true) => {
                undo.push(o.clone());
                now.removed.extend(e.old.clone());
                // Ids may not be reused: the edited copy is a new item, which keeps the
                // stable reference the agent knows (the old id, if it had none yet).
                let mut f = make(e);
                if f["sh"].is_object() && f["sh"].get("rf").is_none() {
                    f["sh"]["rf"] = json!(o);
                }
                // the copy keeps the place of the item it replaces (`z`), unless an order op
                // moved it
                if f["sh"].is_object() {
                    if e.placed {
                        f["sh"].as_object_mut().map(|m| m.remove("z"));
                    } else if f["sh"].get("z").is_none() {
                        if let Some(q) = e.v.get("q").and_then(Value::as_u64) {
                            f["sh"]["z"] = json!(q);
                        }
                    }
                }
                let id = format!("{}{}", c.nonce, 1000 + frames.len());
                f["id"] = json!(id);
                now.added.push(id);
                frames.push(f);
                is_new.push((!untouched(e)).then_some(false));
            }
            (None, false, _) => {
                now.added
                    .push(e.v["id"].as_str().unwrap_or_default().to_string());
                frames.push(make(e));
                is_new.push(Some(true));
            }
            _ => {}
        }
    }
    if frames.is_empty() && undo.is_empty() {
        // a reroute that finds every arrow already placed is an answer, not an error
        if ops.iter().all(|o| o["op"] == "reroute") {
            let said = json!({"added":[],"changed":[],"removed":[],
                "reason":"every arrow is already where a reroute would put it"});
            return Ok(Plan {
                undo,
                frames,
                last: last.clone(),
                said,
            });
        }
        return Err("nothing changed".into());
    }
    if frames.len() + undo.len() > crate::room::MAX_BATCH {
        return Err("too many changes in one call; send fewer".into());
    }
    check_bounds(&frames)?;
    // The agent is told stable ids: the reference of what it made, and of what it changed.
    let refs_of = |new: bool| -> Vec<String> {
        frames
            .iter()
            .zip(&is_new)
            .filter(|(_, n)| **n == Some(new))
            .map(|(f, _)| reported(&json!({"id":f["id"],"sh":f["sh"]})).to_string())
            .collect()
    };
    let (mut added, mut changed) = (refs_of(true), refs_of(false));
    let mut gone: Vec<&str> =
        c.es.iter()
            .filter(|e| e.dead && e.orig.is_some())
            .map(|e| reported(&e.v))
            .collect();
    if undoing {
        // an undo puts back the item an edit replaced: its reference was taken away and given
        // back in one call, which is a change, not an add and a remove (feedback 40)
        let both: Vec<String> = added
            .iter()
            .filter(|a| gone.contains(&a.as_str()))
            .cloned()
            .collect();
        added.retain(|a| !both.contains(a));
        gone.retain(|g| !both.iter().any(|b| b == g));
        changed.extend(both);
    }
    let said = json!({"added":added,"changed":changed,"removed":gone});
    Ok(Plan {
        undo,
        frames,
        last: now,
        said,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plan sees only the caller's own layer: a rect of "mine", id `a1`. Another agent's
    /// shape "theirs", id `b1`, is on the board but never handed to `plan`.
    fn mine() -> Vec<Item> {
        let v = json!({"id":"a1","c":INK,"w":LINE_W,"pts":[0.1,0.1,0.5,0.3,0.2,0.5],
            "sh":{"k":"rect","n":"mine","f":false}});
        vec![Item {
            id: "a1".into(),
            json: v.to_string(),
        }]
    }

    fn run(ops: Value) -> Result<Plan, String> {
        plan(&mine(), &ops, "n", &Last::default(), true)
    }

    #[test]
    fn a_wrapped_three_line_paragraph_is_the_same_in_svg_and_png_and_the_box_grows_taller() {
        let text = "nnnnnnnnnn oooooooooo uuuuuuuuuu";
        let add = |wrap: bool| {
            let p = run(
                json!([{"op":"add_shape","name":"key","x":0.5,"y":0.3,"w":0.2,"h":0.03,
                "text":text,"style":{"font_size":0.02,"wrap":wrap}}]),
            )
            .expect("planned");
            wb_page::proto::Item::from_value(&p.frames[0]).expect("an item")
        };
        // off (the default): the box keeps the size asked for
        let plain = add(false);
        assert!(
            (plain.pts[4] - plain.pts[1] - 0.03).abs() < 1e-4,
            "{plain:?}"
        );

        let it = add(true);
        let (x, y, w, h) = (
            it.pts[0],
            it.pts[1],
            it.pts[3] - it.pts[0],
            it.pts[4] - it.pts[1],
        );
        assert!((w - 0.2).abs() < 1e-4 && h > 0.072, "w {w} h {h}");

        let svg = wb_page::svg::export(&[it], Some("#ffffff"));
        assert_eq!(svg.matches("<text").count(), 3, "{svg}");
        for word in text.split(' ') {
            assert!(svg.contains(&format!(">{word}<")), "{word}: {svg}");
        }
        // the PNG, inside the outline: three separate bands of ink
        let bw = wb_page::svg::BW;
        let view = [x * bw + 4.0, y * bw + 4.0, w * bw - 8.0, h * bw - 8.0];
        let (png, ..) = crate::render::png(&svg, Some(view), None, None).expect("a PNG");
        let pm = resvg::tiny_skia::Pixmap::decode_png(&png).expect("decoded");
        let (mut bands, mut inked) = (0, false);
        for row in pm.data().chunks(pm.width() as usize * 4) {
            let dark = row.chunks(4).any(|p| p[0] < 128);
            bands += usize::from(dark && !inked);
            inked = dark;
        }
        assert_eq!(bands, 3, "{svg}");
    }

    #[test]
    fn turning_wrap_on_grows_an_existing_box_and_never_widens_it() {
        let v = json!({"id":"a1","c":INK,"w":LINE_W,"pts":[0.1,0.1,0.5,0.3,0.13,0.5],
            "sh":{"k":"rect","n":"mine","f":false,"l":"one two three four five six seven eight nine ten eleven twelve"}});
        let have = vec![Item {
            id: "a1".into(),
            json: v.to_string(),
        }];
        let ops = json!([{"op":"set_style","id":"mine","style":{"wrap":true}}]);
        let p = plan(&have, &ops, "n", &Last::default(), true).expect("planned");
        let pts = &p.frames[0]["pts"];
        assert_eq!(p.frames[0]["sh"]["wr"], json!(true));
        assert!((pts[3].as_f64().unwrap() - 0.3).abs() < 1e-6, "{pts}");
        assert!(pts[4].as_f64().unwrap() > 0.14, "{pts}");
    }

    #[test]
    fn wrap_grows_a_box_away_from_a_free_line_below_it() {
        let text = "one two three four five six seven eight nine ten eleven twelve";
        let b = json!({"id":"a1","c":INK,"w":LINE_W,"pts":[0.1,0.2,0.5,0.3,0.23,0.5],
            "sh":{"k":"rect","n":"mine","f":false,"l":text}});
        let l = json!({"id":"a2","c":INK,"w":LINE_W,"pts":[0.12,0.25,0.5,0.28,0.25,0.5],
            "sh":{"k":"line","h":"none"}});
        let have: Vec<Item> = [b, l]
            .iter()
            .map(|v| Item {
                id: v["id"].as_str().unwrap().into(),
                json: v.to_string(),
            })
            .collect();
        let ops = json!([{"op":"set_style","id":"mine","style":{"wrap":true}}]);
        let p = plan(&have, &ops, "n", &Last::default(), true).expect("planned");
        let pts = &p.frames[0]["pts"];
        assert!(pts[1].as_f64().unwrap() < 0.2, "grew up: {pts}");
        assert!(
            (pts[4].as_f64().unwrap() - 0.23).abs() < 1e-6,
            "bottom kept: {pts}"
        );
    }

    #[test]
    fn one_reply_names_every_fault_of_a_call() {
        let e = run(json!([
            {"op":"add_shape","name":"a","x":0.1,"y":0.1,"color":"red","stroke_width":3},
            {"op":"add_shape","name":"f","kind":"frame","y":0.1,"style":{"fil":"red","dash":"x"}},
            {"op":"add_line","from":"a","to":"f"}
        ]))
        .err()
        .expect("refused");
        for want in [
            "op 1 (add_shape): add_shape: `color` is not a key",
            "colours are stroke, fill and text_color",
            "op 1 (add_shape): stroke_width: thin, normal, thick, heavy",
            "in page units",
            "op 2 (add_shape): style.fil: not a style key",
            "op 2 (add_shape): dash: solid, dashed or dotted",
            "op 2 (add_shape): x: needed",
            "may follow from op 1",
        ] {
            assert!(e.contains(want), "{want:?} not in {e}");
        }
    }

    #[test]
    fn a_shape_is_taken_by_name_or_id_and_an_unknown_key_is_refused() {
        // F3: move and set_group take the shape's name as well as its id
        assert!(run(json!([{"op":"move","id":"mine","dx":0.1}])).is_ok());
        assert!(run(json!([{"op":"move","id":"a1","dx":0.1}])).is_ok());
        let e = run(json!([{"op":"move","id":"nope","dx":0.1}]))
            .err()
            .expect("an error");
        assert!(e.contains("expected a name or an id"), "{e}");
        // F1: group on add_shape and set_group work; a key no op takes is refused
        assert!(
            run(json!([{"op":"add_shape","name":"g1","x":0.4,"y":0.4,"group":"tier-1"}])).is_ok()
        );
        assert!(run(json!([{"op":"set_group","id":"mine","group":"tier-2"}])).is_ok());
        assert!(run(json!([{"op":"set_group","ids":["a1"],"group":null}])).is_ok());
        let e = run(json!([{"op":"set_group","id":"a1","group":"bad/name"}]))
            .err()
            .expect("an error");
        assert!(e.contains("group:"), "{e}");
        let e = run(json!([{"op":"add_shape","name":"g2","x":0.4,"y":0.4,"grp":"x"}]))
            .err()
            .expect("an error");
        assert!(
            e.contains("`grp` is not a key") && e.contains("group"),
            "{e}"
        );
    }

    #[test]
    fn arrows_entering_one_side_are_spread_along_it_and_do_not_share_a_point() {
        for kind in ["rect", "diamond"] {
            let ops = json!([
                {"op":"add_shape","name":"d","kind":kind,"x":0.4,"y":0.5,"w":0.2,"h":0.1},
                {"op":"add_shape","name":"a","kind":"rect","x":0.1,"y":0.1,"w":0.1,"h":0.06},
                {"op":"add_shape","name":"b","kind":"rect","x":0.45,"y":0.1,"w":0.1,"h":0.06},
                {"op":"add_shape","name":"c","kind":"rect","x":0.8,"y":0.1,"w":0.1,"h":0.06},
                {"op":"add_line","from":"a","to":"d"},
                {"op":"add_line","from":"b","to":"d"},
                {"op":"add_line","from":"c","to":"d"}]);
            let p = run(ops).unwrap();
            let lines: Vec<&Value> = p.frames.iter().filter(|f| f["sh"]["k"] == "line").collect();
            let tips: Vec<(f64, f64)> = lines
                .iter()
                .map(|l| {
                    let q = pts(l);
                    (q[3], q[4])
                })
                .collect();
            let ts: Vec<f64> = lines
                .iter()
                .map(|l| l["sh"]["b"]["t"].as_f64().unwrap())
                .collect();
            assert_eq!(ts, [0.25, 0.5, 0.75], "{kind}");
            for i in 0..3 {
                for j in i + 1..3 {
                    assert!((tips[i].0 - tips[j].0).abs() > 0.01, "{kind} {tips:?}");
                }
            }
        }
    }

    #[test]
    fn a_repointed_arrow_on_a_crowded_board_is_not_put_back_to_its_old_route() {
        let line = |id: &str, to: &str, a: (f64, f64), b: (f64, f64)| {
            json!({"id":id,"c":INK,"w":LINE_W,"pts":[a.0,a.1,0.5,b.0,b.1,0.5],
                "sh":{"k":"line","h":"end","a":{"n":format!("from_{id}"),"s":1,"t":0.5},
                    "b":{"n":to,"s":3,"t":0.5}}})
        };
        // twelve arrows whose ends are in reverse order cross each other 66 times
        let crowd: Vec<Value> = (0..12)
            .map(|i| {
                let (from, to) = (0.1 + 0.02 * i as f64, 0.32 - 0.02 * i as f64);
                line(&format!("l{i}"), "crowd", (0.3, from), (0.6, to))
            })
            .collect();
        // the repointed arrow before the reroute runs clear of them, after it through them
        let before_call = line("x", "old", (0.3, 0.5), (0.6, 0.5));
        let repointed = line("x", "new", (0.3, 0.5), (0.6, 0.5));
        let mut redrawn = repointed.clone();
        redrawn["pts"] = json!([0.45, 0.05, 0.5, 0.45, 0.4, 0.5]);
        let guard = |original: &Value| {
            let e = |v: &Value, old: &Value| E {
                orig: v["id"].as_str().map(String::from),
                old: Some(old.to_string()),
                v: v.clone(),
                dirty: false,
                dead: false,
                placed: false,
            };
            let mut c = Ctx {
                es: crowd
                    .iter()
                    .map(|v| e(v, v))
                    .chain([e(&redrawn, original)])
                    .collect(),
                nonce: "n".into(),
                k: 0,
                routes: Vec::new(),
                orders: Vec::new(),
                auto: true,
                forced: Default::default(),
            };
            let snap: Vec<(Value, bool)> = crowd
                .iter()
                .chain([&repointed])
                .map(|v| (v.clone(), false))
                .collect();
            keep_reroute_honest(&mut c, &snap);
            c.es[crowd.len()].v.clone()
        };
        // its ends are where they were before the call: the guard may take the route back
        assert_eq!(guard(&repointed), repointed);
        // the call moved an end: the arrow follows it, whatever it crosses
        assert_eq!(guard(&before_call), redrawn);
    }

    #[test]
    fn the_last_route_asked_for_in_a_call_is_the_one_drawn() {
        let drawn = |routes: &[&str]| {
            let mut ops = vec![
                json!({"op":"add_shape","name":"s","x":0.1,"y":0.1}),
                json!({"op":"add_shape","name":"t","x":0.6,"y":0.4}),
                json!({"op":"add_line","from":"s","to":"t"}),
            ];
            ops.extend(
                routes
                    .iter()
                    .map(|r| json!({"op":"set_style","id":"s>t","style":{"route":r}})),
            );
            let p = run(Value::Array(ops)).expect("planned");
            let line = p.frames.iter().find(|f| f["sh"]["k"] == "line").unwrap();
            (line["sh"]["rt"].clone(), line["sh"]["w"].clone())
        };
        assert_eq!(drawn(&["elbow", "straight"]), (Value::Null, Value::Null));
        // asked twice, it is still one arrow: not two runs pulled apart
        assert_eq!(drawn(&["elbow", "elbow"]), drawn(&["elbow"]));
    }

    #[test]
    fn order_moves_items_in_the_stack_and_stores_them_again_in_that_order() {
        let ids = |p: &Plan| -> Vec<String> {
            p.frames
                .iter()
                .map(|f| f["sh"]["n"].as_str().unwrap_or("").to_string())
                .collect()
        };
        let base = json!([
            {"op":"add_shape","name":"a","x":0.1,"y":0.1},
            {"op":"add_shape","name":"b","x":0.3,"y":0.1},
            {"op":"add_shape","name":"c","x":0.5,"y":0.1}]);
        let items = {
            let p = run(base).unwrap();
            p.frames
                .iter()
                .map(|f| Item {
                    id: f["id"].as_str().unwrap().into(),
                    json: f.to_string(),
                })
                .collect::<Vec<_>>()
        };
        let go = |to: &str, id: &str| {
            plan(
                &items,
                &json!([{"op":"order","id":id,"to":to}]),
                "z",
                &Last::default(),
                true,
            )
        };
        let a = items[0].id.clone();
        let c = items[2].id.clone();
        assert_eq!(ids(&go("front", &a).unwrap()), ["b", "c", "a"]);
        assert_eq!(ids(&go("back", &c).unwrap()), ["c", "a", "b"]);
        assert_eq!(ids(&go("forward", &a).unwrap()), ["b", "a", "c"]);
        assert!(
            go("front", &c).is_err(),
            "already in front: nothing changed"
        );
        assert!(go("sideways", &a).is_err());
        // a second order op means its own item, not whatever now stands where that item was
        let two = plan(
            &items,
            &json!([{"op":"order","id":a,"to":"front"},{"op":"order","id":items[1].id,"to":"front"}]),
            "z",
            &Last::default(),
            true,
        );
        assert_eq!(ids(&two.unwrap()), ["c", "a", "b"]);
    }

    #[test]
    fn every_elbow_enters_its_target_square_to_the_side_it_meets_and_from_outside() {
        // targets below left/right/straight, level, above; sources and targets of two kinds
        let spots = [
            (0.1, 0.5),
            (0.7, 0.5),
            (0.4, 0.6),
            (0.8, 0.2),
            (0.7, 0.05),
            (0.1, 0.05),
        ];
        for (n, kind) in ["rect", "diamond", "tri"].iter().enumerate() {
            for (t, (x, y)) in spots.iter().enumerate() {
                let ops = json!([
                    {"op":"add_shape","name":"s","kind":kind,"x":0.4,"y":0.2,"w":0.15,"h":0.08},
                    {"op":"add_shape","name":"t","kind":kind,"x":x,"y":y,"w":0.15,"h":0.08},
                    {"op":"add_line","from":"s","to":"t","style":{"route":"elbow"}}]);
                let p = run(ops).unwrap();
                let l = p.frames.iter().find(|f| f["sh"]["k"] == "line").unwrap();
                let pts: Vec<f64> = l["pts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_f64)
                    .collect();
                let mut route = vec![(pts[0], pts[1])];
                for w in l["sh"]["w"].as_array().cloned().unwrap_or_default() {
                    route.push((w[0].as_f64().unwrap(), w[1].as_f64().unwrap()));
                }
                route.push((pts[3], pts[4]));
                let (a, b) = (route[route.len() - 2], route[route.len() - 1]);
                let side = l["sh"]["b"]["s"].as_u64().unwrap() as u8;
                let horiz = look::horizontal(kind, side);
                let ctx = format!("{kind} #{t} side {side} route {route:?}");
                if route.len() > 2 {
                    // the last piece is square to the side entered
                    if horiz {
                        assert!((a.1 - b.1).abs() < 1e-3, "{ctx}");
                    } else {
                        assert!((a.0 - b.0).abs() < 1e-3, "{ctx}");
                    }
                    // and it arrives from outside the shape, not along its edge
                    if *kind != "tri" {
                        let from = match side {
                            0 => a.1 < b.1,
                            2 => a.1 > b.1,
                            1 => a.0 > b.0,
                            _ => a.0 < b.0,
                        };
                        assert!(from, "{ctx}");
                    }
                }
                let _ = n;
            }
        }
    }

    #[test]
    fn a_fill_given_at_creation_stores_a_label_colour_and_the_setting_can_turn_it_off() {
        let ops = json!([{"op":"add_shape","name":"b","x":0.5,"y":0.5,"text":"B","style":{"fill":"blue"}},
            {"op":"add_shape","name":"r","x":0.5,"y":0.7,"text":"R","fill":"red"},
            {"op":"add_shape","name":"p","x":0.5,"y":0.9,"fill":"purple"}]);
        let p = plan(&mine(), &ops, "n", &Last::default(), true).unwrap();
        for f in &p.frames {
            let tc = f["sh"]["tc"].as_str().unwrap();
            assert!(u8::from_str_radix(&tc[1..3], 16).unwrap() >= 232, "{f}");
        }
        let p = plan(&mine(), &ops, "n", &Last::default(), false).unwrap();
        assert!(p.frames.iter().all(|f| f["sh"].get("tc").is_none()));
    }

    #[test]
    fn an_edit_of_ones_own_item_plans_the_swap() {
        let p = run(json!([{"op":"move","id":"a1","dx":0.1}])).unwrap();
        assert_eq!(p.undo, vec!["a1".to_string()]);
        assert_eq!(p.frames.len(), 1);
    }

    #[test]
    fn every_op_that_names_an_item_refuses_another_agents_layer() {
        for op in [
            json!({"op":"move","id":"b1","dx":0.1}),
            json!({"op":"move","ids":["a1","b1"],"dx":0.1}),
            json!({"op":"resize","id":"b1","w":0.2,"h":0.2}),
            json!({"op":"repoint","id":"b1","x":0.1,"y":0.1}),
            json!({"op":"copy","id":"b1","dx":0.1,"name":"c"}),
            json!({"op":"delete","id":"b1"}),
            json!({"op":"delete","ids":["b1"]}),
            json!({"op":"set_text","id":"b1","text":"hi"}),
        ] {
            let e = run(json!([op.clone()])).err().unwrap_or_default();
            assert!(e.contains("not one of your items"), "{op}: {e}");
        }
    }

    #[test]
    fn a_line_refuses_to_join_a_shape_of_another_agent() {
        for (f, t) in [("mine", "theirs"), ("theirs", "mine"), ("theirs", "theirs")] {
            let e = run(json!([{"op":"add_line","from":f,"to":t}]))
                .err()
                .unwrap_or_default();
            assert!(e.contains("not a shape of yours"), "{f}->{t}: {e}");
        }
    }

    #[test]
    fn one_refused_op_sinks_the_whole_batch() {
        let e = run(json!([
            {"op":"move","id":"a1","dx":0.1},
            {"op":"delete","id":"b1"}
        ]))
        .err()
        .unwrap_or_default();
        assert!(e.starts_with("op 2 (delete):"), "{e}");
    }

    #[test]
    fn undo_cannot_name_a_layer_it_does_not_hold() {
        let last = Last {
            added: vec!["b1".into()],
            removed: vec![],
        };
        let e = plan(&mine(), &json!([{"op":"undo"}]), "n", &last, true)
            .err()
            .unwrap_or_default();
        assert_eq!(e, "nothing changed");
    }

    fn stack(route: &str, extra: Value) -> Plan {
        let mut line = json!({"op":"add_line","from":"c","to":"a","style":{"route":route}});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            line["style"][k] = v;
        }
        run(json!([
            {"op":"add_shape","name":"a","x":0.4,"y":0.1,"w":0.2,"h":0.08},
            {"op":"add_shape","name":"b","x":0.4,"y":0.3,"w":0.2,"h":0.08},
            {"op":"add_shape","name":"c","x":0.4,"y":0.5,"w":0.2,"h":0.08},
            line
        ]))
        .unwrap()
    }

    fn line_route(p: &Plan) -> (Value, Vec<(f64, f64)>) {
        let l = p.frames.iter().find(|f| f["sh"]["k"] == "line").unwrap();
        let w = l["sh"]["w"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|q| (q[0].as_f64().unwrap(), q[1].as_f64().unwrap()))
            .collect();
        (l["sh"].clone(), w)
    }

    #[test]
    fn every_routing_style_takes_a_line_round_the_box_between_its_ends() {
        for how in ["elbow", "curve", "lazy"] {
            let (sh, w) = line_route(&stack(how, json!({})));
            assert_eq!(sh["rt"], how);
            // the middle box spans x 0.4 to 0.6, y 0.3 to 0.38: no node and no piece enters it
            assert!(w.len() >= 2, "{how}: {w:?}");
            let crosses = |p: (f64, f64), q: (f64, f64)| {
                p.0.min(q.0) < 0.6
                    && p.0.max(q.0) > 0.4
                    && p.1.min(q.1) < 0.38
                    && p.1.max(q.1) > 0.3
            };
            let mut path = vec![(0.5, 0.5)];
            path.extend(w.iter().copied());
            path.push((0.5, 0.18));
            assert!(
                path.windows(2).all(|s| !crosses(s[0], s[1])),
                "{how}: {path:?}"
            );
        }
    }

    #[test]
    fn a_smooth_line_keeps_no_nodes_and_goes_straight_through_a_box() {
        let (sh, w) = line_route(&stack("smooth", json!({})));
        assert_eq!(sh["rt"], "smooth");
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn add_stroke_draws_one_curve_and_names_its_limit() {
        let p = run(
            json!([{"op":"add_stroke","points":[[0.1,0.1],[0.2,0.3],[0.4,0.2]],
            "style":{"stroke":"red","stroke_width":"thick"}}]),
        )
        .unwrap();
        assert_eq!(p.frames.len(), 1);
        let f = &p.frames[0];
        assert!(f.get("sh").is_none(), "{f}");
        assert_eq!(f["pts"].as_array().unwrap().len(), 9);
        let many: Vec<Value> = (0..MAX_STROKE_PTS + 1).map(|_| json!([0.5, 0.5])).collect();
        let e = run(json!([{"op":"add_stroke","points":many}]))
            .err()
            .unwrap_or_default();
        assert!(e.contains("at most 60000"), "{e}");
        let e = run(json!([{"op":"add_stroke","points":[[0.1,0.1],[9.0,0.1]]}]))
            .err()
            .unwrap_or_default();
        assert!(e.contains("points[1]"), "{e}");
        assert!(run(json!([{"op":"add_stroke","points":[[0.1,0.1]]}])).is_err());
    }

    #[test]
    fn avoid_false_lets_a_routed_line_run_straight_through_and_straight_clears_the_route() {
        let (sh, w) = line_route(&stack("elbow", json!({"avoid": false})));
        assert_eq!(sh["av"], false);
        assert!(w.is_empty(), "{w:?}");
        let (sh, w) = line_route(&stack("straight", json!({})));
        assert!(sh.get("rt").is_none() && w.is_empty());
        assert!(run(json!([
            {"op":"add_shape","name":"a","x":0.1,"y":0.1,"w":0.1,"h":0.1},
            {"op":"add_shape","name":"b","x":0.5,"y":0.5,"w":0.1,"h":0.1},
            {"op":"add_line","from":"a","to":"b","style":{"route":"zigzag"}}
        ]))
        .is_err());
    }

    #[test]
    fn an_edited_copy_keeps_the_place_of_the_item_it_replaces_unless_it_is_ordered() {
        let it = |id: &str, n: &str, q: u64| {
            let v = json!({"id":id,"q":q,"c":INK,"w":LINE_W,"pts":[0.1,0.1,0.5,0.3,0.2,0.5],
                "sh":{"k":"rect","n":n,"f":false}});
            Item {
                id: id.into(),
                json: v.to_string(),
            }
        };
        let items = vec![it("a1", "low", 5), it("b1", "high", 9)];
        let run = |ops: Value| plan(&items, &ops, "n", &Last::default(), true).unwrap();
        let p = run(json!([{"op":"set_style","ids":["a1"],"fill":"#ef4444"}]));
        assert_eq!(p.frames.len(), 1);
        assert_eq!(p.frames[0]["sh"]["z"], 5);
        let p = run(json!([{"op":"order","id":"a1","to":"front"}]));
        assert!(
            p.frames.iter().all(|f| f["sh"].get("z").is_none()),
            "{:?}",
            p.frames
        );
    }

    // ---- batch 1 field fixes ----

    fn frames_named(p: &Plan, n: &str) -> Value {
        p.frames
            .iter()
            .find(|f| f.pointer("/sh/n").and_then(Value::as_str) == Some(n))
            .cloned()
            .unwrap_or_else(|| panic!("no frame {n}"))
    }

    #[test]
    fn a_shape_past_the_page_is_refused_naming_it_and_the_bounds_never_flattened() {
        let e = run(json!([{"op":"add_shape","name":"wide","x":1.9,"y":0.2,"w":0.3,"h":0.1}]))
            .err()
            .unwrap();
        assert!(e.starts_with("wide:"), "{e}");
        assert!(
            e.contains("x -1..2") && e.contains("y -0.5625..1.125"),
            "{e}"
        );
        // a move off the page is refused the same way, and one inside is fine
        let e = run(json!([{"op":"move","id":"a1","dx":5.0}]))
            .err()
            .unwrap();
        assert!(
            e.contains("past the page") || e.contains("between -4 and 4"),
            "{e}"
        );
        let e = run(json!([{"op":"move","id":"a1","dy":-2.0}]))
            .err()
            .unwrap();
        assert!(e.contains("past the page"), "{e}");
        assert!(run(
            json!([{"op":"add_shape","name":"ok","x":-1.0,"y":-0.5625,"w":3.0,"h":1.6875}])
        )
        .is_ok());
        // what is accepted never has no size
        for f in run(json!([{"op":"add_shape","name":"ok2","x":1.8,"y":1.0,"w":0.2,"h":0.125}]))
            .unwrap()
            .frames
        {
            let p = pts(&f);
            assert!(p[3] > p[0] && p[4] > p[1]);
        }
    }

    #[test]
    fn a_refused_op_names_its_number_and_its_name() {
        let e = run(json!([
            {"op":"add_shape","name":"n1","x":0.4,"y":0.4},
            {"op":"set_text","id":"nope","text":"x"}
        ]))
        .err()
        .unwrap();
        assert!(e.starts_with("op 2 (set_text): nope:"), "{e}");
        let e = run(json!([{"op":"frobnicate"}])).err().unwrap();
        assert!(
            e.contains("op 1 (frobnicate)") && e.contains("move_by"),
            "{e}"
        );
    }

    #[test]
    fn the_result_splits_added_from_changed() {
        let p = run(json!([
            {"op":"move","id":"a1","dx":0.1},
            {"op":"add_shape","name":"fresh","x":0.5,"y":0.5}
        ]))
        .unwrap();
        let added: Vec<&str> = p.said["added"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let changed: Vec<&str> = p.said["changed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(added.len(), 1, "{}", p.said);
        assert_eq!(changed, vec!["a1"], "{}", p.said);
        assert!(!added.contains(&"a1"));
    }

    #[test]
    fn move_by_is_the_relative_move_under_a_plainer_name() {
        let a = run(json!([{"op":"move","id":"a1","dx":0.1,"dy":0.05}])).unwrap();
        let b = run(json!([{"op":"move_by","id":"a1","dx":0.1,"dy":0.05}])).unwrap();
        assert_eq!(a.frames[0]["pts"], b.frames[0]["pts"]);
    }

    #[test]
    fn undo_is_taken_as_the_first_op_and_refused_with_a_reason_elsewhere() {
        let last = Last {
            added: vec![],
            removed: vec![mine()[0].json.clone()],
        };
        // first: it runs, then the rest runs on the result
        let p = plan(
            &[],
            &json!([{"op":"undo"},{"op":"add_shape","name":"after","x":0.5,"y":0.5}]),
            "n",
            &last,
            true,
        )
        .unwrap();
        let names: Vec<&str> = p
            .frames
            .iter()
            .filter_map(|f| f.pointer("/sh/n").and_then(Value::as_str))
            .collect();
        assert!(
            names.contains(&"mine") && names.contains(&"after"),
            "{names:?}"
        );
        let e = run(json!([{"op":"move","id":"a1","dx":0.1},{"op":"undo"}]))
            .err()
            .unwrap();
        assert!(e.contains("op 2 (undo)") && e.contains("FIRST"), "{e}");
    }

    #[test]
    fn repoint_takes_a_side_and_position_and_names_a_shape_made_in_the_same_call() {
        let p = run(json!([
            {"op":"add_shape","name":"left","x":0.0,"y":0.4,"w":0.2,"h":0.3},
            {"op":"add_shape","name":"right","x":0.6,"y":0.4,"w":0.2,"h":0.3},
            {"op":"add_shape","name":"other","x":0.3,"y":0.8,"w":0.2,"h":0.1},
            {"op":"add_line","from":"left","to":"right"},
        ]))
        .unwrap();
        // a second call: the arrow exists now; point it to the shape made in THIS call
        let items: Vec<Item> = p
            .frames
            .iter()
            .map(|f| Item {
                id: f["id"].as_str().unwrap().into(),
                json: f.to_string(),
            })
            .collect();
        let line_id = p
            .frames
            .iter()
            .find(|f| f.pointer("/sh/k") == Some(&json!("line")))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let q = plan(
            &items,
            &json!([
                {"op":"add_shape","name":"fresh","x":0.6,"y":0.1,"w":0.2,"h":0.1},
                {"op":"repoint","id":line_id,"from":{"n":"left","s":2,"t":0.25},"to":{"n":"fresh","s":3,"t":0.75}}
            ]),
            "m",
            &Last::default(),
            true,
        )
        .unwrap();
        let l = q
            .frames
            .iter()
            .find(|f| f.pointer("/sh/k") == Some(&json!("line")))
            .unwrap();
        assert_eq!(l["sh"]["b"]["n"], "fresh", "{l}");
        assert_eq!(l["sh"]["b"]["s"], 3);
        assert_eq!(l["sh"]["a"]["s"], 2);
        assert_eq!(l["sh"]["a"]["t"], 0.25);
        assert_eq!(l["sh"]["b"]["t"], 0.75);
        let _ = frames_named(&q, "fresh");
        // a bad end says which key
        let e = plan(
            &items,
            &json!([{"op":"repoint","id":line_id,"to":{"n":"left","s":9}}]),
            "m",
            &Last::default(),
            true,
        )
        .err()
        .unwrap();
        assert!(e.contains("to.s"), "{e}");
    }

    /// The agent's board across calls: what each plan did is applied to it before the next.
    struct Board(Vec<Item>);
    impl Board {
        fn new() -> Board {
            Board(Vec::new())
        }
        fn go(&mut self, ops: Value) -> Result<Plan, String> {
            let p = plan(&self.0, &ops, "m", &Last::default(), true)?;
            self.0.retain(|it| !p.undo.contains(&it.id));
            self.0.extend(p.frames.iter().map(|f| Item {
                id: f["id"].as_str().unwrap().into(),
                json: f.to_string(),
            }));
            Ok(p)
        }
        fn all(&self) -> Vec<Value> {
            self.0
                .iter()
                .map(|i| serde_json::from_str(&i.json).unwrap())
                .collect()
        }
        fn id(&self, name: &str) -> String {
            self.all().iter().find(|f| f["sh"]["n"] == name).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        }
        fn line(&self, k: usize) -> Value {
            self.all()
                .into_iter()
                .filter(|f| f["sh"]["k"] == "line")
                .nth(k)
                .unwrap()
        }
    }

    fn two_level() -> Board {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"b","x":0.6,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_line","from":"a","to":"b"}]))
            .unwrap();
        b
    }

    fn sides(l: &Value) -> (u64, u64) {
        (
            l["sh"]["a"]["s"].as_u64().unwrap(),
            l["sh"]["b"]["s"].as_u64().unwrap(),
        )
    }

    #[test]
    fn a_moved_or_resized_shape_gets_its_arrow_sides_picked_again() {
        let mut b = two_level();
        assert_eq!(sides(&b.line(0)), (1, 3));
        // b is moved well below a: the arrow leaves a's bottom and enters b's top
        let id = b.id("b");
        b.go(json!([{"op":"move_by","id":id,"dx":-0.5,"dy":0.4}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(sides(&l), (2, 0), "{l}");
        let pt = pts(&l);
        assert!(
            (pt[1] - 0.48).abs() < 1e-3 && (pt[4] - 0.8).abs() < 1e-3,
            "{pt:?}"
        );
        // a is stretched down past b: they are level again, so the arrow goes across
        let id = b.id("a");
        b.go(json!([{"op":"resize","id":id,"w":0.15,"h":0.6}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(sides(&l), (1, 3), "{l}");
    }

    #[test]
    fn a_pinned_side_or_position_survives_a_move_and_an_unpinned_one_does_not() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"b","x":0.6,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_line","from":{"n":"a","s":"top","t":0.25},"to":"b"}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(l["sh"]["a"], json!({"n":"a","s":0,"t":0.25,"p":2}), "{l}");
        assert_eq!(l["sh"]["b"], json!({"n":"b","s":3,"t":0.5}), "{l}");
        let id = b.id("b");
        b.go(json!([{"op":"move_by","id":id,"dx":-0.5,"dy":0.4}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(
            l["sh"]["a"],
            json!({"n":"a","s":0,"t":0.25,"p":2}),
            "pinned end kept: {l}"
        );
        assert_eq!(l["sh"]["b"]["s"], 0, "free end re-picked: {l}");
        // a repoint that names only a side pins the side and leaves the position to the spread
        let (line, id) = (b.line(0)["id"].clone(), b.id("b"));
        b.go(json!([
            {"op":"repoint","id":line,"from":{"s":3}},
            {"op":"move_by","id":id,"dx":0.2,"dy":0.0}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(l["sh"]["a"]["s"], 3, "{l}");
        assert_eq!(l["sh"]["a"]["p"], 1, "{l}");
        assert_eq!(
            l["sh"]["b"]["n"], "b",
            "an end the repoint does not mention is kept"
        );
        // flat keys do the same as the object form
        let line = b.line(0)["id"].clone();
        b.go(json!([{"op":"repoint","id":line,"to_side":"bottom","to_t":0.75}]))
            .unwrap();
        assert_eq!(b.line(0)["sh"]["b"], json!({"n":"b","s":2,"t":0.75,"p":2}));
    }

    #[test]
    fn reroute_picks_sides_again_and_unpin_frees_pinned_ends() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"b","x":0.6,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_line","from":{"n":"a","s":2},"to":"b"}]))
            .unwrap();
        assert_eq!(b.line(0)["sh"]["a"]["s"], 2);
        // a plain reroute keeps what was pinned
        let line = b.line(0)["id"].clone();
        let _ = b.go(json!([{"op":"reroute","id":line}]));
        assert_eq!(b.line(0)["sh"]["a"]["s"], 2);
        // unpin frees it, and naming a shape reroutes every arrow on it
        let id = b.id("a");
        b.go(json!([{"op":"reroute","ids":[id],"unpin":true}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(l["sh"]["a"]["s"], 1, "{l}");
        assert!(l["sh"]["a"].get("p").is_none(), "{l}");
        // `all` is accepted, and an unknown id is refused
        let _ = b.go(json!([{"op":"reroute","all":true,"unpin":true}]));
        let e = b.go(json!([{"op":"reroute","id":"nope"}])).err().unwrap();
        assert!(e.contains("not one of your items"), "{e}");
    }

    /// A-270 93: an arrow that a reroute leaves where it was is not listed as changed.
    #[test]
    fn reroute_lists_only_arrows_it_moved() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"b","x":0.6,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_line","from":"a","to":"b"},
            {"op":"add_shape","name":"c","x":0.05,"y":0.7,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"d","x":0.6,"y":0.7,"w":0.15,"h":0.08},
            {"op":"add_line","from":{"n":"c","s":2},"to":"d"}]))
            .unwrap();
        // only the pinned arrow moves, so only it is listed
        let p = b
            .go(json!([{"op":"reroute","all":true,"unpin":true}]))
            .unwrap();
        assert_eq!(
            p.said["changed"].as_array().map(Vec::len),
            Some(1),
            "{}",
            p.said
        );
        // asking again moves nothing
        let p = b.go(json!([{"op":"reroute","all":true}])).unwrap();
        assert_eq!(p.said["changed"], json!([]));
        assert!(p.said["reason"].is_string() && p.frames.is_empty());
    }

    #[test]
    fn arrows_sharing_a_side_fan_out_in_the_order_of_their_far_ends_and_again_after_a_resize() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"hub","x":0.45,"y":0.0,"w":0.1,"h":0.95},
            {"op":"add_shape","name":"hi","x":0.05,"y":0.3,"w":0.1,"h":0.06},
            {"op":"add_shape","name":"mid","x":0.05,"y":0.5,"w":0.1,"h":0.06},
            {"op":"add_shape","name":"lo","x":0.05,"y":0.8,"w":0.1,"h":0.06},
            {"op":"add_line","from":"lo","to":"hub"},
            {"op":"add_line","from":"hi","to":"hub"},
            {"op":"add_line","from":"mid","to":"hub"}]))
            .unwrap();
        let ends = |b: &Board| -> Vec<(String, f64)> {
            let mut v: Vec<(String, f64)> = b
                .all()
                .iter()
                .filter(|f| f["sh"]["k"] == "line")
                .map(|f| {
                    (
                        f["sh"]["a"]["n"].as_str().unwrap().to_string(),
                        f["sh"]["b"]["t"].as_f64().unwrap(),
                    )
                })
                .collect();
            v.sort_by(|x, y| x.1.total_cmp(&y.1));
            v
        };
        let order: Vec<String> = ends(&b).into_iter().map(|e| e.0).collect();
        // t runs from the bottom up on a left side, so the lowest source has the smallest t
        assert_eq!(order, ["lo", "mid", "hi"], "no crossing");
        let ts: Vec<f64> = ends(&b).into_iter().map(|e| e.1).collect();
        assert!(ts.windows(2).all(|w| w[1] - w[0] > 0.2), "{ts:?}");
        // `mid` is dragged above `hi`: the order follows, and nothing crosses
        let id = b.id("mid");
        b.go(json!([{"op":"move_by","id":id,"dx":0.0,"dy":-0.4}]))
            .unwrap();
        let order: Vec<String> = ends(&b).into_iter().map(|e| e.0).collect();
        assert_eq!(order, ["lo", "hi", "mid"], "{:?}", ends(&b));
    }

    /// Interior runs of a routed arrow that run up and down, as (x, low y, high y).
    fn verticals(l: &Value) -> Vec<(f64, f64, f64)> {
        let p = pts(l);
        let mut v = vec![(p[0], p[1])];
        for w in l["sh"]["w"].as_array().into_iter().flatten() {
            v.push((w[0].as_f64().unwrap(), w[1].as_f64().unwrap()));
        }
        v.push((p[3], p[4]));
        (1..v.len().saturating_sub(2))
            .filter(|&k| (v[k].0 - v[k + 1].0).abs() < 1e-6)
            .map(|k| (v[k].0, v[k].1.min(v[k + 1].1), v[k].1.max(v[k + 1].1)))
            .collect()
    }

    #[test]
    fn parallel_routed_arrows_keep_a_gap_between_their_runs() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a1","x":0.05,"y":0.3,"w":0.12,"h":0.06},
            {"op":"add_shape","name":"a2","x":0.05,"y":0.4,"w":0.12,"h":0.06},
            {"op":"add_shape","name":"b1","x":0.7,"y":0.65,"w":0.12,"h":0.06},
            {"op":"add_shape","name":"b2","x":0.7,"y":0.75,"w":0.12,"h":0.06},
            {"op":"add_line","from":{"n":"a1","s":"right"},"to":{"n":"b1","s":"left"},"route":"elbow"},
            {"op":"add_line","from":{"n":"a2","s":"right"},"to":{"n":"b2","s":"left"},"route":"elbow"}]))
        .unwrap();
        let gap = wb_page::lanes::lane_gap(LINE_W, None);
        let (v0, v1) = (verticals(&b.line(0)), verticals(&b.line(1)));
        assert!(
            !v0.is_empty() && !v1.is_empty(),
            "{:?} {:?}",
            b.line(0),
            b.line(1)
        );
        for x in &v0 {
            for y in &v1 {
                let overlap = x.2.min(y.2) - x.1.max(y.1);
                assert!(
                    overlap <= 0.0 || (x.0 - y.0).abs() >= gap - 1e-3,
                    "runs {x:?} and {y:?} share a channel (gap {gap})"
                );
            }
        }
        // asking again changes nothing: the lanes are stable
        let line = b.line(0)["id"].clone();
        let p = b.go(json!([{"op":"reroute","id":line}])).unwrap();
        assert_eq!(p.said["changed"], json!([]));
        assert!(p.said["reason"].is_string() && p.frames.is_empty());
    }

    #[test]
    fn an_avoiding_route_stays_off_every_shape() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.12,"h":0.08},
            {"op":"add_shape","name":"b","x":0.8,"y":0.4,"w":0.12,"h":0.08},
            {"op":"add_shape","name":"wall","x":0.4,"y":0.3,"w":0.1,"h":0.3},
            {"op":"add_line","from":"a","to":"b","route":"elbow"}]))
            .unwrap();
        let l = b.line(0);
        let q = pts(&l);
        let mut path = vec![(q[0], q[1])];
        for w in l["sh"]["w"].as_array().into_iter().flatten() {
            path.push((w[0].as_f64().unwrap(), w[1].as_f64().unwrap()));
        }
        path.push((q[3], q[4]));
        assert!(path.len() > 2, "it goes round: {path:?}");
        assert!(
            wb_page::route::clear_of(
                path[0],
                &path[1..path.len() - 1],
                path[path.len() - 1],
                &[[0.4, 0.3, 0.5, 0.6]]
            ),
            "{path:?}"
        );
    }

    #[test]
    fn a_call_that_moves_nothing_does_not_rewrite_the_arrows() {
        let mut b = two_level();
        let id = b.id("a");
        let q = b
            .go(json!([{"op":"set_text","id":id,"text":"Hello"}]))
            .unwrap();
        assert!(
            q.frames.iter().all(|f| f["sh"]["k"] != "line"),
            "the arrow was not touched: {:?}",
            q.frames
        );
    }

    #[test]
    fn label_max_width_is_a_line_style_and_reads_back() {
        let mut b = two_level();
        let line = b.line(0)["id"].clone();
        b.go(json!([{"op":"set_style","id":line,"label_max_width":0.5}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(l["sh"]["lw"], 0.5, "{l}");
        // reading the board back says it in the agent's words
        let said = look::describe("line", INK, LINE_W, Some(&l["sh"]));
        assert_eq!(said["label_max_width"], 0.5);
        // a shape has no label width, and a wild one is refused
        let id = b.id("a");
        let q = b.go(json!([{"op":"set_style","id":id,"label_max_width":0.5}]));
        assert!(
            q.is_ok_and(|p| p.frames.iter().all(|f| f["sh"].get("lw").is_none())),
            "a shape takes none"
        );
        assert!(b
            .go(json!([{"op":"set_style","id":line,"label_max_width":9}]))
            .is_err());
    }

    #[test]
    fn an_end_at_reads_left_to_right_and_top_to_bottom_on_every_side() {
        for (side, t) in [
            ("top", 0.25),
            ("right", 0.25),
            ("bottom", 0.75),
            ("left", 0.75),
        ] {
            let o = json!({"from":{"n":"a","s":side,"at":0.25}});
            assert_eq!(end_spec(&o, "from", None).unwrap().2, Some(t), "{side}");
        }
        for bad in [
            json!({"n":"a","at":0.5}),
            json!({"n":"a","s":"top","t":0.5,"at":0.5}),
        ] {
            assert!(end_spec(&json!({"from":bad}), "from", None).is_err());
        }
    }

    #[test]
    fn a_legend_of_free_lines_needs_no_helper_shapes_and_has_no_fault() {
        let strokes = [
            ("ink", "solid"),
            ("ink", "dashed"),
            ("ink", "dotted"),
            ("safe-blue", "solid"),
            ("safe-vermillion", "solid"),
            ("safe-green", "solid"),
        ];
        let mut ops = Vec::new();
        for (k, (stroke, dash)) in strokes.iter().enumerate() {
            let y = 0.05 + 0.06 * k as f64;
            ops.push(
                json!({"op":"add_line","from":{"x":0.05,"y":y},"to":{"x":0.15,"y":y},
                "style":{"stroke":stroke,"dash":dash}}),
            );
            ops.push(json!({"op":"add_text","x":0.18,"y":y - 0.012,"text":format!("sample {k}")}));
        }
        let p = plan(&mine(), &json!(ops), "n", &Last::default(), true).unwrap();
        assert_eq!(p.frames.len(), 12);
        assert!(p
            .frames
            .iter()
            .all(|f| f["sh"].get("a").is_none() && f["sh"].get("b").is_none()));
        let found = crate::lint::lint(&p.frames, 50);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn auto_contrast_writes_a_coloured_arrows_label_in_ink_and_the_setting_turns_it_off() {
        let line = |auto: bool, stroke: &str| {
            let ops = json!([
                {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.15,"h":0.08},
                {"op":"add_shape","name":"b","x":0.6,"y":0.4,"w":0.15,"h":0.08},
                {"op":"add_line","from":"a","to":"b","label":"yes","style":{"stroke":stroke}}]);
            let p = plan(&mine(), &ops, "n", &Last::default(), auto).unwrap();
            p.frames
                .iter()
                .find(|f| f["sh"]["k"] == "line")
                .unwrap()
                .clone()
        };
        // the stroke colours the line; the label is written in ink
        assert_eq!(line(true, "#fbbf24")["sh"]["tc"], INK);
        // an ink stroke needs no colour of its own
        assert!(line(true, INK)["sh"].get("tc").is_none());
        // with auto-contrast off nothing is stored
        assert!(line(false, "#fbbf24")["sh"].get("tc").is_none());
        // a text_color given with the stroke wins
        let ops = json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"b","x":0.6,"y":0.4,"w":0.15,"h":0.08},
            {"op":"add_line","from":"a","to":"b","label":"yes","style":{"stroke":"#fbbf24","text_color":"#000000"}}]);
        let p = plan(&mine(), &ops, "n", &Last::default(), true).unwrap();
        let l = p.frames.iter().find(|f| f["sh"]["k"] == "line").unwrap();
        assert_eq!(l["sh"]["tc"], "#000000");
    }

    fn at(b: &Board, name: &str) -> (f64, f64, f64, f64) {
        let f = b.all().into_iter().find(|f| f["sh"]["n"] == name).unwrap();
        bbox(&f).unwrap()
    }

    fn four_boxes() -> Board {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.05,"y":0.3,"w":0.15,"h":0.08},
            {"op":"add_shape","name":"b","x":0.5,"y":0.1,"w":0.12,"h":0.06},
            {"op":"add_shape","name":"c","x":0.3,"y":0.9,"w":0.14,"h":0.10},
            {"op":"add_shape","name":"d","x":0.8,"y":0.5,"w":0.10,"h":0.08},
            {"op":"add_line","from":"a","to":"b"},
            {"op":"add_line","from":"a","to":"c"},
            {"op":"add_line","from":"b","to":"d"},
            {"op":"add_line","from":"c","to":"d"}]))
            .unwrap();
        b
    }

    /// Item 78: `align: partners` levels a shape with the middle of the shapes it joins in the
    /// tiers before it; `level_with` on add_shape puts the new shape's middle at that height.
    #[test]
    fn layout_align_partners_and_add_shape_level_with() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"p","x":0.0,"y":0.0,"w":0.1,"h":0.1},
            {"op":"add_shape","name":"q","x":0.0,"y":0.3,"w":0.1,"h":0.1},
            {"op":"add_shape","name":"r","x":0.5,"y":0.0,"w":0.1,"h":0.1},
            {"op":"add_line","from":"q","to":"r"}]))
            .unwrap();
        let mid = |b: &Board, n: &str| {
            let r = at(b, n);
            (r.1 + r.3) / 2.0
        };
        b.go(json!([{"op":"layout","mode":"columns","tiers":[["p","q"],["r"]],"x":0.0,"y":0.0}]))
            .unwrap();
        assert!(
            (mid(&b, "r") - mid(&b, "q")).abs() > 0.01,
            "centred, not level"
        );
        b.go(json!([{"op":"layout","mode":"columns","tiers":[["p","q"],["r"]],"align":"partners","x":0.0,"y":0.0}]))
            .unwrap();
        assert!(
            (mid(&b, "r") - mid(&b, "q")).abs() < 1e-3,
            "{} {}",
            mid(&b, "r"),
            mid(&b, "q")
        );
        let e = b
            .go(json!([{"op":"layout","mode":"columns","all":true,"align":"sideways"}]))
            .err()
            .unwrap();
        assert!(e.contains("partners"), "{e}");
        b.go(json!([{"op":"add_shape","name":"s","x":0.8,"w":0.1,"h":0.04,"level_with":"q"}]))
            .unwrap();
        assert!((mid(&b, "s") - mid(&b, "q")).abs() < 1e-3);
        let e = b
            .go(json!([{"op":"add_shape","name":"t","x":0.8,"y":0.1,"level_with":"q"}]))
            .err()
            .unwrap();
        assert!(e.contains("not both"), "{e}");
        let e = b
            .go(json!([{"op":"add_shape","name":"u","x":0.8,"level_with":"zz"}]))
            .err()
            .unwrap();
        assert!(e.contains("level_with"), "{e}");
    }

    /// Item 8: a layout op puts shapes in tiers (columns or rows) with sizes kept, inside the
    /// page, re-routes the arrows, and is one undo step.
    #[test]
    fn layout_puts_shapes_in_columns_by_tier_keeping_sizes_and_reroutes_arrows() {
        let mut b = four_boxes();
        b.go(json!([{"op":"layout","mode":"columns","tiers":[["a"],["b","c"],["d"]],"gap":0.05,"tier_gap":0.2,"x":-0.5,"y":0.0}]))
            .unwrap();
        let (a, bb, c, d) = (at(&b, "a"), at(&b, "b"), at(&b, "c"), at(&b, "d"));
        // three columns left to right, each tier on one x, starting at x -0.5
        assert!((a.0 + 0.5).abs() < 1e-3, "{a:?}");
        assert!(bb.0 > a.2 + 0.19 && d.0 > bb.2 + 0.19, "{a:?} {bb:?} {d:?}");
        // b above c with the gap between, centred across the column
        assert!((c.1 - bb.3 - 0.05).abs() < 1e-3, "{bb:?} {c:?}");
        // sizes kept
        assert!(((bb.2 - bb.0) - 0.12).abs() < 1e-3 && ((c.3 - c.1) - 0.10).abs() < 1e-3);
        // the arrows follow: a-b now runs from a point on a's outline to one on b's
        let p = pts(&b.line(0));
        let on = |x: f64, y: f64, r: (f64, f64, f64, f64)| {
            let inside = x >= r.0 - 1e-3 && x <= r.2 + 1e-3 && y >= r.1 - 1e-3 && y <= r.3 + 1e-3;
            let edge = [
                (x - r.0).abs(),
                (x - r.2).abs(),
                (y - r.1).abs(),
                (y - r.3).abs(),
            ];
            inside && edge.iter().any(|d| *d < 1e-3)
        };
        assert!(
            on(p[0], p[1], a) && on(p[3], p[4], bb),
            "{p:?} {a:?} {bb:?}"
        );
        // rows: tiers run down the page
        b.go(json!([{"op":"layout","mode":"tiers","tiers":[["a"],["b","c"],["d"]],"gap":0.05,"tier_gap":0.1,"x":0.0,"y":0.0}]))
            .unwrap();
        let (a, bb, c, d) = (at(&b, "a"), at(&b, "b"), at(&b, "c"), at(&b, "d"));
        assert!(
            bb.1 > a.3 && (bb.1 - c.1).abs() < 0.04 && d.1 > c.3,
            "{a:?} {bb:?} {c:?} {d:?}"
        );
        assert!(c.0 > bb.2, "b then c left to right");
    }

    #[test]
    fn layout_by_group_by_arrows_and_the_page_limits() {
        // by group: shapes join a tier by their innermost group, tiers in tier_order
        let mut b = four_boxes();
        for (n, g) in [("a", "edge"), ("b", "app"), ("c", "app"), ("d", "data")] {
            let id = b.id(n);
            let it = b.0.iter_mut().find(|i| i.id == id).unwrap();
            let mut v: Value = serde_json::from_str(&it.json).unwrap();
            v["sh"]["g"] = json!([g]);
            it.json = v.to_string();
        }
        b.go(json!([{"op":"layout","mode":"columns","all":true,"by":"group","tier_order":["edge","app","data"],"x":-0.5,"y":0.0}]))
            .unwrap();
        let (a, bb, c, d) = (at(&b, "a"), at(&b, "b"), at(&b, "c"), at(&b, "d"));
        assert!(
            a.2 < bb.0 && ((bb.0 + bb.2) - (c.0 + c.2)).abs() < 1e-3 && c.2 < d.0,
            "{a:?} {bb:?} {c:?} {d:?}"
        );
        // by arrows: a feeds b and c, which feed d: three tiers, left to right
        let mut b = four_boxes();
        b.go(json!([{"op":"layout","mode":"columns","all":true}]))
            .unwrap();
        let (a, bb, c, d) = (at(&b, "a"), at(&b, "b"), at(&b, "c"), at(&b, "d"));
        assert!(
            a.2 < bb.0 && a.2 < c.0 && bb.2 < d.0 && c.2 < d.0,
            "{a:?} {bb:?} {c:?} {d:?}"
        );
        assert!(
            ((bb.0 + bb.2) - (c.0 + c.2)).abs() < 1e-3,
            "b and c share a tier"
        );
        // inside the page, always
        for n in ["a", "b", "c", "d"] {
            let r = at(&b, n);
            assert!(r.0 >= PAGE_X.0 && r.2 <= PAGE_X.1 && r.1 >= PAGE_Y.0 && r.3 <= PAGE_Y.1);
        }
        // a start past the page is pulled in; a layout that cannot fit is refused naming the page
        b.go(json!([{"op":"layout","mode":"columns","all":true,"x":3.5,"y":3.5}]))
            .unwrap();
        assert!(at(&b, "d").2 <= PAGE_X.1 + 1e-6 && at(&b, "d").3 <= PAGE_Y.1 + 1e-6);
        let mut big = Board::new();
        let ops: Vec<Value> = (0..12)
            .map(|k| json!({"op":"add_shape","name":format!("s{k}"),"x":-0.9,"y":-0.5+0.1*k as f64,"w":0.9,"h":0.08}))
            .collect();
        big.go(Value::Array(ops)).unwrap();
        let e = big.go(json!([{"op":"layout","mode":"tiers","tiers":[["s0","s1","s2","s3","s4","s5","s6","s7","s8","s9","s10","s11"]]}])).err().unwrap();
        assert!(e.contains("page is"), "{e}");
        // mistakes are named
        let e = b
            .go(json!([{"op":"layout","mode":"sideways","all":true}]))
            .err()
            .unwrap();
        assert!(e.starts_with("op 1 (layout)"), "{e}");
        assert!(b.go(json!([{"op":"layout"}])).is_err());
    }

    fn crossing_count(b: &Board) -> u64 {
        crate::lint::lint(&b.all(), 50)
            .iter()
            .find(|f| f["lint"] == "crossings")
            .and_then(|f| f["count"].as_u64())
            .unwrap_or(0)
    }

    #[test]
    fn a_frame_fitted_later_needs_no_box_and_stops_at_the_page_edge() {
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":-0.99,"y":-0.55},
            {"op":"add_shape","name":"fr","kind":"frame","text":"F"},
            {"op":"fit_frame","id":"fr","members":["a"],"pad":0.05}]))
            .unwrap();
        let alone = json!([{"op":"add_shape","name":"g","kind":"frame"}]);
        assert!(b.go(alone).is_err());
    }

    #[test]
    fn fit_frame_wraps_its_members_with_a_title_band() {
        let mut b = four_boxes();
        b.go(json!([
            {"op":"add_shape","name":"fr","kind":"frame","x":0.0,"y":0.0,"w":0.1,"h":0.1,"text":"tier"},
            {"op":"fit_frame","id":"fr","members":["a","b"],"pad":0.02,"title_pad":0.05}]))
            .unwrap();
        let f = b
            .all()
            .into_iter()
            .find(|v| node(v) == Some("fr"))
            .expect("frame");
        let (x0, y0, x1, y1) = bbox(&f).unwrap();
        assert!(
            (x0 - 0.03).abs() < 1e-3 && (x1 - 0.64).abs() < 1e-3,
            "{x0} {x1}"
        );
        assert!(
            (y0 - 0.03).abs() < 1e-3 && (y1 - 0.38 - 0.0).abs() < 0.021,
            "{y0} {y1}"
        );
        let e = b
            .go(json!([{"op":"fit_frame","id":"a","members":["b"]}]))
            .err()
            .expect("refused");
        assert!(e.contains("frame"), "{e}");
    }

    #[test]
    fn layout_refuses_a_bad_tier_list_and_a_bad_by() {
        let mut b = four_boxes();
        let err = |b: &mut Board, ops: Value| b.go(ops).err().expect("refused");
        // a shape in two tiers
        let e = err(
            &mut b,
            json!([{"op":"layout","tiers":[["a","b"],["b","c"]]}]),
        );
        assert!(e.contains("in two tiers"), "{e}");
        // an id named in ids but in no tier
        let e = err(
            &mut b,
            json!([{"op":"layout","tiers":[["a","b"]],"ids":["a","d"]}]),
        );
        assert!(e.contains("in no tier"), "{e}");
        // an unknown shape
        let e = err(&mut b, json!([{"op":"layout","tiers":[["a","nope"]]}]));
        assert!(e.contains("nope"), "{e}");
        // all with tiers
        let e = err(
            &mut b,
            json!([{"op":"layout","all":true,"tiers":[["a"],["b"]]}]),
        );
        assert!(e.contains("not with tiers"), "{e}");
        // by is group or arrows
        for by in [json!("sideways"), json!(3), json!(["group"])] {
            let e = err(&mut b, json!([{"op":"layout","all":true,"by":by}]));
            assert!(e.contains("group or arrows"), "{e}");
        }
        b.go(json!([{"op":"layout","all":true,"by":"arrows"}]))
            .unwrap();
        // a frame is not laid out
        b.go(json!([{"op":"add_shape","name":"f","kind":"frame","x":0.0,"y":0.0,"w":0.5,"h":0.4}]))
            .unwrap();
        let e = err(&mut b, json!([{"op":"layout","tiers":[["a"],["f"]]}]));
        assert!(e.contains("frame"), "{e}");
        let e = err(&mut b, json!([{"op":"layout","ids":["f"]}]));
        assert!(e.contains("frame"), "{e}");
    }

    #[test]
    fn layout_by_arrows_lowers_crossings_and_survives_a_cycle() {
        // a-d and b-c cross when a is above b and c above d
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":-0.8,"y":0.1,"w":0.1,"h":0.06},
            {"op":"add_shape","name":"b","x":-0.8,"y":0.5,"w":0.1,"h":0.06},
            {"op":"add_shape","name":"c","x":0.6,"y":0.1,"w":0.1,"h":0.06},
            {"op":"add_shape","name":"d","x":0.6,"y":0.5,"w":0.1,"h":0.06},
            {"op":"add_line","from":"a","to":"d"},
            {"op":"add_line","from":"b","to":"c"}]))
            .unwrap();
        let before = crossing_count(&b);
        assert!(before >= 1, "set up with a crossing");
        b.go(json!([{"op":"layout","mode":"columns","all":true}]))
            .unwrap();
        assert!(
            crossing_count(&b) < before,
            "{} then {}",
            before,
            crossing_count(&b)
        );
        // a loop (a to b to a) still lays out: the back edge is ignored, two tiers
        let mut b = Board::new();
        b.go(json!([
            {"op":"add_shape","name":"a","x":0.1,"y":0.2,"w":0.1,"h":0.06},
            {"op":"add_shape","name":"b","x":0.1,"y":0.3,"w":0.1,"h":0.06},
            {"op":"add_line","from":"a","to":"b"},
            {"op":"add_line","from":"b","to":"a"}]))
            .unwrap();
        b.go(json!([{"op":"layout","mode":"columns","all":true}]))
            .unwrap();
        let (a, bb) = (at(&b, "a"), at(&b, "b"));
        assert!(a.2 < bb.0 || bb.2 < a.0, "two tiers: {a:?} {bb:?}");
    }

    #[test]
    fn layout_all_is_capped() {
        let mut b = Board::new();
        let mut ops: Vec<Value> = Vec::new();
        for k in 0..=MAX_LAYOUT_SHAPES {
            ops.push(
                json!({"op":"add_shape","name":format!("s{k}"),"x":0.0,"y":0.0,"w":0.01,"h":0.01}),
            );
            if ops.len() == 100 {
                b.go(Value::Array(std::mem::take(&mut ops))).unwrap();
            }
        }
        b.go(Value::Array(ops)).unwrap();
        let e = b
            .go(json!([{"op":"layout","all":true}]))
            .err()
            .expect("refused");
        assert!(e.contains("more than a layout takes"), "{e}");
    }

    #[test]
    fn an_undo_never_lists_one_id_as_both_added_and_removed() {
        let mut b = Board::new();
        b.go(json!([{"op":"add_shape","name":"a","x":0.3,"y":0.3}]))
            .unwrap();
        let id = b.id("a");
        let p = plan(
            &b.0,
            &json!([{"op":"move","id":id,"dx":0.1}]),
            "m",
            &Last::default(),
            true,
        )
        .unwrap();
        let last = p.last.clone();
        b.0.retain(|it| !p.undo.contains(&it.id));
        b.0.extend(p.frames.iter().map(|f| Item {
            id: f["id"].as_str().unwrap().into(),
            json: f.to_string(),
        }));
        let q = plan(&b.0, &json!([{"op":"undo"}]), "m", &last, true).unwrap();
        let list = |k: &str| -> Vec<String> {
            q.said[k]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        let (added, removed) = (list("added"), list("removed"));
        assert!(
            added.iter().all(|a| !removed.contains(a)),
            "{added:?} {removed:?}"
        );
    }

    #[test]
    fn a_layout_is_one_undo_step() {
        let mut b = four_boxes();
        let before = at(&b, "d");
        let arrows_before: Vec<Vec<f64>> = (0..4).map(|k| pts(&b.line(k))).collect();
        let mut last = Last::default();
        let p = plan(
            &b.0,
            &json!([{"op":"layout","mode":"columns","all":true}]),
            "m",
            &last,
            true,
        )
        .unwrap();
        last = p.last.clone();
        b.0.retain(|it| !p.undo.contains(&it.id));
        b.0.extend(p.frames.iter().map(|f| Item {
            id: f["id"].as_str().unwrap().into(),
            json: f.to_string(),
        }));
        assert!(at(&b, "d") != before);
        let arrows_laid_out: Vec<Vec<f64>> = (0..4).map(|k| pts(&b.line(k))).collect();
        let q = plan(&b.0, &json!([{"op":"undo"}]), "n", &last, true).unwrap();
        b.0.retain(|it| !q.undo.contains(&it.id));
        b.0.extend(q.frames.iter().map(|f| Item {
            id: f["id"].as_str().unwrap().into(),
            json: f.to_string(),
        }));
        assert_eq!(at(&b, "d"), before, "one undo takes the whole layout back");
        assert_eq!(at(&b, "a").0, 0.05);
        // and the arrows go back with the shapes
        let arrows: Vec<Vec<f64>> = (0..4).map(|k| pts(&b.line(k))).collect();
        assert_eq!(arrows, arrows_before, "the arrow points are back too");
        assert_ne!(arrows, arrows_laid_out);
    }

    #[test]
    fn a_label_nudge_is_a_line_style_and_reads_back() {
        let mut b = two_level();
        let line = b.line(0)["id"].clone();
        b.go(json!([{"op":"set_style","id":line,"label_dx":0.02,"label_dy":-0.01,"label_t":0.3}]))
            .unwrap();
        let l = b.line(0);
        assert_eq!(
            (
                l["sh"]["lx"].as_f64(),
                l["sh"]["ly"].as_f64(),
                l["sh"]["lt"].as_f64()
            ),
            (Some(0.02), Some(-0.01), Some(0.3))
        );
        let said = look::describe("line", INK, LINE_W, Some(&l["sh"]));
        assert_eq!(said["label_dx"], 0.02);
        assert_eq!(said["label_t"], 0.3);
        // null clears it, a wild value is refused
        let id = b.line(0)["id"].clone();
        b.go(json!([{"op":"set_style","id":id,"label_dx":null,"label_dy":null,"label_t":null}]))
            .unwrap();
        assert!(b.line(0)["sh"].get("lx").is_none() && b.line(0)["sh"].get("lt").is_none());
        let id = b.line(0)["id"].clone();
        assert!(b
            .go(json!([{"op":"set_style","id":id,"label_t":2}]))
            .is_err());
        // the room accepts the new keys on an arrow and refuses them on a shape
        assert!(crate::room::clean_shape(
            &json!({"k":"line","h":"end","l":"x","lx":0.1,"ly":-0.1,"lt":0.5}),
            &[0.1, 0.1, 0.5, 0.4, 0.4, 0.5],
            false
        )
        .is_some());
        assert!(crate::room::clean_shape(
            &json!({"k":"rect","n":"a","f":false,"lx":0.1}),
            &[0.1, 0.1, 0.5, 0.4, 0.4, 0.5],
            false
        )
        .is_none());
    }
}
