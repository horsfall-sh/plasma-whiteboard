//! Mermaid export (ADR 0006): the board as Mermaid text, for `wb_export` and "Save as Mermaid".
//!
//! A board is written as a sequence diagram when most of its boxes came from one, else as a
//! flowchart. What Mermaid has no form for (ink, free text, loose lines) is counted in one
//! comment line. The text is a pure function of the items: the same board gives the same bytes.
//! The importer (`relay/src/import.rs`, `relay/src/seq.rs`) shares the names below.

use crate::model::by_q;
use crate::proto::Item;
use crate::shape::{anchor_point, norm_box, Anchor, BoxKind, Dash, Heads, Shape, CYL_PREFIX};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

/// What the items of an imported diagram have at the start of their ref (`rf`), so that the
/// kind and the direction stay with the board through every edit: the tag, and the flowchart
/// direction it stands for (none for a sequence diagram).
pub const TAGS: &[(&str, &str)] = &[
    ("mtd", "TD"),
    ("mlr", "LR"),
    ("mbt", "BT"),
    ("mrl", "RL"),
    (SEQ, ""),
];
pub const SEQ: &str = "msq";
/// Node names in a sequence diagram: the lifeline of participant X is `seq_X`; an activation
/// bar is `act_` and an id.
pub const LIFE: &str = "seq_";
pub const BAR: &str = "act_";
/// A line at least this wide (board units) is a thick one, `==>`.
const THICK: f64 = 0.005;

/// Words Mermaid's flowchart reads as its own where a node id may stand.
const FLOW_WORDS: &[&str] = &[
    "end",
    "graph",
    "flowchart",
    "subgraph",
    "style",
    "class",
    "classDef",
    "linkStyle",
    "click",
    "call",
    "href",
    "direction",
    "default",
    "interpolate",
];
/// The same for a sequence diagram, in any mix of capitals.
const SEQ_WORDS: &[&str] = &[
    "end",
    "participant",
    "actor",
    "create",
    "destroy",
    "box",
    "loop",
    "rect",
    "opt",
    "alt",
    "else",
    "par",
    "and",
    "critical",
    "option",
    "break",
    "note",
    "over",
    "activate",
    "deactivate",
    "autonumber",
    "off",
    "title",
    "link",
    "links",
    "properties",
    "details",
    "sequencediagram",
];

/// The tag `rf` begins with: a tag, 12 hex digits and a number, as the importer makes them.
pub fn tag(rf: &str) -> Option<&'static str> {
    let (t, _) = TAGS.iter().find(|(t, _)| rf.starts_with(*t))?;
    let b = &rf.as_bytes()[t.len()..];
    let hex = |c: &u8| matches!(*c, b'0'..=b'9' | b'a'..=b'f');
    (b.len() > 12 && b[..12].iter().all(hex) && b[12..].iter().all(u8::is_ascii_digit))
        .then_some(*t)
}

/// Whether Mermaid takes `s` as an id, and reads it as nothing else: letters, digits and `_`,
/// with single dashes inside (in a sequence diagram none before an x, where `-x` is an arrow).
pub fn plain_id(s: &str, seq: bool) -> bool {
    let mut last = '-';
    for c in s.chars() {
        if !(c.is_ascii_alphanumeric() || c == '_' || (c == '-' && last != '-')) {
            return false;
        }
        last = c;
    }
    // a word of Mermaid's own is read as such up to the first dash
    let first = s.split('-').next().unwrap_or("");
    let own = if seq {
        SEQ_WORDS.contains(&first.to_ascii_lowercase().as_str())
            || s.contains("-x")
            || s.contains("-X")
    } else {
        FLOW_WORDS.contains(&first)
    };
    last != '-' && !own
}

/// Text as Mermaid takes it, inside quotes or after a colon: what could end the text or start
/// markup is an entity, a line break is `<br/>`, other control characters are left out.
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.trim().chars() {
        match c {
            '"' => o.push_str("#quot;"),
            '#' => o.push_str("#35;"),
            ';' => o.push_str("#59;"),
            '&' => o.push_str("#amp;"),
            '<' => o.push_str("#lt;"),
            '>' => o.push_str("#gt;"),
            '`' => o.push_str("#96;"),
            '\n' => o.push_str("<br/>"),
            '\t' => o.push(' '),
            c if c.is_control() => {}
            c => o.push(c),
        }
    }
    o
}

/// The same for a text that has one line only (an arrow's label, a frame's title).
fn esc_line(s: &str) -> String {
    esc(&s.replace('\n', " "))
}

/// What was left out, in the words of [`LEFT`].
const LEFT: [(&str, &str); 8] = [
    ("pen stroke", "pen strokes"),
    ("free text", "free texts"),
    (
        "line not joined to two shapes",
        "lines not joined to two shapes",
    ),
    ("shape", "shapes"),
    ("frame with no shape in it", "frames with no shape in them"),
    ("frame drawn inside another", "frames drawn inside another"),
    ("activation inside another", "activations inside another"),
    ("part of a sequence diagram", "parts of a sequence diagram"),
];
const INK: usize = 0;
const TEXT: usize = 1;
const LOOSE: usize = 2;
const SHAPE: usize = 3;
const EMPTY: usize = 4;
const NESTED: usize = 5;
const TWICE: usize = 6;
const OTHER: usize = 7;

type Left = [usize; LEFT.len()];

/// The comment line that says what was left out, or nothing.
fn said(left: &Left) -> String {
    let parts: Vec<String> = LEFT
        .iter()
        .zip(left)
        .filter(|(_, n)| **n > 0)
        .map(|((one, many), n)| format!("{n} {}", if *n == 1 { one } else { many }))
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!("  %% Left out, no Mermaid form: {}\n", parts.join(", "))
}

struct Bx<'a> {
    it: &'a Item,
    kind: BoxKind,
    name: &'a str,
    bb: [f64; 4],
}

struct Ln<'a> {
    it: &'a Item,
    h: Heads,
    a: Option<&'a Anchor>,
    b: Option<&'a Anchor>,
}

fn is_seq(it: &Item) -> bool {
    it.st.rf.as_deref().and_then(tag) == Some(SEQ)
}

impl<'a> Bx<'a> {
    fn mid(&self) -> (f64, f64) {
        (
            (self.bb[0] + self.bb[2]) / 2.0,
            (self.bb[1] + self.bb[3]) / 2.0,
        )
    }
    fn label(&self) -> &'a str {
        self.it.st.l.as_deref().unwrap_or("")
    }
    /// The participant this box is the lifeline of.
    fn life(&self) -> Option<&'a str> {
        let p = self.name.strip_prefix(LIFE)?;
        (is_seq(self.it) && self.kind != BoxKind::Frame).then_some(p)
    }
    fn is_bar(&self) -> bool {
        is_seq(self.it) && self.name.starts_with(BAR)
    }
}

/// The board as Mermaid text.
pub fn export(items: &[Item]) -> String {
    let mut its: Vec<&Item> = items.iter().filter(|i| i.eraser().is_none()).collect();
    its.sort_by(|a, b| by_q(a, b));
    let mut left: Left = [0; LEFT.len()];
    let mut boxes: Vec<Bx> = Vec::new();
    let mut lines: Vec<Ln> = Vec::new();
    for it in its {
        match &it.sh {
            Some(Shape::Box { kind, n, .. }) => match norm_box(&it.pts) {
                Some(bb) => boxes.push(Bx {
                    it,
                    kind: *kind,
                    name: n,
                    bb,
                }),
                None => left[SHAPE] += 1,
            },
            Some(Shape::Line { h, a, b, .. }) => lines.push(Ln {
                it,
                h: *h,
                a: a.as_ref(),
                b: b.as_ref(),
            }),
            None if it.is_text() => left[TEXT] += 1,
            None => left[INK] += 1,
        }
    }
    let from_seq = boxes.iter().filter(|b| is_seq(b.it)).count();
    if boxes.iter().any(|b| b.life().is_some()) && 2 * from_seq >= boxes.len() {
        sequence(&boxes, &lines, &mut left)
    } else {
        flowchart(&boxes, &lines, &mut left)
    }
}

/// An id for each name, all different: the name itself where Mermaid takes it and it is the
/// first of its kind, else a near one.
fn ids(names: &[&str], seq: bool) -> Vec<String> {
    let mut used: HashSet<String> = HashSet::new();
    // the last number each made-up id was given, so that many like names stay cheap
    let mut next: HashMap<String, usize> = HashMap::new();
    let own: Vec<bool> = names
        .iter()
        .map(|n| plain_id(n, seq) && !n.starts_with(CYL_PREFIX) && used.insert((*n).to_string()))
        .collect();
    names
        .iter()
        .zip(own)
        .map(|(n, own)| {
            if own {
                return (*n).to_string();
            }
            let mut base: String = n
                .trim_start_matches(CYL_PREFIX)
                .chars()
                .take(34)
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            if !plain_id(&base, seq) {
                base = format!("n_{base}");
            }
            let k = next.entry(base.clone()).or_insert(1);
            let mut id = base.clone();
            while !used.insert(id.clone()) {
                *k += 1;
                id = format!("{base}_{k}");
            }
            id
        })
        .collect()
}

fn holds(f: &[f64; 4], p: (f64, f64)) -> bool {
    f[0] <= p.0 && p.0 <= f[2] && f[1] <= p.1 && p.1 <= f[3]
}

fn flowchart(boxes: &[Bx], lines: &[Ln], left: &mut Left) -> String {
    let all: Vec<&Bx> = boxes.iter().filter(|b| !is_seq(b.it)).collect();
    left[OTHER] += boxes.len() - all.len();
    let names: Vec<&str> = all.iter().map(|b| b.name).collect();
    let ids = ids(&names, false);
    let is_frame = |i: usize| all[i].kind == BoxKind::Frame;
    let area = |i: usize| (all[i].bb[2] - all[i].bb[0]) * (all[i].bb[3] - all[i].bb[1]);
    // the frame a box is in: the one of its own group if there is one, else the smallest
    let inside = |i: usize| -> Option<usize> {
        let mine = |f: usize| {
            let g = all[f].it.st.g.last();
            g.is_some_and(|g| all[i].it.st.g.contains(g))
        };
        (0..all.len())
            .filter(|&f| f != i && is_frame(f) && holds(&all[f].bb, all[i].mid()))
            .min_by(|&f, &g| {
                mine(g)
                    .cmp(&mine(f))
                    .then(area(f).total_cmp(&area(g)))
                    .then(f.cmp(&g))
            })
    };
    let home: Vec<Option<usize>> = (0..all.len())
        .map(|i| if is_frame(i) { None } else { inside(i) })
        .collect();
    for f in (0..all.len()).filter(|&f| is_frame(f)) {
        if !home.contains(&Some(f)) {
            left[EMPTY] += 1;
        } else if (0..all.len()).any(|g| {
            let (a, b) = (&all[f].bb, &all[g].bb);
            is_frame(g) && area(g) > area(f) && holds(b, (a[0], a[1])) && holds(b, (a[2], a[3]))
        }) {
            left[NESTED] += 1;
        }
    }
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (i, b) in all.iter().enumerate() {
        at.entry(b.name).or_insert(i);
    }
    let node = |e: Option<&Anchor>| {
        let i = *at.get(e?.n.as_str())?;
        (!is_frame(i)).then_some(i)
    };
    let mut edges: Vec<(usize, usize, &Ln)> = Vec::new();
    for l in lines {
        if is_seq(l.it) {
            left[OTHER] += 1;
            continue;
        }
        match (node(l.a), node(l.b)) {
            (Some(a), Some(b)) if a != b => edges.push((a, b, l)),
            _ => left[LOOSE] += 1,
        }
    }
    // the direction the diagram came with, else the way most of its arrows run
    let kept = boxes
        .iter()
        .filter_map(|b| b.it.st.rf.as_deref().and_then(tag))
        .find(|t| *t != SEQ)
        .and_then(|t| TAGS.iter().find(|x| x.0 == t));
    let level = edges
        .iter()
        .filter(|(a, b, _)| {
            let (p, q) = (all[*a].mid(), all[*b].mid());
            (q.0 - p.0).abs() > (q.1 - p.1).abs()
        })
        .count();
    let dir = match kept {
        Some(t) => t.1,
        None if 2 * level > edges.len() => "LR",
        None => "TD",
    };

    let mut o = format!("flowchart {dir}\n{}", said(left));
    let mut done: HashSet<usize> = HashSet::new();
    for i in (0..all.len()).filter(|&i| !is_frame(i)) {
        let Some(f) = home[i] else {
            let _ = writeln!(o, "  {}", node_line(&ids[i], all[i]));
            continue;
        };
        if !done.insert(f) {
            continue;
        }
        let title = esc_line(all[f].label());
        let title = if title.is_empty() { &ids[f] } else { &title };
        let _ = writeln!(o, "  subgraph {}[\"{title}\"]", ids[f]);
        for k in (i..all.len()).filter(|&k| home[k] == Some(f)) {
            let _ = writeln!(o, "    {}", node_line(&ids[k], all[k]));
        }
        o.push_str("  end\n");
    }
    for (a, b, l) in edges {
        let (a, b) = if l.h == Heads::Start { (b, a) } else { (a, b) };
        let (dotted, thick) = (l.it.st.d != Dash::Solid, l.it.w >= THICK);
        let op = match (l.h, dotted, thick) {
            (Heads::None, true, _) => "-.-",
            (Heads::None, _, true) => "===",
            (Heads::None, ..) => "---",
            (Heads::Both, true, _) => "<-.->",
            (Heads::Both, _, true) => "<==>",
            (Heads::Both, ..) => "<-->",
            (_, true, _) => "-.->",
            (_, _, true) => "==>",
            _ => "-->",
        };
        let label = esc_line(l.it.st.l.as_deref().unwrap_or(""));
        let label = if label.is_empty() {
            label
        } else {
            format!("|\"{label}\"|")
        };
        let _ = writeln!(o, "  {} {op}{label} {}", ids[a], ids[b]);
    }
    o
}

/// One node with its shape and its text (a blank for none, else Mermaid shows the id).
fn node_line(id: &str, b: &Bx) -> String {
    let t = esc(b.label());
    let t = if t.is_empty() { " " } else { &t };
    match b.kind {
        BoxKind::Rect if b.it.st.rr.is_some_and(|r| r > 0.0) => format!("{id}(\"{t}\")"),
        BoxKind::Rect | BoxKind::Frame => format!("{id}[\"{t}\"]"),
        BoxKind::Ellipse => format!("{id}([\"{t}\"])"),
        BoxKind::Cyl => format!("{id}[(\"{t}\")]"),
        BoxKind::Diamond => format!("{id}{{\"{t}\"}}"),
        BoxKind::Hex => format!("{id}{{{{\"{t}\"}}}}"),
        BoxKind::Para => format!("{id}[/\"{t}\"/]"),
        BoxKind::Tri => format!("{id}@{{ shape: tri, label: \"{t}\" }}"),
        BoxKind::Doc => format!("{id}@{{ shape: doc, label: \"{t}\" }}"),
    }
}

/// The block a frame of a sequence diagram stands for: the first word of its title, and the
/// rest. An `else` or an `and` is a further section of the block before it.
fn block(title: &str) -> Option<(&'static str, String)> {
    let title = title.trim();
    let word = title.split_whitespace().next()?;
    let kw = ["alt", "else", "opt", "loop", "par", "and"]
        .into_iter()
        .find(|k| k.eq_ignore_ascii_case(word))?;
    Some((kw, esc_line(&title[word.len()..])))
}

/// What happens in a sequence diagram, at one height on the board.
enum Step {
    Line(String),
    Off(usize, usize),
    Shut(usize),
    Open(usize),
    On(usize, usize),
}

/// The indent of a sequence diagram stops growing here: the importer takes blocks 8 deep, and a
/// board may hold thousands of frames inside each other, which would square the size of the text.
const MAX_INDENT: usize = 9;

fn sequence(boxes: &[Bx], lines: &[Ln], left: &mut Left) -> String {
    // the participants, left to right: (id on the board, lifeline)
    let mut who: Vec<(&str, usize)> = boxes
        .iter()
        .enumerate()
        .filter_map(|(i, b)| Some((b.life()?, i)))
        .collect();
    who.sort_by(|a, b| boxes[a.1].mid().0.total_cmp(&boxes[b.1].mid().0));
    let xs: Vec<f64> = who.iter().map(|w| boxes[w.1].mid().0).collect();
    let names: Vec<&str> = who.iter().map(|w| w.0).collect();
    let ids = ids(&names, true);
    let near = |x: f64| {
        (0..xs.len())
            .min_by(|&i, &j| (xs[i] - x).abs().total_cmp(&(xs[j] - x).abs()))
            .unwrap_or(0)
    };
    // every box by name, and the participant each lifeline, head and bar belongs to
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (i, b) in boxes.iter().enumerate() {
        at.entry(b.name).or_insert(i);
    }
    let mut part: HashMap<usize, usize> = HashMap::new();
    let mut heads: Vec<Option<usize>> = Vec::new();
    for (p, (name, life)) in who.iter().enumerate() {
        part.insert(*life, p);
        let head = at
            .get(name)
            .copied()
            .filter(|&h| boxes[h].kind != BoxKind::Frame && !part.contains_key(&h));
        if let Some(h) = head {
            part.insert(h, p);
        }
        heads.push(head);
    }
    for (i, b) in boxes.iter().enumerate().filter(|(_, b)| b.is_bar()) {
        part.entry(i).or_insert_with(|| near(b.mid().0));
    }

    let mut steps: Vec<(f64, usize, usize, Step)> = Vec::new();
    // messages: a line between two participants, or from one back to itself
    let end = |e: Option<&Anchor>| {
        let i = *at.get(e?.n.as_str())?;
        part.get(&i).copied()
    };
    let height = |e: Option<&Anchor>, l: &Ln, k: usize| {
        let i = e.and_then(|e| at.get(e.n.as_str()));
        match (e, i) {
            (Some(e), Some(&i)) => anchor_point(boxes[i].kind, &boxes[i].bb, e.s, e.t).1,
            _ => l.it.pts.get(k).copied().unwrap_or(0.0),
        }
    };
    let mut joined: HashSet<&str> = HashSet::new();
    for l in lines {
        joined.extend([l.a, l.b].into_iter().flatten().map(|e| e.n.as_str()));
        let (ya, yb) = (height(l.a, l, 1), height(l.b, l, 4));
        let (a, b, y) = match (end(l.a), end(l.b)) {
            (Some(a), Some(b)) if a != b => (a, b, (ya + yb) / 2.0),
            (Some(a), Some(b)) => (a, b, ya),
            (Some(a), None) if is_seq(l.it) && l.b.is_none() => (a, a, ya),
            (None, Some(b)) if is_seq(l.it) && l.a.is_none() => (b, b, yb),
            _ => {
                left[LOOSE] += 1;
                continue;
            }
        };
        let (a, b) = if l.h == Heads::Start { (b, a) } else { (a, b) };
        let op = match (l.h, l.it.st.d != Dash::Solid) {
            (Heads::None, false) => "->",
            (Heads::None, true) => "-->",
            (Heads::Both, false) => "<<->>",
            (Heads::Both, true) => "<<-->>",
            (_, false) => "->>",
            (_, true) => "-->>",
        };
        let t = esc(l.it.st.l.as_deref().unwrap_or(""));
        let t = format!("{}{op}{}: {t}", ids[a], ids[b]);
        steps.push((y, 0, steps.len(), Step::Line(t.trim_end().to_string())));
    }
    // blocks, notes and activations
    let mut frames: Vec<(usize, &'static str, String)> = Vec::new();
    for (i, b) in boxes.iter().enumerate() {
        if b.kind == BoxKind::Frame {
            match block(b.label()) {
                Some((kw, t)) if b.bb[3] > b.bb[1] => frames.push((i, kw, t)),
                _ => left[SHAPE] += 1,
            }
        } else if b.is_bar() {
            // one squashed flat would end before it begins, and hold its participant for good
            if b.bb[3] <= b.bb[1] {
                left[SHAPE] += 1;
                continue;
            }
            let p = part.get(&i).copied().unwrap_or(0);
            steps.push((b.bb[1], 4, p, Step::On(p, i)));
            steps.push((b.bb[3], 1, p, Step::Off(p, i)));
        } else if !part.contains_key(&i) {
            let t = esc(b.label());
            if t.is_empty() || (joined.contains(b.name) && !is_seq(b.it)) {
                left[SHAPE] += 1;
                continue;
            }
            let over: Vec<usize> = (0..xs.len())
                .filter(|&p| b.bb[0] < xs[p] && xs[p] < b.bb[2])
                .collect();
            let place = match (over.first(), over.last()) {
                (Some(&p), Some(&q)) if p != q => format!("over {},{}", ids[p], ids[q]),
                (Some(&p), _) => format!("over {}", ids[p]),
                _ => {
                    let off = |p: usize| (b.bb[0] - xs[p]).max(xs[p] - b.bb[2]);
                    let p = (0..xs.len())
                        .min_by(|&p, &q| off(p).total_cmp(&off(q)))
                        .unwrap_or(0);
                    let side = if xs[p] <= b.bb[0] { "right" } else { "left" };
                    format!("{side} of {}", ids[p])
                }
            };
            let t = format!("Note {place}: {t}");
            steps.push((b.mid().1, 0, steps.len(), Step::Line(t)));
        }
    }
    // frames, outer first; one that runs out of the frame it begins in ends with it
    frames.sort_by(|f, g| {
        let (a, b) = (&boxes[f.0].bb, &boxes[g.0].bb);
        a[1].total_cmp(&b[1]).then(b[3].total_cmp(&a[3]))
    });
    let mut open: Vec<f64> = Vec::new();
    for (f, (i, ..)) in frames.iter().enumerate() {
        let bb = &boxes[*i].bb;
        while open.last().is_some_and(|b| *b <= bb[1]) {
            open.pop();
        }
        let bottom = open.last().map_or(bb[3], |b| b.min(bb[3]));
        steps.push((bb[1], 3, open.len(), Step::Open(f)));
        open.push(bottom);
        steps.push((bottom, 2, usize::MAX - open.len(), Step::Shut(f)));
    }
    steps.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));

    let mut body = String::new();
    let mut deep = 1;
    // the bar each participant's activation comes from
    let mut on: HashMap<usize, usize> = HashMap::new();
    // whether step `i` ends a section and the next one goes on with the same block
    let goes_on = |i: usize| match (steps.get(i), steps.get(i + 1)) {
        (Some((.., Step::Shut(f))), Some((.., Step::Open(g)))) => matches!(
            (frames[*f].1, frames[*g].1),
            ("alt" | "else", "else") | ("par" | "and", "and")
        ),
        _ => false,
    };
    for (i, (.., step)) in steps.iter().enumerate() {
        let line = match step {
            Step::Line(t) => t.clone(),
            Step::On(p, bar) => {
                if on.contains_key(p) {
                    left[TWICE] += 1;
                    continue;
                }
                on.insert(*p, *bar);
                format!("activate {}", ids[*p])
            }
            Step::Off(p, bar) => {
                if on.get(p) != Some(bar) {
                    continue;
                }
                on.remove(p);
                format!("deactivate {}", ids[*p])
            }
            Step::Open(f) => {
                let (_, kw, t) = &frames[*f];
                let kw = match *kw {
                    kw if i > 0 && goes_on(i - 1) => kw,
                    "else" => "alt",
                    "and" => "par",
                    kw => kw,
                };
                let line = format!("{kw} {t}");
                let _ = writeln!(
                    body,
                    "{}{}",
                    "  ".repeat(deep.min(MAX_INDENT)),
                    line.trim_end()
                );
                deep += 1;
                continue;
            }
            Step::Shut(_) => {
                deep -= 1;
                if goes_on(i) {
                    continue;
                }
                "end".to_string()
            }
        };
        let _ = writeln!(body, "{}{line}", "  ".repeat(deep.min(MAX_INDENT)));
    }

    let mut o = format!("sequenceDiagram\n{}", said(left));
    for (p, id) in ids.iter().enumerate() {
        let head = heads[p].map(|h| &boxes[h]);
        let kind = match head {
            Some(h) if h.kind == BoxKind::Ellipse => "actor",
            _ => "participant",
        };
        let t = esc(head.map_or("", |h| h.label()));
        if t.is_empty() || t == *id {
            let _ = writeln!(o, "  {kind} {id}");
        } else {
            let _ = writeln!(o, "  {kind} {id} as {t}");
        }
    }
    o + &body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn items(v: Vec<Value>) -> Vec<Item> {
        v.iter()
            .map(|m| Item::from_value(m).expect("item"))
            .collect()
    }

    fn bx(id: &str, name: &str, k: &str, bb: [f64; 4], l: &str) -> Value {
        let mut sh = json!({"k": k, "n": name, "f": false, "rf": id});
        if !l.is_empty() {
            sh["l"] = json!(l);
        }
        json!({"id": id, "c": "#336699", "w": 0.003, "sh": sh,
               "pts": [bb[0], bb[1], 0.5, bb[2], bb[3], 0.5]})
    }

    fn line(id: &str, a: &str, b: &str, h: &str, l: &str) -> Value {
        let mut sh = json!({"k": "line", "h": h, "rf": id,
            "a": {"n": a, "s": 1, "t": 0.5}, "b": {"n": b, "s": 3, "t": 0.5}});
        if !l.is_empty() {
            sh["l"] = json!(l);
        }
        json!({"id": id, "c": "#222222", "w": 0.003, "pts": [0.0, 0.0, 0.5, 0.1, 0.1, 0.5], "sh": sh})
    }

    #[test]
    fn a_hand_made_board_is_a_flowchart_that_says_what_it_left_out() {
        let mut v = vec![
            bx("3", "cyl_db", "rect", [0.6, 0.1, 0.8, 0.2], "Store"),
            bx("1", "a", "rect", [0.1, 0.1, 0.3, 0.2], "Web"),
            bx("9", "f1", "frame", [0.05, 0.02, 0.35, 0.3], "Edge \"zone\""),
            bx("4", "end", "diamond", [0.1, 0.5, 0.3, 0.6], ""),
            bx("8", "f2", "frame", [0.05, 0.7, 0.35, 0.9], "Nothing"),
            line("5", "a", "cyl_db", "end", "reads\nand writes"),
            line("6", "end", "a", "start", ""),
            line("7", "a", "f2", "end", ""),
        ];
        v.push(
            json!({"id": "i1", "c": "#111111", "w": 0.004, "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]}),
        );
        v.push(
            json!({"id": "i2", "c": "#111111", "w": 0.004, "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]}),
        );
        v.push(
            json!({"id": "t1", "c": "#111111", "w": 0.02, "txt": "hello", "pts": [0.1, 0.9, 0.5]}),
        );
        let its = items(v);
        let got = export(&its);
        assert_eq!(
            got,
            "flowchart TD\n  \
             %% Left out, no Mermaid form: 2 pen strokes, 1 free text, \
             1 line not joined to two shapes, 1 frame with no shape in it\n  \
             db[(\"Store\")]\n  \
             subgraph f1[\"Edge #quot;zone#quot;\"]\n    a[\"Web\"]\n  end\n  \
             n_end{\" \"}\n  \
             a -->|\"reads and writes\"| db\n  \
             a --> n_end\n"
        );
        assert_eq!(got, export(&its), "the same board gives the same bytes");
        assert_eq!(export(&[]), "flowchart TD\n");
    }

    #[test]
    fn each_shape_and_each_line_has_its_form() {
        let at = |i: usize| [0.1 * i as f64, 0.1, 0.1 * i as f64 + 0.08, 0.2];
        let kinds = [
            ("rect", "x[\"T\"]"),
            ("ellipse", "x([\"T\"])"),
            ("cyl", "x[(\"T\")]"),
            ("diamond", "x{\"T\"}"),
            ("hex", "x{{\"T\"}}"),
            ("para", "x[/\"T\"/]"),
            ("tri", "x@{ shape: tri, label: \"T\" }"),
            ("doc", "x@{ shape: doc, label: \"T\" }"),
        ];
        for (k, want) in kinds {
            let got = export(&items(vec![bx("1", "x", k, at(0), "T")]));
            assert_eq!(got, format!("flowchart TD\n  {want}\n"), "{k}");
        }
        let mut round = bx("1", "x", "rect", at(0), "T");
        round["sh"]["rr"] = json!(0.25);
        assert_eq!(export(&items(vec![round])), "flowchart TD\n  x(\"T\")\n");

        for (h, d, w, want) in [
            ("end", None, 0.003, "a --> b"),
            ("none", None, 0.003, "a --- b"),
            ("both", None, 0.003, "a <--> b"),
            ("start", None, 0.003, "b --> a"),
            ("end", Some("dot"), 0.003, "a -.-> b"),
            ("none", Some("dash"), 0.003, "a -.- b"),
            ("both", Some("dash"), 0.006, "a <-.-> b"),
            ("end", None, 0.006, "a ==> b"),
            ("none", None, 0.006, "a === b"),
            ("both", None, 0.006, "a <==> b"),
        ] {
            let mut l = line("3", "a", "b", h, "");
            l["w"] = json!(w);
            if let Some(d) = d {
                l["sh"]["d"] = json!(d);
            }
            let got = export(&items(vec![
                bx("1", "a", "rect", at(0), "A"),
                bx("2", "b", "rect", at(3), "B"),
                l,
            ]));
            assert!(got.starts_with("flowchart LR\n"), "{got}");
            assert!(got.ends_with(&format!("  {want}\n")), "{got}");
        }
    }

    #[test]
    fn the_order_on_the_board_and_not_in_the_list_is_what_counts() {
        let mut v = vec![
            bx("1", "a", "rect", [0.1, 0.1, 0.2, 0.2], "A"),
            bx("2", "b", "rect", [0.1, 0.3, 0.2, 0.4], "B"),
            bx("3", "c", "rect", [0.1, 0.5, 0.2, 0.6], "C"),
        ];
        for (i, m) in v.iter_mut().enumerate() {
            m["q"] = json!(i + 1);
        }
        let want = export(&items(v.clone()));
        v.reverse();
        assert_eq!(export(&items(v.clone())), want);
        // an edited item has a later place of its own and keeps the old one in `z`
        v[2]["q"] = json!(9);
        v[2]["sh"]["z"] = json!(1);
        assert_eq!(export(&items(v)), want);
    }

    #[test]
    fn the_tag_holds_the_kind_and_the_direction() {
        assert_eq!(tag("mrl0123456789ab17"), Some("mrl"));
        assert_eq!(tag("msq0123456789ab1"), Some("msq"));
        for no in [
            "mrl",
            "mrl0123456789ab",
            "mrl0123456789abx",
            "mrl0123456789AB1",
            "d0123456789ab1",
            "mrlé123456789ab1",
        ] {
            assert_eq!(tag(no), None, "{no}");
        }
        let v = items(vec![bx(
            "mbt0123456789ab1",
            "a",
            "rect",
            [0.1, 0.1, 0.2, 0.2],
            "A",
        )]);
        assert!(export(&v).starts_with("flowchart BT\n"));
    }

    #[test]
    fn ids_are_plain_and_different() {
        for ok in ["a", "A_1", "web-app", "user-end", "End", "1"] {
            assert!(plain_id(ok, false), "{ok}");
        }
        for no in [
            "", "-a", "a-", "a--b", "a b", "end", "end-user", "style", "é", "a.b", "a\"b",
        ] {
            assert!(!plain_id(no, false), "{no}");
        }
        assert!(plain_id("note", false) && !plain_id("Note", true));
        assert_eq!(
            ids(
                &["end", "n_end", "a--b", "x", "x", "cyl_x", "", "<b>"],
                false
            ),
            ["n_end_2", "n_end", "a__b", "x", "x_2", "x_3", "n_", "_b_"]
        );
    }

    #[test]
    fn text_cannot_leave_its_quotes() {
        let t = esc(" a\"]; click x \"y\" <script>`&amp;\u{0}\u{1b}\r\n#quot;\t. ");
        assert_eq!(
            t,
            "a#quot;]#59; click x #quot;y#quot; #lt;script#gt;#96;#amp;amp#59;<br/>#35;quot#59; ."
        );
        assert!(!t.contains(['"', '\n', '`']));
    }

    /// A small sequence diagram as the importer draws one: lifelines from y 0.1 to 0.9.
    fn seq(extra: Vec<Value>) -> Vec<Value> {
        let r = |k: &str| format!("msq0123456789ab{k}");
        let mut v = Vec::new();
        for (i, (n, k, l)) in [("me", "ellipse", "A person"), ("api", "rect", "api")]
            .into_iter()
            .enumerate()
        {
            let x = 0.2 + 0.4 * i as f64;
            v.push(bx(
                &r(&format!("1{i}")),
                n,
                k,
                [x - 0.1, 0.0, x + 0.1, 0.1],
                l,
            ));
            let life = format!("{LIFE}{n}");
            v.push(bx(
                &r(&format!("2{i}")),
                &life,
                "rect",
                [x - 0.002, 0.1, x + 0.002, 0.9],
                "",
            ));
        }
        v.extend(extra);
        v
    }

    fn msg(k: &str, a: &str, b: &str, y: f64, l: &str) -> Value {
        let mut m = line(&format!("msq0123456789ab{k}"), a, b, "end", l);
        let t = (y - 0.1) / 0.8;
        m["sh"]["a"] = json!({"n": a, "s": 1, "t": t, "p": 2});
        m["sh"]["b"] = json!({"n": b, "s": 3, "t": 1.0 - t, "p": 2});
        m
    }

    #[test]
    fn a_sequence_is_read_from_the_heights() {
        let id = |k: &str| format!("msq0123456789ab{k}");
        let mut own = line(&id("33"), "seq_api", "x", "end", "check");
        own["sh"]["a"]["t"] = json!(0.5);
        own["sh"].as_object_mut().unwrap().remove("b");
        let mut back = msg("34", "seq_api", "seq_me", 0.7, "no; sorry");
        back["sh"]["a"]["s"] = json!(3);
        back["sh"]["a"]["t"] = json!(0.25);
        back["sh"]["b"]["s"] = json!(1);
        back["sh"]["b"]["t"] = json!(0.75);
        back["sh"]["d"] = json!("dot");
        let v = seq(vec![
            back,
            own,
            msg("31", "seq_me", "seq_api", 0.2, "hello"),
            bx(
                &id("40"),
                &id("40"),
                "frame",
                [0.0, 0.4, 0.9, 0.6],
                "alt fits",
            ),
            bx(
                &id("41"),
                &id("41"),
                "frame",
                [0.0, 0.6, 0.9, 0.8],
                "else too big",
            ),
            bx(
                &id("42"),
                &id("42"),
                "rect",
                [0.61, 0.25, 0.8, 0.35],
                "a note",
            ),
            bx(
                &id("43"),
                &id("43"),
                "rect",
                [0.15, 0.82, 0.65, 0.88],
                "both",
            ),
            bx(&id("44"), "act_1", "rect", [0.59, 0.21, 0.61, 0.71], ""),
        ]);
        let its = items(v);
        assert_eq!(
            export(&its),
            "sequenceDiagram\n  actor me as A person\n  participant api\n  \
             me->>api: hello\n  activate api\n  Note right of api: a note\n  \
             alt fits\n    api->>api: check\n  \
             else too big\n    api-->>me: no#59; sorry\n    deactivate api\n  end\n  \
             Note over me,api: both\n"
        );
    }

    #[test]
    fn a_bar_squashed_flat_does_not_drop_the_bars_after_it() {
        let id = |k: &str| format!("msq0123456789ab{k}");
        let v = seq(vec![
            bx(&id("44"), "act_1", "rect", [0.59, 0.2, 0.61, 0.2], ""),
            bx(&id("45"), "act_2", "rect", [0.59, 0.3, 0.61, 0.4], ""),
        ]);
        let said = export(&items(v));
        assert!(
            said.contains("\n  activate api\n  deactivate api\n"),
            "{said}"
        );
        assert_eq!(said.matches("deactivate api").count(), 1, "{said}");
    }

    #[test]
    fn a_sequence_someone_edited_still_closes_what_it_opens() {
        let id = |k: &str| format!("msq0123456789ab{k}");
        let v = seq(vec![
            // an `else` whose first section is gone, a frame that runs out of it, a frame
            // that is no block, a second bar inside the first, and a loose line
            bx(
                &id("40"),
                &id("40"),
                "frame",
                [0.0, 0.2, 0.9, 0.5],
                "else late",
            ),
            bx(
                &id("41"),
                &id("41"),
                "frame",
                [0.0, 0.3, 0.9, 0.6],
                "loop twice",
            ),
            bx("50", "f", "frame", [0.0, 0.7, 0.9, 0.8], "Backend"),
            bx(&id("44"), "act_1", "rect", [0.59, 0.2, 0.61, 0.7], ""),
            bx(&id("45"), "act_2", "rect", [0.59, 0.3, 0.61, 0.4], ""),
            line("60", "nobody", "seq_me", "end", ""),
        ]);
        assert_eq!(
            export(&items(v)),
            "sequenceDiagram\n  %% Left out, no Mermaid form: 1 line not joined to two shapes, \
             1 shape, 1 activation inside another\n  actor me as A person\n  participant api\n  \
             alt late\n    activate api\n    loop twice\n    end\n  end\n  deactivate api\n"
        );
    }

    #[test]
    fn frames_inside_each_other_do_not_square_the_text() {
        let n = 500;
        let mut v = vec![msg("31", "seq_me", "seq_api", 0.2, "hello")];
        for i in 0..n {
            let id = format!("msq0123456789ab{}", 4000 + i);
            let d = 0.0005 * f64::from(i);
            v.push(bx(
                &id,
                &id,
                "frame",
                [0.0, 0.25 + d, 0.9, 0.85 - d],
                "alt x",
            ));
        }
        let got = export(&items(seq(v)));
        assert_eq!(got.matches("alt x\n").count(), n as usize);
        let indent = |l: &str| l.len() - l.trim_start().len();
        assert_eq!(got.lines().map(indent).max(), Some(2 * MAX_INDENT));
        assert!(got.len() < 100 * n as usize, "{}", got.len());
    }

    #[test]
    fn the_smaller_of_two_diagrams_on_one_board_is_counted() {
        let mut v = seq(vec![msg("31", "seq_me", "seq_api", 0.2, "hello")]);
        for i in 0..9 {
            let x = 1.0 + 0.1 * f64::from(i);
            v.push(bx(
                &format!("n{i}"),
                &format!("n{i}"),
                "rect",
                [x, 0.0, x + 0.05, 0.1],
                "N",
            ));
        }
        let got = export(&items(v));
        assert!(got.starts_with("flowchart TD\n  %% Left out"), "{got}");
        assert!(got.contains(": 5 parts of a sequence diagram\n"), "{got}");
    }
}
