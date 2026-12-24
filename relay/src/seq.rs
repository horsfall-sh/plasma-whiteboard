//! ADR 0006: a Mermaid sequence diagram as ordinary board items. Each participant is a head (a
//! box that has its id as its name) over a lifeline, a thin box named `seq_` and the id. A
//! message is a line from lifeline to lifeline, an activation a narrow box named `act_...`, a
//! note a box, and a section of a block (`alt`, `else`, `loop`) a frame whose title begins with
//! that word. `wb_page::mermaid` reads the same things back from where they are.
//!
//! Every step has a height of its own, in the order of the text, so the order comes back too.

use crate::diagram::{place_labels, wrap, Laid, CHAR_W, LINE_H, MAX_EDGES};
use crate::edit::{PAGE_X, PAGE_Y};
use crate::import::{clip, comment, plain, split_id};
use crate::look::{anchor_t, INK, LINE_W};
use crate::room::{MAX_LABEL_CHARS, MAX_TEXT_LINES};
use serde_json::{json, Value};
use wb_page::label::{EDGE_SIZE, EDGE_WIDTH};
use wb_page::mermaid::{plain_id, tag, BAR, LIFE, SEQ};

const MAX_WHO: usize = 100;
const MAX_ACTS: usize = MAX_EDGES;
const MAX_DEEP: usize = 8;
/// `seq_` and the id is a name on the board, and that has up to 40 characters.
const MAX_ID: usize = 36;

/// A message's words: the width of a character and the height of a row.
const WORD_W: f64 = 0.55 * EDGE_SIZE;
const WORD_H: f64 = 1.25 * EDGE_SIZE;
/// How far a message to oneself goes out, and a note stands off its lifeline.
const LOOP_W: f64 = 0.03;
const NOTE_OFF: f64 = 0.014;
/// How much further out each block's frame is than the one inside it.
const INSET: f64 = 0.012;

const GREY: &str = "#6b7280";
const BAR_FILL: &str = "#f3f4f6";
const NOTE_FILL: &str = "#fbf8c6";

/// The arrows, longest first: the heads, and whether the line is dotted.
const ARROWS: &[(&str, &str, bool)] = &[
    ("<<-->>", "both", true),
    ("<<->>", "both", false),
    ("-->>", "end", true),
    ("->>", "end", false),
    ("-->", "none", true),
    ("->", "none", false),
];

#[derive(Debug, PartialEq)]
struct Who {
    id: String,
    text: String,
    actor: bool,
}

/// One step of the diagram. Participants are places in `Diagram::who`.
#[derive(Debug, PartialEq)]
enum Act {
    Say {
        a: usize,
        b: usize,
        heads: &'static str,
        dotted: bool,
        text: String,
    },
    /// Over participants `a` to `b`, or beside `a`: 1 to its right, -1 to its left.
    Note {
        a: usize,
        b: usize,
        side: i8,
        text: String,
    },
    On(usize),
    Off(usize),
    /// A section of a block begins; `next`: it goes on with the block of the one before.
    Open {
        title: String,
        next: bool,
    },
    Shut,
}

#[derive(Default)]
struct Diagram {
    who: Vec<Who>,
    acts: Vec<Act>,
    /// Which participants are active, and which blocks are open, after the last step.
    on: Vec<bool>,
    blocks: Vec<&'static str>,
    deepest: usize,
    directives: usize,
}

/// Whether `v` is a line or a thin box a sequence diagram is drawn with: the lints leave these
/// out, for a message crosses lifelines by design.
pub(crate) fn is_seq_part(v: &Value) -> bool {
    let at = |p: &str| v.pointer(p).and_then(Value::as_str);
    let thin = |n: &str| n.starts_with(LIFE) || n.starts_with(BAR);
    at("/sh/rf").and_then(tag) == Some(SEQ)
        && (at("/sh/k") == Some("line") || at("/sh/n").is_some_and(thin))
}

/// The statements of a sequence diagram as laid-out board items.
pub(crate) fn draw(said: &[(usize, &str)], given: &Value, nonce: &str) -> Result<Laid, String> {
    for k in ["align", "group_frames", "groups"] {
        if given.get(k).is_some_and(|v| !v.is_null()) {
            return Err(format!("{k}: for a flowchart, not a sequence diagram"));
        }
    }
    read(said)?.lay(given, nonce)
}

/// A text as the board keeps it.
fn words(raw: &str) -> Result<String, String> {
    let t = plain(raw);
    if t.chars().count() > MAX_LABEL_CHARS || t.lines().count() > MAX_TEXT_LINES {
        return Err(format!(
            "a text has up to {MAX_LABEL_CHARS} characters on {MAX_TEXT_LINES} lines"
        ));
    }
    Ok(t)
}

fn read(said: &[(usize, &str)]) -> Result<Diagram, String> {
    let mut d = Diagram::default();
    let mut begun = false;
    let mut last = 0;
    for &(n, line) in said {
        let at = |e: String| format!("line {n}: {e}");
        last = n;
        if let Some(directives) = comment(line).map_err(at)? {
            d.directives += directives;
            continue;
        }
        if !begun {
            if line != "sequenceDiagram" {
                return Err(at("start a new line after sequenceDiagram".into()));
            }
            begun = true;
            continue;
        }
        d.line(line).map_err(at)?;
        if d.acts.len() > MAX_ACTS {
            return Err(at(format!(
                "up to {MAX_ACTS} messages, notes and blocks in one diagram"
            )));
        }
    }
    if let Some(b) = d.blocks.last() {
        return Err(format!("line {last}: {b} has no end"));
    }
    if d.who.is_empty() {
        return Err("mermaid: no participant in it".into());
    }
    // what is still active ends with the diagram
    let active = (0..d.who.len()).filter(|&p| d.on[p]).map(Act::Off);
    d.acts.extend(active);
    Ok(d)
}

impl Diagram {
    /// One statement after the header.
    fn line(&mut self, line: &str) -> Result<(), String> {
        let first = line
            .split(|c: char| c.is_whitespace() || c == ':')
            .next()
            .unwrap_or("");
        let rest = line[first.len()..].trim();
        // Mermaid takes these words in any mix of capitals
        match first.to_ascii_lowercase().as_str() {
            "participant" => self.declare(rest, false),
            "actor" => self.declare(rest, true),
            "note" => self.note(rest),
            "activate" => {
                let p = self.only(rest)?;
                self.turn(p, true)
            }
            "deactivate" => {
                let p = self.only(rest)?;
                self.turn(p, false)
            }
            "alt" => self.open("alt", None, rest),
            "opt" => self.open("opt", None, rest),
            "loop" => self.open("loop", None, rest),
            "par" => self.open("par", None, rest),
            "else" => self.open("else", Some("alt"), rest),
            "and" => self.open("and", Some("par"), rest),
            "end" if rest.is_empty() => {
                self.blocks.pop().ok_or("end without a block")?;
                self.acts.push(Act::Shut);
                Ok(())
            }
            "autonumber" | "title" | "box" | "rect" | "critical" | "option" | "break"
            | "create" | "destroy" | "link" | "links" | "properties" | "details" | "acctitle"
            | "accdescr" => Err(format!("{first} is not drawn in a sequence diagram")),
            _ => self.say(line),
        }
    }

    /// The participant with this id, made at its first mention.
    fn part(&mut self, id: &str) -> Result<usize, String> {
        if let Some(p) = self.who.iter().position(|w| w.id == id) {
            return Ok(p);
        }
        if id.len() > MAX_ID {
            return Err(format!(
                "{}...: a participant's id has up to {MAX_ID} characters",
                clip(id)
            ));
        }
        if !plain_id(id, true) || [LIFE, BAR, "cyl_"].iter().any(|k| id.starts_with(*k)) {
            return Err(format!(
                "{id}: not free as an id (a word of Mermaid's or the board's own), take another"
            ));
        }
        if self.who.len() == MAX_WHO {
            return Err(format!("up to {MAX_WHO} participants"));
        }
        self.who.push(Who {
            id: id.to_string(),
            text: id.to_string(),
            actor: false,
        });
        self.on.push(false);
        Ok(self.who.len() - 1)
    }

    /// The participant whose id is all of `s`.
    fn only(&mut self, s: &str) -> Result<usize, String> {
        let (id, more) = split_id(s.trim());
        if id.is_empty() || !more.is_empty() {
            return Err(format!("not the id of one participant: {}", clip(s)));
        }
        self.part(id)
    }

    fn declare(&mut self, s: &str, actor: bool) -> Result<(), String> {
        const FORM: &str = "write participant A, or participant A as Its name";
        let (id, more) = split_id(s);
        let more = more.trim_start();
        let text = match more.strip_prefix("as") {
            _ if id.is_empty() => return Err(FORM.into()),
            None if more.is_empty() => String::new(),
            Some(t) if t.starts_with(char::is_whitespace) => words(t)?,
            _ => return Err(FORM.into()),
        };
        let p = self.part(id)?;
        self.who[p].actor = actor;
        if !text.is_empty() {
            self.who[p].text = text;
        }
        Ok(())
    }

    fn note(&mut self, s: &str) -> Result<(), String> {
        const FORM: &str = "write Note right of A: text, Note left of A: text or Note over A,B: \
                            text";
        let (place, text) = s.split_once(':').ok_or(FORM)?;
        let low = place.to_ascii_lowercase();
        let (word, side) = [("right of ", 1), ("left of ", -1), ("over ", 0)]
            .into_iter()
            .find(|(w, _)| low.starts_with(*w))
            .ok_or(FORM)?;
        let (a, b) = match place[word.len()..].split_once(',') {
            Some((a, b)) if side == 0 => (self.only(a)?, self.only(b)?),
            Some(_) => return Err(FORM.into()),
            None => {
                let a = self.only(&place[word.len()..])?;
                (a, a)
            }
        };
        let text = words(text)?;
        if text.is_empty() {
            return Err("a note needs a text".into());
        }
        self.acts.push(Act::Note {
            a: a.min(b),
            b: a.max(b),
            side,
            text,
        });
        Ok(())
    }

    /// Participant `p` becomes active, or stops being active.
    fn turn(&mut self, p: usize, on: bool) -> Result<(), String> {
        let id = &self.who[p].id;
        match (self.on[p], on) {
            (true, true) => Err(format!(
                "{id} is active already: an activation inside another is not drawn"
            )),
            (false, false) => Err(format!("{id} is not active here")),
            _ => {
                self.on[p] = on;
                self.acts.push(if on { Act::On(p) } else { Act::Off(p) });
                Ok(())
            }
        }
    }

    /// A block, or with `of` a further section of an open block of that kind.
    fn open(&mut self, kw: &'static str, of: Option<&str>, s: &str) -> Result<(), String> {
        match of {
            Some(of) if self.blocks.last().copied() != Some(of) => {
                return Err(format!("{kw} without {of}"));
            }
            Some(_) => {}
            None if self.blocks.len() == MAX_DEEP => {
                return Err(format!("blocks go up to {MAX_DEEP} deep"));
            }
            None => self.blocks.push(kw),
        }
        self.deepest = self.deepest.max(self.blocks.len());
        self.acts.push(Act::Open {
            title: words(&format!("{kw} {s}"))?.replace('\n', " "),
            next: of.is_some(),
        });
        Ok(())
    }

    fn say(&mut self, line: &str) -> Result<(), String> {
        let not = || {
            format!(
                "not read: {}. A message is A->>B: text, with ->>, -->>, ->, -->, <<->> or \
                 <<-->> (a cross -x or an open head -) is not drawn); an id is one word: \
                 participant W as Web App",
                clip(line)
            )
        };
        let (ends, text) = line.split_once(':').ok_or_else(not)?;
        let (a, rest) = split_id(ends.trim_end());
        let rest = rest.trim_start();
        let arrow = ARROWS.iter().find(|w| rest.starts_with(w.0));
        let Some(&(op, heads, dotted)) = arrow.filter(|_| !a.is_empty()) else {
            return Err(not());
        };
        let rest = rest[op.len()..].trim_start();
        let (turn, rest) = match rest.strip_prefix(['+', '-']) {
            Some(b) => (Some(rest.starts_with('+')), b.trim_start()),
            None => (None, rest),
        };
        let (b, more) = split_id(rest);
        if b.is_empty() || !more.is_empty() {
            return Err(not());
        }
        let (a, b) = (self.part(a)?, self.part(b)?);
        self.acts.push(Act::Say {
            a,
            b,
            heads,
            dotted,
            text: words(text)?,
        });
        // `+` starts the one who is told, `-` ends the one who tells
        match turn {
            Some(true) => self.turn(b, true),
            Some(false) => self.turn(a, false),
            None => Ok(()),
        }
    }
}

/// How many rows a text takes where a row holds `per` characters.
fn rows(text: &str, per: usize) -> usize {
    let per = per.max(1);
    wrap(text, per)
        .lines()
        .map(|l| l.chars().count().div_ceil(per).max(1))
        .sum()
}

/// The longest line of a text, in characters.
fn longest(text: &str) -> f64 {
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f64
}

/// The size of a box for its text; `room`: how much more it needs than a rectangle.
fn size(text: &str, room: f64, widest: f64) -> (f64, f64) {
    let one = CHAR_W * room;
    let w = (longest(text) * one + 0.04).clamp(0.1, widest);
    let n = rows(text, ((w - 0.04) / one + 0.01) as usize);
    (w, n as f64 * LINE_H * room.max(1.1) + 0.03)
}

fn note_size(text: &str) -> (f64, f64) {
    size(text, 1.0, 0.24)
}

fn r(x: f64) -> f64 {
    (x * 10000.0).round() / 10000.0
}

/// A box, or a line from the first point to the second.
fn item(id: &str, c: &str, p: [f64; 4], mut sh: Value) -> Value {
    sh["rf"] = json!(id);
    let p = p.map(r);
    json!({"t":"s","id":id,"c":c,"w":LINE_W,"pts":[p[0],p[1],0.5,p[2],p[3],0.5],"sh":sh})
}

/// Where everything is, from the corner of the diagram.
struct Plan {
    /// The lifelines.
    xs: Vec<f64>,
    heads: Vec<f64>,
    /// The height of the heads.
    tall: f64,
    /// The top and the bottom of each step.
    spots: Vec<(f64, f64)>,
    /// How many blocks each section is inside of.
    deep: Vec<usize>,
    wide: f64,
    high: f64,
}

impl Diagram {
    fn plan(&self) -> Plan {
        let n = self.who.len();
        let sizes: Vec<(f64, f64)> = self
            .who
            .iter()
            .map(|w| size(&w.text, if w.actor { 1.5 } else { 1.0 }, 0.24))
            .collect();
        let tall = sizes.iter().map(|s| s.1).fold(0.0, f64::max);

        // how far apart two lifelines have to be, and how far things reach past the outer ones
        let mut need: Vec<(usize, usize, f64)> = (1..n)
            .map(|k| {
                let heads = (sizes[k - 1].0 + sizes[k].0) / 2.0 + 0.03;
                (k - 1, k, heads.max(EDGE_WIDTH))
            })
            .collect();
        let mut beside: Vec<(usize, i8, f64)> =
            vec![(0, -1, sizes[0].0 / 2.0), (n - 1, 1, sizes[n - 1].0 / 2.0)];
        for act in &self.acts {
            match act {
                Act::Say { a, b, text, .. } if a == b => {
                    let w = (longest(text) * WORD_W).min(EDGE_WIDTH);
                    beside.push((*a, 1, LOOP_W + w + 0.03));
                }
                Act::Say { a, b, text, .. } => {
                    let w = (longest(text) * WORD_W).min(0.3);
                    need.push((*a.min(b), *a.max(b), w + 0.04));
                }
                Act::Note { a, b, side, text } => {
                    let w = note_size(text).0;
                    if *side != 0 {
                        beside.push((*a, *side, NOTE_OFF + w + 0.02));
                    } else if a == b {
                        beside.push((*a, -1, w / 2.0 + 0.02));
                        beside.push((*a, 1, w / 2.0 + 0.02));
                    } else {
                        need.push((*a, *b, w - 0.06));
                        beside.push((*a, -1, 0.05));
                        beside.push((*b, 1, 0.05));
                    }
                }
                _ => {}
            }
        }
        let (mut left, mut right) = (0.0f64, 0.0f64);
        for (p, side, w) in beside {
            match side {
                1 if p + 1 < n => need.push((p, p + 1, w)),
                1 => right = right.max(w),
                _ if p > 0 => need.push((p - 1, p, w)),
                _ => left = left.max(w),
            }
        }
        // near ones first: what they need is a start for the ones further apart
        need.sort_by_key(|s| s.1 - s.0);
        let mut gaps = vec![0.0f64; n - 1];
        for (a, b, w) in need {
            let short = w - gaps[a..b].iter().sum::<f64>();
            if short > 0.0 {
                for g in &mut gaps[a..b] {
                    *g += short / (b - a) as f64;
                }
            }
        }
        let margin = match self.deepest {
            0 => 0.0,
            d => d as f64 * INSET + 0.008,
        };
        let mut xs = vec![margin + left];
        for g in &gaps {
            xs.push(xs[xs.len() - 1] + g);
        }
        let wide = xs[n - 1] + right + margin;

        let mut spots = vec![(0.0f64, 0.0f64); self.acts.len()];
        let mut deep = vec![0; self.acts.len()];
        let mut bars: Vec<Option<usize>> = vec![None; n];
        let mut open: Vec<usize> = Vec::new();
        // the lowest point that is taken
        let mut y = tall;
        for (k, act) in self.acts.iter().enumerate() {
            match act {
                Act::Say { a, b, text, .. } if a == b => {
                    let n = rows(text, (EDGE_WIDTH / WORD_W) as usize);
                    let top = y + 0.022;
                    y = top + (n as f64 * WORD_H + 0.006).max(0.03);
                    spots[k] = (top, y);
                }
                Act::Say { a, b, text, .. } => {
                    let run = ((xs[*a] - xs[*b]).abs() - 0.02).clamp(EDGE_WIDTH, 0.6);
                    y += 0.022 + rows(text, (run / WORD_W) as usize) as f64 * WORD_H;
                    spots[k] = (y, y);
                }
                Act::Note { text, .. } => {
                    let top = y + 0.014;
                    y = top + note_size(text).1;
                    spots[k] = (top, y);
                }
                Act::On(p) => {
                    y += 0.006;
                    spots[k].0 = y;
                    bars[*p] = Some(k);
                }
                Act::Off(p) => {
                    if let Some(bar) = bars[*p].take() {
                        y = (y + 0.006).max(spots[bar].0 + 0.02);
                        spots[bar].1 = y;
                    }
                }
                Act::Open { title, next } => {
                    y += 0.016;
                    if *next {
                        if let Some(before) = open.pop() {
                            spots[before].1 = y;
                        }
                    }
                    spots[k].0 = y;
                    deep[k] = open.len();
                    open.push(k);
                    let room = wide - 2.0 * INSET * deep[k] as f64 - 0.02;
                    y += rows(title, (room / CHAR_W) as usize) as f64 * LINE_H + 0.006;
                }
                Act::Shut => {
                    y += 0.016;
                    if let Some(section) = open.pop() {
                        spots[section].1 = y;
                    }
                }
            }
        }
        Plan {
            xs,
            heads: sizes.into_iter().map(|s| s.0).collect(),
            tall,
            spots,
            deep,
            wide,
            high: y + 0.03,
        }
    }

    fn lay(&self, given: &Value, nonce: &str) -> Result<Laid, String> {
        let p = self.plan();
        // from the usual corner, or as far left and up of it as the diagram needs
        let from = |k: &str, size: f64, end: f64| {
            let asked = given.pointer(&format!("/origin/{k}"));
            asked
                .and_then(Value::as_f64)
                .unwrap_or_else(|| (end - 0.002 - size).min(0.05))
        };
        let (ox, oy) = (from("x", p.wide, PAGE_X.1), from("y", p.high, PAGE_Y.1));
        if ox < PAGE_X.0 || oy < PAGE_Y.0 || ox + p.wide > PAGE_X.1 || oy + p.high > PAGE_Y.1 {
            return Err(format!(
                "the diagram does not fit: it needs {:.2} across and {:.2} down, the whole page \
                 has {:.2} and {:.2} (less from an origin of your own); split it in two or \
                 shorten its texts",
                p.wide,
                p.high,
                PAGE_X.1 - PAGE_X.0,
                PAGE_Y.1 - PAGE_Y.0
            ));
        }

        let mut frames: Vec<Value> = Vec::new();
        let mut k = 0usize;
        let mut id = || {
            k += 1;
            format!("{SEQ}{nonce}{k}")
        };
        for ((act, spot), deep) in self.acts.iter().zip(&p.spots).zip(&p.deep) {
            if let Act::Open { title, .. } = act {
                let i = id();
                let inset = INSET * *deep as f64;
                let at = [ox + inset, oy + spot.0, ox + p.wide - inset, oy + spot.1];
                let sh = json!({"k":"frame","n":i,"f":false,"l":title});
                frames.push(item(&i, INK, at, sh));
            }
        }
        for (q, w) in self.who.iter().enumerate() {
            let (x, half) = (ox + p.xs[q], p.heads[q] / 2.0);
            let kind = if w.actor { "ellipse" } else { "rect" };
            let sh = json!({"k":kind,"n":w.id,"f":false,"l":w.text,"g":[self.life(q)]});
            let at = [x - half, oy, x + half, oy + p.tall];
            frames.push(item(&id(), INK, at, sh));
        }
        // the lifelines, as they are after rounding: the messages end on them
        let lines: Vec<(f64, f64, f64, f64)> =
            p.xs.iter()
                .map(|x| {
                    let x = ox + x;
                    (r(x - 0.002), r(oy + p.tall), r(x + 0.002), r(oy + p.high))
                })
                .collect();
        for (q, l) in lines.iter().enumerate() {
            let life = self.life(q);
            let sh = json!({"k":"rect","n":life,"f":true,"fc":GREY,"g":[life]});
            frames.push(item(&id(), GREY, [l.0, l.1, l.2, l.3], sh));
        }
        for (act, spot) in self.acts.iter().zip(&p.spots) {
            if let Act::On(q) = act {
                let (i, x) = (id(), ox + p.xs[*q]);
                let sh = json!({"k":"rect","n":format!("{BAR}{i}"),"f":true,"fc":BAR_FILL,
                    "g":[self.life(*q)]});
                let at = [x - 0.006, oy + spot.0, x + 0.006, oy + spot.1];
                frames.push(item(&i, GREY, at, sh));
            }
        }
        for (act, spot) in self.acts.iter().zip(&p.spots) {
            if let Act::Note { a, b, side, text } = act {
                let i = id();
                let (xa, xb, w) = (ox + p.xs[*a], ox + p.xs[*b], note_size(text).0);
                let (x0, x1) = match side {
                    1 => (xa + NOTE_OFF, xa + NOTE_OFF + w),
                    -1 => (xa - NOTE_OFF - w, xa - NOTE_OFF),
                    _ if a == b => (xa - w / 2.0, xa + w / 2.0),
                    _ => (xa - 0.03, xb + 0.03),
                };
                let sh = json!({"k":"rect","n":i,"f":true,"fc":NOTE_FILL,"l":text});
                frames.push(item(&i, GREY, [x0, oy + spot.0, x1, oy + spot.1], sh));
            }
        }
        let mut edges: Vec<Value> = Vec::new();
        let mut wanted: Vec<(usize, &str, (f64, f64))> = Vec::new();
        for (act, spot) in self.acts.iter().zip(&p.spots) {
            let Act::Say {
                a,
                b,
                heads,
                dotted,
                text,
            } = act
            else {
                continue;
            };
            let i = id();
            // `t` runs down the right side of a lifeline (side 1) and up its left side (3)
            let end = |q: usize, side: u8, y: f64| {
                let l = lines[q];
                let t = r((oy + y - l.1) / (l.3 - l.1));
                let t = if side == 1 { t } else { r(1.0 - t) };
                (
                    anchor_t("rect", l, side, t),
                    json!({"n":self.life(q),"s":side,"t":t,"p":2}),
                )
            };
            let mut sh = json!({"k":"line","h":heads});
            if !text.is_empty() {
                sh["l"] = json!(text);
                wanted.push(if a == b {
                    (frames.len(), "right", (1.0, 0.0))
                } else {
                    (frames.len(), "above", (0.0, -1.0))
                });
            }
            if *dotted {
                sh["d"] = json!("dot");
            }
            let (sa, sb) = if b < a { (3, 1) } else { (1, 3) };
            let (from, ea) = end(*a, sa, spot.0);
            sh["a"] = ea;
            let to = if a == b {
                // a line cannot end on the shape it starts from, so this end is free
                let (x, y) = (from.0, r(oy + spot.1));
                let out = r(x + LOOP_W);
                sh["w"] = json!([[out, r(from.1)], [out, y]]);
                (x, y)
            } else {
                let (to, eb) = end(*b, sb, spot.1);
                sh["b"] = eb;
                to
            };
            let (na, nb) = (&self.who[*a].id, &self.who[*b].id);
            edges.push(json!({"from":na,"to":nb,"id":i,"name":null}));
            frames.push(item(&i, INK, [from.0, from.1, to.0, to.1], sh));
        }
        let mut notes = place_labels(&mut frames, &wanted);
        if self.directives > 0 {
            notes.push("a %%{...}%% directive was passed over: the board has its own look".into());
        }
        let lives = (0..self.who.len()).map(|q| self.life(q));
        Ok(Laid {
            nodes: self.who.iter().map(|w| w.id.clone()).chain(lives).collect(),
            frames,
            edges,
            notes,
        })
    }

    /// The name of a participant's lifeline.
    fn life(&self, q: usize) -> String {
        format!("{LIFE}{}", self.who[q].id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{draw as import, statements};
    use wb_page::mermaid::export;
    use wb_page::proto::Item;

    const NONCE: &str = "0123456789ab";
    const SIGN_IN: &str = include_str!("../../docs/examples/sign-in.mmd");
    /// Every form there is, as the export writes it.
    const EVERY: &str = "\
sequenceDiagram
  actor U as A person
  participant web-app as Web app
  participant db as Main store<br/>(two copies)
  participant idle
  U->>web-app: open #quot;home#quot;
  activate web-app
  web-app->>db: read
  activate db
  Note right of db: a cache<br/>in front
  db-->>web-app: rows #amp; counts
  deactivate db
  Note over web-app: sorts
  web-app->>web-app: render
  deactivate web-app
  alt known person
    web-app-->>U: page
    loop every minute
      U->web-app: ping
    end
  else not known
    web-app-->U: form
    Note left of U: tries twice
  end
  par
    U<<->>db: sync
  and
    U<<-->>db: watch
  and a third
    db->>U:
  end
  opt
    Note over U,db: all done
  end
";

    fn drawn(src: &str) -> Laid {
        import(src, &json!({}), NONCE, true).unwrap_or_else(|e| panic!("{e}\n{src}"))
    }

    fn refused(body: &str) -> String {
        let src = format!("sequenceDiagram\n{body}");
        let r = import(&src, &json!({}), NONCE, true);
        r.err().unwrap_or_else(|| panic!("taken: {src}"))
    }

    fn text(l: &Laid) -> String {
        let items: Vec<Item> = l
            .frames
            .iter()
            .map(|f| Item::from_value(f).expect("item"))
            .collect();
        export(&items)
    }

    /// What a source says, before anything has a place.
    fn said(src: &str) -> (Vec<Who>, Vec<Act>) {
        let d = read(&statements(src, false)).unwrap();
        (d.who, d.acts)
    }

    #[test]
    fn every_form_comes_back_as_it_was() {
        let l = drawn(EVERY);
        assert_eq!(text(&l), EVERY);
        assert!(l.notes.is_empty(), "{:?}", l.notes);
        assert_eq!(
            l.nodes,
            [
                "U",
                "web-app",
                "db",
                "idle",
                "seq_U",
                "seq_web-app",
                "seq_db",
                "seq_idle"
            ]
        );
        assert_eq!(l.edges.len(), 10);
        assert_eq!(l.edges[0]["from"], "U");
        assert_eq!(l.edges[0]["to"], "web-app");
    }

    #[test]
    fn the_example_says_the_same_after_the_round_trip() {
        let l = drawn(SIGN_IN);
        let out = text(&l);
        assert_eq!(said(&out), said(SIGN_IN));
        assert_eq!(drawn(&out).frames, l.frames);
        let of = |k: &str| l.frames.iter().filter(|f| f["sh"]["k"] == k).count();
        assert_eq!((of("line"), of("ellipse"), of("frame")), (20, 1, 3));
    }

    #[test]
    fn short_forms_are_written_out() {
        for (src, want) in [
            (
                "A->>+B: go\nB->>+C: on\nC-->>-B: ok\nB->>B: think",
                "  participant A\n  participant B\n  participant C\n  A->>B: go\n  activate B\n  \
                 B->>C: on\n  activate C\n  C-->>B: ok\n  deactivate C\n  B->>B: think\n  \
                 deactivate B\n",
            ),
            (
                "%% a comment\nPARTICIPANT A as One; Actor B\nA->>B: x#59; y; NOTE Over B,A: both\n\
                 Alt yes\nB ->> A : ok\nELSE no\nEnd",
                "  participant A as One\n  actor B\n  A->>B: x#59; y\n  Note over A,B: both\n  \
                 alt yes\n    B->>A: ok\n  else no\n  end\n",
            ),
        ] {
            let out = text(&drawn(&format!("sequenceDiagram\n{src}")));
            assert_eq!(out, format!("sequenceDiagram\n{want}"));
            assert_eq!(text(&drawn(&out)), out);
        }
    }

    #[test]
    fn what_is_not_drawn_is_refused_by_name_and_line() {
        for word in [
            "autonumber",
            "title Sign in",
            "box Purple A",
            "rect rgb(1,2,3)",
            "critical x",
            "option x",
            "break x",
            "create participant X",
            "destroy X",
            "link A: x @ y",
            "links A: {}",
            "properties A: {}",
            "details A: x",
            "accTitle: x",
            "accDescr: x",
        ] {
            let e = refused(&format!("A->>B: hi\n{word}"));
            let name = word.split([' ', ':']).next().unwrap();
            assert_eq!(
                e,
                format!("line 3: {name} is not drawn in a sequence diagram")
            );
        }
        for (body, want) in [
            ("", "mermaid: no participant in it"),
            ("end", "line 2: end without a block"),
            ("loop x\nelse y", "line 3: else without alt"),
            ("alt x\nand y", "line 3: and without par"),
            ("loop x\nA->>B: hi", "line 3: loop has no end"),
            ("activate A\nactivate A", "line 3: A is active already"),
            ("deactivate A", "line 2: A is not active here"),
            ("A->>-B: x", "line 2: A is not active here"),
            ("Note right of A:", "line 2: a note needs a text"),
            ("Note beside A: x", "line 2: write Note right of A"),
            ("Note right of A,B: x", "line 2: write Note right of A"),
            ("Note over A B: x", "line 2: not the id of one participant"),
            ("participant", "line 2: write participant A"),
            ("participant A B", "line 2: write participant A"),
            ("participant end", "line 2: end: not free as an id"),
            ("participant seq_a", "line 2: seq_a: not free as an id"),
            ("A -x B: hi", "line 2: not read: A -x B: hi."),
            ("A-)B: hi", "line 2: not read: A-)B: hi."),
            ("A->>B", "line 2: not read: A->>B."),
            ("A->>B C: hi", "line 2: not read: A->>B C: hi."),
            ("Web App->>B: hi", "line 2: not read: Web App->>B: hi."),
        ] {
            let e = refused(body);
            assert!(e.starts_with(want), "{body:?}: {e}");
        }
        let e = import("sequenceDiagram A->>B: x", &json!({}), NONCE, true);
        assert!(e.err().unwrap().starts_with("line 1: start a new line"));
        for k in ["align", "group_frames", "groups"] {
            let e = import(EVERY, &json!({k: true}), NONCE, true).err().unwrap();
            assert!(e.contains("for a flowchart"), "{e}");
        }
    }

    #[test]
    fn the_limits_hold() {
        let who = |n: usize| -> String { (0..n).map(|i| format!("participant p{i}\n")).collect() };
        assert!(refused(&who(MAX_WHO + 1)).starts_with("line 102: up to 100 participants"));
        assert!(refused(&who(MAX_WHO)).contains("does not fit"));
        let say = |n: usize| "A->>B: x\n".repeat(n);
        assert!(refused(&say(MAX_ACTS + 1)).starts_with("line 402: up to 400 messages"));
        assert!(refused(&say(60)).contains("does not fit"));
        // what does not fit from the usual corner goes up
        let l = drawn(&format!("sequenceDiagram\n{}", say(35)));
        assert!(l.frames[0]["pts"][1].as_f64().unwrap() < 0.0);
        assert!(crate::edit::check_bounds(&l.frames).is_ok());

        let deep = |n: usize| format!("{}A->>B: x\n{}", "loop x\n".repeat(n), "end\n".repeat(n));
        assert!(refused(&deep(MAX_DEEP + 1)).starts_with("line 10: blocks go up to 8 deep"));
        let id = "a".repeat(MAX_ID);
        assert!(refused(&format!("participant {id}a")).contains("up to 36 characters"));
        let long = "word ".repeat(MAX_LABEL_CHARS / 5);
        let word = "é".repeat(MAX_LABEL_CHARS);
        let (long, tall) = (long.trim(), vec!["x"; MAX_TEXT_LINES].join("<br/>"));
        for src in [
            deep(MAX_DEEP),
            format!("participant {id}"),
            format!(
                "participant A as {long}\nA->>B: {long}\nNote left of A: {long}\nA->>A: {long}"
            ),
            format!("actor A as {word}\nA->>B: {word}\nNote over A,B: {word}\nA->>A: {word}"),
            format!(
                "Note over A: {tall}\nA->>B: {tall}\nloop {}\nend",
                &long[..190]
            ),
        ] {
            let l = drawn(&format!("sequenceDiagram\n{src}"));
            assert!(crate::edit::check_bounds(&l.frames).is_ok(), "{src}");
            let out = text(&l);
            assert_eq!(drawn(&out).frames, l.frames, "{out}");
        }
        assert!(refused(&format!("A->>B: {word}é")).contains("a text has up to 200"));
        assert!(refused(&format!("A->>B: {tall}<br/>x")).contains("on 20 lines"));
        assert!(refused(&format!("loop {word}\nend")).contains("a text has up to 200"));
    }

    #[test]
    fn a_diagram_is_on_the_page_and_can_be_read() {
        for src in [EVERY, SIGN_IN] {
            let l = drawn(src);
            assert!(crate::edit::check_bounds(&l.frames).is_ok());
            let mut last = 0.0;
            for f in &l.frames {
                let (k, n) = (&f["sh"]["k"], f["sh"]["n"].as_str().unwrap_or(""));
                let thin = n.starts_with(LIFE) || n.starts_with(BAR);
                assert_eq!(is_seq_part(f), k == "line" || thin, "{f}");
                if k == "line" {
                    let y = |i: usize| f["pts"][i].as_f64().unwrap();
                    // each message is level, and lower than the one before it
                    let own = f["sh"]["b"].is_null();
                    assert!(own || (y(1) - y(4)).abs() < 2e-4, "{f}");
                    assert!(last == 0.0 || y(1) > last + 0.02, "{f}");
                    last = y(1);
                }
            }
            let boxes: Vec<[f64; 4]> = crate::lint::label_boxes(&l.frames).into_values().collect();
            for (i, a) in boxes.iter().enumerate() {
                for b in &boxes[..i] {
                    let apart = a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
                    assert!(apart, "{a:?} {b:?}");
                }
            }
        }
    }
}
