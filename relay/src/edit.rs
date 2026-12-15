//! A-248 step 10: the edit tool's pure half. An agent names what to change (`ops`); this turns
//! it into one atomic batch for the agent's OWN layer: the old items go (`u` frames) and their
//! changed copies come (`s` frames, new stroke ids, the same node names, so arrows stay
//! attached). The board's items are immutable, so what stays the same across an edit is the
//! item's `rf` (its stable reference, in `sh`): it is the id the agent is told and names.
//! Nothing here touches a room. Items of other layers are never in `items`, so they cannot be
//! named: the board's own rules for people (layers, node names, limits) apply on top.

use crate::keys::valid_id;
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

/// The point on a shape's side `side`, as the page computes it (a triangle has three sides).
fn mid(v: &Value, side: u8) -> (f64, f64) {
    look::anchor(kind(v).unwrap_or("rect"), bbox(v).unwrap_or_default(), side)
}

/// Which sides to leave `a` by and enter `b` by, from where they lie.
fn auto_sides(a: &Value, b: &Value) -> (u8, u8) {
    let (Some(ba), Some(bb)) = (bbox(a), bbox(b)) else {
        return (1, 3);
    };
    let (dx, dy) = (
        (bb.0 + bb.2 - ba.0 - ba.2) / 2.0,
        (bb.1 + bb.3 - ba.1 - ba.3) / 2.0,
    );
    // Level shapes (their heights overlap) meet across; otherwise the line leaves the face
    // toward the other shape and enters the face toward this one.
    let level = ba.1 < bb.3 && bb.1 < ba.3;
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
    let tri = |v: &Value, s: u8| {
        if kind(v) == Some("tri") {
            match s {
                1 => 0,
                3 => 2,
                _ => 1,
            }
        } else {
            s
        }
    };
    (tri(a, s), tri(b, t))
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
    num(o, k)?.ok_or_else(|| format!("{k}: needed"))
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
    /// Arrow ends whose position along their side a `repoint` of this call fixed:
    /// (arrow item, end `a` or `b`, t).
    pins: Vec<(usize, char, f64)>,
}

impl Ctx {
    fn fresh(&mut self) -> String {
        self.k += 1;
        format!("{}{}", self.nonce, self.k)
    }
    /// A live item of yours by its id: the stable one `wb_read` gives, or a stroke id.
    fn find(&self, id: &str) -> Result<usize, String> {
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
            .ok_or_else(|| format!("{id}: not one of your items (or already gone)"))
    }
    /// A live shape of yours by its name (a cylinder of the old kind, a rect named `cyl_...`,
    /// is also found by the name without the prefix).
    fn shape(&self, name: &str) -> Result<usize, String> {
        let cyl = format!("cyl_{name}");
        self.es
            .iter()
            .position(|e| {
                !e.dead && is_shape(&e.v) && node(&e.v).is_some_and(|n| n == name || n == cyl)
            })
            .ok_or_else(|| format!("{name}: not a shape of yours"))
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
                .filter(|x| matches!(*x, "straight" | "elbow" | "curve" | "lazy"))
                .ok_or("route: straight, elbow, curve or lazy")?;
            c.routes.push((i, rt.to_string()));
        }
    }
    Ok(())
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

/// One end of a `repoint`: `key` is a shape name or `{n, s, t}`. Gives the shape name, the side
/// and the position along it, when they were asked for.
#[allow(clippy::type_complexity)]
fn end_spec(
    o: &Value,
    key: &str,
    current: Option<String>,
) -> Result<(String, Option<u8>, Option<f64>), String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok((current.ok_or(format!("{key}: needed"))?, None, None)),
        Some(Value::String(n)) => Ok((n.clone(), None, None)),
        Some(Value::Object(m)) => {
            if let Some(k) = m.keys().find(|k| !matches!(k.as_str(), "n" | "s" | "t")) {
                return Err(format!("{key}: {k} is not a key of an end; use n, s, t"));
            }
            let n = match m.get("n") {
                None | Some(Value::Null) => current.ok_or(format!("{key}.n: needed"))?,
                Some(Value::String(n)) => n.clone(),
                _ => return Err(format!("{key}.n: a shape name")),
            };
            let s = match m.get("s") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_u64()
                        .filter(|s| *s <= 3)
                        .ok_or(format!("{key}.s: 0 top, 1 right, 2 bottom, 3 left"))?
                        as u8,
                ),
            };
            let t = match m.get("t") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_f64()
                        .filter(|t| (0.0..=1.0).contains(t))
                        .ok_or(format!("{key}.t: a number from 0 to 1 along the side"))?,
                ),
            };
            Ok((n, s, t))
        }
        _ => Err(format!("{key}: a shape name or {{n, s, t}}")),
    }
}

fn one(c: &mut Ctx, o: &Value) -> Result<(), String> {
    let op = o.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "add_shape" => {
            let name = o.get("name").and_then(Value::as_str).unwrap_or("");
            let kname = o.get("kind").and_then(Value::as_str).unwrap_or("rect");
            let (k, rr) = look::kind(kname).ok_or(format!("kind: {}", look::KINDS))?;
            c.name_free(name)?;
            let (x, y) = (need(o, "x")?, need(o, "y")?);
            let w = num(o, "w")?.unwrap_or(0.15);
            let h = num(o, "h")?.unwrap_or(0.08);
            if w <= 0.0 || h <= 0.0 {
                return Err("w and h: more than 0".into());
            }
            let mut sh = json!({"k":k,"n":name,"f":false});
            if let Some(r) = rr {
                sh["rr"] = json!(r);
            }
            if let Some(t) = label_of(o)? {
                sh["l"] = json!(t);
            }
            let i = c.add(
                json!({"c":INK,"w":LINE_W,"pts":[r(x),r(y),0.5,r(x+w),r(y+h),0.5],"sh":sh}),
            );
            style_item(c, i, o)?;
        }
        "add_text" => {
            let (x, y) = (need(o, "x")?, need(o, "y")?);
            let t = text_of(o, "text")?.ok_or("text: needed")?;
            let i = c.add(json!({"c":INK,"w":FONT,"txt":t,"sh":{"k":"text"},
                "pts":[r(x), r(y), 0.5]}));
            style_item(c, i, o)?;
        }
        "add_line" => {
            let from = c.shape(o.get("from").and_then(Value::as_str).unwrap_or(""))?;
            let to = c.shape(o.get("to").and_then(Value::as_str).unwrap_or(""))?;
            let (a, b) = (c.es[from].v.clone(), c.es[to].v.clone());
            let (sa, sb) = auto_sides(&a, &b);
            let heads = heads_of(o)?.unwrap_or("end");
            let mut sh = json!({"k":"line","h":heads,
                "a":{"n":node(&a),"s":sa,"t":0.5},"b":{"n":node(&b),"s":sb,"t":0.5}});
            if let Some(t) = label_of(o)? {
                sh["l"] = json!(t);
            }
            let i = c.add(json!({"c":INK,"w":LINE_W,"pts":[0,0,0.5,0,0,0.5],"sh":sh}));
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
            // 2 bottom, 3 left, t 0-1 along that side); names resolve in op order, so a shape
            // added earlier in the same call can be named
            let (from, fs, ft) = end_spec(o, "from", cur(&c.es[i].v, "a"))?;
            let (to, ts, tt) = end_spec(o, "to", cur(&c.es[i].v, "b"))?;
            let (a, b) = (c.shape(&from)?, c.shape(&to)?);
            let (va, vb) = (c.es[a].v.clone(), c.es[b].v.clone());
            let (sa, sb) = auto_sides(&va, &vb);
            let (sa, sb) = (fs.unwrap_or(sa), ts.unwrap_or(sb));
            let sh = &mut c.edit(i)["sh"];
            sh["a"] = json!({"n":node(&va),"s":sa,"t":ft.unwrap_or(0.5)});
            sh["b"] = json!({"n":node(&vb),"s":sb,"t":tt.unwrap_or(0.5)});
            if let Some(t) = ft {
                c.pins.push((i, 'a', t));
            }
            if let Some(t) = tt {
                c.pins.push((i, 'b', t));
            }
        }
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
                "unknown op {op:?}; the ops are add_shape add_text add_line set_style set_text move move_by resize repoint copy delete order set_board undo (undo only as the first op)"
            ))
        }
    }
    Ok(())
}

/// Keep arrows joined: each arrow of yours whose two ends name shapes of yours is redrawn
/// between the sides it names. An arrow on the automatic elbow route stays on it. Then the
/// routes asked for in this call are applied.
/// Whether the sides arrow `i` is attached to face across, at its start and its end.
fn reroute(c: &mut Ctx) {
    // every attached arrow end: (arrow, shape, side, where the other end lies across that side)
    struct End {
        i: usize,
        a: (Value, u8),
        b: (Value, u8),
    }
    let mut ends: Vec<End> = Vec::new();
    for i in 0..c.es.len() {
        if c.es[i].dead || kind(&c.es[i].v) != Some("line") {
            continue;
        }
        let end = |c: &Ctx, k: &str| -> Option<(Value, u8)> {
            let n = c.es[i].v.pointer(&format!("/sh/{k}/n"))?.as_str()?;
            let s = c.es[i].v.pointer(&format!("/sh/{k}/s"))?.as_u64()? as u8;
            let j = c.shape(n).ok()?;
            Some((c.es[j].v.clone(), s))
        };
        if let (Some(a), Some(b)) = (end(c, "a"), end(c, "b")) {
            ends.push(End { i, a, b });
        }
    }
    let key = |v: &Value| v.pointer("/sh/n").and_then(Value::as_str).map(String::from);
    let name_of =
        |v: &Value| key(v).or_else(|| v.get("id").and_then(Value::as_str).map(String::from));
    let mut sp: Vec<(String, u8, f64)> = Vec::new();
    for e in &ends {
        let (pa, pb) = (mid(&e.a.0, e.a.1), mid(&e.b.0, e.b.1));
        sp.push((
            name_of(&e.a.0).unwrap_or_default(),
            e.a.1,
            look::along_side(e.a.1, pb),
        ));
        sp.push((
            name_of(&e.b.0).unwrap_or_default(),
            e.b.1,
            look::along_side(e.b.1, pa),
        ));
    }
    let mut ts = look::spread(&sp);
    // a position a `repoint` of this call asked for beats the automatic spread
    for (k, e) in ends.iter().enumerate() {
        for (i, end, t) in &c.pins {
            if *i == e.i {
                ts[2 * k + usize::from(*end == 'b')] = *t;
            }
        }
    }
    for (k, e) in ends.iter().enumerate() {
        let i = e.i;
        let (a, b) = (&e.a, &e.b);
        let (ta, tb) = (ts[2 * k], ts[2 * k + 1]);
        let at = |v: &Value, side: u8, t: f64| {
            look::anchor_t(
                kind(v).unwrap_or("rect"),
                bbox(v).unwrap_or_default(),
                side,
                t,
            )
        };
        let (pa, pb) = (at(&a.0, a.1, ta), at(&b.0, b.1, tb));
        let horiz = (
            look::horizontal(kind(&a.0).unwrap_or("rect"), a.1),
            look::horizontal(kind(&b.0).unwrap_or("rect"), b.1),
        );
        let new = [pa.0, pa.1, 0.5, pb.0, pb.1, 0.5];
        let old = pts(&c.es[i].v);
        let tof = |k: &str| {
            c.es[i]
                .v
                .pointer(&format!("/sh/{k}/t"))
                .and_then(Value::as_f64)
        };
        let t_same = |x: Option<f64>, t: f64| x.is_some_and(|x| (x - t).abs() < 1e-4);
        let same = old.len() == 6
            && old.iter().zip(&new).all(|(x, y)| (x - y).abs() < 1e-4)
            && t_same(tof("a"), ta)
            && t_same(tof("b"), tb);
        if !same {
            let was_auto = old.len() == 6 && {
                let bends: Vec<(f64, f64)> = c.es[i].v["sh"]["w"]
                    .as_array()
                    .map(|w| {
                        w.iter()
                            .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
                            .collect()
                    })
                    .unwrap_or_default();
                // the old route was automatic if it was for the old end points (any spread)
                let oa = (old[0], old[1]);
                let ob = (old[3], old[4]);
                look::is_auto_sides(oa, horiz.0, ob, horiz.1, &bends)
            };
            let v = c.edit(i);
            v["sh"]["a"]["t"] = json!(r(ta));
            v["sh"]["b"]["t"] = json!(r(tb));
            set_pts(v, &new);
            if was_auto {
                let _ = look::route(v, "elbow", Some(horiz));
            }
        }
    }
    for (i, how) in std::mem::take(&mut c.routes) {
        if !c.es[i].dead {
            rt_route(c, i, Some(&how));
        }
    }
    // a routed line (`sh.rt`) is routed again whenever anything it must keep off has moved
    for i in 0..c.es.len() {
        if !c.es[i].dead
            && kind(&c.es[i].v) == Some("line")
            && c.es[i].v.pointer("/sh/rt").is_some()
        {
            rt_route(c, i, None);
        }
    }
}

/// Route line `i` (S2-5): `how` is straight|elbow|curve|lazy, or None to keep the line's own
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
    let p = pts(&c.es[i].v);
    if p.len() < 6 {
        return;
    }
    let mut own: Vec<[f64; 4]> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut end = |k: &str, at: (f64, f64)| {
        let out = (|| {
            let n = c.es[i].v.pointer(&format!("/sh/{k}/n"))?.as_str()?;
            let s = c.es[i].v.pointer(&format!("/sh/{k}/s"))?.as_u64()? as u8;
            let j = c.shape(n).ok()?;
            let b = bbox(&c.es[j].v)?;
            own.push([b.0, b.1, b.2, b.3]);
            names.push(node(&c.es[j].v)?.to_string());
            Some(wb_page::route::normal(
                kind(&c.es[j].v) == Some("tri"),
                s % 4,
            ))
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
    let kind_rt =
        wb_page::route::RouteKind::from_key(&how).unwrap_or(wb_page::route::RouteKind::Elbow);
    let w = wb_page::route::route(kind_rt, a, b, &others, &own, avoid);
    let old: Vec<(f64, f64)> = c.es[i].v["sh"]["w"]
        .as_array()
        .map(|w| {
            w.iter()
                .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
                .collect()
        })
        .unwrap_or_default();
    let same_rt = c.es[i].v.pointer("/sh/rt").and_then(Value::as_str) == Some(how.as_str());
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
    for (sel, to) in std::mem::take(&mut c.orders) {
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
    let ops = ops
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= MAX_OPS)
        .ok_or_else(|| format!("ops: give 1 to {MAX_OPS} operations"))?;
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
        pins: Vec::new(),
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
    for (n, o) in ops.iter().enumerate().skip(usize::from(undoing)) {
        let name = o.get("op").and_then(Value::as_str).unwrap_or("?");
        one(&mut c, o).map_err(|e| format!("op {} ({name}): {e}", n + 1))?;
    }
    if ops.len() > usize::from(undoing) {
        reroute(&mut c);
        apply_orders(&mut c);
    }
    let mut undo = Vec::new();
    let mut frames = Vec::new();
    let mut now = Last::default();
    // how many leading frames are changed items (the rest are new): see `said` below
    let mut is_new: Vec<bool> = Vec::new();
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
                is_new.push(false);
            }
            (None, false, _) => {
                now.added
                    .push(e.v["id"].as_str().unwrap_or_default().to_string());
                frames.push(make(e));
                is_new.push(true);
            }
            _ => {}
        }
    }
    if frames.is_empty() && undo.is_empty() {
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
            .filter(|(_, n)| **n == new)
            .map(|(f, _)| reported(&json!({"id":f["id"],"sh":f["sh"]})).to_string())
            .collect()
    };
    let (added, changed) = (refs_of(true), refs_of(false));
    let gone: Vec<&str> =
        c.es.iter()
            .filter(|e| e.dead && e.orig.is_some())
            .map(|e| reported(&e.v))
            .collect();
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
}
