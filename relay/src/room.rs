//! One board's state while anyone is connected to it, and the rules for every
//! message. All changes happen under one lock and are broadcast in that order,
//! so every client sees the same sequence.

use crate::db::{Db, Link, Loaded, Role, DELETED, LIVE, UNDONE};
use crate::keys::{valid_color, valid_id};
use crate::limits::{Bucket, Budget, SHEETS_BURST, SHEETS_PER_SEC};
use crate::memory::{weight, Held, Memory};
use axum::extract::ws::Utf8Bytes;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub const ASPECT: f32 = 0.5625;
pub const MAX_MSG: usize = 1024 * 1024;
pub const MAX_POINTS: usize = 20_000;
pub const MAX_STROKES: usize = 10_000;
/// Stored stroke data per board, sheet in use plus shelf. Bounds memory and
/// disk whatever the stroke count: one stroke can be close to half a megabyte.
pub const MAX_BOARD_BYTES: usize = 16 * 1024 * 1024;
/// Stroke ids a board remembers, undone ones included.
pub const MAX_IDS: usize = 50_000;
pub const MAX_LIVE_ROOM: usize = 64;
pub const MAX_LIVE_CONN: usize = 4;
pub const MAX_LAYERS: usize = 200;
pub const MAX_ROOM_CONNS: usize = 100;
/// Viewers may fill this many of a board's connections; the rest are kept
/// for contributors, so a few addresses holding view sockets can't lock the
/// editors out.
pub const MAX_ROOM_VIEWERS: usize = 80;
pub const MAX_WIDTH: f32 = 0.2;
pub const MAX_TEXT_CHARS: usize = 500;
pub const MAX_TEXT_LINES: usize = 20;
/// Crumpled sheets kept per board. Crumpling one more throws the oldest away.
pub const MAX_SHELF: usize = 5;
/// An attention ping is a rough circle, not a drawing.
const MAX_PING_POINTS: usize = 300;
/// Short enough for stroke after stroke by hand, long enough to stop a flood.
const PING_EVERY: Duration = Duration::from_millis(150);
const CURSOR_EVERY: Duration = Duration::from_millis(50);
const SNAPSHOT_CHUNK: usize = 200;

/// The frame that tells a connection the auto-contrast setting.
fn setting_msg(on: bool) -> String {
    format!(r#"{{"t":"set","k":"auto_contrast","v":{on}}}"#)
}

/// A message on its way to the board's connections.
#[derive(Clone)]
pub struct Out {
    /// Connection that must not receive it (0: nobody is skipped).
    pub skip: u64,
    /// The one connection that receives it (0: everyone).
    pub only: u64,
    pub text: Utf8Bytes,
    /// The room is lost (a write failed): every connection ends with busy.
    pub end: bool,
    /// `text` holds several frames, one per line, for one connection: one slot of the shared
    /// ring, sent on as separate messages, so an old page sees what it always saw.
    pub multi: bool,
}

impl Out {
    /// The frames to send on: the text itself, or each line of a `multi` one.
    pub fn frames(&self) -> impl Iterator<Item = &str> {
        let one = (!self.multi).then_some(&*self.text);
        let many = self.multi.then(|| self.text.split('\n'));
        one.into_iter().chain(many.into_iter().flatten())
    }
}

#[derive(Deserialize)]
#[serde(tag = "t")]
pub enum In {
    #[serde(rename = "join")]
    Join { key: String, who: Option<String> },
    #[serde(rename = "b")]
    Begin { id: String, c: String, w: f32 },
    #[serde(rename = "p")]
    Points { id: String, pts: Vec<f32> },
    #[serde(rename = "e")]
    End {
        id: String,
        c: Option<String>,
        w: Option<f32>,
        pts: Option<Vec<f32>>,
    },
    #[serde(rename = "s")]
    Stroke {
        id: String,
        c: String,
        w: f32,
        pts: Vec<f32>,
        /// Present for a text annotation: `pts` is then its one anchor point
        /// and `w` its font size.
        txt: Option<String>,
        /// Present for a shape or an arrow: checked by [`clean_shape`].
        sh: Option<serde_json::Value>,
    },
    #[serde(rename = "u")]
    Undo { id: String },
    #[serde(rename = "ld")]
    LayerDelete { l: u32 },
    #[serde(rename = "lr")]
    LayerRestore { l: u32 },
    /// Crumple the sheet in use: shelve everything on it and start blank.
    #[serde(rename = "cr")]
    Crumple {},
    /// Bring crumpled sheet `k` back; the sheet in use is crumpled in its place.
    #[serde(rename = "un")]
    Uncrumple { k: u32 },
    /// Ask for the strokes of crumpled sheet `k`, to draw a preview.
    #[serde(rename = "sv")]
    SheetView { k: u32 },
    /// My label: a display name and my colour. Kept in memory only; the
    /// browser sends it again on every join.
    #[serde(rename = "nm")]
    Name { n: String, c: String },
    /// An attention ping: a shape shown to everyone for a few seconds and
    /// never stored.
    #[serde(rename = "pg")]
    Ping { pts: Vec<f32> },
    /// Where my pointer is, in board units: shown to the others for a moment, never
    /// stored, at most 20 a second.
    #[serde(rename = "cu")]
    Cursor { x: f32, y: f32 },
    /// A board-wide setting, from any editor: `{"t":"set","k":"auto_contrast","v":true}`.
    #[serde(rename = "set")]
    Setting { k: String, v: bool },
    /// Several `s` and `u` from one edit (a move of a selection, a group, an ungroup),
    /// applied together or not at all, and undone in one step by the page.
    #[serde(rename = "x")]
    Batch { a: Vec<serde_json::Value> },
    /// Owner only: turn agent access on or off. Off forgets every request and session.
    #[serde(rename = "ag")]
    AgentSwitch { on: bool },
    /// Owner only: the agents waiting to be let in.
    #[serde(rename = "agl")]
    AgentList {},
    /// Owner only: let in the agent that shows this code, as a viewer or an editor.
    #[serde(rename = "aga")]
    AgentApprove { code: String, edit: bool },
    /// Owner only: turn one waiting request away.
    #[serde(rename = "agr")]
    AgentReject { id: u64 },
    /// Owner only: end every agent session now.
    #[serde(rename = "ago")]
    AgentSignOut {},
}

struct Stroke {
    seq: u64,
    layer: u32,
    state: u8,
    id: String,
    /// The stroke as it goes on the wire: {"id":..,"l":..,"q":..,"c":..,"w":..,"pts":[..]}
    json: String,
    /// A shape's node name: arrows attach to it, so only one layer may hold it (S1).
    node: Option<String>,
}

/// A crumpled sheet on the shelf.
struct Sheet {
    k: u32,
    strokes: Vec<Stroke>,
    /// The `sv` preview message, built on first request. A shelved sheet
    /// never changes, so it is built once and shared.
    view: Option<Utf8Bytes>,
}

struct Layer {
    n: u32,
    who: [u8; 32],
    color: String,
    name: Option<String>,
    /// Connections open on this layer now.
    on: u32,
    pinged: Option<Instant>,
    /// When this contributor's pointer was last passed on (`cu`).
    cursed: Option<Instant>,
}

struct Live {
    conn: u64,
    layer: u32,
    c: String,
    w: f32,
    pts: Vec<f32>,
    /// What `pts` holds of the shared budget and of its address's share (council H2);
    /// given back when the stroke ends, is undone, or its connection leaves.
    spent: Spent,
}

/// Bytes of a live stroke's points, charged to the memory budget and to the address that
/// is drawing it, until it is dropped.
struct Spent {
    mem: Arc<Memory>,
    held: Option<Held>,
    bytes: usize,
}

impl Spent {
    fn new(mem: Arc<Memory>, held: Option<Held>) -> Spent {
        Spent {
            mem,
            held,
            bytes: 0,
        }
    }

    /// Charge `n` more bytes, or say the budget (or this address's share) has no room.
    fn grow(&mut self, n: usize) -> bool {
        if self
            .held
            .as_ref()
            .is_some_and(|h| !h.take(n, self.mem.addr_cap()))
        {
            return false;
        }
        if !self.mem.grow(n) {
            if let Some(h) = &self.held {
                h.give(n);
            }
            return false;
        }
        self.bytes += n;
        true
    }
}

impl Drop for Spent {
    fn drop(&mut self) {
        self.mem.shrink(self.bytes);
        if let Some(h) = &self.held {
            h.give(self.bytes);
        }
    }
}

struct State {
    next_seq: u64,
    /// Drawn and restorable strokes of the sheet in use, in sequence order.
    strokes: Vec<Stroke>,
    /// Crumpled sheets, oldest first.
    shelf: Vec<Sheet>,
    next_sheet: u32,
    /// Bytes of stroke JSON held, sheet in use plus shelf.
    bytes: usize,
    /// What the shared memory budget holds for this board; 0 until admitted.
    charged: usize,
    /// The snapshot's `ss` chunks, shared by every join until the sheet changes.
    snap: Option<Arc<Snap>>,
    /// Every stroke id the board has ever stored, undone ones included.
    ids: HashSet<String>,
    layers: Vec<Layer>,
    live: HashMap<String, Live>,
    /// Each connection's address share of the budget, for what its live strokes hold.
    helds: HashMap<u64, Held>,
    conns: usize,
    /// The connections that joined as viewers (counted in `conns` too).
    viewers: usize,
    /// Bytes of whole sheets this board may still broadcast (`un`, `lr`).
    sheets: Bucket,
    /// The next ping's letter, 0 for A, wrapping after Z.
    next_ping: u8,
}

/// One build of the sheet's `ss` chunks, shared by the cache and by every join still
/// sending it (council H4). A change to the sheet drops the cache, but a slow join keeps
/// its build alive, and the next join makes a new one. The room's weight counts one build
/// ([`crate::memory::COPIES`]); every other build alive at the same time is charged to the
/// shared memory budget until its last holder lets go, so slow joins cannot pin
/// uncounted copies of a big sheet.
pub struct Snap {
    chunks: Vec<Utf8Bytes>,
    /// This build is the one the room's weight counts (`spare` was free when it was made).
    counted: bool,
    /// Bytes charged to the budget for this build; 0 when `counted`.
    extra: usize,
    spare: Arc<AtomicBool>,
    mem: Arc<Memory>,
}

impl Drop for Snap {
    fn drop(&mut self) {
        if self.counted {
            self.spare.store(false, Ordering::SeqCst);
        } else {
            self.mem.shrink(self.extra);
        }
    }
}

/// The bytes of one join's copy of the live strokes, charged to the shared memory budget
/// until the join has sent them (council H4: 64 live strokes of 20k points are some 33MB
/// a join, and a slow join keeps its copy for minutes).
///
/// The address that joined is charged too, for these bytes and for an extra build of the
/// snapshot it holds, so one address cannot hold the whole budget with slow joins (P3-B).
pub struct Charge {
    bytes: usize,
    mem: Arc<Memory>,
    addr: Option<(Held, usize)>,
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.mem.shrink(self.bytes);
        if let Some((h, n)) = &self.addr {
            h.give(*n);
        }
    }
}

/// Why a join was refused.
#[derive(Debug, PartialEq)]
pub enum NoJoin {
    /// No seat for it.
    Full,
    /// The memory budget has no room for another build of the snapshot.
    Busy,
}

pub struct Room {
    pub board: i64,
    pub(crate) tx: broadcast::Sender<Out>,
    link: Arc<Link>,
    mem: Arc<Memory>,
    /// Set while a build of the snapshot is alive that the room's weight counts.
    spare: Arc<AtomicBool>,
    st: Mutex<State>,
    /// A-248: who may let agents onto this board. Memory only, off by default.
    agents: Mutex<crate::agent::Agents>,
    /// What each agent's last edit did, by agent, for `undo` (A-248).
    last_edit: Mutex<HashMap<[u8; 32], crate::edit::Last>>,
    /// Board setting, on by default, memory only: a fill or opacity change from an agent also
    /// stores a label colour that reads on it (`look::contrast`).
    auto_contrast: AtomicBool,
    /// Whether `crosses_page_line` is reported by the lint (off by default: a canvas that is
    /// never printed has no use for it).
    lint_page_lines: AtomicBool,
    /// The op last printed for each fault, tried first next time so that a fault whose
    /// geometry did not change keeps its fix text (A-270 r8 140).
    fix_memo: Mutex<std::collections::HashMap<String, serde_json::Value>>,
    /// Local mode: any editor may undo, restyle or move any item, whoever drew it. The author
    /// (layer) of an edited item becomes the editor: the layer is attribution, not a lock.
    open_edit: AtomicBool,
}

impl Drop for Room {
    fn drop(&mut self) {
        let st = self.st.get_mut().unwrap_or_else(|e| e.into_inner());
        if st.charged > 0 {
            self.mem.release(st.charged);
        }
    }
}

/// What a connection is allowed to be on this board.
#[derive(Clone, Copy)]
pub struct Peer {
    pub conn: u64,
    pub role: Role,
    pub layer: u32,
    /// The board's owner (A-248): set by the connection from storage, never by
    /// the room, and false when the owner is not known.
    pub admin: bool,
}

pub struct Joined {
    pub peer: Peer,
    pub rx: broadcast::Receiver<Out>,
    /// hello, the snapshot chunks, live strokes and ready, in order.
    pub snapshot: Vec<Utf8Bytes>,
    /// The build of the chunks in `snapshot`, held until they are sent so its charge lasts
    /// as long as the copy does.
    pub hold: Option<Arc<Snap>>,
    /// The charge for the live strokes in `snapshot`, held until they are sent.
    pub live: Option<Charge>,
}

// ---- numbers on the wire ----------------------------------------------------

/// Write a small value (a few units either side of zero) rounded to 5
/// decimals, without trailing zeros.
fn push5(out: &mut String, v: f32) {
    let r = (f64::from(v) * 1e5).round();
    if r < 0.0 {
        out.push('-');
    }
    let n = r.abs() as u32;
    let (int, mut frac) = (n / 100_000, n % 100_000);
    out.push_str(&int.to_string());
    if frac == 0 {
        return;
    }
    out.push('.');
    let mut digits = [b'0'; 5];
    for d in digits.iter_mut().rev() {
        *d = b'0' + (frac % 10) as u8;
        frac /= 10;
    }
    let mut len = 5;
    while digits[len - 1] == b'0' {
        len -= 1;
    }
    for d in &digits[..len] {
        out.push(*d as char);
    }
}

fn pts_json(pts: &[f32]) -> String {
    let mut s = String::with_capacity(pts.len() * 8 + 2);
    s.push('[');
    for (i, v) in pts.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        push5(&mut s, *v);
    }
    s.push(']');
    s
}

fn width_json(w: f32) -> String {
    let mut s = String::new();
    push5(&mut s, w.max(0.00001));
    s
}

/// Most bend nodes on one line (ADR 0003).
const MAX_WAYPOINTS: usize = 16;

/// Check a point list and clamp it to the board. None: refuse the message.
fn clean_pts(mut v: Vec<f32>) -> Option<Vec<f32>> {
    if !v.len().is_multiple_of(3) || v.len() > MAX_POINTS * 3 {
        return None;
    }
    for (i, x) in v.iter_mut().enumerate() {
        if !x.is_finite() {
            return None;
        }
        // The surface is a 3 by 3 grid of pages; the centre page is x 0..1, y 0..ASPECT.
        let (lo, hi) = match i % 3 {
            0 => (-1.0, 2.0),
            1 => (-ASPECT, 2.0 * ASPECT),
            _ => (0.0, 1.0),
        };
        *x = x.clamp(lo, hi);
    }
    Some(v)
}

fn valid_width(w: f32) -> bool {
    w.is_finite() && w > 0.0 && w <= MAX_WIDTH
}

/// One stroke accepted in a batch: id, colour, width, points, text, shape.
type NewStroke = (
    String,
    String,
    f32,
    Vec<f32>,
    Option<String>,
    Option<String>,
);

// Internal serialiser with one caller per frame kind; a struct would only
// shuffle the same eight fields through every call site.
#[allow(clippy::too_many_arguments)]
fn stroke_json(
    id: &str,
    layer: u32,
    seq: u64,
    c: &str,
    w: &str,
    pts: &str,
    txt: Option<&str>,
    sh: Option<&str>,
) -> String {
    let mut s = format!(r#"{{"id":"{id}","l":{layer},"q":{seq},"c":"{c}","w":{w},"pts":{pts}"#);
    if let Some(t) = txt {
        s.push_str(r#","txt":"#);
        s.push_str(&serde_json::to_string(t).expect("a string always serialises"));
    }
    if let Some(sh) = sh {
        // Already canonical JSON, written by `clean_shape`.
        s.push_str(r#","sh":"#);
        s.push_str(sh);
    }
    s.push('}');
    s
}

/// Most items one agent read lists (the rest come with `items_from`), and most items the layout
/// checks look at (A-304: what is left out is always counted in the answer). Exports and pictures
/// are never cut, but it is only these first items that arrows are routed round and labels keep
/// off, for that work grows far faster than the board.
pub const AGENT_READ_MAX: usize = 500;

/// One stored item in plain words for an agent: its id, kind, place, size, label, style and
/// what its arrows join. The id is the item's stable `rf` when it has one (an edit gives the
/// item a new stroke id but keeps its `rf`), else its stroke id.
fn plain_item(json: &str) -> Option<serde_json::Value> {
    use serde_json::{json, Value};
    let v: Value = serde_json::from_str(json).ok()?;
    let stroke_id = v.get("id")?.as_str()?;
    let layer = v.get("l").and_then(Value::as_u64).unwrap_or(0);
    let pts: Vec<f64> = v
        .get("pts")?
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    let sh = v.get("sh");
    let k = sh.and_then(|s| s.get("k")).and_then(Value::as_str);
    let id = sh
        .and_then(|s| s.get("rf"))
        .and_then(Value::as_str)
        .unwrap_or(stroke_id);
    let group = sh.and_then(|s| s.get("g")).cloned();
    let c = v
        .get("c")
        .and_then(Value::as_str)
        .unwrap_or(crate::look::INK);
    let w = v
        .get("w")
        .and_then(Value::as_f64)
        .unwrap_or(crate::look::LINE_W);
    let style = crate::look::describe(k.unwrap_or(""), c, w, sh);
    let label = sh.and_then(|s| s.get("l")).cloned();
    let mut out = match k {
        Some(k) if is_box_kind(k) && pts.len() >= 6 => {
            let sh = sh?;
            let name = sh.get("n").and_then(Value::as_str).unwrap_or("");
            let kind = match k {
                "rect" if name.starts_with("cyl_") => "cylinder",
                other => crate::look::kind_name(other, sh.get("rr").and_then(Value::as_f64)),
            };
            json!({"id":id,"kind":kind,"node":name,"x":r(pts[0].min(pts[3])),"y":r(pts[1].min(pts[4])),
                "w":r((pts[3]-pts[0]).abs()),"h":r((pts[4]-pts[1]).abs()),
                "filled":sh.get("f").cloned().unwrap_or(Value::Bool(false)),"layer":layer,"group":group})
        }
        Some("line") if pts.len() >= 6 => {
            let sh = sh?;
            let end = |key: &str, x: f64, y: f64| match sh.get(key) {
                Some(e) => e.clone(),
                None => json!({"x":r(x),"y":r(y)}),
            };
            let route = match sh.get("rt").and_then(Value::as_str) {
                Some(k) => k,
                None if sh.get("w").is_some() => "elbow",
                None => "straight",
            };
            let mut arrow = json!({"id":id,"kind":"arrow","from":end("a",pts[0],pts[1]),"to":end("b",pts[3],pts[4]),
                "heads":sh.get("h").cloned().unwrap_or(Value::Null),"route":route,
                "avoid":sh.get("av").is_none(),"layer":layer,"group":group});
            if sh.get("rtn").is_some() {
                arrow["return"] = json!(true);
            }
            arrow
        }
        Some("text") if pts.len() >= 3 => {
            json!({"id":id,"kind":"text","text":v.get("txt").cloned().unwrap_or(Value::Null),
                "x":r(pts[0]),"y":r(pts[1]),"layer":layer,"group":group})
        }
        _ => json!({"id":id,"kind":"ink","points":pts.len()/3,"layer":layer}),
    };
    if let Some(l) = label {
        out["label"] = l;
    }
    if style.as_object().is_some_and(|m| !m.is_empty()) {
        out["style"] = style;
    }
    Some(out)
}

/// Deepest nesting of groups an item can be in (the page's own limit).
pub use wb_page::shape::MAX_GROUP_DEPTH;
/// Most changes one batch (`x`) may carry.
pub const MAX_BATCH: usize = 1024;

/// Check the `sh` of an item and write it back out in its one canonical form, or None to
/// refuse it. `txt` is whether the item is a text annotation.
///
/// - A shape (`rect`, `ellipse`, `tri`): its node name `n`, whether it is filled `f`, and
///   optionally a fill colour `fc` (the paint bucket) and a dash style `d`.
/// - An arrow (`line`): its heads `h`, the shapes it joins `a` and `b`, a dash style `d`.
/// - A text annotation (`text`): bold `b` and italic `i`.
/// - A freehand stroke (`ink`): only there to carry its groups.
///
/// Any of them may carry `g`, the groups it is in from the outermost in. Shapes and arrows
/// have exactly two points (a shape the corners of its box, an arrow where its ends were
/// drawn); text has its one anchor point. No other keys are allowed, so nothing unchecked is
/// stored or sent on.
pub(crate) fn clean_shape(v: &serde_json::Value, pts: &[f32], txt: bool) -> Option<String> {
    let m = v.as_object()?;
    let k = m.get("k")?.as_str()?;
    let allowed: &[&str] = match k {
        k if is_box_kind(k) => &[
            "k", "n", "f", "fc", "d", "g", "l", "tc", "fs", "tb", "ti", "ta", "rr", "o", "sd",
            "wr", "gr", "rf", "z",
        ],
        "line" => &[
            "k", "h", "a", "b", "w", "d", "g", "l", "tc", "fs", "tb", "ti", "ta", "lw", "lx", "ly",
            "lt", "ax", "ay", "rt", "av", "rtn", "o", "rf", "z",
        ],
        "text" => &["k", "b", "i", "g", "rf", "z"],
        "ink" => &["k", "g", "rf", "z"],
        _ => return None,
    };
    if m.keys().any(|key| !allowed.contains(&key.as_str())) {
        return None;
    }
    match k {
        "text" if !txt || pts.len() != 3 => return None,
        "text" => {}
        _ if txt => return None,
        "ink" if pts.is_empty() => return None,
        "ink" => {}
        _ if pts.len() != 6 => return None,
        _ => {}
    }
    let flag = |key: &str| -> Option<bool> {
        match m.get(key) {
            None => Some(false),
            Some(f) => f.as_bool(),
        }
    };
    let name = |k: &str| m.get(k).and_then(|x| x.as_str()).filter(|s| valid_id(s));
    let mut out = format!(r#"{{"k":"{k}""#);
    match k {
        k if is_box_kind(k) => {
            let n = name("n")?;
            out += &format!(r#","n":"{n}","f":{}"#, flag("f")?);
            if let Some(fc) = m.get("fc") {
                let fc = fc.as_str().filter(|c| valid_color(c))?;
                out += &format!(r#","fc":"{}""#, fc.to_ascii_lowercase());
            }
            out += &style_fragment(m, true)?;
        }
        "line" => {
            let h = match m.get("h") {
                None => "end",
                Some(h) => h
                    .as_str()
                    .filter(|h| matches!(*h, "none" | "end" | "start" | "both"))?,
            };
            out += &format!(r#","h":"{h}""#);
            // An end is free (absent: the drawn point in pts) or attached to a node at an
            // anchor: side s (0..=3) and t (0..=1) along it, both relative to the shape.
            let end = |k: &str| -> Option<Option<(String, String)>> {
                let Some(e) = m.get(k) else { return Some(None) };
                let e = e.as_object()?;
                if e.keys()
                    .any(|key| !matches!(key.as_str(), "n" | "s" | "t" | "p"))
                {
                    return None;
                }
                let n = e.get("n")?.as_str().filter(|n| valid_id(n))?;
                let side = e.get("s")?.as_u64().filter(|s| *s <= 3)?;
                let t = e
                    .get("t")?
                    .as_f64()
                    .filter(|t| t.is_finite() && (0.0..=1.0).contains(t))?;
                // + 0.0 turns -0 into 0, so it is never stored as "-0"
                let t = (t * 10000.0).round() / 10000.0 + 0.0;
                // p: how far the end is pinned, so a later move does not re-pick it (1 the
                // side, 2 the side and the position along it, 3 and 4 the same set by a lint
                // fix); absent means free
                let pin = match e.get("p") {
                    None => String::new(),
                    Some(p) => match p.as_u64() {
                        Some(p @ 1..=4) => format!(r#","p":{p}"#),
                        _ => return None,
                    },
                };
                Some(Some((
                    n.to_string(),
                    format!(r#"{{"n":"{n}","s":{side},"t":{t}{pin}}}"#),
                )))
            };
            let (a, b) = (end("a")?, end("b")?);
            if let (Some((na, _)), Some((nb, _))) = (&a, &b) {
                if na == nb {
                    return None;
                }
            }
            for (k, e) in [("a", a), ("b", b)] {
                if let Some((_, j)) = e {
                    out += &format!(r#","{k}":{j}"#);
                }
            }
            // Bend nodes (ADR 0003): 1..=MAX_WAYPOINTS [x, y] pairs, clamped to the board by the
            // same clamp as every point list, rounded to 4 decimals. Absent means straight.
            if let Some(w) = m.get("w") {
                let w = w.as_array()?;
                if w.is_empty() || w.len() > MAX_WAYPOINTS {
                    return None;
                }
                let mut flat = Vec::with_capacity(w.len() * 3);
                for p in w {
                    let p = p.as_array().filter(|p| p.len() == 2)?;
                    flat.push(p[0].as_f64()? as f32);
                    flat.push(p[1].as_f64()? as f32);
                    flat.push(0.0);
                }
                let flat = clean_pts(flat)?;
                let r = |x: f32| (f64::from(x) * 10000.0).round() / 10000.0 + 0.0;
                let list: Vec<String> = flat
                    .chunks(3)
                    .map(|c| format!("[{},{}]", r(c[0]), r(c[1])))
                    .collect();
                out += &format!(r#","w":[{}]"#, list.join(","));
            }
            out += &style_fragment(m, false)?;
        }
        "text" => {
            for key in ["b", "i"] {
                if flag(key)? {
                    out += &format!(r#","{key}":true"#);
                }
            }
            out += &ref_fragment(m)?;
        }
        _ => {}
    }
    if let Some(d) = m.get("d") {
        let d = d.as_str().filter(|d| matches!(*d, "dash" | "dot"))?;
        out += &format!(r#","d":"{d}""#);
    }
    if let Some(g) = m.get("g") {
        let g = g.as_array()?;
        if g.is_empty() || g.len() > MAX_GROUP_DEPTH {
            return None;
        }
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for x in g {
            let x = x.as_str().filter(|x| valid_id(x))?;
            if !seen.insert(x) {
                return None;
            }
            ids.push(format!(r#""{x}""#));
        }
        out += &format!(r#","g":[{}]"#, ids.join(","));
    } else if k == "ink" && !m.contains_key("rf") && !m.contains_key("z") {
        return None; // a freehand stroke has an `sh` only for its groups and its ref
    }
    if k == "ink" {
        out += &ref_fragment(m)?;
    }
    // `z`: the place in the stack an edited item keeps (the stored position it replaced)
    if let Some(z) = m.get("z") {
        let z = z
            .as_f64()
            .filter(|z| z.is_finite() && *z >= 0.0 && *z < 1.0e12)?;
        out += &format!(r#","z":{}"#, z.round() as u64);
    }
    Some(out + "}")
}

/// The shape kinds that are a box with a node name.
pub(crate) fn is_box_kind(k: &str) -> bool {
    matches!(
        k,
        "rect" | "ellipse" | "tri" | "cyl" | "diamond" | "hex" | "para" | "doc" | "frame"
    )
}

/// Longest bound label, in characters.
pub const MAX_LABEL_CHARS: usize = 200;

/// `rf`: the stable name an item keeps through every edit (the item is replaced, its ref is not).
fn ref_fragment(m: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    match m.get("rf") {
        None => Some(String::new()),
        Some(r) => {
            let r = r.as_str().filter(|r| valid_id(r))?;
            Some(format!(r#","rf":"{r}""#))
        }
    }
}

/// The label and text-style keys of a shape or an arrow, in their canonical order, or None
/// if one is not allowed: `l` label (1 to 200 characters), `tc` text colour, `fs` font size
/// (board units, 0.006 to 0.1), `tb` and `ti` bold and italic, `ta` align (`l`, `c`, `r`),
/// `rr` corner radius (a share of the shorter side, 0 to 0.5; boxes only), `o` opacity
/// (0.05 to 1) and `rf` the stable ref.
fn style_fragment(m: &serde_json::Map<String, serde_json::Value>, boxy: bool) -> Option<String> {
    let mut out = String::new();
    let num = |k: &str, lo: f64, hi: f64| -> Option<Option<f64>> {
        match m.get(k) {
            None => Some(None),
            Some(v) => {
                let x = v
                    .as_f64()
                    .filter(|x| x.is_finite() && (lo..=hi).contains(x))?;
                Some(Some((x * 10000.0).round() / 10000.0 + 0.0))
            }
        }
    };
    if let Some(l) = m.get("l") {
        let l = clean_text(l.as_str()?).filter(|l| l.chars().count() <= MAX_LABEL_CHARS)?;
        out += &format!(r#","l":{}"#, serde_json::to_string(&l).ok()?);
    }
    if let Some(c) = m.get("tc") {
        let c = c.as_str().filter(|c| valid_color(c))?;
        out += &format!(r#","tc":"{}""#, c.to_ascii_lowercase());
    }
    if let Some(x) = num("fs", 0.006, 0.1)? {
        out += &format!(r#","fs":{x}"#);
    }
    for key in ["tb", "ti"] {
        if let Some(f) = m.get(key) {
            if f.as_bool()? {
                out += &format!(r#","{key}":true"#);
            }
        }
    }
    if let Some(a) = m.get("ta") {
        let a = a.as_str().filter(|a| matches!(*a, "l" | "c" | "r"))?;
        out += &format!(r#","ta":"{a}""#);
    }
    // lw: the widest an arrow's label may grow before it wraps (board units)
    if m.contains_key("lw") && boxy {
        return None;
    }
    if let Some(x) = num("lw", 0.05, 3.0)? {
        out += &format!(r#","lw":{x}"#);
    }
    // lx, ly: a hand nudge of an arrow's label from its place; lt: where along the route it starts
    for (key, lo, hi) in [
        ("lx", -1.5, 1.5),
        ("ly", -1.5, 1.5),
        ("lt", 0.0, 1.0),
        ("ax", -1.0, 2.0),
        ("ay", -0.5625, 1.125),
    ] {
        if m.contains_key(key) && boxy {
            return None;
        }
        if let Some(x) = num(key, lo, hi)? {
            out += &format!(r#","{key}":{x}"#);
        }
    }
    if m.contains_key("rr") && !boxy {
        return None;
    }
    if let Some(x) = num("rr", 0.0, 0.5)? {
        out += &format!(r#","rr":{x}"#);
    }
    if let Some(k) = m.get("rt") {
        if boxy {
            return None;
        }
        let k = k
            .as_str()
            .filter(|k| matches!(*k, "elbow" | "curve" | "lazy" | "smooth"))?;
        out += &format!(r#","rt":"{k}""#);
        if let Some(a) = m.get("av") {
            if a.as_bool()? {
                return None;
            }
            out += r#","av":false"#;
        }
    } else if m.contains_key("av") {
        return None;
    }
    if let Some(r) = m.get("rtn") {
        if boxy || !r.as_bool()? {
            return None;
        }
        out += r#","rtn":true"#;
    }
    if let Some(x) = num("o", 0.05, 1.0)? {
        out += &format!(r#","o":{x}"#);
    }
    if let Some(s) = m.get("sd") {
        if !boxy || !s.as_bool()? {
            return None;
        }
        out += r#","sd":true"#;
    }
    if let Some(s) = m.get("wr") {
        if !boxy || !s.as_bool()? {
            return None;
        }
        out += r#","wr":true"#;
    }
    if let Some(g) = m.get("gr") {
        if !boxy {
            return None;
        }
        let g = g.as_object()?;
        let c = |k: &str| {
            g.get(k)
                .and_then(|v| v.as_str())
                .filter(|c| valid_color(c) && c.len() == 7)
                .map(str::to_ascii_lowercase)
        };
        let n = |k: &str, lo: f64, hi: f64| {
            g.get(k)
                .and_then(|v| v.as_f64())
                .filter(|x| x.is_finite() && (lo..=hi).contains(x))
        };
        if g.keys()
            .any(|k| !matches!(k.as_str(), "f" | "t" | "a" | "h"))
        {
            return None;
        }
        out += &format!(
            r#","gr":{{"f":"{}","t":"{}","a":{},"h":{}}}"#,
            c("f")?,
            c("t")?,
            n("a", 0.0, 360.0)?,
            n("h", 0.0, 1.0)?
        );
    }
    out += &ref_fragment(m)?;
    Some(out)
}

/// The node name of a shape, read from its canonical `sh`. None for anything else.
fn box_node(sh: &str) -> Option<&str> {
    let rest = [
        "rect", "ellipse", "tri", "cyl", "diamond", "hex", "para", "doc", "frame",
    ]
    .iter()
    .find_map(|k| sh.strip_prefix(&format!(r#"{{"k":"{k}","n":""#)))?;
    // canonical: the name is a valid id, so it holds no quote
    rest.split('"').next()
}

/// Whether a live shape on another layer than `layer` holds node name `n` (S1): a peer must
/// not take over the arrows attached to someone else's shape.
fn node_taken(st: &State, n: &str, layer: u32, gone: &[String]) -> bool {
    st.strokes.iter().any(|s| {
        s.state == LIVE && s.layer != layer && !gone.contains(&s.id) && s.node.as_deref() == Some(n)
    })
}

/// Why the board would refuse this `s` frame, naming the item and the rule, or None if it
/// takes it. It asks `clean_item`, so it can not disagree with the board.
fn item_fault(f: &serde_json::Value) -> Option<String> {
    let Ok(In::Stroke {
        c, w, pts, txt, sh, ..
    }) = serde_json::from_value::<In>(f.clone())
    else {
        return None;
    };
    if clean_item(c.clone(), w, pts.clone(), txt.clone(), sh.clone()).is_some() {
        return None;
    }
    let at = |p: &str| f.pointer(p).and_then(serde_json::Value::as_str);
    let item = match (at("/sh/n"), at("/sh/a/n"), at("/sh/b/n")) {
        (Some(n), _, _) => format!("shape {n}"),
        (None, Some(a), Some(b)) => format!("the arrow from {a} to {b}"),
        _ => match txt.as_deref() {
            Some(t) => format!("the text {:?}", t.chars().take(30).collect::<String>()),
            None => "an item".to_string(),
        },
    };
    let text_rule = format!(
        "text must not be blank, holds up to {MAX_TEXT_CHARS} characters on {MAX_TEXT_LINES} \
         lines, and no tabs or other control characters"
    );
    let label = sh
        .as_ref()
        .and_then(|s| s.get("l"))
        .and_then(|l| l.as_str());
    let rule = if txt.as_deref().is_some_and(|t| clean_text(t).is_none()) {
        text_rule
    } else if label.is_some_and(|l| clean_text(l).is_none()) {
        format!("label: {text_rule}")
    } else if label.is_some_and(|l| l.chars().count() > MAX_LABEL_CHARS) {
        format!("label: up to {MAX_LABEL_CHARS} characters")
    } else if !valid_color(&c) {
        "its colour is not a #rrggbb colour".to_string()
    } else if !valid_width(w) {
        "its stroke width or font size is out of range".to_string()
    } else if clean_pts(pts).is_none_or(|p| p.is_empty()) {
        "its position is off the page".to_string()
    } else {
        "one of its style values is not allowed".to_string()
    };
    Some(format!("{item}: {rule}"))
}

/// A finished item's fields checked, or None to refuse it: a good colour and width, points,
/// text with exactly one point, and an `sh` in its canonical form.
#[allow(clippy::type_complexity)]
fn clean_item(
    c: String,
    w: f32,
    pts: Vec<f32>,
    txt: Option<String>,
    sh: Option<serde_json::Value>,
) -> Option<(String, f32, Vec<f32>, Option<String>, Option<String>)> {
    if !valid_color(&c) || !valid_width(w) {
        return None;
    }
    let pts = clean_pts(pts).filter(|p| !p.is_empty())?;
    let txt = match txt {
        None => None,
        Some(t) if pts.len() == 3 => Some(clean_text(&t)?),
        Some(_) => return None,
    };
    let sh = match sh {
        None => None,
        Some(v) => Some(clean_shape(&v, &pts, txt.is_some())?),
    };
    Some((c, w, pts, txt, sh))
}

/// Check the text of an annotation. Returns it with line endings normalised
/// and trailing space removed, or None to refuse it.
/// Characters taken out of names and text: bidi controls, which can make a
/// name read as something else or flip the text beside it, and invisible
/// format characters. The zero-width joiner and non-joiner stay: emoji
/// sequences and scripts such as Persian need them.
pub(crate) fn invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}' | '\u{200E}' | '\u{200F}'
        | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

fn clean_text(t: &str) -> Option<String> {
    let t: String = t.chars().filter(|&c| !invisible(c)).collect();
    let t = t.replace("\r\n", "\n").replace('\r', "\n");
    let t = t.trim_end();
    if t.trim().is_empty()
        || t.chars().count() > MAX_TEXT_CHARS
        || t.lines().count() > MAX_TEXT_LINES
        || t.chars().any(|c| c != '\n' && c.is_control())
    {
        return None;
    }
    Some(t.to_string())
}

/// Colour for the n-th contributor (n from 1). Ten fixed colours that read
/// well on white, then evenly spread hues. The first four match the page's
/// fixed swatches exactly, so the toolbar never shows a near-duplicate.
pub fn layer_color(n: u32) -> String {
    const FIXED: [&str; 10] = [
        "#111111", "#0a66d8", "#d63031", "#1e9e4a", "#8e44ad", "#e67e22", "#0f9d9d", "#c2185b",
        "#6d4c41", "#546e7a",
    ];
    if let Some(c) = FIXED.get(n as usize - 1) {
        return (*c).to_string();
    }
    let hue = (f64::from(n) * 137.508) % 360.0;
    let (s, l) = (0.7, 0.4);
    let c = (1.0 - (2.0 * l - 1.0f64).abs()) * s;
    let x = c * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (hue / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f64| ((v + m) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", to(r), to(g), to(b))
}

// ---- the room ---------------------------------------------------------------

impl Room {
    /// Take this board into the shared memory budget. False if it does not fit.
    pub fn admit(&self) -> bool {
        let mut st = self.st.lock().unwrap();
        if st.charged > 0 {
            return true;
        }
        let w = weight(st.bytes);
        if !self.mem.admit(w) {
            return false;
        }
        st.charged = w;
        true
    }

    /// Set the bytes held to `bytes`, charging or crediting the shared
    /// budget. False, and nothing changed, if growth does not fit.
    fn resize(&self, st: &mut State, bytes: usize) -> bool {
        if st.charged > 0 {
            let w = weight(bytes);
            if w > st.charged {
                if !self.mem.grow(w - st.charged) {
                    return false;
                }
            } else {
                self.mem.shrink(st.charged - w);
            }
            st.charged = w;
        }
        st.bytes = bytes;
        true
    }

    pub fn set_open_edit(&self, on: bool) {
        self.open_edit.store(on, Ordering::Relaxed);
    }

    fn open_edit(&self) -> bool {
        self.open_edit.load(Ordering::Relaxed)
    }

    pub fn new(board: i64, loaded: Loaded, mem: Arc<Memory>) -> Room {
        let auto_contrast = !loaded
            .settings
            .iter()
            .any(|(k, v)| k == "auto_contrast" && v == "0");
        let lint_page_lines = loaded
            .settings
            .iter()
            .any(|(k, v)| k == "lint_page_lines" && v == "1");
        let mut ids = HashSet::new();
        let mut strokes = Vec::new();
        let mut shelf: Vec<Sheet> = Vec::new();
        let mut next_seq = 1;
        let mut next_sheet = 1;
        for r in loaded.strokes {
            next_seq = next_seq.max(r.seq + 1);
            next_sheet = next_sheet.max(r.sheet + 1);
            if r.state != UNDONE {
                let w = width_json(r.width as f32);
                let into = if r.sheet == 0 {
                    &mut strokes
                } else {
                    let i = match shelf.iter().position(|s| s.k == r.sheet) {
                        Some(i) => i,
                        None => {
                            shelf.push(Sheet {
                                k: r.sheet,
                                strokes: Vec::new(),
                                view: None,
                            });
                            shelf.len() - 1
                        }
                    };
                    &mut shelf[i].strokes
                };
                into.push(Stroke {
                    seq: r.seq,
                    layer: r.layer,
                    state: r.state,
                    json: stroke_json(
                        &r.id,
                        r.layer,
                        r.seq,
                        &r.color,
                        &w,
                        &r.pts,
                        r.txt.as_deref(),
                        r.sh.as_deref(),
                    ),
                    id: r.id.clone(),
                    node: r.sh.as_deref().and_then(box_node).map(str::to_string),
                });
            }
            ids.insert(r.id);
        }
        shelf.sort_by_key(|s| s.k);
        let bytes = strokes
            .iter()
            .chain(shelf.iter().flat_map(|s| s.strokes.iter()))
            .map(|s| s.json.len())
            .sum();
        let layers = loaded
            .layers
            .into_iter()
            .map(|(n, who, color)| Layer {
                n,
                who,
                color,
                name: None,
                on: 0,
                pinged: None,
                cursed: None,
            })
            .collect();
        let (tx, _) = broadcast::channel(256);
        let end = tx.clone();
        let link = Link::new(board, move || {
            let _ = end.send(Out {
                skip: 0,
                only: 0,
                text: Utf8Bytes::from_static(""),
                end: true,
                multi: false,
            });
        });
        Room {
            board,
            tx,
            link,
            mem,
            spare: Arc::new(AtomicBool::new(false)),
            agents: Mutex::new(crate::agent::Agents::new()),
            last_edit: Mutex::new(HashMap::new()),
            auto_contrast: AtomicBool::new(auto_contrast),
            lint_page_lines: AtomicBool::new(lint_page_lines),
            fix_memo: Mutex::default(),
            open_edit: AtomicBool::new(false),
            st: Mutex::new(State {
                next_seq,
                strokes,
                shelf,
                next_sheet,
                bytes,
                charged: 0,
                snap: None,
                ids,
                layers,
                live: HashMap::new(),
                helds: HashMap::new(),
                conns: 0,
                viewers: 0,
                sheets: Bucket::new(SHEETS_BURST, SHEETS_PER_SEC),
                next_ping: 0,
            }),
        }
    }

    fn all(&self, text: String) {
        let _ = self.tx.send(Out {
            skip: 0,
            only: 0,
            text: text.into(),
            end: false,
            multi: false,
        });
    }
    fn others(&self, conn: u64, text: String) {
        let _ = self.tx.send(Out {
            skip: conn,
            only: 0,
            text: text.into(),
            end: false,
            multi: false,
        });
    }
    /// Several frames for one connection in one ring slot. A frame with a line break in it
    /// (none is built that way) would be cut wrong, so such a set goes one slot each.
    /// Test only: switch agent access on and give the handle.
    #[cfg(test)]
    pub fn test_enable_agents(&self) -> String {
        let mut a = self.agents.lock().unwrap();
        a.set_enabled(true);
        a.handle().to_string()
    }

    /// A-248: what an agent sees of the board: every live item in plain words, and what
    /// changed since this agent's last read (`first` on its first read, when nothing is a
    /// change). None when the secret is not a live session.
    /// The live board as one SVG document, drawn by the page's own exporter (A-250). Items are
    /// the stored JSON, in board order: every one of them (A-304).
    pub fn agent_export(&self) -> String {
        wb_page::svg::export_bounded(&self.agent_items(), Some("#ffffff"), AGENT_READ_MAX)
    }

    /// The live board as Mermaid text (ADR 0006): every item of it, as a file that is kept must
    /// be whole; what has no Mermaid form is counted in the text.
    pub fn agent_export_mermaid(&self) -> String {
        wb_page::mermaid::export(&self.agent_items())
    }

    /// Every live item, as the page's own exporters take them.
    fn agent_items(&self) -> Vec<wb_page::proto::Item> {
        let st = self.st.lock().unwrap();
        st.strokes
            .iter()
            .filter(|s| s.state == LIVE)
            .filter_map(|s| serde_json::from_str::<serde_json::Value>(&s.json).ok())
            .filter_map(|v| wb_page::proto::Item::from_value(&v))
            .collect()
    }

    /// The source for `wb_render` (local bridge): the whole board's SVG and, when `ids` are given,
    /// the box of just those items (x, y, w, h in the SVG's px, a small margin included).
    pub fn agent_render_src(&self, ids: &[String]) -> Result<(String, Option<[f64; 4]>), String> {
        let items = self.agent_items();
        let svg = wb_page::svg::export_bounded(&items, Some("#ffffff"), AGENT_READ_MAX);
        if ids.is_empty() {
            return Ok((svg, None));
        }
        let part: Vec<wb_page::proto::Item> = items
            .iter()
            .filter(|i| ids.contains(&i.id))
            .cloned()
            .collect();
        if part.is_empty() {
            return Err("none of those ids is on the board".into());
        }
        let head = wb_page::svg::export_bounded(&part, None, AGENT_READ_MAX);
        let vb = head
            .split("viewBox=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .map(|r| {
                r.split_whitespace()
                    .filter_map(|n| n.parse::<f64>().ok())
                    .collect::<Vec<f64>>()
            })
            .filter(|v| v.len() == 4)
            .ok_or("could not measure those items")?;
        let m = vb[2].max(vb[3]) * 0.04;
        Ok((
            svg,
            Some([vb[0] - m, vb[1] - m, vb[2] + 2.0 * m, vb[3] + 2.0 * m]),
        ))
    }

    /// Layout faults on the board as it stands (see [`crate::lint`]), at most 50.
    pub fn lint_board(&self) -> Vec<serde_json::Value> {
        let items: Vec<serde_json::Value> = {
            let st = self.st.lock().unwrap();
            st.strokes
                .iter()
                .filter(|s| s.state == LIVE)
                .filter_map(|s| serde_json::from_str(&s.json).ok())
                .take(AGENT_READ_MAX)
                .collect()
        };
        crate::lint::printed(&items, 50, self.lint_page_lines.load(Ordering::Relaxed))
    }

    /// The fault list with its page marks, `{lint, lint_total, lint_truncated, lint_next}`: the
    /// first 50 (entries with a printed op first), or the page `from`/`max` of the faults that
    /// match `kinds` and `ids`. `lint_truncated` is true whenever faults are left out.
    pub fn lint_paged(
        &self,
        kinds: Option<&[&str]>,
        ids: Option<&[&str]>,
        from: usize,
        max: usize,
    ) -> serde_json::Value {
        let (items, unchecked) = self.lint_items();
        let lp = self.lint_page_lines.load(Ordering::Relaxed);
        let (page, total, next) = crate::lint::printed_page(
            &items,
            lp,
            kinds,
            ids,
            from,
            max,
            &mut self.fix_memo.lock().unwrap(),
        );
        let mut out = serde_json::json!({
            "lint": page,
            "lint_total": total,
            "lint_truncated": next.is_some(),
        });
        if let Some(n) = next {
            out["lint_next"] = serde_json::json!(n);
        }
        if unchecked > 0 {
            out["lint_unchecked"] = serde_json::json!(unchecked);
        }
        out
    }

    /// The items the layout checks look at, the first `AGENT_READ_MAX` live ones, and how many
    /// live items that leaves out.
    fn lint_items(&self) -> (Vec<serde_json::Value>, usize) {
        let st = self.st.lock().unwrap();
        let mut live = st
            .strokes
            .iter()
            .filter(|s| s.state == LIVE)
            .filter_map(|s| serde_json::from_str(&s.json).ok());
        let items = live.by_ref().take(AGENT_READ_MAX).collect();
        (items, live.count())
    }

    /// Why new diagram names cannot be used: an edge name that a shape or item already has, or
    /// a node name that an arrow already goes by. A name must point at one thing.
    pub fn name_clash(
        &self,
        nodes: &[String],
        edges: &[serde_json::Value],
        texts: &[&str],
    ) -> Option<String> {
        let st = self.st.lock().unwrap();
        let live: Vec<(String, serde_json::Value)> = st
            .strokes
            .iter()
            .filter(|s| s.state == LIVE)
            .filter_map(|s| Some((s.id.clone(), serde_json::from_str(&s.json).ok()?)))
            .collect();
        for (id, v) in &live {
            let sh = &v["sh"];
            let rf = sh["rf"].as_str().unwrap_or(id);
            for name in edges.iter().filter_map(|e| e["name"].as_str()) {
                if rf == name || id == name || sh["n"] == name {
                    return Some(format!("edge name {name}: already used on this board"));
                }
            }
            if sh["k"] == "line" {
                if let Some(n) = nodes.iter().find(|n| *n == rf) {
                    return Some(format!("node name {n}: an arrow already has that name"));
                }
            }
            if sh["k"] == "text" && nodes.iter().any(|n| n == rf) {
                return Some(format!("node name {rf}: a text already has that name"));
            }
            if let Some(n) = texts.iter().find(|n| sh["n"] == **n) {
                return Some(format!("node name {n}: a shape already has that name"));
            }
        }
        None
    }

    /// The one quality summary every mutating call returns: how many faults of each kind the
    /// whole board has now (not capped like the fault list), the total, and the crossings.
    pub fn quality_board(&self) -> serde_json::Value {
        let (items, unchecked) = self.lint_items();
        let mut q = crate::lint::quality(&items, self.lint_page_lines.load(Ordering::Relaxed));
        if unchecked > 0 {
            // a board that was only partly looked at is not called clean
            q["unchecked"] = serde_json::json!(unchecked);
            q["clean"] = serde_json::json!(false);
        }
        q
    }

    /// The board for an agent: the items `keep` chooses, from the `from`th of them, at most
    /// `AGENT_READ_MAX` in one answer. `items_total` counts all it chose, and `items_next`
    /// is where the next call goes on.
    pub fn agent_read(
        &self,
        secret: &str,
        from: usize,
        keep: impl Fn(&serde_json::Value) -> bool,
    ) -> Option<serde_json::Value> {
        use serde_json::{json, Value};
        use std::hash::{Hash, Hasher};
        let mut items: Vec<(String, u64, Value)> = Vec::new();
        {
            let st = self.st.lock().unwrap();
            for s in st.strokes.iter().filter(|s| s.state == LIVE) {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                s.json.hash(&mut h);
                if let Some(v) = plain_item(&s.json) {
                    // Changes are tracked by the item's stable id, so a move is a change.
                    let id = v["id"].as_str().unwrap_or(&s.id).to_string();
                    items.push((id, h.finish(), v));
                }
            }
        }
        // What the agent has seen is the whole board, not the part sent: an item past the cut
        // is reported when it arrives, and not again when it later comes into view.
        let now: HashMap<String, u64> = items.iter().map(|(i, h, _)| (i.clone(), *h)).collect();
        let (before, was_read) = self.agents.lock().unwrap().swap_seen(
            std::time::Instant::now(),
            secret,
            now.clone(),
        )?;
        let first = !was_read;
        let mut added = Vec::new();
        let mut changed = Vec::new();
        for (id, h, _) in &items {
            match before.get(id) {
                None => added.push(id.clone()),
                Some(old) if old != h => changed.push(id.clone()),
                _ => {}
            }
        }
        let mut removed: Vec<String> = before
            .keys()
            .filter(|k| !now.contains_key(*k))
            .cloned()
            .collect();
        removed.sort();
        // an arrow's label box, in page units, so a label can be placed and checked exactly
        let boxes = crate::lint::label_boxes(&self.lint_items().0);
        for (id, _, v) in items.iter_mut() {
            if let Some(b) = boxes.get(id.as_str()) {
                v["label_box"] = json!(b);
            }
        }
        let chosen: Vec<Value> = items
            .into_iter()
            .map(|(_, _, v)| v)
            .filter(|v| keep(v))
            .collect();
        let total = chosen.len();
        let end = from.saturating_add(AGENT_READ_MAX).min(total);
        let mut read = json!({
            "items": chosen.into_iter().skip(from).take(AGENT_READ_MAX).collect::<Vec<_>>(),
            "items_total": total,
            "first": first,
            "changes": if first { Value::Null } else { json!({"added": added, "changed": changed, "removed": removed}) },
            "truncated": end < total,
            "board": {
                "auto_contrast": self.auto_contrast(),
                "lint_page_lines": self.lint_page_lines.load(Ordering::Relaxed),
                "page": {"x": [crate::edit::PAGE_X.0, crate::edit::PAGE_X.1],
                         "y": [crate::edit::PAGE_Y.0, crate::edit::PAGE_Y.1]},
            },
        });
        if end < total {
            read["items_next"] = json!(end);
        }
        if let (Some(o), Some(l)) = (
            read.as_object_mut(),
            self.lint_paged(None, None, 0, 50).as_object(),
        ) {
            o.extend(l.clone());
        }
        Some(read)
    }

    /// A-248: draw `frames` (`s` items) as this agent's own layer, in one atomic batch. The agent
    /// joins the board for the call, as a contributor named by its secret, so every rule people
    /// live under (layers, node names, storage, batch limit) applies. Gives the ids drawn.
    /// The agent never learns more than a plain reason it can act on.
    pub fn agent_draw(
        &self,
        secret: &str,
        conn: u64,
        frames: Vec<serde_json::Value>,
        db: &Db,
        budget: &mut Budget,
    ) -> Result<Vec<String>, String> {
        self.agent_apply(secret, conn, db, budget, |_, _| Ok((Vec::new(), frames)))
            .map(|(ids, _)| ids)
    }

    /// A-248 step 10: edit this agent's own items. `ops` are planned by [`crate::edit`] against
    /// the agent's live items and applied as one atomic batch: the old items go, their changed
    /// copies come. Items of other layers are not in view, so they cannot be touched.
    /// Change the board-wide auto-contrast setting: kept in the database, and told to every
    /// connection so every switch follows.
    pub fn set_auto_contrast(&self, on: bool, db: &Db) {
        if self.auto_contrast.swap(on, Ordering::Relaxed) == on {
            return;
        }
        db.set_setting(&self.link, "auto_contrast", if on { "1" } else { "0" });
        self.all(setting_msg(on));
    }

    pub fn auto_contrast(&self) -> bool {
        self.auto_contrast.load(Ordering::Relaxed)
    }

    pub fn agent_edit(
        &self,
        secret: &str,
        conn: u64,
        ops: &serde_json::Value,
        nonce: &str,
        db: &Db,
        budget: &mut Budget,
    ) -> Result<serde_json::Value, String> {
        self.agent_edit_in(
            secret,
            conn,
            ops,
            nonce,
            db,
            budget,
            crate::edit::MAX_OPS,
            None,
        )
    }

    /// `wb_ribbon`: draw a ribbon chart as one undo step; a repeat call with the same name
    /// removes what the earlier call drew first.
    pub fn agent_ribbon(
        &self,
        secret: &str,
        conn: u64,
        args: &serde_json::Value,
        nonce: &str,
        db: &Db,
        budget: &mut Budget,
    ) -> Result<serde_json::Value, String> {
        let built = crate::ribbon::build(args)?;
        let said = self.agent_edit_in(
            secret,
            conn,
            &serde_json::Value::Array(built.ops.clone()),
            nonce,
            db,
            budget,
            crate::ribbon::OPS_CAP,
            Some(&built.group),
        )?;
        let mut out = built.out;
        out["items_added"] = said
            .get("added")
            .and_then(|a| a.as_array())
            .map_or(built.ops.len().into(), |a| a.len().into());
        for k in ["quality", "lint_total"] {
            if let Some(v) = said.get(k) {
                out[k] = v.clone();
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn agent_edit_in(
        &self,
        secret: &str,
        conn: u64,
        ops: &serde_json::Value,
        nonce: &str,
        db: &Db,
        budget: &mut Budget,
        cap: usize,
        group: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        // Board settings first: `{"op":"set_board","auto_contrast":bool,"lint_page_lines":bool}`
        // changes the settings for the rest of the batch and is not an item edit.
        let mut ops = ops.clone();
        let mut set = false;
        if let Some(a) = ops.as_array_mut() {
            let mut keep = Vec::new();
            for o in a.drain(..) {
                if o.get("op").and_then(serde_json::Value::as_str) == Some("set_board") {
                    let ac = o.get("auto_contrast").map(serde_json::Value::as_bool);
                    let lp = o.get("lint_page_lines").map(serde_json::Value::as_bool);
                    if matches!(ac, Some(None))
                        || matches!(lp, Some(None))
                        || (ac.is_none() && lp.is_none())
                    {
                        return Err(
                            "set_board: auto_contrast and/or lint_page_lines, true or false".into(),
                        );
                    }
                    if let Some(Some(v)) = ac {
                        self.set_auto_contrast(v, db);
                    }
                    if let Some(Some(v)) = lp {
                        if self.lint_page_lines.swap(v, Ordering::Relaxed) != v {
                            db.set_setting(
                                &self.link,
                                "lint_page_lines",
                                if v { "1" } else { "0" },
                            );
                        }
                    }
                    set = true;
                } else {
                    keep.push(o);
                }
            }
            *a = keep;
        }
        if set && ops.as_array().is_some_and(|a| a.is_empty()) {
            return Ok(serde_json::json!({"board":{
                "auto_contrast":self.auto_contrast(),
                "lint_page_lines":self.lint_page_lines.load(Ordering::Relaxed)}}));
        }
        let ops = &ops;
        let auto = self.auto_contrast();
        let who = crate::keys::hash(secret);
        let last = self
            .last_edit
            .lock()
            .unwrap()
            .get(&who)
            .cloned()
            .unwrap_or_default();
        let mut plan = None;
        let open = self.open_edit();
        let r = self.agent_apply(secret, conn, db, budget, |st, layer| {
            let items: Vec<crate::edit::Item> = st
                .strokes
                .iter()
                .filter(|s| s.state == LIVE && (open || s.layer == layer))
                .map(|s| crate::edit::Item {
                    id: s.id.clone(),
                    json: s.json.clone(),
                })
                .collect();
            let mut all;
            let ops = match group {
                Some(g) => {
                    all = crate::ribbon::redraw_ops(&items, g);
                    all.extend(ops.as_array().cloned().unwrap_or_default());
                    serde_json::Value::Array(all)
                }
                None => ops.clone(),
            };
            let p = crate::edit::plan_cap(&items, &ops, nonce, &last, auto, cap)?;
            let out = (p.undo.clone(), p.frames.clone());
            plan = Some(p);
            Ok(out)
        });
        let (_, _) = r?;
        let p = plan.ok_or("not available")?;
        let mut m = self.last_edit.lock().unwrap();
        if m.len() > 64 && !m.contains_key(&who) {
            m.clear();
        }
        m.insert(who, p.last);
        drop(m);
        let mut said = p.said;
        // every fault on the board now, so a fix round needs no wb_read
        let mine: Vec<String> = ["added", "changed"]
            .iter()
            .flat_map(|k| said[*k].as_array().cloned().unwrap_or_default())
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let paged = self.lint_paged(None, None, 0, 50);
        let board_lint: Vec<serde_json::Value> =
            paged["lint"].as_array().cloned().unwrap_or_default();
        for k in [
            "lint",
            "lint_total",
            "lint_truncated",
            "lint_next",
            "lint_unchecked",
        ] {
            if let Some(v) = paged.get(k) {
                said[k] = v.clone();
            }
        }
        // how many arrows cross each other now (not always a fault, but worth knowing)
        if let Some(n) = board_lint
            .iter()
            .find(|f| f["lint"] == "crossings")
            .and_then(|f| f["count"].as_u64())
        {
            said["crossings"] = serde_json::json!(n);
        }
        // where each labelled arrow this call added or changed put its label (page units
        // [x0, y0, x1, y1]), so a label can be placed, and checked, in one edit
        let boxes = crate::lint::label_boxes(&self.lint_items().0);
        let label_box: serde_json::Map<String, serde_json::Value> = mine
            .iter()
            .filter_map(|i| {
                boxes
                    .get(i.as_str())
                    .map(|b| (i.clone(), serde_json::json!(b)))
            })
            .collect();
        if !label_box.is_empty() {
            said["label_box"] = serde_json::Value::Object(label_box);
        }
        said["quality"] = self.quality_board();
        Ok(said)
    }

    /// The shared half of drawing and editing: join as the agent, build the batch from the
    /// board as it stands (`build` gets the state and the agent's layer and gives the ids to
    /// undo and the `s` frames to add), apply it whole, check it landed, leave.
    fn agent_apply(
        &self,
        secret: &str,
        conn: u64,
        db: &Db,
        budget: &mut Budget,
        build: impl FnOnce(&State, u32) -> Result<(Vec<String>, Vec<serde_json::Value>), String>,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        const NOPE: &str = "not available";
        let (role, _) = self.agent_session(secret).ok_or(NOPE)?;
        if role != Role::Edit {
            return Err(NOPE.into());
        }
        let who = crate::keys::hash(secret);
        let joined = self
            .join(conn, Role::Edit, Some(who), None, db, || true)
            .map_err(|_| "the board is busy; try again".to_string())?;
        let peer = joined.peer;
        let peer_layer = peer.layer;
        let result = (|| {
            let (undo, frames) = build(&self.st.lock().unwrap(), peer_layer)?;
            if frames.is_empty() && undo.is_empty() || frames.len() + undo.len() > MAX_BATCH {
                return Err(NOPE.to_string());
            }
            let ids: Vec<String> = frames
                .iter()
                .filter_map(|f| f.get("id").and_then(|i| i.as_str()).map(String::from))
                .collect();
            let at = frames.last().and_then(|f| {
                let p = f.get("pts")?.as_array()?;
                Some((p.first()?.as_f64()?, p.get(1)?.as_f64()?))
            });
            let taken = {
                let st = self.st.lock().unwrap();
                frames.iter().any(|f| {
                    let n = f.pointer("/sh/n").and_then(|n| n.as_str());
                    n.is_some_and(|n| {
                        st.strokes.iter().any(|s| {
                            s.state == LIVE
                                && s.layer == peer_layer
                                && s.node.as_deref() == Some(n)
                                && !undo.contains(&s.id)
                        })
                    })
                })
            };
            if taken {
                return Err("a shape of yours already has one of those names".to_string());
            }
            let faults: Vec<String> = frames.iter().filter_map(item_fault).collect();
            if !faults.is_empty() {
                return Err(crate::edit::all_faults(faults));
            }
            let mut all: Vec<serde_json::Value> = undo
                .iter()
                .map(|i| serde_json::json!({"t":"u","id":i}))
                .collect();
            all.extend(frames);
            let text = serde_json::json!({"t":"x","a":all}).to_string();
            self.handle(peer, &text, db, budget);
            let st = self.st.lock().unwrap();
            let live = |id: &String| {
                st.strokes
                    .iter()
                    .any(|s| &s.id == id && s.state == LIVE && s.layer == peer_layer)
            };
            if ids.iter().all(live) && !undo.iter().any(live) {
                // Claude's pointer, at the last thing it drew, for the page to show for a moment.
                if let Some((x, y)) = at.filter(|(x, y)| x.abs() < 1.0e6 && y.abs() < 1.0e6) {
                    self.others(
                        conn,
                        format!(r#"{{"t":"cu","l":{peer_layer},"x":{x:.4},"y":{y:.4}}}"#),
                    );
                }
                Ok((ids, undo))
            } else {
                Err("the board refused the drawing".to_string())
            }
        })();
        self.leave(peer);
        result
    }

    /// Test only: the owner lets the agent with this code in as an editor.
    #[cfg(test)]
    pub fn test_approve_agent(&self, code: &str) -> bool {
        self.agents
            .lock()
            .unwrap()
            .approve(std::time::Instant::now(), code, Role::Edit)
            .is_ok()
    }

    /// A-265: local mode signs an agent in without a code (see `Agents::admit_direct`).
    pub fn agent_admit_direct(
        &self,
        secret: &str,
        label: &str,
    ) -> Result<(), crate::agent::Refuse> {
        self.agents.lock().unwrap().admit_direct(
            std::time::Instant::now(),
            secret,
            label,
            crate::db::Role::Edit,
        )
    }

    /// A-248: whether `h` is this board's agent handle.
    pub fn agent_handle_is(&self, h: &str) -> bool {
        self.agents.lock().unwrap().is_handle(h)
    }

    /// A-248: an agent asks to join; gives the code it must show its human.
    pub fn agent_request(
        &self,
        handle: &str,
        label: &str,
        secret: &str,
        addr: &str,
    ) -> Result<String, crate::agent::Refuse> {
        self.agents
            .lock()
            .unwrap()
            .request(std::time::Instant::now(), handle, label, secret, addr)
    }

    /// A-248: whether `secret` is a live agent session here (counts as use).
    pub fn agent_has_session(&self, secret: &str) -> bool {
        self.agent_session(secret).is_some()
    }

    /// A-248: an agent's secret, checked; gives its role and label.
    pub fn agent_session(&self, secret: &str) -> Option<(crate::db::Role, String)> {
        self.agents
            .lock()
            .unwrap()
            .session(std::time::Instant::now(), secret)
    }

    fn only_many(&self, conn: u64, frames: Vec<String>) {
        if frames.len() < 2 || frames.iter().any(|f| f.contains('\n')) {
            for f in frames {
                self.only(conn, f);
            }
            return;
        }
        let _ = self.tx.send(Out {
            skip: 0,
            only: conn,
            text: frames.join("\n").into(),
            end: false,
            multi: true,
        });
    }
    /// Tell one connection it is the board's owner: it gets the Agent access menu.
    pub fn agent_hello(&self, conn: u64) {
        self.only(conn, r#"{"t":"adm"}"#.to_string());
    }
    fn only(&self, conn: u64, text: String) {
        let _ = self.tx.send(Out {
            skip: 0,
            only: conn,
            text: text.into(),
            end: false,
            multi: false,
        });
    }

    /// A write failed: what this room holds is not what is stored. It takes
    /// no one new, and is read again from storage on the next join.
    pub fn is_dead(&self) -> bool {
        self.link.is_dead()
    }

    /// A-270 S1: take this room out of use on purpose (its board is being replaced from a
    /// document). Its connections are told to reconnect and its queued writes are skipped;
    /// the next join reads the board again from storage, on the same link.
    pub fn retire(&self) {
        self.link.retire();
    }

    pub fn conns(&self) -> usize {
        self.st.lock().unwrap().conns
    }

    /// [`Room::join_from`] for no address in particular (tests).
    pub fn join(
        &self,
        conn: u64,
        role: Role,
        who: Option<[u8; 32]>,
        view: Option<&str>,
        db: &Db,
        may_add: impl FnOnce() -> bool,
    ) -> Result<Joined, NoJoin> {
        self.join_from(conn, role, who, view, db, None, may_add)
    }

    /// Add a connection. `who` is the hash of the contributor secret (edit
    /// links only). `view` is the view key to hand to an editor. `held` is what
    /// the joining address holds of the memory budget (P3-B).
    /// `may_add` is asked, once, before a new contributor is given a layer, and
    /// only once the join's copies are charged (P3-B2): false (the address made
    /// too many lately) makes them a viewer.
    /// Err: the board has no room for another connection, or the budget for its copy.
    #[allow(clippy::too_many_arguments)]
    pub fn join_from(
        &self,
        conn: u64,
        mut role: Role,
        who: Option<[u8; 32]>,
        view: Option<&str>,
        db: &Db,
        held: Option<&Held>,
        may_add: impl FnOnce() -> bool,
    ) -> Result<Joined, NoJoin> {
        let mut st = self.st.lock().unwrap();
        if st.conns >= MAX_ROOM_CONNS {
            return Err(NoJoin::Full);
        }
        // Settle the role before counting it: whoever will be a viewer
        // (including an edit-key holder when the layers are full) takes a
        // viewer's seat.
        enum Seat {
            Mine(usize),
            New,
            Reclaim(usize),
            Full,
        }
        let mut seat = match (role, who) {
            (Role::Edit, None) => return Err(NoJoin::Full),
            (Role::Edit, Some(who)) => match st.layers.iter().position(|l| l.who == who) {
                Some(i) => Seat::Mine(i),
                None if st.layers.len() < MAX_LAYERS => Seat::New,
                None => reclaimable(&st).map_or(Seat::Full, Seat::Reclaim),
            },
            (Role::View, _) => Seat::Full,
        };
        if matches!(seat, Seat::Full) && st.viewers >= MAX_ROOM_VIEWERS {
            return Err(NoJoin::Full);
        }
        // Before anything changes: a build of the snapshot that must be charged may not fit.
        let snap = match &st.snap {
            Some(s) => s.clone(),
            None => {
                let drawn: Vec<&Stroke> = st.strokes.iter().filter(|s| s.state == LIVE).collect();
                let chunks: Vec<Utf8Bytes> = drawn
                    .chunks(SNAPSHOT_CHUNK)
                    .map(|c| {
                        strokes_msg(r#"{"t":"ss","a":["#, c.iter().map(|s| s.json.as_str())).into()
                    })
                    .collect();
                let bytes: usize = chunks.iter().map(|c| c.len()).sum();
                let counted = self
                    .spare
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok();
                if !counted && !self.mem.grow(bytes) {
                    return Err(NoJoin::Busy);
                }
                let extra = if counted { 0 } else { bytes };
                let s = Arc::new(Snap {
                    chunks,
                    counted,
                    extra,
                    spare: self.spare.clone(),
                    mem: self.mem.clone(),
                });
                st.snap = Some(s.clone());
                s
            }
        };
        // Each join's copy of the live strokes is its own: charge it too, before anything changes.
        let mut live = Vec::new();
        for (id, s) in &st.live {
            let w = width_json(s.w);
            live.push(Utf8Bytes::from(format!(
                r#"{{"t":"b","id":"{id}","l":{},"c":"{}","w":{w}}}"#,
                s.layer, s.c
            )));
            if !s.pts.is_empty() {
                live.push(format!(r#"{{"t":"p","id":"{id}","pts":{}}}"#, pts_json(&s.pts)).into());
            }
        }
        let bytes: usize = live.iter().map(|t| t.len()).sum();
        // The address holds this copy and any extra build of the snapshot it keeps alive.
        let addr_bytes = bytes + snap.extra;
        if held.is_some_and(|h| !h.take(addr_bytes, self.mem.addr_cap())) {
            return Err(NoJoin::Busy);
        }
        let addr = held.map(|h| (h.clone(), addr_bytes));
        if !self.mem.grow(bytes) {
            if let Some((h, n)) = &addr {
                h.give(*n);
            }
            return Err(NoJoin::Busy);
        }
        let charge = Charge {
            bytes,
            mem: self.mem.clone(),
            addr,
        };
        // Only now, with the copies charged, may a new contributor spend a layer token (P3-B2).
        if matches!(seat, Seat::New | Seat::Reclaim(_)) && !may_add() {
            seat = Seat::Full;
            if st.viewers >= MAX_ROOM_VIEWERS {
                return Err(NoJoin::Full);
            }
        }
        let full = role == Role::Edit && matches!(seat, Seat::Full);
        let who = who.unwrap_or_default();
        let mut layer = 0;
        match seat {
            Seat::Mine(i) => {
                layer = st.layers[i].n;
                st.layers[i].on += 1;
            }
            Seat::New => {
                layer = st.layers.len() as u32 + 1;
                let color = layer_color(layer);
                db.add_layer(&self.link, layer, who, color.clone());
                self.all(format!(r#"{{"t":"l","l":{layer},"c":"{color}"}}"#));
                st.layers.push(Layer {
                    n: layer,
                    who,
                    color,
                    name: None,
                    on: 1,
                    pinged: None,
                    cursed: None,
                });
            }
            Seat::Reclaim(i) => {
                // An empty layer no one is on: hand it to the newcomer, with
                // its first colour and no name.
                layer = st.layers[i].n;
                let color = layer_color(layer);
                db.add_layer(&self.link, layer, who, color.clone());
                self.all(format!(
                    r#"{{"t":"nm","l":{layer},"n":null,"c":"{color}"}}"#
                ));
                st.layers[i] = Layer {
                    n: layer,
                    who,
                    color,
                    name: None,
                    on: 1,
                    pinged: None,
                    cursed: None,
                };
            }
            Seat::Full => role = Role::View,
        }
        st.conns += 1;
        if let Some(h) = held {
            st.helds.insert(conn, h.clone());
        }
        if role == Role::View {
            st.viewers += 1;
        }
        // Subscribe after the layer notice (the newcomer reads its layer from
        // hello) and before anything else can be broadcast.
        let rx = self.tx.subscribe();
        self.all(count_msg(&st));

        let mut snapshot = Vec::new();
        let mut hello = String::from(r#"{"t":"hello","role":"#);
        hello.push_str(if role == Role::Edit {
            r#""edit","me":"#
        } else {
            r#""view","me":"#
        });
        match role {
            Role::Edit => hello.push_str(&layer.to_string()),
            Role::View => hello.push_str("null"),
        }
        // Every edit-key holder learns the view key, even one turned into a
        // viewer because the layers are full: the page shows the current key
        // as the view link only when no view key came (a view-key holder).
        match view {
            Some(v) => hello.push_str(&format!(r#","view":"{v}","layers":["#)),
            None => hello.push_str(r#","view":null,"layers":["#),
        }
        hello.push_str(&layers_json(&st));
        hello.push_str(r#"],"shelf":"#);
        hello.push_str(&shelf_json(&st));
        hello.push('}');
        snapshot.push(hello.into());
        if full {
            snapshot.push(Utf8Bytes::from_static(
                r#"{"t":"err","code":"full","m":"This board has no room for another contributor right now, so it opened view-only."}"#,
            ));
        }

        snapshot.push(setting_msg(self.auto_contrast()).into());
        if self.open_edit() {
            snapshot.push(r#"{"t":"set","k":"open_edit","v":true}"#.into());
        }
        snapshot.extend(snap.chunks.iter().cloned());
        snapshot.extend(live);
        snapshot.push(Utf8Bytes::from_static(r#"{"t":"ready"}"#));
        Ok(Joined {
            peer: Peer {
                conn,
                role,
                layer,
                admin: false,
            },
            rx,
            snapshot,
            hold: Some(snap),
            live: Some(charge),
        })
    }

    /// Remove a connection and abandon the strokes it left unfinished.
    pub fn leave(&self, peer: Peer) {
        let conn = peer.conn;
        let mut st = self.st.lock().unwrap();
        st.helds.remove(&conn);
        st.conns = st.conns.saturating_sub(1);
        if peer.role == Role::View {
            st.viewers = st.viewers.saturating_sub(1);
        }
        if peer.role == Role::Edit {
            if let Some(l) = st.layers.iter_mut().find(|l| l.n == peer.layer) {
                l.on = l.on.saturating_sub(1);
            }
        }
        let gone: Vec<String> = st
            .live
            .iter()
            .filter(|(_, s)| s.conn == conn)
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            st.live.remove(&id);
            self.others(conn, format!(r#"{{"t":"u","id":"{id}"}}"#));
        }
        self.all(count_msg(&st));
    }

    /// Apply one message from a connection that has joined.
    /// `heavy` is the connection's budget for the operations that send a whole
    /// sheet or layer (crumple, bring back, preview, layer restore).
    pub fn handle(&self, peer: Peer, text: &str, db: &Db, budget: &mut Budget) {
        let heavy = &mut budget.heavy;
        if peer.role != Role::Edit {
            return; // viewers can't change the board
        }
        let Ok(msg) = serde_json::from_str::<In>(text) else {
            return;
        };
        let mut st = self.st.lock().unwrap();
        let conn = peer.conn;
        match msg {
            In::Join { .. } => {}
            In::AgentSwitch { .. }
            | In::AgentList {}
            | In::AgentApprove { .. }
            | In::AgentReject { .. }
            | In::AgentSignOut {}
                if !peer.admin =>
            {
                // Not the owner: no answer, so the frame teaches nothing.
            }
            In::AgentSwitch { on } => {
                if !heavy.take() {
                    return;
                }
                let mut ag = self.agents.lock().unwrap();
                ag.set_enabled(on);
                let h = if on {
                    ag.handle().to_string()
                } else {
                    String::new()
                };
                drop(ag);
                self.only(conn, format!(r#"{{"t":"ag","on":{on},"h":"{h}"}}"#));
            }
            In::AgentList {} => {
                if !heavy.take() {
                    return;
                }
                let mut ag = self.agents.lock().unwrap();
                let on = ag.enabled();
                let sessions = ag.sessions();
                let h = if on {
                    ag.handle().to_string()
                } else {
                    String::new()
                };
                let rows: Vec<String> = ag
                    .list(Instant::now())
                    .iter()
                    .map(|p| {
                        let l = serde_json::to_string(&p.label).unwrap_or_else(|_| "\"\"".into());
                        let a =
                            serde_json::to_string(&p.addr_prefix).unwrap_or_else(|_| "\"\"".into());
                        format!(r#"{{"id":{},"n":{l},"ip":{a},"age":{}}}"#, p.id, p.age_s)
                    })
                    .collect();
                drop(ag);
                self.only(
                    conn,
                    format!(
                        r#"{{"t":"agl","on":{on},"h":"{h}","s":{sessions},"a":[{}]}}"#,
                        rows.join(",")
                    ),
                );
            }
            In::AgentApprove { code, edit } => {
                if !heavy.take() {
                    return;
                }
                let role = if edit { Role::Edit } else { Role::View };
                let r = self
                    .agents
                    .lock()
                    .unwrap()
                    .approve(Instant::now(), &code, role);
                let why = match r {
                    Ok(()) => "ok",
                    Err(crate::agent::Refuse::Locked) => "locked",
                    Err(crate::agent::Refuse::Full) => "full",
                    Err(crate::agent::Refuse::Off) => "off",
                    Err(_) => "no",
                };
                self.only(
                    conn,
                    format!(r#"{{"t":"aga","ok":{},"why":"{why}"}}"#, r.is_ok()),
                );
            }
            In::AgentReject { id } => {
                if !heavy.take() {
                    return;
                }
                let ok = self.agents.lock().unwrap().reject(id);
                self.only(conn, format!(r#"{{"t":"agr","ok":{ok}}}"#));
            }
            In::AgentSignOut {} => {
                if !heavy.take() {
                    return;
                }
                self.agents.lock().unwrap().sign_all_out();
                self.only(conn, r#"{"t":"ago","ok":true}"#.to_string());
            }
            In::Name { n, c } => {
                let Some(name) = clean_name(&n) else {
                    return;
                };
                if !valid_color(&c) || !heavy.take() {
                    return;
                }
                let color = c.to_ascii_lowercase();
                let Some(l) = st.layers.iter_mut().find(|l| l.n == peer.layer) else {
                    return;
                };
                l.name = Some(name.clone());
                l.color = color.clone();
                let name = serde_json::to_string(&name).unwrap_or_else(|_| "null".into());
                self.all(format!(
                    r#"{{"t":"nm","l":{},"n":{name},"c":"{color}"}}"#,
                    peer.layer
                ));
            }
            In::Ping { pts } => {
                // never dropped without a word: the page took the drawing off the screen
                let no = |why: &str| self.only(conn, refusal("", why));
                if pts.len() > MAX_PING_POINTS * 3 {
                    return no("the shape has too many points");
                }
                let Some(pts) = clean_pts(pts) else {
                    return no("the shape was not valid");
                };
                if pts.len() < 6 {
                    return no("the shape was too small");
                }
                let now = Instant::now();
                let Some(l) = st.layers.iter_mut().find(|l| l.n == peer.layer) else {
                    return no("you have no layer on this board");
                };
                if l.pinged.is_some_and(|t| now.duration_since(t) < PING_EVERY) {
                    return no("too soon after your last one");
                }
                l.pinged = Some(now);
                let k = (b'A' + st.next_ping) as char;
                st.next_ping = (st.next_ping + 1) % 26;
                self.all(format!(
                    r#"{{"t":"pg","l":{},"k":"{k}","pts":{}}}"#,
                    peer.layer,
                    pts_json(&pts)
                ));
            }
            In::Setting { k, v } => {
                // the setting call takes the room's lock itself (it tells every connection)
                if k == "auto_contrast" && heavy.take() {
                    drop(st);
                    self.set_auto_contrast(v, db);
                }
            }
            In::Cursor { x, y } => {
                if !x.is_finite() || !y.is_finite() || x.abs() > 1.0e6 || y.abs() > 1.0e6 {
                    return;
                }
                let now = Instant::now();
                let Some(l) = st.layers.iter_mut().find(|l| l.n == peer.layer) else {
                    return;
                };
                if l.cursed
                    .is_some_and(|t| now.duration_since(t) < CURSOR_EVERY)
                {
                    return;
                }
                l.cursed = Some(now);
                self.others(
                    conn,
                    format!(r#"{{"t":"cu","l":{},"x":{x:.4},"y":{y:.4}}}"#, peer.layer),
                );
            }
            In::Begin { id, c, w } => {
                if !valid_id(&id) || !valid_color(&c) || !valid_width(w) {
                    return;
                }
                if st.ids.contains(&id) || st.live.contains_key(&id) {
                    return;
                }
                if st.live.len() >= MAX_LIVE_ROOM
                    || st.live.values().filter(|s| s.conn == conn).count() >= MAX_LIVE_CONN
                {
                    return;
                }
                let wj = width_json(w);
                self.others(
                    conn,
                    format!(
                        r#"{{"t":"b","id":"{id}","l":{},"c":"{c}","w":{wj}}}"#,
                        peer.layer
                    ),
                );
                let held = st.helds.get(&conn).cloned();
                st.live.insert(
                    id,
                    Live {
                        conn,
                        layer: peer.layer,
                        c,
                        w,
                        pts: Vec::new(),
                        spent: Spent::new(self.mem.clone(), held),
                    },
                );
            }
            In::Points { id, pts } => {
                let Some(s) = st.live.get_mut(&id) else {
                    return;
                };
                if s.conn != conn {
                    return;
                }
                let Some(pts) = clean_pts(pts) else { return };
                if s.pts.len() + pts.len() > MAX_POINTS * 3 {
                    return;
                }
                if !s.spent.grow(pts.len() * std::mem::size_of::<f32>()) {
                    return;
                }
                self.others(
                    conn,
                    format!(r#"{{"t":"p","id":"{id}","pts":{}}}"#, pts_json(&pts)),
                );
                s.pts.extend_from_slice(&pts);
            }
            In::End { id, c, w, pts } => {
                if !valid_id(&id) {
                    return;
                }
                let live = match st.live.get(&id) {
                    // By layer, not connection: after a reconnect the same
                    // browser finishes what its old socket began.
                    Some(s) if s.layer == peer.layer => st.live.remove(&id),
                    Some(_) => return, // someone else's live stroke
                    None => None,
                };
                let given = pts.and_then(clean_pts).filter(|p| !p.is_empty());
                let (c, w, pts, was_live) = match live {
                    Some(s) => (s.c, s.w, given.unwrap_or(s.pts), true),
                    None => match (c, w, given) {
                        (Some(c), Some(w), Some(p)) if valid_color(&c) && valid_width(w) => {
                            (c, w, p, false)
                        }
                        _ => {
                            self.only(conn, refusal(&id, "the stroke was incomplete"));
                            return;
                        }
                    },
                };
                self.commit(
                    &mut st,
                    peer,
                    id,
                    c,
                    w,
                    pts,
                    None,
                    None,
                    was_live,
                    db,
                    &budget.store,
                );
            }
            In::Stroke {
                id,
                c,
                w,
                pts,
                txt,
                sh,
            } => {
                if !valid_id(&id) {
                    return;
                }
                let was_live = match st.live.get(&id) {
                    Some(s) if s.layer == peer.layer => {
                        st.live.remove(&id);
                        true
                    }
                    Some(_) => return,
                    None => false,
                };
                match clean_item(c, w, pts, txt, sh) {
                    Some((c, w, pts, txt, sh)) => {
                        self.commit(
                            &mut st,
                            peer,
                            id,
                            c,
                            w,
                            pts,
                            txt,
                            sh,
                            was_live,
                            db,
                            &budget.store,
                        );
                    }
                    None => {
                        if was_live {
                            self.others(conn, format!(r#"{{"t":"u","id":"{id}"}}"#));
                        }
                        self.only(conn, refusal(&id, "the stroke was not valid"));
                    }
                }
            }
            In::Batch { a } => self.batch(&mut st, peer, a, db, &budget.store, &budget.out),
            In::Undo { id } => {
                if !valid_id(&id) {
                    return;
                }
                let open = self.open_edit();
                if st.live.get(&id).is_some_and(|s| s.layer == peer.layer) {
                    st.live.remove(&id);
                    self.others(conn, format!(r#"{{"t":"u","id":"{id}"}}"#));
                    return;
                }
                let Some(i) = st.strokes.iter().rposition(|s| {
                    s.id == id && (open || s.layer == peer.layer) && s.state == LIVE
                }) else {
                    return;
                };
                let gone = st.strokes.remove(i);
                let left = st.bytes.saturating_sub(gone.json.len());
                self.resize(&mut st, left);
                st.snap = None;
                db.stroke_state(&self.link, id.clone(), UNDONE);
                self.others(conn, format!(r#"{{"t":"u","id":"{id}"}}"#));
            }
            In::LayerDelete { l } => {
                let mut any = false;
                for s in st
                    .strokes
                    .iter_mut()
                    .filter(|s| s.layer == l && s.state == LIVE)
                {
                    s.state = DELETED;
                    any = true;
                }
                if any {
                    st.snap = None;
                    db.layer_state(&self.link, l, LIVE, DELETED);
                    self.all(format!(r#"{{"t":"ld","l":{l}}}"#));
                }
            }
            In::Crumple {} => {
                if st.strokes.is_empty() {
                    return;
                }
                if !heavy.take() {
                    self.only(conn, not_done("cr", TOO_MANY));
                    return;
                }
                st.snap = None;
                let k = st.next_sheet;
                st.next_sheet += 1;
                let sheet = std::mem::take(&mut st.strokes);
                // The move and the drop of the oldest sheet are one write: all or none.
                let mut parts = vec![db.sheet_move_cmd(&self.link, 0, k)];
                st.shelf.push(Sheet {
                    k,
                    strokes: sheet,
                    view: None,
                });
                let mut dropped = String::from("null");
                if st.shelf.len() > MAX_SHELF {
                    let old = st.shelf.remove(0);
                    for s in &old.strokes {
                        st.ids.remove(&s.id);
                        let left = st.bytes.saturating_sub(s.json.len());
                        self.resize(&mut st, left);
                    }
                    parts.push(db.sheet_drop_cmd(&self.link, old.k));
                    dropped = old.k.to_string();
                }
                db.sheets(&self.link, parts);
                self.all(format!(
                    r#"{{"t":"cr","k":{k},"by":{},"drop":{dropped},"shelf":{}}}"#,
                    peer.layer,
                    shelf_json(&st)
                ));
            }
            In::Uncrumple { k } => {
                let Some(i) = st.shelf.iter().position(|s| s.k == k) else {
                    return;
                };
                let size = sheet_size(st.shelf[i].strokes.iter().filter(|s| s.state == LIVE));
                if !heavy.take() || !may_broadcast(&mut st.sheets, budget, size) {
                    self.only(conn, not_done("un", TOO_MANY));
                    return;
                }
                st.snap = None;
                let back = st.shelf.remove(i);
                let cur = std::mem::replace(&mut st.strokes, back.strokes);
                // Storage: first move the sheet in use out of the way, then bring k in.
                let nk = st.next_sheet;
                st.next_sheet += 1;
                // One write: if the second move failed alone, sheet 0 would hold both.
                let mut parts = Vec::new();
                if cur.is_empty() {
                    // Only undone rows can be left on sheet 0; they go for good.
                    parts.push(db.sheet_drop_cmd(&self.link, 0));
                } else {
                    parts.push(db.sheet_move_cmd(&self.link, 0, nk));
                    st.shelf.push(Sheet {
                        k: nk,
                        strokes: cur,
                        view: None,
                    });
                }
                parts.push(db.sheet_move_cmd(&self.link, k, 0));
                db.sheets(&self.link, parts);
                let head = format!(
                    r#"{{"t":"un","k":{k},"by":{},"shelf":{},"layers":[{}],"a":["#,
                    peer.layer,
                    shelf_json(&st),
                    layers_json(&st)
                );
                let drawn = st
                    .strokes
                    .iter()
                    .filter(|s| s.state == LIVE)
                    .map(|s| s.json.as_str());
                self.all(strokes_msg(&head, drawn));
            }
            In::SheetView { k } => {
                let Some(sheet) = st.shelf.iter_mut().find(|s| s.k == k) else {
                    return;
                };
                // A cached preview costs as much to send as a new one.
                if !heavy.take() {
                    self.only(conn, not_done("sv", TOO_MANY));
                    return;
                }
                if sheet.view.is_none() {
                    let head = format!(r#"{{"t":"sv","k":{k},"a":["#);
                    let drawn = sheet
                        .strokes
                        .iter()
                        .filter(|s| s.state == LIVE)
                        .map(|s| s.json.as_str());
                    sheet.view = Some(strokes_msg(&head, drawn).into());
                }
                let text = sheet.view.clone().expect("just built");
                if !budget.send(text.len()) {
                    self.only(conn, not_done("sv", TOO_MANY));
                    return;
                }
                let _ = self.tx.send(Out {
                    skip: 0,
                    only: conn,
                    text,
                    end: false,
                    multi: false,
                });
            }
            In::LayerRestore { l } => {
                if !st
                    .strokes
                    .iter()
                    .any(|s| s.layer == l && s.state == DELETED)
                {
                    return;
                }
                // W3: bringing a layer back must not take over a node name another layer
                // now holds live (the arrows attached to it would follow the wrong shape).
                let taken = st
                    .strokes
                    .iter()
                    .filter(|s| s.layer == l && s.state == DELETED)
                    .any(|s| {
                        s.node
                            .as_deref()
                            .is_some_and(|n| node_taken(&st, n, l, &[]))
                    });
                if taken {
                    let why = "Layer not restored: a shape now on the board has one of its names.";
                    self.only(conn, not_done("lr", why));
                    return;
                }
                let size = sheet_size(
                    st.strokes
                        .iter()
                        .filter(|s| s.layer == l && s.state == DELETED),
                );
                if !heavy.take() || !may_broadcast(&mut st.sheets, budget, size) {
                    self.only(conn, not_done("lr", TOO_MANY));
                    return;
                }
                st.snap = None;
                let mut back: Vec<&str> = Vec::new();
                for s in st
                    .strokes
                    .iter_mut()
                    .filter(|s| s.layer == l && s.state == DELETED)
                {
                    s.state = LIVE;
                    back.push(&s.json);
                }
                if !back.is_empty() {
                    db.layer_state(&self.link, l, DELETED, LIVE);
                    let head = format!(r#"{{"t":"lr","l":{l},"a":["#);
                    self.all(strokes_msg(&head, back.into_iter()));
                }
            }
        }
    }

    /// The author's `ok`, to send from the storage thread once the stroke is
    /// committed. An ok is a promise that the stroke is on disk: the page
    /// forgets its own copy on it.
    /// The acks of a batch, sent together once it is stored: one ring slot for all of them.
    fn ok_all_stored(&self, conn: u64, oks: Vec<String>) -> crate::db::Ack {
        let tx = self.tx.clone();
        Box::new(move || {
            if oks.is_empty() {
                return;
            }
            let _ = tx.send(Out {
                skip: 0,
                only: conn,
                text: oks.join("\n").into(),
                end: false,
                multi: oks.len() > 1,
            });
        })
    }

    fn ok_once_stored(&self, conn: u64, id: &str, seq: u64) -> crate::db::Ack {
        let tx = self.tx.clone();
        let text = format!(r#"{{"t":"ok","id":"{id}","q":{seq}}}"#);
        Box::new(move || {
            let _ = tx.send(Out {
                skip: 0,
                only: conn,
                text: text.into(),
                end: false,
                multi: false,
            });
        })
    }

    /// `x`: several `s` and `u` of my own layer as one change. Every part is checked first;
    /// if any is refused, none is applied. The sender then gets `no` for each new item and its
    /// own copies of the items it meant to take away, so its board matches the relay's again.
    /// Applied, the parts go to the others as one `x` and to storage in one transaction.
    fn batch(
        &self,
        st: &mut State,
        peer: Peer,
        a: Vec<serde_json::Value>,
        db: &Db,
        store: &Mutex<Bucket>,
        out_budget: &Mutex<Bucket>,
    ) {
        let conn = peer.conn;
        let open = self.open_edit();
        let mut gone: Vec<String> = Vec::new();
        let mut new: Vec<NewStroke> = Vec::new();
        let mut why = None;
        let mut new_ids = HashSet::new();
        if a.is_empty() || a.len() > MAX_BATCH {
            why = Some("the change was too big");
        }
        for v in a.into_iter().take(MAX_BATCH) {
            match serde_json::from_value::<In>(v) {
                Ok(In::Undo { id }) if valid_id(&id) && !gone.contains(&id) => {
                    let mine = st
                        .strokes
                        .iter()
                        .any(|s| s.id == id && (open || s.layer == peer.layer) && s.state == LIVE);
                    if !mine {
                        why = why.or(Some("part of the change was gone"));
                    }
                    gone.push(id);
                }
                Ok(In::Stroke {
                    id,
                    c,
                    w,
                    pts,
                    txt,
                    sh,
                }) if valid_id(&id) => {
                    if st.ids.contains(&id)
                        || st.live.contains_key(&id)
                        || !new_ids.insert(id.clone())
                    {
                        why = why.or(Some("the change was not valid"));
                        continue;
                    }
                    match clean_item(c, w, pts, txt, sh) {
                        Some((c, w, pts, txt, sh)) => new.push((id, c, w, pts, txt, sh)),
                        None => {
                            why = why.or(Some("the change was not valid"));
                            new.push((id, String::new(), 0.0, Vec::new(), None, None));
                        }
                    }
                }
                _ => why = why.or(Some("the change was not valid")),
            }
        }
        if new.iter().any(|n| {
            n.5.as_deref()
                .and_then(box_node)
                .is_some_and(|n| node_taken(st, n, peer.layer, &gone))
        }) {
            why = why.or(Some("another contributor's shape already has that name"));
        }
        let sizes: Vec<(String, String)> = new
            .iter()
            .map(|n| (width_json(n.2), pts_json(&n.3)))
            .collect();
        let size: usize = new
            .iter()
            .zip(&sizes)
            .map(|(n, (_, pj))| {
                pj.len()
                    + n.4.as_ref().map_or(0, |t| t.len() * 2)
                    + n.5.as_ref().map_or(0, String::len)
                    + 96
            })
            .sum();
        if why.is_none() {
            if db.is_full() {
                why = Some("storage is full; try again later");
            } else if st.strokes.len()
                + st.shelf.iter().map(|s| s.strokes.len()).sum::<usize>()
                + new.len()
                > MAX_STROKES
                || st.bytes + size > MAX_BOARD_BYTES
                || st.ids.len() + new.len() > MAX_IDS
            {
                why = Some("this board is full");
            } else if !store.lock().unwrap().take_n(size as f64) {
                why = Some("too much has been stored from your network lately; try again later");
            }
        }
        // Memory: what the board holds once the parts are applied.
        let freed: usize = st
            .strokes
            .iter()
            .filter(|s| gone.contains(&s.id) && (open || s.layer == peer.layer) && s.state == LIVE)
            .map(|s| s.json.len())
            .sum();
        let seq0 = st.next_seq;
        let jsons: Vec<String> = new
            .iter()
            .zip(&sizes)
            .enumerate()
            .map(|(i, (n, (wj, pj)))| {
                stroke_json(
                    &n.0,
                    peer.layer,
                    seq0 + i as u64,
                    &n.1,
                    wj,
                    pj,
                    n.4.as_deref(),
                    n.5.as_deref(),
                )
            })
            .collect();
        if why.is_none() {
            let more =
                (st.bytes + jsons.iter().map(String::len).sum::<usize>()).saturating_sub(freed);
            if !self.resize(st, more) {
                store.lock().unwrap().give(size as f64);
                why = Some("the server is out of memory for strokes; try again later");
            }
        }
        if let Some(why) = why {
            let mut frames: Vec<String> = new.iter().map(|n| refusal(&n.0, why)).collect();
            // The copies come from the sender's own request, so they are charged to its reply
            // budget; a sender that has spent it gets the refusals only and must reload.
            for id in &gone {
                if let Some(s) = st
                    .strokes
                    .iter()
                    .find(|s| &s.id == id && (open || s.layer == peer.layer) && s.state == LIVE)
                {
                    if !out_budget.lock().unwrap().take_n(s.json.len() as f64) {
                        break;
                    }
                    frames.push(format!(r#"{{"t":"e",{}"#, &s.json[1..]));
                }
            }
            self.only_many(conn, frames);
            return;
        }
        // Apply: the old items go, then the new ones come, in the order sent.
        let mut out: Vec<String> = Vec::new();
        let mut cmds = Vec::new();
        for id in &gone {
            if let Some(i) = st
                .strokes
                .iter()
                .rposition(|s| &s.id == id && (open || s.layer == peer.layer) && s.state == LIVE)
            {
                st.strokes.remove(i);
            }
            cmds.push(db.stroke_state_cmd(&self.link, id.clone(), UNDONE));
            out.push(format!(r#"{{"t":"u","id":"{id}"}}"#));
        }
        let mut oks: Vec<String> = Vec::new();
        for ((n, (_, pj)), json) in new.into_iter().zip(sizes).zip(jsons) {
            let seq = st.next_seq;
            st.next_seq += 1;
            let (id, c, w, _, txt, sh) = n;
            out.push(format!(r#"{{"t":"e",{}"#, &json[1..]));
            oks.push(format!(r#"{{"t":"ok","id":"{id}","q":{seq}}}"#));
            cmds.push(db.add_stroke_cmd(
                &self.link,
                seq,
                id.clone(),
                peer.layer,
                c,
                f64::from(w),
                pj,
                txt,
                sh.clone(),
            ));
            st.ids.insert(id.clone());
            let node = sh.as_deref().and_then(box_node).map(str::to_string);
            st.strokes.push(Stroke {
                seq,
                layer: peer.layer,
                state: LIVE,
                id,
                json,
                node,
            });
        }
        st.snap = None;
        self.others(conn, format!(r#"{{"t":"x","a":[{}]}}"#, out.join(",")));
        db.many(&self.link, cmds, self.ok_all_stored(conn, oks));
    }

    /// Store a finished stroke and tell everyone.
    #[allow(clippy::too_many_arguments)]
    fn commit(
        &self,
        st: &mut State,
        peer: Peer,
        id: String,
        c: String,
        w: f32,
        pts: Vec<f32>,
        txt: Option<String>,
        sh: Option<String>,
        was_live: bool,
        db: &Db,
        store: &Mutex<Bucket>,
    ) {
        let conn = peer.conn;
        let drop_live = |room: &Room| {
            if was_live {
                room.others(conn, format!(r#"{{"t":"u","id":"{id}"}}"#));
            }
        };
        if pts.is_empty() {
            drop_live(self);
            self.only(conn, refusal(&id, "the stroke was empty"));
            return;
        }
        if st.ids.contains(&id) {
            // A resend. Confirm it again only if it is still this layer's stroke on the sheet
            // in use. Crumpled onto the shelf, deleted with its layer or undone, it is not on
            // the author's sheet any more: `u` takes their copy away instead of leaving a ghost.
            drop_live(self);
            match st.strokes.iter().rev().find(|s| s.id == id) {
                Some(s) if s.layer == peer.layer && s.state == LIVE => {
                    // Not before the first copy is committed.
                    let ok = self.ok_once_stored(conn, &id, s.seq);
                    db.ack(&self.link, ok);
                }
                _ => self.only(conn, format!(r#"{{"t":"u","id":"{id}"}}"#)),
            }
            return;
        }
        if sh
            .as_deref()
            .and_then(box_node)
            .is_some_and(|n| node_taken(st, n, peer.layer, &[]))
        {
            drop_live(self);
            self.only(
                conn,
                refusal(&id, "another contributor's shape already has that name"),
            );
            return;
        }
        if db.is_full() {
            // Refused before it is sent on: a stroke the others see must be stored.
            drop_live(self);
            self.only(conn, refusal(&id, "storage is full; try again later"));
            return;
        }
        let (wj, pj) = (width_json(w), pts_json(&pts));
        let size = pj.len()
            + txt.as_ref().map_or(0, |t| t.len() * 2)
            + sh.as_ref().map_or(0, String::len)
            + 96;
        if st.strokes.len() + st.shelf.iter().map(|s| s.strokes.len()).sum::<usize>() >= MAX_STROKES
            || st.bytes + size > MAX_BOARD_BYTES
            || st.ids.len() >= MAX_IDS
        {
            drop_live(self);
            self.only(conn, refusal(&id, "this board is full"));
            return;
        }
        // The address's share of storage (H5), taken before anything is kept or sent on.
        if !store.lock().unwrap().take_n(size as f64) {
            drop_live(self);
            self.only(
                conn,
                refusal(
                    &id,
                    "too much has been stored from your network lately; try again later",
                ),
            );
            return;
        }
        let seq = st.next_seq;
        st.next_seq += 1;
        let json = stroke_json(
            &id,
            peer.layer,
            seq,
            &c,
            &wj,
            &pj,
            txt.as_deref(),
            sh.as_deref(),
        );
        let more = st.bytes + json.len();
        if !self.resize(st, more) {
            store.lock().unwrap().give(size as f64);
            drop_live(self);
            self.only(
                conn,
                refusal(
                    &id,
                    "the server is out of memory for strokes; try again later",
                ),
            );
            return;
        }
        self.others(conn, format!(r#"{{"t":"e",{}"#, &json[1..]));
        let ok = self.ok_once_stored(conn, &id, seq);
        let node = sh.as_deref().and_then(box_node).map(str::to_string);
        db.add_stroke(
            &self.link,
            seq,
            id.clone(),
            peer.layer,
            c,
            f64::from(w),
            pj,
            txt,
            sh,
            ok,
        );
        st.ids.insert(id.clone());
        st.snap = None;
        st.strokes.push(Stroke {
            seq,
            layer: peer.layer,
            state: LIVE,
            id,
            json,
            node,
        });
    }
}

/// The head count, with the layers that have a connection open: `{t:"n", n, on:[l..]}`.
/// A layer that can be handed to a new contributor: no one is on it and it
/// holds nothing, on the sheet in use, on the shelf or being drawn.
fn reclaimable(st: &State) -> Option<usize> {
    if !st.layers.iter().any(|l| l.on == 0) {
        return None;
    }
    let used: HashSet<u32> = st
        .strokes
        .iter()
        .chain(st.shelf.iter().flat_map(|s| s.strokes.iter()))
        .map(|s| s.layer)
        .chain(st.live.values().map(|s| s.layer))
        .collect();
    st.layers
        .iter()
        .position(|l| l.on == 0 && !used.contains(&l.n))
}

fn count_msg(st: &State) -> String {
    let on: Vec<String> = st
        .layers
        .iter()
        .filter(|l| l.on > 0)
        .map(|l| l.n.to_string())
        .collect();
    format!(r#"{{"t":"n","n":{},"on":[{}]}}"#, st.conns, on.join(","))
}

/// A display name: 1 to 24 characters, single spaces, nothing unprintable.
fn clean_name(n: &str) -> Option<String> {
    let n: String = n.chars().filter(|&c| !invisible(c)).collect();
    let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
    let len = n.chars().count();
    if len == 0 || len > 24 || n.chars().any(char::is_control) {
        return None;
    }
    Some(n)
}

/// The layers as they go in hello and un: `{l, c, del, n}` objects, comma separated.
fn layers_json(st: &State) -> String {
    let mut out = String::new();
    for (i, l) in st.layers.iter().enumerate() {
        let del = st
            .strokes
            .iter()
            .any(|s| s.layer == l.n && s.state == DELETED);
        if i > 0 {
            out.push(',');
        }
        let name = l
            .name
            .as_ref()
            .and_then(|n| serde_json::to_string(n).ok())
            .unwrap_or_else(|| "null".into());
        out.push_str(&format!(
            r#"{{"l":{},"c":"{}","del":{del},"n":{name}}}"#,
            l.n, l.color
        ));
    }
    out
}

/// About the bytes of a frame holding `strokes`.
fn sheet_size<'a>(strokes: impl Iterator<Item = &'a Stroke>) -> usize {
    256 + strokes.map(|s| s.json.len() + 1).sum::<usize>()
}

/// Whether a whole-sheet frame of `size` bytes may go to everyone: it is
/// charged to the board, so many addresses cannot add up, and to the asking
/// address, so its many connections cannot either. One copy is charged,
/// however many receive it.
fn may_broadcast(sheets: &mut Bucket, budget: &mut Budget, size: usize) -> bool {
    if !sheets.take_n(size as f64) {
        return false;
    }
    if !budget.send(size) {
        sheets.give(size as f64);
        return false;
    }
    true
}

/// The shelf, oldest first: `[{k, n}]` with n the number of drawn items.
fn shelf_json(st: &State) -> String {
    let mut out = String::from("[");
    for (i, s) in st.shelf.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let n = s.strokes.iter().filter(|x| x.state == LIVE).count();
        out.push_str(&format!(r#"{{"k":{},"n":{n}}}"#, s.k));
    }
    out.push(']');
    out
}

fn refusal(id: &str, why: &str) -> String {
    format!(r#"{{"t":"no","id":"{id}","m":"{why}"}}"#)
}

/// A whole-board request `op` that was not done: about no item, so no `id`.
fn not_done(op: &str, why: &str) -> String {
    format!(r#"{{"t":"no","id":"","op":"{op}","m":"{why}"}}"#)
}

const TOO_MANY: &str =
    "Not done: too many whole-board actions at once. Try again in a few seconds.";

fn strokes_msg<'a>(head: &str, items: impl Iterator<Item = &'a str>) -> String {
    let mut s = String::from(head);
    for (i, j) in items.enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(j);
    }
    s.push_str("]}");
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_refused_item_is_named_with_the_rule() {
        let mut f = serde_json::json!({"t":"s","id":"abc","c":"#000000","w":0.003,
            "pts":[0.1,0.1,0.5,0.3,0.2,0.5],"sh":{"k":"rect","n":"db","f":false,"l":"ok"}});
        assert_eq!(super::item_fault(&f), None);
        f["sh"]["l"] = serde_json::json!("a\tb");
        let why = super::item_fault(&f).unwrap();
        assert!(
            why.starts_with("shape db: label: text must not be blank"),
            "{why}"
        );
    }

    /// Every new `sh` key written by the relay and by the page is the same text, so a shape
    /// the page sends comes back from the relay byte for byte.
    #[test]
    fn the_new_sh_keys_round_trip_through_the_page_and_the_relay() {
        let two = [0.1f32, 0.1, 0.5, 0.3, 0.2, 0.5];
        let one = [0.1f32, 0.1, 0.5];
        for (sh, pts, txt) in [
            (
                r##"{"k":"rect","n":"a","f":false,"fc":"#dbeafe","l":"Hi \"there\"","tc":"#dc2626","fs":0.026,"tb":true,"ti":true,"ta":"l","rr":0.25,"o":0.5,"rf":"r1","d":"dash","g":["g1"]}"##,
                &two[..],
                false,
            ),
            (
                r##"{"k":"diamond","n":"d","f":false,"l":"ok?"}"##,
                &two,
                false,
            ),
            (r##"{"k":"cyl","n":"db","f":false}"##, &two, false),
            (r##"{"k":"hex","n":"h","f":false}"##, &two, false),
            (r##"{"k":"para","n":"p","f":false}"##, &two, false),
            (r##"{"k":"doc","n":"p","f":false}"##, &two, false),
            (
                r##"{"k":"frame","n":"fr","f":false,"l":"Title"}"##,
                &two,
                false,
            ),
            (
                r##"{"k":"line","h":"end","a":{"n":"a","s":1,"t":0.5},"b":{"n":"d","s":3,"t":0.5},"w":[[0.2,0.1],[0.2,0.3]],"l":"yes","tc":"#2563eb","fs":0.014,"tb":true,"o":0.8,"rf":"l1","d":"dot"}"##,
                &two,
                false,
            ),
            // pinned ends (p) and a label width (lw), item 1, 2 and 6 of A-270
            (
                r##"{"k":"line","h":"end","a":{"n":"a","s":1,"t":0.25,"p":2},"b":{"n":"d","s":3,"t":0.5,"p":1},"l":"yes","lw":0.4,"rt":"elbow"}"##,
                &two,
                false,
            ),
            (r##"{"k":"text","b":true,"i":true,"rf":"t1"}"##, &one, true),
            (r##"{"k":"ink","g":["a"],"rf":"i1"}"##, &two, false),
        ] {
            let v: serde_json::Value = serde_json::from_str(sh).unwrap();
            let out = clean_shape(&v, pts, txt).unwrap_or_else(|| panic!("refused: {sh}"));
            assert_eq!(out, sh, "the relay's canonical form");
            use wb_page::shape::{sh_json, Shape, Style};
            let page = sh_json(
                Shape::from_value(&v).as_ref(),
                &Style::from_value(Some(&v)),
                txt,
            )
            .unwrap_or_else(|| panic!("page: {sh}"));
            assert_eq!(page.stringify(), sh, "the page's form");
        }
    }

    #[test]
    fn a_bad_label_or_style_key_is_refused() {
        let two = [0.1f32, 0.1, 0.5, 0.3, 0.2, 0.5];
        for sh in [
            r##"{"k":"rect","n":"a","f":false,"l":""}"##,
            r##"{"k":"rect","n":"a","f":false,"fs":5}"##,
            r##"{"k":"rect","n":"a","f":false,"lw":0.4}"##,
            r##"{"k":"line","h":"end","lw":9}"##,
            r##"{"k":"line","h":"end","a":{"n":"a","s":1,"t":0.5,"p":5},"b":{"n":"d","s":3,"t":0.5}}"##,
            r##"{"k":"rect","n":"a","f":false,"tc":"red"}"##,
            r##"{"k":"rect","n":"a","f":false,"ta":"x"}"##,
            r##"{"k":"rect","n":"a","f":false,"rr":0.9}"##,
            r##"{"k":"rect","n":"a","f":false,"o":0}"##,
            r##"{"k":"line","h":"end","rr":0.2}"##,
            r##"{"k":"rect","n":"a","f":false,"zz":1}"##,
        ] {
            let v: serde_json::Value = serde_json::from_str(sh).unwrap();
            assert!(clean_shape(&v, &two, false).is_none(), "{sh}");
        }
    }

    use super::*;

    /// A refused batch answers the sender in one ring slot, not one per item, so a request of
    /// a few hundred parts cannot fill the room's 256 slots and push the others off.
    #[tokio::test]
    async fn a_refused_batch_takes_one_ring_slot() {
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-room-batch-{}.db", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let loaded = Loaded {
            layers: Vec::new(),
            strokes: Vec::new(),
            settings: Vec::new(),
        };
        let room = Room::new(board, loaded, Arc::new(Memory::new(1 << 26, 8)));
        let mut j = room
            .join(1, Role::Edit, Some([3; 32]), None, &db, || true)
            .unwrap();
        let mut budget = Budget::new(
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let mut parts: Vec<String> = (0..5)
            .map(|i| {
                format!(
                    r##"{{"t":"s","id":"a{i}","c":"#000000","w":0.004,"pts":[0.1,0.1,0.5,0.2,0.15,0.5]}}"##
                )
            })
            .collect();
        parts.push(r#"{"t":"zz"}"#.into());
        let msg = format!(r#"{{"t":"x","a":[{}]}}"#, parts.join(","));
        while j.rx.try_recv().is_ok() {}
        room.handle(j.peer, &msg, &db, &mut budget);
        let mut slots = Vec::new();
        while let Ok(o) = j.rx.try_recv() {
            slots.push(o);
        }
        let frames: Vec<&str> = slots.iter().flat_map(Out::frames).collect();
        assert_eq!(frames.len(), 5, "one `no` per new item: {frames:?}");
        assert!(frames.iter().all(|f| f.contains(r#""t":"no""#)));
        assert_eq!(slots.len(), 1, "one ring slot, not {}", slots.len());
        let _ = std::fs::remove_file(&path);
    }

    /// The auto-contrast setting is the board's: any editor (page or agent) sets it, every
    /// connection is told, a new connection learns it on joining, and it survives a restart.
    #[tokio::test]
    async fn an_open_board_lets_any_editor_replace_any_item_and_a_closed_one_does_not() {
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-room-open-{}.db", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let mut budget = Budget::new(
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
        );
        for open in [false, true] {
            let room = Room::new(board, Loaded::default(), Arc::new(Memory::new(1 << 26, 8)));
            room.set_open_edit(open);
            let a = room
                .join(1, Role::Edit, Some([3; 32]), None, &db, || true)
                .unwrap();
            let b = room
                .join(2, Role::Edit, Some([4; 32]), None, &db, || true)
                .unwrap();
            let stroke = |id: &str| {
                format!(
                    r##"{{"t":"s","id":"{id}","c":"#1f2937","w":0.004,"pts":[0.1,0.1,0.5,0.3,0.2,0.5],"sh":{{"k":"rect","n":"n{id}","f":false}}}}"##
                )
            };
            room.handle(a.peer, &stroke("sa1"), &db, &mut budget);
            // b replaces a's item in one batch: u + s
            let batch = format!(
                r#"{{"t":"x","a":[{{"t":"u","id":"sa1"}},{}]}}"#,
                stroke("sb1").replace("nsb1", "nsa1")
            );
            room.handle(b.peer, &batch, &db, &mut budget);
            let st = room.st.lock().unwrap();
            let live = |id: &str| st.strokes.iter().any(|s| s.id == id && s.state == LIVE);
            if open {
                assert!(!live("sa1") && live("sb1"), "replaced");
                let layer_b = st.strokes.iter().find(|s| s.id == "sb1").unwrap().layer;
                assert_eq!(layer_b, b.peer.layer, "the editor is now the author");
            } else {
                assert!(live("sa1") && !live("sb1"), "refused");
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn the_auto_contrast_setting_is_shared_told_and_kept() {
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-room-setting-{}.db", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let room = Room::new(board, Loaded::default(), Arc::new(Memory::new(1 << 26, 8)));
        assert!(room.auto_contrast(), "on by default");
        let mut j = room
            .join(1, Role::Edit, Some([3; 32]), None, &db, || true)
            .unwrap();
        assert!(j
            .snapshot
            .iter()
            .any(|f| f.as_str().contains(r#""k":"auto_contrast","v":true"#)));
        let mut budget = Budget::new(
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
        );
        while j.rx.try_recv().is_ok() {}
        // the agent's side: the room's setter, as `set_board` calls it
        room.set_auto_contrast(false, &db);
        let mut seen = Vec::new();
        while let Ok(o) = j.rx.try_recv() {
            seen.extend(o.frames().map(str::to_string));
        }
        assert!(
            seen.iter()
                .any(|f| f.contains(r#""k":"auto_contrast","v":false"#)),
            "{seen:?}"
        );
        // the page's side: a frame from an editor turns it back on, and every browser hears it
        room.handle(
            j.peer,
            r#"{"t":"set","k":"auto_contrast","v":true}"#,
            &db,
            &mut budget,
        );
        assert!(room.auto_contrast());
        let mut seen = Vec::new();
        while let Ok(o) = j.rx.try_recv() {
            seen.extend(o.frames().map(str::to_string));
        }
        assert!(seen.iter().any(|f| f.contains(r#""v":true"#)), "{seen:?}");
        // off again, then a restart: the database still has it
        room.set_auto_contrast(false, &db);
        db.flush().await;
        drop(room);
        let back = Room::new(
            board,
            db.load(board).await.unwrap(),
            Arc::new(Memory::new(1 << 26, 8)),
        );
        assert!(!back.auto_contrast(), "still off after a restart");
        // and it travels in the board file
        let file = crate::store::to_json(&db.load(board).await.unwrap());
        assert_eq!(file["settings"]["auto_contrast"], "0");
        let _ = std::fs::remove_file(&path);
    }

    /// A-248: only the owner's connection may touch agent access; anyone else gets
    /// silence, and the switch, the list and the sign-out answer the asker alone.
    #[tokio::test]
    async fn only_the_owner_runs_agent_access() {
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-room-agent-{}.db", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let loaded = Loaded {
            layers: Vec::new(),
            strokes: Vec::new(),
            settings: Vec::new(),
        };
        let room = Room::new(board, loaded, Arc::new(Memory::new(1 << 26, 8)));
        let mut j = room
            .join(1, Role::Edit, Some([3; 32]), None, &db, || true)
            .unwrap();
        let mut budget = Budget::new(
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let mut got = |room: &Room, peer: Peer, m: &str| -> Vec<String> {
            while j.rx.try_recv().is_ok() {}
            room.handle(peer, m, &db, &mut budget);
            let mut v = Vec::new();
            while let Ok(o) = j.rx.try_recv() {
                assert_eq!(o.only, peer.conn, "answers go to the asker alone");
                v.extend(o.frames().map(str::to_string));
            }
            v
        };
        let guest = j.peer;
        assert!(!guest.admin);
        for m in [
            r#"{"t":"ag","on":true}"#,
            r#"{"t":"agl"}"#,
            r#"{"t":"aga","code":"AAAAAAAA","edit":false}"#,
            r#"{"t":"agr","id":1}"#,
            r#"{"t":"ago"}"#,
        ] {
            assert!(got(&room, guest, m).is_empty(), "not the owner: {m}");
        }
        assert!(!room.agents.lock().unwrap().enabled(), "still off");
        let owner = Peer {
            admin: true,
            ..guest
        };
        let on = got(&room, owner, r#"{"t":"ag","on":true}"#);
        assert_eq!(on.len(), 1);
        assert!(on[0].starts_with(r#"{"t":"ag","on":true,"h":""#), "{on:?}");
        assert!(room.agents.lock().unwrap().enabled());
        let l = got(&room, owner, r#"{"t":"agl"}"#);
        assert_eq!(l.len(), 1, "{l:?}");
        assert!(l[0].starts_with(r#"{"t":"agl","on":true,"h":""#), "{l:?}");
        assert!(l[0].ends_with(r#"","s":0,"a":[]}"#), "{l:?}");
        // The owner is told so, and only the owner: the page shows the menu on this frame.
        let mut rx = room.tx.subscribe();
        room.agent_hello(owner.conn);
        let told = rx.try_recv().unwrap();
        assert_eq!(told.only, owner.conn);
        assert_eq!(told.text.as_str(), r#"{"t":"adm"}"#);
        let a = got(
            &room,
            owner,
            r#"{"t":"aga","code":"ZZZZZZZZ","edit":false}"#,
        );
        assert_eq!(a, vec![r#"{"t":"aga","ok":false,"why":"no"}"#.to_string()]);
        let o = got(&room, owner, r#"{"t":"ago"}"#);
        assert_eq!(o, vec![r#"{"t":"ago","ok":true}"#.to_string()]);
        let off = got(&room, owner, r#"{"t":"ag","on":false}"#);
        assert_eq!(off, vec![r#"{"t":"ag","on":false,"h":""}"#.to_string()]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn numbers_round_to_five_places() {
        let j = pts_json(&[0.0, 0.5625, 1.0, 0.123456, 0.1, 0.000004]);
        assert_eq!(j, "[0,0.5625,1,0.12346,0.1,0]");
        assert_eq!(
            pts_json(&[-1.0, -0.5625, 0.5, -0.000004, -0.25, 1.0]),
            "[-1,-0.5625,0.5,0,-0.25,1]"
        );
        assert_eq!(width_json(0.004), "0.004");
        assert_eq!(width_json(0.0000001), "0.00001");
    }

    #[test]
    fn points_are_clamped_and_checked() {
        assert_eq!(
            clean_pts(vec![-1.5, 2.0, 5.0]).unwrap(),
            vec![-1.0, 2.0 * ASPECT, 1.0]
        );
        assert_eq!(
            clean_pts(vec![2.5, -3.0, -1.0]).unwrap(),
            vec![2.0, -ASPECT, 0.0]
        );
        assert!(clean_pts(vec![0.1, 0.1]).is_none());
        assert!(clean_pts(vec![0.1, f32::NAN, 0.5]).is_none());
        assert!(clean_pts(vec![0.1, f32::INFINITY, 0.5]).is_none());
        assert!(clean_pts(vec![0.0; (MAX_POINTS + 1) * 3]).is_none());
        assert!(clean_pts(vec![0.0; MAX_POINTS * 3]).is_some());
    }

    #[test]
    fn a_line_may_carry_bend_nodes_and_nothing_else_may() {
        let line = |w: &str| {
            let v: serde_json::Value =
                serde_json::from_str(&format!(r#"{{"k":"line","w":{w},"d":"dash"}}"#)).unwrap();
            clean_shape(&v, &[0.1, 0.1, 0.5, 0.9, 0.5, 0.5], false)
        };
        // clamped, rounded to 4 places, written after the ends and before the dash
        assert_eq!(
            line("[[0.123456,0.2],[5,-9],[1,1.0]]").unwrap(),
            format!(
                r#"{{"k":"line","h":"end","w":[[0.1235,0.2],[2,-{ASPECT}],[1,1]],"d":"dash"}}"#
            )
        );
        assert!(line("[[0.5,0.5]]").is_some());
        let n = |c: usize| format!("[{}]", vec!["[0.5,0.5]"; c].join(","));
        assert!(line(&n(MAX_WAYPOINTS)).is_some());
        assert!(line(&n(MAX_WAYPOINTS + 1)).is_none());
        assert!(line("[]").is_none());
        assert!(line("[[0.5]]").is_none());
        assert!(line("[[0.5,0.5,0.5]]").is_none());
        assert!(line(r#"[["a",0.5]]"#).is_none());
        assert!(line("[[true,0.5]]").is_none());
        assert!(line("[[null,0.5]]").is_none());
        assert!(line("[[[0.5],0.5]]").is_none());
        assert!(line(r#""x""#).is_none());
        assert!(
            line("[[1e300,0.5]]").is_none(),
            "too big for f32: refused, no panic"
        );
        assert!(line("[[3,0.5]]").is_some(), "an integer is a number");
        // "w" is still an unknown key on every other kind
        let r: serde_json::Value =
            serde_json::from_str(r#"{"k":"rect","n":"a","f":false,"w":[[0.5,0.5]]}"#).unwrap();
        assert!(clean_shape(&r, &[0.1, 0.1, 0.5, 0.9, 0.5, 0.5], false).is_none());
    }

    #[test]
    fn text_is_checked() {
        assert_eq!(clean_text("hi\r\nthere  ").unwrap(), "hi\nthere");
        assert!(clean_text("   \n ").is_none());
        assert!(clean_text("bell\u{7}").is_none());
        assert!(clean_text(&"x".repeat(MAX_TEXT_CHARS + 1)).is_none());
        assert!(clean_text(&"x\n".repeat(MAX_TEXT_LINES + 1)).is_none());
        assert!(clean_text("naïve “quotes” \\ \" 日本語").is_some());
        // Bidi controls and invisible characters go; joiners stay.
        assert_eq!(
            clean_text("abc\u{202E}fed\u{2066}x\u{2069}\u{200B}\u{FEFF}").unwrap(),
            "abcfedx"
        );
        assert!(
            clean_text("\u{200B}\u{202E}").is_none(),
            "nothing visible is left"
        );
        assert_eq!(
            clean_text("👩\u{200D}🏫 می\u{200C}خواهم").unwrap(),
            "👩\u{200D}🏫 می\u{200C}خواهم"
        );
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(clean_name("  Amber   Otter ").unwrap(), "Amber Otter");
        assert_eq!(
            clean_name("Tea\u{202E}rehc").unwrap(),
            "Tearehc",
            "an override cannot make it read as Teacher"
        );
        assert_eq!(clean_name("Ann\u{2067}\u{200F}e").unwrap(), "Anne");
        assert!(clean_name("\u{200B}\u{2060}").is_none());
        assert!(clean_name("tab\u{7}").is_none());
        assert!(clean_name(&"x".repeat(25)).is_none());
        assert!(
            clean_name(&format!("{}\u{200B}", "x".repeat(24))).is_some(),
            "invisibles do not count"
        );
        assert_eq!(
            clean_name("👨\u{200D}👩\u{200D}👧").unwrap(),
            "👨\u{200D}👩\u{200D}👧"
        );
        let j = stroke_json(
            "a",
            1,
            2,
            "#111111",
            "0.02",
            "[0.1,0.2,0.5]",
            Some("say \"hi\"\n</script>"),
            None,
        );
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["txt"], "say \"hi\"\n</script>");
    }

    #[test]
    fn layer_colours_are_valid_and_start_dark() {
        assert_eq!(layer_color(1), "#111111");
        for n in 1..=MAX_LAYERS as u32 {
            assert!(valid_color(&layer_color(n)), "layer {n}");
        }
        assert_ne!(layer_color(11), layer_color(12));
    }
}
