//! A-248 step 9, ADR 0006: import. Mermaid text becomes ordinary editable shapes and attached
//! arrows. A flowchart is turned into the same `{nodes, edges, direction}` arguments
//! `diagram::layout` takes; a sequence diagram is laid out in `seq`. Nothing is drawn as a
//! picture, and nothing in the text is ever run: it ends as labels.
//!
//! `docs/mermaid.md` lists what is read. Style lines are passed over; anything else that is not
//! on that list is refused by name with its line, never guessed at. The way back out is
//! `wb_page::mermaid`, which shares the ids and the tags with this file.

use crate::diagram::{layout, Laid, MAX_EDGES, MAX_NODES};
use crate::room::{invisible, MAX_LABEL_CHARS};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use wb_page::mermaid::{plain_id, TAGS};

/// The longest text taken, in bytes: a full board with long labels.
pub const MAX_SRC: usize = 64000;
const MAX_ID: usize = 40;

/// Lines that say how things look: the board's own look is used instead.
const STYLE: &[&str] = &["style", "classDef", "class", "linkStyle", "click"];

/// The bracket forms of a node, longest first: how each opens and closes, and the shape it is
/// (none: a shape the board does not have).
const FORMS: &[(&str, &str, &str)] = &[
    ("(((", ")))", ""),
    ("((", "))", "ellipse"),
    ("([", "])", "ellipse"),
    ("(", ")", "rrect"),
    ("[[", "]]", ""),
    ("[(", ")]", "cylinder"),
    ("[/", "/]", "parallelogram"),
    ("[\\", "\\]", ""),
    ("[", "]", "rect"),
    ("{{", "}}", "hexagon"),
    ("{", "}", "diamond"),
    (">", "]", ""),
];

/// The names `A@{ shape: … }` is read with, and the shape each is.
const NAMED: &[(&str, &str)] = &[
    ("rect", "rect"),
    ("rectangle", "rect"),
    ("process", "rect"),
    ("rounded", "rrect"),
    ("stadium", "ellipse"),
    ("circle", "ellipse"),
    ("cyl", "cylinder"),
    ("cylinder", "cylinder"),
    ("database", "cylinder"),
    ("diam", "diamond"),
    ("diamond", "diamond"),
    ("decision", "diamond"),
    ("hex", "hexagon"),
    ("hexagon", "hexagon"),
    ("lean-r", "parallelogram"),
    ("doc", "document"),
    ("document", "document"),
    ("tri", "tri"),
    ("triangle", "tri"),
];

const QUOTES: &str = "put the whole text in one pair of quotes, with #quot; for a quote inside";

/// The start of a text, for an error message.
pub(crate) fn clip(s: &str) -> String {
    s.chars().take(20).collect()
}

/// Mermaid text as laid-out board items. `given` is the tool's argument object, for what goes
/// with a diagram besides its text (`origin`, `align`, `group_frames`, `groups`).
pub fn draw(src: &str, given: &Value, nonce: &str, auto: bool) -> Result<Laid, String> {
    if src.len() > MAX_SRC {
        return Err(format!("mermaid: up to {MAX_SRC} bytes"));
    }
    let has = |k: &str| given.get(k).is_some_and(|v| !v.is_null());
    if has("nodes") || has("edges") || has("direction") {
        return Err("give mermaid, or nodes, edges and direction, not both".into());
    }
    let src = src.trim_start_matches('\u{feff}');
    let said = statements(src, true);
    let mut head = None;
    for &(n, line) in &said {
        let looks = comment(line).map_err(|e| format!("line {n}: {e}"))?;
        if looks.is_none() {
            head = Some((n, line));
            break;
        }
    }
    let (n, head) = head.ok_or("mermaid: empty")?;
    match head.split_whitespace().next().unwrap_or("") {
        "graph" | "flowchart" => {}
        "sequenceDiagram" => {
            return crate::seq::draw(&statements(src, false), given, nonce);
        }
        w => {
            return Err(format!(
                "line {n}: {}: start with flowchart, graph or sequenceDiagram, no other is read",
                clip(w)
            ));
        }
    }
    let Parsed {
        mut args,
        tag,
        notes,
    } = flow(&said)?;
    for k in ["origin", "align", "group_frames", "colours", "colors"]
        .into_iter()
        .filter(|k| has(k))
    {
        args.insert(k.into(), given[k].clone());
    }
    match given.get("groups") {
        None | Some(Value::Null) => {}
        Some(Value::Object(more)) => {
            if let Some(titles) = args.get_mut("groups").and_then(Value::as_object_mut) {
                titles.extend(more.clone());
            }
        }
        _ => return Err("groups: {group: frame title}".into()),
    }
    let mut laid = layout(&Value::Object(args), &format!("{tag}{nonce}"), auto)?;
    laid.notes.extend(notes);
    Ok(laid)
}

/// The source as statements, each with its line number: one a line, or more with `;` between.
/// In a flowchart (`flow`) a `;` inside a node's or a link's text belongs to the text.
pub(crate) fn statements(src: &str, flow: bool) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    for (k, line) in src.split('\n').enumerate() {
        let mut rest = line.trim();
        while !rest.is_empty() {
            let (one, more) = match semicolon(rest, flow) {
                Some(i) => (rest[..i].trim(), &rest[i + 1..]),
                None => (rest, ""),
            };
            if !one.is_empty() {
                out.push((k + 1, one));
            }
            rest = more.trim_start();
        }
    }
    out
}

/// Whether a statement is a comment (`Some`), and how many directives (`%%{init: ...}%%`, which
/// are about looks) are in it.
pub(crate) fn comment(s: &str) -> Result<Option<usize>, String> {
    if s.starts_with("%%{") {
        if !s.ends_with("}%%") {
            return Err("a %%{...}%% directive is read on one line only".into());
        }
        return Ok(Some(1));
    }
    Ok(s.starts_with("%%").then_some(0))
}

/// Where the statement at the start of `s` ends at a `;`: not one in a comment, a text or an
/// entity such as `#quot;`.
fn semicolon(s: &str, flow: bool) -> Option<usize> {
    if s.starts_with("%%") {
        return None;
    }
    let style = flow
        && STYLE.iter().any(|w| {
            s.strip_prefix(*w)
                .is_some_and(|r| r.starts_with(char::is_whitespace))
        });
    let (mut deep, mut quoted, mut piped, mut entity) = (0usize, false, false, false);
    for (i, c) in s.char_indices() {
        match c {
            ';' if deep == 0 && !(quoted || piped || entity) => return Some(i),
            '"' if flow => quoted = !quoted,
            _ if !flow || quoted => {}
            '|' if deep == 0 => piped = !piped,
            '[' | '(' | '{' if !piped => deep += 1,
            ']' | ')' | '}' if !piped => deep = deep.saturating_sub(1),
            _ => {}
        }
        entity =
            !style && (c == '#' || (c == '&' && !flow) || (entity && c.is_ascii_alphanumeric()));
    }
    None
}

/// A text as Mermaid shows it: `<br/>` is a line break, entities are the characters they
/// stand for, a control character is a blank, and what the board takes out of a text (an
/// invisible character) is left out. What is not an entity stays as it is.
pub(crate) fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let (put, used) = match c {
            '<' => line_break(rest).map(|n| ('\n', n)),
            '#' | '&' => entity(rest),
            _ => None,
        }
        .unwrap_or((if c.is_control() { ' ' } else { c }, c.len_utf8()));
        if !invisible(put) {
            out.push(put);
        }
        rest = &rest[used..];
    }
    out.trim().to_string()
}

/// How long the `<br>`, `<br/>` or `<br />` at the start of `s` is.
fn line_break(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if !b.get(1..3)?.eq_ignore_ascii_case(b"br") {
        return None;
    }
    let mut n = 3;
    while b.get(n) == Some(&b' ') {
        n += 1;
    }
    if b.get(n) == Some(&b'/') {
        n += 1;
    }
    (b.get(n) == Some(&b'>')).then_some(n + 1)
}

/// The character an entity at the start of `s` stands for (`#quot;`, `#35;`, `&amp;`, `&#x41;`)
/// and how long the entity is.
fn entity(s: &str) -> Option<(char, usize)> {
    let end = s.char_indices().take(10).find(|(_, c)| *c == ';')?.0;
    let body = &s[1..end];
    let c = match body {
        "quot" => '"',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let html = s.starts_with('&');
            let num = if html { body.strip_prefix('#')? } else { body };
            if !num.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) if html => u32::from_str_radix(hex, 16).ok()?,
                _ => num.parse().ok()?,
            };
            char::from_u32(code).filter(|c| !c.is_control())?
        }
    };
    Some((c, end + 1))
}

/// The id at the start of `s` and what follows it. A dash belongs to an id when it stands
/// alone between two letters or digits.
pub(crate) fn split_id(s: &str) -> (&str, &str) {
    let b = s.as_bytes();
    let word = |i: usize| {
        b.get(i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    };
    let mut n = 0;
    while word(n) || (n > 0 && b.get(n) == Some(&b'-') && word(n - 1) && word(n + 1)) {
        n += 1;
    }
    s.split_at(n)
}

fn check_id(id: &str) -> Result<(), String> {
    if id.len() > MAX_ID {
        return Err(format!(
            "{}...: an id has up to {MAX_ID} characters",
            clip(id)
        ));
    }
    if !plain_id(id, false) || id.starts_with("cyl_") {
        return Err(format!(
            "{id}: not free as an id (a word of Mermaid's or the board's own), take another"
        ));
    }
    Ok(())
}

/// Where `pat` first is in `s`, outside quotes.
fn outside(s: &str, pat: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && s[i..].starts_with(pat) {
            return Some(i);
        }
    }
    None
}

/// A text as the source has it, bare or in quotes.
fn text_of(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let Some(rest) = raw.strip_prefix('"') else {
        if raw.contains('"') {
            return Err(QUOTES.into());
        }
        return Ok(plain(raw));
    };
    match rest.split_once('"') {
        Some((t, "")) if t.starts_with('`') => Err("markdown text (\"`...`\") is not read".into()),
        Some((t, "")) => Ok(plain(t)),
        _ => Err(QUOTES.into()),
    }
}

/// A node's text and shape, where `s` starts with a bracket, and what follows.
fn shaped(s: &str) -> Result<Option<(String, &'static str, &str)>, String> {
    let Some(&(open, close, kind)) = FORMS.iter().find(|f| s.starts_with(f.0)) else {
        return Ok(None);
    };
    let inner = &s[open.len()..];
    let at = outside(inner, close);
    let slanted = open == "[/" && outside(&inner[..at.unwrap_or(inner.len())], "\\]").is_some();
    if kind.is_empty() || slanted {
        return Err(format!(
            "the shape {open}...{} is not one the board has: use [ ] ( ) ([ ]) [( )] {{ }} \
             {{{{ }}}} or [/ /]",
            if slanted { "\\]" } else { close }
        ));
    }
    let Some(at) = at else {
        return Err(format!("no {close} on the line for the {open} of a node"));
    };
    let raw = &inner[..at];
    if !raw.trim_start().starts_with('"') && raw.contains(['[', ']', '{', '}']) {
        return Err("a text with brackets in it goes in quotes: A[\"x [1]\"]".into());
    }
    Ok(Some((text_of(raw)?, kind, &inner[at + close.len()..])))
}

type Attrs<'a> = (Option<String>, Option<&'static str>, &'a str);

/// The inside of `A@{ shape: doc, label: "Text" }`, and what follows it.
fn attrs(mut s: &str) -> Result<Attrs<'_>, String> {
    const FORM: &str = "write A@{ shape: doc, label: \"Text\" } on one line";
    let (mut text, mut kind) = (None, None);
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix('}') {
            return Ok((text, kind, rest));
        }
        let (key, v) = s.split_once(':').ok_or(FORM)?;
        let v = v.trim_start();
        let (val, rest) = match v.strip_prefix('"') {
            Some(q) => q.split_once('"').ok_or(FORM)?,
            None => v.split_at(v.find([',', '}']).ok_or(FORM)?),
        };
        match key.trim() {
            "label" => text = Some(plain(val)),
            "shape" => {
                let known = NAMED.iter().find(|n| n.0 == val.trim());
                let Some(known) = known else {
                    return Err(format!(
                        "shape {}: not one the board has, use rect, rounded, stadium, cyl, \
                         diamond, hex, lean-r, doc or tri",
                        clip(val.trim())
                    ));
                };
                kind = Some(known.1);
            }
            k => {
                return Err(format!(
                    "@{{ {}: }} is not read, only shape and label",
                    clip(k)
                ))
            }
        }
        let rest = rest.trim_start();
        s = rest.strip_prefix(',').unwrap_or(rest);
    }
}

struct Link {
    /// `dir` of an edge.
    dir: &'static str,
    /// The char its line is made of: `-`, `=` (thick) or `.` (dotted).
    line: char,
    label: String,
}

/// The link that stands whole at the start of `s`: how long it is and whether it ends in an
/// arrowhead. None: not one, or only the opening of `-- text -->`.
fn whole(s: &str, line: char) -> Result<Option<(usize, bool)>, String> {
    let t = match line {
        '.' => s.strip_prefix('-').unwrap_or(s),
        _ => s,
    };
    let mut after = t.trim_start_matches(line);
    let mut n = t.len() - after.len();
    if line == '.' {
        match after.strip_prefix('-') {
            Some(rest) if n > 0 => (after, n) = (rest, 3),
            _ => return Ok(None),
        }
    }
    if n < 2 {
        return Ok(None);
    }
    if let Some(rest) = after.strip_prefix('>') {
        return Ok(Some((s.len() - rest.len(), true)));
    }
    if after.starts_with(['x', 'o']) {
        return Err(
            "a link that ends in a cross or a circle (--x, --o) is not drawn: use --> \
                    or ---, and a space before a name that starts with x or o"
                .into(),
        );
    }
    Ok((n > 2).then_some((s.len() - after.len(), false)))
}

/// The link at the start of `s` with its label, and what follows.
fn link(s: &str) -> Result<(Link, &str), String> {
    if s.starts_with("%%") {
        return Err("a comment starts on a line of its own".into());
    }
    if s.starts_with("~~~") {
        return Err("an invisible link (~~~) is not drawn".into());
    }
    let (id, rest) = split_id(s);
    if !id.is_empty() && rest.starts_with('@') {
        return Err(format!("{}@: a link with an id is not read", clip(id)));
    }
    let (tail, b) = match s.strip_prefix('<') {
        Some(b) => (true, b),
        None => (false, s),
    };
    let line = if b.starts_with("--") {
        '-'
    } else if b.starts_with("==") {
        '='
    } else if b.starts_with("-.") {
        '.'
    } else {
        return Err(format!("not a link: {}", clip(s)));
    };
    let (head, label, rest) = if let Some((n, head)) = whole(b, line)? {
        let rest = b[n..].trim_start();
        match rest.strip_prefix('|') {
            Some(t) => {
                let at = outside(t, "|").ok_or("a link's |text| is not closed")?;
                (head, text_of(&t[..at])?, &t[at + 1..])
            }
            None => (head, String::new(), rest),
        }
    } else {
        // `-- text -->`: the text runs to the next link of the same line
        let t = &b[2..];
        let close = match line {
            '-' => "--",
            '=' => "==",
            _ => ".-",
        };
        let mut at = outside(t, close).ok_or(if tail {
            "a link that only points back is not read: turn it round, B --> A"
        } else {
            "a link's text is not closed: A -- text --> B"
        })?;
        if line == '.' {
            at = t[..at].trim_end_matches('.').len();
            at = t[..at].strip_suffix('-').map_or(at, str::len);
        }
        let Some((n, head)) = whole(&t[at..], line)? else {
            return Err(format!("not a link: {}", clip(&t[at..])));
        };
        (head, text_of(&t[..at])?, &t[at + n..])
    };
    let dir = match (tail, head) {
        (true, true) => "both",
        (false, true) => "forward",
        (false, false) => "none",
        (true, false) => {
            return Err("a link that only points back is not read: turn it round, B --> A".into())
        }
    };
    let label = label.replace('\n', " ");
    Ok((Link { dir, line, label }, rest))
}

struct Node {
    id: String,
    text: Option<String>,
    kind: &'static str,
    group: Option<usize>,
}

/// A flowchart as far as it is read.
#[derive(Default)]
struct Flow {
    nodes: Vec<Node>,
    at: HashMap<String, usize>,
    edges: Vec<Value>,
    /// The subgraphs: id and title.
    groups: Vec<(String, String)>,
    /// The subgraph the next line is in.
    open: Option<usize>,
    /// How many style lines and classes were passed over.
    styles: usize,
}

/// What `flow` makes of a source: the arguments of `layout`, the tag the ids start with, and
/// notes for the caller.
struct Parsed {
    args: Map<String, Value>,
    tag: &'static str,
    notes: Vec<String>,
}

/// The first line: the tag and the word of the direction.
fn header(line: &str) -> Result<(&'static str, &'static str), String> {
    let mut words = line.split_whitespace().skip(1);
    let dir = match words.next() {
        None | Some("TB") => "TD",
        Some(w) => w,
    };
    if words.next().is_some() {
        return Err("start a new line after the direction".into());
    }
    let known = TAGS.iter().find(|t| t.1 == dir).copied();
    known.ok_or_else(|| "direction: TD, TB, BT, LR or RL".to_string())
}

fn flow(said: &[(usize, &str)]) -> Result<Parsed, String> {
    let mut f = Flow::default();
    let mut head: Option<(&'static str, &'static str)> = None;
    let mut last = 0;
    for &(n, line) in said {
        let at = |e: String| format!("line {n}: {e}");
        last = n;
        if let Some(directives) = comment(line).map_err(at)? {
            f.styles += directives;
            continue;
        }
        let Some((_, dir)) = head else {
            head = Some(header(line).map_err(at)?);
            continue;
        };
        f.line(line, dir).map_err(at)?;
    }
    let (tag, dir) = head.ok_or("mermaid: empty")?;
    if let Some(g) = f.open {
        let id = &f.groups[g].0;
        return Err(format!("line {last}: subgraph {id} has no end"));
    }
    if f.nodes.is_empty() {
        return Err("mermaid: no node in it".into());
    }
    let mut notes = Vec::new();
    match dir {
        "BT" => notes.push("BT is drawn top down; wb_export says BT again".to_string()),
        "RL" => notes.push("RL is drawn left to right; wb_export says RL again".to_string()),
        _ => {}
    }
    if f.styles > 0 {
        notes.push(format!(
            "{} style lines or classes passed over: style with wb_edit",
            f.styles
        ));
    }
    Ok(Parsed {
        args: f.args(matches!(dir, "LR" | "RL")),
        tag,
        notes,
    })
}

impl Flow {
    /// One statement after the header.
    fn line(&mut self, line: &str, dir: &str) -> Result<(), String> {
        let first = line.split_whitespace().next().unwrap_or("");
        if STYLE.contains(&first) {
            self.styles += 1;
            return Ok(());
        }
        match first.trim_end_matches(':') {
            "end" if line == "end" => {
                let g = self.open.take().ok_or("end without a subgraph")?;
                if !self.nodes.iter().any(|n| n.group == Some(g)) {
                    let id = &self.groups[g].0;
                    return Err(format!(
                        "subgraph {id} has no node of its own (a node is in the first subgraph \
                         that names it)"
                    ));
                }
                return Ok(());
            }
            "subgraph" => return self.subgraph(line[first.len()..].trim()),
            "direction" => {
                let own = line.split_whitespace().nth(1).unwrap_or("");
                if own == dir || (own == "TB" && dir == "TD") {
                    return Ok(());
                }
                return Err(format!(
                    "direction {} inside a subgraph is not drawn: the whole diagram runs {dir}",
                    clip(own)
                ));
            }
            "accTitle" | "accDescr" => return Err("accTitle and accDescr are not read".into()),
            _ => {}
        }
        let (mut from, mut rest) = self.list(line)?;
        while !rest.is_empty() {
            let (l, r) = link(rest)?;
            let (to, r) = self.list(r)?;
            for &a in &from {
                for &b in &to {
                    self.edge(a, b, &l)?;
                }
            }
            (from, rest) = (to, r);
        }
        Ok(())
    }

    fn subgraph(&mut self, s: &str) -> Result<(), String> {
        if self.open.is_some() {
            return Err("a subgraph inside a subgraph is not drawn: use one level".into());
        }
        let (id, rest) = split_id(s);
        let (id, title) = match shaped(rest.trim_start()) {
            Ok(Some((title, "rect", ""))) if !id.is_empty() => (id.to_string(), title),
            _ if s.is_empty() => return Err("subgraph: give it an id or a title".into()),
            _ if rest.is_empty() => (id.to_string(), id.to_string()),
            _ if rest.trim_start().starts_with(['[', '(', '{', '@']) => {
                return Err("subgraph: write subgraph id[\"Title\"]".into())
            }
            // a title alone: the id is made from it
            _ => {
                let title = text_of(s)?;
                let made: Vec<&str> = title
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .collect();
                if made.is_empty() {
                    return Err("subgraph: give it an id too: subgraph id[\"Title\"]".into());
                }
                let made: String = made.join("_").chars().take(36).collect();
                let made = if plain_id(&made, false) {
                    made
                } else {
                    format!("g_{made}")
                };
                (made, title)
            }
        };
        check_id(&id)?;
        if self.at.contains_key(&id) || self.groups.iter().any(|g| g.0 == id) {
            return Err(format!(
                "subgraph {id}: the id is in use, each subgraph and node has its own (an arrow \
                 ends on a node, not on a subgraph)"
            ));
        }
        let title = title.replace('\n', " ");
        let title = if title.is_empty() { id.clone() } else { title };
        self.open = Some(self.groups.len());
        self.groups.push((id, title));
        Ok(())
    }

    /// Nodes with `&` between them, and what follows.
    fn list<'a>(&mut self, mut s: &'a str) -> Result<(Vec<usize>, &'a str), String> {
        let mut out = Vec::new();
        loop {
            let (i, rest) = self.node(s.trim_start())?;
            out.push(i);
            let rest = rest.trim_start();
            match rest.strip_prefix('&') {
                Some(more) => s = more,
                None => return Ok((out, rest)),
            }
        }
    }

    fn node<'a>(&mut self, s: &'a str) -> Result<(usize, &'a str), String> {
        let (id, rest) = split_id(s);
        if s.is_empty() {
            return Err("a link needs a node at each end".into());
        }
        if id.is_empty() {
            return Err(format!("not a node: {}", clip(s)));
        }
        check_id(id)?;
        let (text, kind, rest) = if let Some(rest) = rest.strip_prefix("@{") {
            attrs(rest)?
        } else if let Some((text, kind, rest)) = shaped(rest)? {
            (Some(text), Some(kind), rest)
        } else {
            (None, None, rest)
        };
        let rest = match rest.strip_prefix(":::") {
            Some(class) => {
                self.styles += 1;
                split_id(class).1
            }
            None => rest,
        };
        let i = match self.at.get(id) {
            Some(&i) => i,
            None => {
                if self.nodes.len() == MAX_NODES {
                    return Err(format!("nodes: give at most {MAX_NODES}"));
                }
                if self.groups.iter().any(|g| g.0 == id) {
                    return Err(format!(
                        "{id} is a subgraph: end the arrow on a node inside it"
                    ));
                }
                self.at.insert(id.to_string(), self.nodes.len());
                self.nodes.push(Node {
                    id: id.to_string(),
                    text: None,
                    kind: "rect",
                    group: None,
                });
                self.nodes.len() - 1
            }
        };
        let n = &mut self.nodes[i];
        if let Some(t) = text {
            if t.chars().count() > MAX_LABEL_CHARS {
                return Err(format!(
                    "{id}: a text has up to {MAX_LABEL_CHARS} characters"
                ));
            }
            n.text = Some(t);
        }
        n.kind = kind.unwrap_or(n.kind);
        n.group = n.group.or(self.open);
        Ok((i, rest))
    }

    fn edge(&mut self, a: usize, b: usize, l: &Link) -> Result<(), String> {
        let (from, to) = (&self.nodes[a].id, &self.nodes[b].id);
        if a == b {
            return Err(format!("{from}: a link from a node to itself is not drawn"));
        }
        if self.edges.len() == MAX_EDGES {
            return Err(format!("edges: give at most {MAX_EDGES}"));
        }
        let mut e = Map::new();
        e.insert("from".into(), json!(from));
        e.insert("to".into(), json!(to));
        if !l.label.is_empty() {
            e.insert("label".into(), json!(l.label));
        }
        if l.dir != "forward" {
            e.insert("dir".into(), json!(l.dir));
        }
        match l.line {
            '=' => e.insert("stroke_width".into(), json!("thick")),
            '.' => e.insert("dash".into(), json!("dotted")),
            _ => None,
        };
        self.edges.push(Value::Object(e));
        Ok(())
    }

    /// The arguments of `layout`. The nodes of a subgraph go together, at the place of its
    /// first one, as the export writes them: the layout minds the order.
    fn args(self, right: bool) -> Map<String, Value> {
        let mut order: Vec<usize> = Vec::new();
        let mut done = vec![false; self.groups.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            match n.group {
                None => order.push(i),
                Some(g) if !done[g] => {
                    done[g] = true;
                    let same = |k: &usize| self.nodes[*k].group == Some(g);
                    order.extend((i..self.nodes.len()).filter(same));
                }
                Some(_) => {}
            }
        }
        let nodes: Vec<Value> = order
            .into_iter()
            .map(|i| {
                let n = &self.nodes[i];
                let mut o = Map::new();
                o.insert("name".into(), json!(n.id));
                if let Some(t) = &n.text {
                    o.insert("text".into(), json!(t));
                }
                if n.kind != "rect" {
                    o.insert("shape".into(), json!(n.kind));
                }
                if let Some(g) = n.group {
                    o.insert("group".into(), json!(self.groups[g].0));
                }
                Value::Object(o)
            })
            .collect();
        let titles: Map<String, Value> = self
            .groups
            .into_iter()
            .map(|(id, title)| (id, json!(title)))
            .collect();
        let mut out = Map::new();
        // `layout` takes texts as long as a label on the board may be
        out.insert("mermaid".into(), json!(true));
        out.insert(
            "direction".into(),
            json!(if right { "right" } else { "down" }),
        );
        if !titles.is_empty() {
            out.insert("group_frames".into(), json!(true));
        }
        out.insert("nodes".into(), json!(nodes));
        out.insert("edges".into(), json!(self.edges));
        out.insert("groups".into(), json!(titles));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wb_page::mermaid::{esc, export};
    use wb_page::proto::Item;

    const NONCE: &str = "0123456789ab";
    const SERVICES: &str = include_str!("../../docs/examples/services.mmd");
    const KEY_FLOW: &str = include_str!("../../docs/examples/key-flow.mmd");
    const SIGN_IN: &str = include_str!("../../docs/examples/sign-in.mmd");

    fn drawn(src: &str) -> Laid {
        draw(src, &json!({}), NONCE, true).unwrap_or_else(|e| panic!("{e}\n{src}"))
    }

    fn refused(src: &str) -> String {
        let r = draw(src, &json!({}), NONCE, true);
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

    /// Import, export, import: the same items in the same places, and the same bytes again.
    fn round(src: &str) -> String {
        let one = drawn(src);
        let out = text(&one);
        let two = drawn(&out);
        assert_eq!(one.frames, two.frames, "{out}");
        assert_eq!(text(&two), out);
        assert!(!out.contains("Left out"), "{out}");
        out
    }

    /// What a flowchart says, before anything has a place.
    fn args(src: &str) -> Value {
        let mut a = flow(&statements(src, true)).unwrap().args;
        for n in a["nodes"].as_array_mut().unwrap() {
            if n.get("text").is_none() {
                n["text"] = n["name"].clone();
            }
        }
        Value::Object(a)
    }

    fn labels(l: &Laid, k: &str) -> Vec<String> {
        l.frames
            .iter()
            .filter(|f| f["sh"]["k"] == k)
            .map(|f| f["sh"]["l"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[test]
    fn every_form_of_a_flowchart_is_read() {
        let src =
            "%%{init: {\"theme\": \"dark\"}}%%\n%% a comment; with this in it\nflowchart LR\n  \
             A[Web] -->|calls| B(API) --> C[(Main<br/>store)]\n  \
             C -.- D([Cache]); D ==>|\"a; b | c\"| E{\"ok [1]?\"}\n  \
             A & B -- sends to --> F{{Queue}} & G[/Out/]\n  \
             B <-. both .-> H@{ shape: doc, label: \"Paper, two\" }\n  \
             web-app:::hot === A\n  style A fill:#f00;\n  class B hot\n";
        let a = args(src);
        assert_eq!(a["direction"], "right");
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
        let nodes: Vec<(String, String, String)> = a["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| (s(n, "name"), s(n, "shape"), s(n, "text")))
            .collect();
        let want = [
            ("A", "", "Web"),
            ("B", "rrect", "API"),
            ("C", "cylinder", "Main\nstore"),
            ("D", "ellipse", "Cache"),
            ("E", "diamond", "ok [1]?"),
            ("F", "hexagon", "Queue"),
            ("G", "parallelogram", "Out"),
            ("H", "document", "Paper, two"),
            ("web-app", "", "web-app"),
        ];
        let want = want.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()));
        assert_eq!(nodes, want);
        let edges: Vec<String> = a["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                ["from", "dir", "dash", "stroke_width", "label", "to"]
                    .map(|k| s(e, k))
                    .join("/")
            })
            .collect();
        assert_eq!(
            edges,
            [
                "A////calls/B",
                "B/////C",
                "C/none/dotted///D",
                "D///thick/a; b | c/E",
                "A////sends to/F",
                "A////sends to/G",
                "B////sends to/F",
                "B////sends to/G",
                "B/both/dotted//both/H",
                "web-app/none//thick//A",
            ]
        );
        let l = drawn(src);
        assert_eq!(
            l.notes.last().map(String::as_str),
            Some("4 style lines or classes passed over: style with wb_edit")
        );
        assert_eq!(args(&round(src)), a);
    }

    #[test]
    fn the_direction_and_the_kind_come_back() {
        for (head, tag, back) in [
            ("graph TD", "mtd", "flowchart TD"),
            ("flowchart TB", "mtd", "flowchart TD"),
            ("flowchart", "mtd", "flowchart TD"),
            ("graph LR", "mlr", "flowchart LR"),
            ("flowchart BT", "mbt", "flowchart BT"),
            ("flowchart RL", "mrl", "flowchart RL"),
            ("sequenceDiagram", "msq", "sequenceDiagram"),
        ] {
            let src = if tag == "msq" {
                format!("{head}\nA->>B: hi")
            } else {
                format!("{head}\nA --> B")
            };
            let l = drawn(&src);
            let id = l.frames[0]["sh"]["rf"].as_str().unwrap();
            assert_eq!(id, format!("{tag}{NONCE}1"));
            assert_eq!(round(&src).lines().next(), Some(back));
            let turned = matches!(tag, "mbt" | "mrl");
            assert_eq!(l.notes.iter().any(|n| n.contains("says")), turned);
        }
    }

    #[test]
    fn a_later_text_wins_and_subgraphs_become_frames() {
        let src = "graph TD\r\nA-->B\r\nsubgraph g1 [Front end]\r\nB[Two]\r\nC\r\nend\r\n\
                   A[One]\r\nsubgraph Back office\nD --> B\nend\nsubgraph g3\nE\nend";
        let a = args(src);
        let nodes: Vec<String> = a["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| format!("{} {} {}", n["name"], n["text"], n["group"]).replace('"', ""))
            .collect();
        assert_eq!(
            nodes,
            [
                "A One null",
                "B Two g1",
                "C C g1",
                "D D Back_office",
                "E E g3"
            ]
        );
        assert_eq!(
            a["groups"],
            json!({"g1": "Front end", "Back_office": "Back office", "g3": "g3"})
        );
        let out = round(src);
        assert!(
            out.contains("  subgraph Back_office[\"Back office\"]\n    D[\"D\"]\n  end\n"),
            "{out}"
        );
        assert_eq!(args(&out), a);
        let mut frames = labels(&drawn(src), "frame");
        frames.sort();
        assert_eq!(frames, ["Back office", "Front end", "g3"]);
    }

    #[test]
    fn what_is_not_read_is_refused_by_name_and_line() {
        for (src, want) in [
            ("", "mermaid: empty"),
            ("%% only a comment", "mermaid: empty"),
            ("graph TD", "mermaid: no node in it"),
            ("classDiagram\nA <|-- B", "line 1: classDiagram: start with"),
            ("\nstateDiagram-v2", "line 2: stateDiagram-v2: start with"),
            (
                "%%{init: {\n}}%%\ngraph TD\nA",
                "line 1: a %%{...}%% directive",
            ),
            ("graph XX\nA-->B", "line 1: direction: TD,"),
            ("graph TD A-->B", "line 1: start a new line after"),
            ("graph TD\nA[open --> B", "line 2: no ] on the line"),
            ("graph TD\n--> B", "line 2: not a node: --> B"),
            ("graph TD\nA -->", "line 2: a link needs a node at each end"),
            ("graph TD\nA B", "line 2: not a link: B"),
            ("graph TD\nend", "line 2: end without a subgraph"),
            (
                "graph TD\nsubgraph\nA\nend",
                "line 2: subgraph: give it an id",
            ),
            (
                "graph TD\nsubgraph a\nsubgraph b\nX\nend\nend",
                "line 3: a subgraph inside",
            ),
            ("graph TD\nsubgraph a\nX", "line 3: subgraph a has no end"),
            (
                "graph TD\nsubgraph a\nend",
                "line 3: subgraph a has no node",
            ),
            (
                "graph TD\nsubgraph a\nX\nend\nX --> a",
                "line 5: a is a subgraph",
            ),
            (
                "graph TD\na\nsubgraph a\nX\nend",
                "line 3: subgraph a: the id is in use",
            ),
            (
                "graph TD\nsubgraph a\ndirection LR\nX\nend",
                "line 3: direction LR inside",
            ),
            ("graph TD\nA[[x]]", "line 2: the shape [[...]] is not one"),
            (
                "graph TD\nA(((x)))",
                "line 2: the shape (((...))) is not one",
            ),
            ("graph TD\nA>x]", "line 2: the shape >...] is not one"),
            ("graph TD\nA[/x\\]", "line 2: the shape [/...\\] is not one"),
            (
                "graph TD\nA --x B",
                "line 2: a link that ends in a cross or a circle",
            ),
            ("graph TD\nA ~~~ B", "line 2: an invisible link"),
            ("graph TD\nA e1@--> B", "line 2: e1@: a link with an id"),
            ("graph TD\nA <-- B", "line 2: a link that only points back"),
            ("graph TD\nA -- text", "line 2: a link's text is not closed"),
            (
                "graph TD\nA -->|text B",
                "line 2: a link's |text| is not closed",
            ),
            (
                "graph TD\nA --> A",
                "line 2: A: a link from a node to itself",
            ),
            (
                "graph TD\nA --> B %% why",
                "line 2: a comment starts on a line of its own",
            ),
            (
                "graph TD\nA[a \"b\" c]",
                "line 2: put the whole text in one pair",
            ),
            ("graph TD\nA[x [1]]", "line 2: a text with brackets"),
            ("graph TD\nA[\"`**x**`\"]", "line 2: markdown text"),
            ("graph TD\nA@{ icon: x }", "line 2: @{ icon: } is not read"),
            (
                "graph TD\nA@{ shape: cloud }",
                "line 2: shape cloud: not one",
            ),
            (
                "graph TD\nend-user --> B",
                "line 2: end-user: not free as an id",
            ),
            ("graph TD\naccTitle: x\nA", "line 2: accTitle"),
        ] {
            let got = refused(src);
            assert!(got.starts_with(want), "{src:?}: {got}");
        }
    }

    #[test]
    fn what_goes_with_the_text_is_minded() {
        let src = "graph TD\nsubgraph g[One]\nA\nend\nA --> B";
        for k in ["nodes", "edges", "direction"] {
            let e = draw(src, &json!({k: []}), NONCE, true).err().unwrap();
            assert!(e.contains("not both"), "{e}");
            assert!(draw(src, &json!({k: null}), NONCE, true).is_ok());
        }
        let l = draw(src, &json!({"groups": {"g": "Two"}}), NONCE, true);
        assert_eq!(
            labels(&l.unwrap_or_else(|e| panic!("{e}")), "frame"),
            ["Two"]
        );
        assert!(draw(src, &json!({"groups": 1}), NONCE, true).is_err());
        let l = draw(src, &json!({"group_frames": false}), NONCE, true);
        assert!(labels(&l.unwrap_or_else(|e| panic!("{e}")), "frame").is_empty());
    }

    #[test]
    fn the_limits_hold() {
        let long = format!("graph TD\n%%{}", "x".repeat(MAX_SRC));
        assert!(refused(&long).starts_with("mermaid: up to"));
        let nodes: String = (0..=MAX_NODES).map(|i| format!("N{i}\n")).collect();
        let e = refused(&format!("graph TD\n{nodes}"));
        assert!(e.contains("nodes: give at most"), "{e}");
        let side = |c: char| {
            let names: Vec<String> = (0..21).map(|i| format!("{c}{i}")).collect();
            names.join(" & ")
        };
        let e = refused(&format!("graph TD\n{} --> {}", side('a'), side('b')));
        assert!(e.starts_with("line 2: edges: give at most"), "{e}");

        let id = "i".repeat(MAX_ID);
        assert_eq!(
            drawn(&format!("graph TD\n{id}")).nodes,
            std::slice::from_ref(&id)
        );
        assert!(refused(&format!("graph TD\n{id}i")).contains("an id has up to"));
        let t = "é".repeat(MAX_LABEL_CHARS);
        round(&format!("graph TD\nA[{t}] -->|{t}| B"));
        assert!(refused(&format!("graph TD\nA[{t}é]")).contains("A: a text has up to"));
        assert!(refused(&format!("graph TD\nA -->|{t}é| B")).contains("edge label"));
        let rows = vec!["x"; crate::room::MAX_TEXT_LINES + 1].join("<br/>");
        assert!(refused(&format!("graph TD\nA[{rows}]")).contains("node text"));
    }

    #[test]
    fn text_is_data() {
        // each is one node with that text, whatever the text looks like
        for (raw, want) in [
            ("<script>alert(1)</script>", "<script>alert(1)</script>"),
            ("#quot;] --> B[#quot;x", "\"] --> B[\"x"),
            ("a; click A href x", "a; click A href x"),
            ("%% no comment", "%% no comment"),
            ("a\u{0}b\u{1b}[31m\u{202e}c", "a b [31mc"),
            ("1<BR>2<br />3<brx>", "1\n2\n3<brx>"),
            ("&amp; &#65; #65; &nope; #nope;", "& A A &nope; #nope;"),
            ("#0; #1114112; #99999999;", "#0; #1114112; #99999999;"),
        ] {
            let src = format!("graph TD\nA[\"{raw}\"]");
            let l = drawn(&src);
            assert_eq!(l.frames.len(), 1, "{raw}");
            assert_eq!(labels(&l, "rect"), [want]);
            round(&src);
        }
        let l = drawn("graph TD\nA[\" \"]");
        assert_eq!(labels(&l, "rect"), [""]);
        round("graph TD\nA[\" \"]");
    }

    #[test]
    fn any_text_comes_back_and_any_source_ends() {
        const ABC: [&str; 32] = [
            "\"", "#", ";", "&", "<", ">", "|", "[", "]", "(", ")", "{", "}", "%%", "`", "\\", "é",
            "😀", "\n", "-", "--", ">", ".", "=", "@{", " ", "br", "/", "quot", "35", "A", "x",
        ];
        let mut seed = 7u32;
        let mut some = |len: usize| -> String {
            (0..len)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ABC[(seed >> 16) as usize % ABC.len()]
                })
                .collect()
        };
        for n in 0..600 {
            let t = some(1 + n % 24);
            assert_eq!(plain(&esc(&t)), t.trim(), "{t:?}");
            // no panic; what it takes it can write and take again
            for head in ["graph TD\nA", "graph LR\nA --", "sequenceDiagram\nA->>B:"] {
                let src = format!("{head}{t}");
                if let Ok(l) = draw(&src, &json!({}), NONCE, true) {
                    let out = text(&l);
                    assert_eq!(text(&drawn(&out)), out, "{src:?}");
                }
            }
        }
    }

    #[test]
    fn long_and_deep_sources_end_soon() {
        let big = MAX_SRC - 100;
        let begun = std::time::Instant::now();
        for one in [
            "(", "[", "{", "{{", "\"", "|", "#", "&", "&#", "-", "--", "-.", ".", "=", "%", "<br",
            "A&", "A--", "A-- ", "A-.", "A[/", "A[", "A@{", "A@{a:", "x-", ";", "; ", "<", "`",
        ] {
            let many = one.repeat(big / one.len());
            for head in [
                "graph TD\n",
                "graph TD\nA --",
                "graph TD\nA[",
                "graph TD\nA -->|",
            ] {
                assert!(draw(&format!("{head}{many}"), &json!({}), NONCE, true).is_err());
            }
            let _ = draw(
                &format!("sequenceDiagram\nA->>B:{many}"),
                &json!({}),
                NONCE,
                true,
            );
            let _ = draw(&format!("sequenceDiagram\n{many}"), &json!({}), NONCE, true);
        }
        let deep = "subgraph a\n".repeat(big / 12);
        assert!(refused(&format!("graph TD\n{deep}")).starts_with("line 3:"));
        assert!(begun.elapsed().as_secs() < 20, "a source took too long");
    }

    #[test]
    fn the_examples_make_the_round_trip() {
        for (src, boxes, frames, lines) in [(SERVICES, 15, 4, 20), (KEY_FLOW, 12, 0, 14)] {
            let l = drawn(src);
            let count = |f: fn(&str) -> bool| {
                let kinds = l.frames.iter().filter_map(|f| f["sh"]["k"].as_str());
                kinds.filter(|k| f(k)).count()
            };
            assert_eq!(count(|k| k == "frame"), frames);
            assert_eq!(count(|k| k == "line"), lines);
            assert_eq!(count(|k| k != "frame" && k != "line"), boxes);
            assert_eq!(args(&round(src)), args(src));
            assert!(crate::edit::check_bounds(&l.frames).is_ok());
        }
        assert!(round(SIGN_IN).starts_with("sequenceDiagram\n"));
        assert!(crate::edit::check_bounds(&drawn(SIGN_IN).frames).is_ok());
    }
}
