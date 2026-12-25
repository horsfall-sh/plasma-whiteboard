//! A-248 step 7: the diagram tool's pure half. One call names nodes (text, shape), edges
//! (label, direction) and optional groups; this turns them into laid-out board items, as
//! `s` frames for one atomic `x` batch. Nothing here touches a room: the room applies the
//! frames as the agent's own layer, so every rule the board has for people applies too.
//!
//! Connectors are attached by anchor `{n,s,t}` so they follow when a shape moves. A node's text
//! is the shape's own label (`l`), and an edge's text is the arrow's, so both travel with it.

use crate::keys::{valid_group, valid_id};
use crate::look;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Room for a highly complex diagram (A-281); the lints advise on density, nothing caps it lower.
pub const MAX_NODES: usize = 200;
pub const MAX_EDGES: usize = 400;
pub const MAX_LABEL: usize = 80;
/// Most items one diagram may add: 1 per node, 1 per edge and 1 frame per group (at most one per
/// node), under the batch limit of 1024.
pub const MAX_ITEMS: usize = 2 * MAX_NODES + MAX_EDGES;

const FONT: f64 = 0.018;
pub(crate) const CHAR_W: f64 = 0.55 * FONT;
pub(crate) const LINE_H: f64 = 1.25 * FONT;
const MIN_W: f64 = 0.10;
const MIN_H: f64 = 0.07;
const GAP_LAYER: f64 = 0.11;
const GAP_NODE: f64 = 0.04;
/// Over this many nodes a diagram may start at the page corner, close up further or fill a grid.
const BIG: usize = 40;
/// A group frame's air round its members and the band at its top for the title, as `fit_frame`.
const FRAME_PAD: f64 = 0.02;
const FRAME_TITLE: f64 = 0.04;
const INK: &str = look::INK;
const LINE_W: f64 = look::LINE_W;

/// Breaks each line between words so none is longer than `per_line`; a longer word stays whole.
pub(crate) fn wrap(text: &str, per_line: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut cur = String::new();
        for word in line.split_whitespace() {
            if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > per_line {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        out.push(cur);
    }
    out.join("\n")
}

struct Node {
    name: String,
    text: String,
    /// The wire kind, and the corner radius its name implies.
    kind: &'static str,
    rr: Option<f64>,
    style: serde_json::Map<String, Value>,
    group: Option<String>,
    /// What that group's frame is titled.
    title: String,
    /// A planned place (`x`, `y` on the node): it keeps it, whatever the layers say.
    fixed: Option<(f64, f64)>,
    /// Another node of the call to sit level with (centre to centre, across the layers).
    level_with: Option<String>,
    w: f64,
    h: f64,
    layer: usize,
    x: f64,
    y: f64,
}

/// One arrow still to be routed: its place among the frames and what its route keeps off.
struct Job {
    frame: usize,
    a: wb_page::route::End,
    b: wb_page::route::End,
    others: Vec<[f64; 4]>,
    own: [[f64; 4]; 2],
    avoid: bool,
    elbow: bool,
}

/// Each job's path, ends included. Every route keeps out of the frames it has no end in. On a
/// board of more than [`BIG`] arrows the short ones are routed first, each later one minding
/// the lines already down, and then each is routed once more against all the others.
fn route_all(jobs: &[Job], borders: &[[f64; 4]]) -> Vec<(usize, Vec<(f64, f64)>)> {
    let dense = jobs.len() > BIG;
    let span = |j: &Job| (j.a.at.0 - j.b.at.0).abs() + (j.a.at.1 - j.b.at.1).abs();
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    if dense {
        order.sort_by(|&x, &y| span(&jobs[x]).total_cmp(&span(&jobs[y])));
    }
    let mut paths: Vec<Vec<(f64, f64)>> = vec![Vec::new(); jobs.len()];
    for _pass in 0..if dense { 2 } else { 1 } {
        for &k in &order {
            let j = &jobs[k];
            let mut shapes = j.others.clone();
            shapes.extend(j.own);
            let foreign = wb_page::route::foreign(borders, &shapes, j.a.at, j.b.at);
            let runs: Vec<[(f64, f64); 2]> = if dense {
                paths
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != k)
                    .flat_map(|(_, p)| p.windows(2).map(|w| [w[0], w[1]]))
                    .collect()
            } else {
                Vec::new()
            };
            let wish = wb_page::route::Wish {
                frames: borders,
                foreign: &foreign,
                runs: &runs,
            };
            let w = wb_page::route::route_wished(j.a, j.b, &j.others, &j.own, j.avoid, wish);
            let mut path = vec![j.a.at];
            path.extend(w);
            path.push(j.b.at);
            paths[k] = path;
        }
    }
    jobs.iter().map(|j| j.frame).zip(paths).collect()
}

/// A diagram, laid out: the frames to apply in one batch and what the agent is told back.
pub struct Laid {
    pub frames: Vec<Value>,
    pub nodes: Vec<String>,
    /// Each arrow as `{from, to, id, name}`, in the order of the call.
    pub edges: Vec<Value>,
    /// What was asked for and could not be done.
    pub notes: Vec<String>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn r(x: f64) -> f64 {
    (x * 10000.0).round() / 10000.0
}

fn text_size(t: &str) -> (usize, usize) {
    let lines: Vec<&str> = t.lines().collect();
    (
        lines.iter().map(|l| l.chars().count()).max().unwrap_or(0),
        lines.len().max(1),
    )
}

/// The point on a node's side `side` at the middle, as the page computes it.
fn mid_t(n: &Node, side: u8, t: f64) -> (f64, f64) {
    look::anchor_t(n.kind, (n.x, n.y, n.x + n.w, n.y + n.h), side, t)
}
fn mid(n: &Node, side: u8) -> (f64, f64) {
    mid_t(n, side, 0.5)
}

/// Ends on two facing sides of different boxes that land on one line would draw as a single
/// run through the gap between the boxes; the later end slides along its side until they part.
fn apart_facing(nodes: &[Node], pairs: &[(usize, usize)], picked: &[(u8, u8)], ts: &mut [f64]) {
    const APART: f64 = 0.03;
    // (node, side, index into ts)
    let ends: Vec<(usize, u8, usize)> = pairs
        .iter()
        .zip(picked)
        .enumerate()
        .flat_map(|(k, (&(a, b), &(sa, sb)))| [(a, sa, 2 * k), (b, sb, 2 * k + 1)])
        .collect();
    for j in 0..ends.len() {
        for i in 0..j {
            let ((ni, si, ki), (nj, sj, kj)) = (ends[i], ends[j]);
            if ni == nj
                || ki / 2 == kj / 2
                || nodes[ni].kind == "tri"
                || nodes[nj].kind == "tri"
                || si % 4 != (sj + 2) % 4
            {
                continue;
            }
            let along = |n: usize, s: u8, t: f64| {
                let p = mid_t(&nodes[n], s, t);
                if s.is_multiple_of(2) {
                    p.0
                } else {
                    p.1
                }
            };
            let pi = along(ni, si, ts[ki]);
            if (pi - along(nj, sj, ts[kj])).abs() >= APART {
                continue;
            }
            for dt in [0.12, -0.12] {
                let t = (ts[kj] + dt).clamp(0.08, 0.92);
                if (along(nj, sj, t) - pi).abs() >= APART {
                    ts[kj] = t;
                    break;
                }
            }
        }
    }
}

impl Node {
    /// The group whose frame holds this node; a frame the caller drew is held by none.
    fn framed(&self) -> Option<&str> {
        self.group.as_deref().filter(|_| self.kind != "frame")
    }
}

fn title_width(title: &str) -> f64 {
    title.chars().count() as f64 * CHAR_W + 2.0 * FRAME_PAD
}

/// A frame's title when the call gives none: the group with `_` as a space, capitalised.
fn default_title(group: &str) -> String {
    let spaced = group.replace('_', " ");
    // a one-letter tag word ("F cust") is not part of a title (A-270 r8 136)
    let spaced = match spaced.trim().split_once(' ') {
        Some((tag, rest)) if tag.chars().count() == 1 && !rest.trim().is_empty() => {
            rest.to_string()
        }
        _ => spaced,
    };
    let mut chars = spaced.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => group.to_string(),
    }
}

/// Each group's frame round the places its members have now, in the order the groups first
/// appear: `[x0, y0, x1, y1]`, never narrower than its title.
/// What would make a diagram that runs off the page fit: a new origin when the whole page holds
/// it, else how much too large it is and which nodes to draw in a first and a second call.
fn misfit_hint(nodes: &[Node], across: f64, down: f64) -> String {
    let (x, y) = (crate::edit::PAGE_X, crate::edit::PAGE_Y);
    let over = (across / (x.1 - x.0)).max(down / (y.1 - y.0));
    if over <= 1.0 {
        return format!(
            "origin: {{\"x\":{},\"y\":{}}} holds it whole (or draw it in two calls)",
            x.0, y.0
        );
    }
    let (on, off): (Vec<&Node>, Vec<&Node>) = nodes
        .iter()
        .partition(|n| n.x >= x.0 && n.y >= y.0 && n.x + n.w <= x.1 && n.y + n.h <= y.1);
    let list = |v: &[&Node]| {
        let mut s: Vec<&str> = v.iter().take(12).map(|n| n.name.as_str()).collect();
        if v.len() > s.len() {
            s.push("...");
        }
        s.join(", ")
    };
    let split = if on.is_empty() || off.is_empty() {
        "draw it in two calls".to_string()
    } else {
        format!(
            "draw [{}] in one call and [{}] in another",
            list(&on),
            list(&off)
        )
    };
    format!("it is {over:.1}x the whole page: {split}, or shorten the text")
}

fn group_rects(nodes: &[Node]) -> Vec<(String, [f64; 4])> {
    let mut out: Vec<(String, [f64; 4])> = Vec::new();
    for n in nodes {
        let Some(g) = n.framed() else { continue };
        let b = [n.x, n.y, n.x + n.w, n.y + n.h];
        match out.iter_mut().find(|(name, _)| name == g) {
            Some((_, a)) => {
                *a = [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            }
            None => out.push((g.to_string(), b)),
        }
    }
    for (name, a) in &mut out {
        let held = nodes.iter().find(|n| n.framed() == Some(name.as_str()));
        let title = held.map_or(name.as_str(), |n| n.title.as_str());
        let more = ((title_width(title) - (a[2] - a[0] + 2.0 * FRAME_PAD)) / 2.0).max(0.0);
        *a = [
            a[0] - FRAME_PAD - more,
            a[1] - FRAME_PAD - FRAME_TITLE,
            a[2] + FRAME_PAD + more,
            a[3] + FRAME_PAD,
        ];
    }
    out
}

/// What one frame holds, or the ungrouped nodes of one layer: it takes a band of its own across
/// the flow for the layers it spans, so no frame meets another or a node that is not its member.
struct Block {
    group: Option<String>,
    /// Its members by layer, in the order the layer holds them.
    layers: std::collections::BTreeMap<usize, Vec<usize>>,
    /// Where its members sit in their layers, 0 to 1, summed; and how many.
    rank: f64,
    count: usize,
    len: f64,
    off: f64,
}

impl Block {
    fn lo(&self) -> usize {
        self.layers.keys().next().copied().unwrap_or(0)
    }
    fn hi(&self) -> usize {
        self.layers.keys().next_back().copied().unwrap_or(0)
    }
}

/// Places for a layout with `group_frames` (A-270 H4). `links` are the edges as
/// `(from, to, label characters)`: where a frame begins or ends between two layers, the gap
/// there holds both frames' air and the widest label that crosses it.
#[allow(clippy::too_many_arguments)]
fn place_framed(
    nodes: &mut [Node],
    cols: &[Vec<usize>],
    links: &[(usize, usize, usize)],
    right: bool,
    origin: (f64, f64),
    gap_layer: f64,
    gap_node: f64,
) {
    let mut blocks: Vec<Block> = Vec::new();
    for (li, c) in cols.iter().enumerate() {
        for (at, &i) in c.iter().enumerate() {
            let group = nodes[i].framed().map(str::to_string);
            let found = blocks
                .iter()
                .position(|b| b.group == group && (group.is_some() || b.lo() == li));
            let k = found.unwrap_or_else(|| {
                blocks.push(Block {
                    group,
                    layers: Default::default(),
                    rank: 0.0,
                    count: 0,
                    len: 0.0,
                    off: 0.0,
                });
                blocks.len() - 1
            });
            let b = &mut blocks[k];
            b.layers.entry(li).or_default().push(i);
            b.rank += (at as f64 + 0.5) / c.len() as f64;
            b.count += 1;
        }
    }
    // the room a node takes across the flow; going down, an arrow's label sits beside its
    // line, so a node with a labelled arrow takes at least the label's width
    let room: Vec<f64> = (0..nodes.len())
        .map(|i| {
            if right {
                return nodes[i].h;
            }
            links
                .iter()
                .filter(|&&(a, b, chars)| chars > 0 && (a == i || b == i))
                .map(|&(_, _, chars)| (chars as f64 * CHAR_W).min(0.24) + 0.02)
                .fold(nodes[i].w, f64::max)
        })
        .collect();
    let thick_of = |n: &Node| if right { n.w } else { n.h };
    let stack = |c: &[usize]| {
        c.iter().map(|&i| room[i]).sum::<f64>() + gap_node * c.len().saturating_sub(1) as f64
    };
    // the air before a block's members: across the flow, then along it
    let head = if right {
        FRAME_PAD + FRAME_TITLE
    } else {
        FRAME_PAD
    };
    let mut thick: Vec<f64> = cols
        .iter()
        .map(|c| c.iter().map(|&i| thick_of(&nodes[i])).fold(0.0, f64::max))
        .collect();
    for b in &mut blocks {
        b.len = b.layers.values().map(|c| stack(c)).fold(0.0, f64::max);
        if b.group.is_some() {
            let g = b.layers.values().flatten().next().map(|&i| &nodes[i].title);
            let g = g.map_or("", String::as_str);
            b.len += head + FRAME_PAD;
            if !right {
                b.len = b.len.max(title_width(g));
            } else if b.lo() == b.hi() {
                let li = b.lo();
                thick[li] = thick[li].max(title_width(g) - 2.0 * FRAME_PAD);
            }
        }
    }
    blocks.sort_by(|a, b| (a.rank / a.count as f64).total_cmp(&(b.rank / b.count as f64)));
    let meet = |a: &Block, b: &Block| a.lo() <= b.hi() && b.lo() <= a.hi();
    for k in 0..blocks.len() {
        blocks[k].off = blocks[..k]
            .iter()
            .filter(|p| meet(p, &blocks[k]))
            .map(|p| p.off + p.len + gap_node)
            .fold(0.0, f64::max);
    }
    // each run of layers whose blocks share rows is centred on the longest
    let mut spans: Vec<(usize, usize, f64)> = blocks
        .iter()
        .map(|b| (b.lo(), b.hi(), b.off + b.len))
        .collect();
    spans.sort_by_key(|s| s.0);
    let mut runs: Vec<(usize, usize, f64)> = Vec::new();
    for (lo, hi, len) in spans {
        match runs.last_mut() {
            Some(run) if lo <= run.1 => {
                run.1 = run.1.max(hi);
                run.2 = run.2.max(len);
            }
            _ => runs.push((lo, hi, len)),
        }
    }
    let longest = runs.iter().map(|r| r.2).fold(0.0, f64::max);
    let mut starts = Vec::with_capacity(cols.len());
    let mut pos = if right {
        FRAME_PAD
    } else {
        FRAME_PAD + FRAME_TITLE
    };
    for (li, &deep) in thick.iter().enumerate() {
        if li > 0 {
            let bound = blocks
                .iter()
                .any(|b| b.group.is_some() && (b.hi() == li - 1 || b.lo() == li));
            let mut gap = gap_layer;
            if bound {
                let label = links
                    .iter()
                    .filter(|&&(a, b, chars)| {
                        let (x, y) = (nodes[a].layer, nodes[b].layer);
                        chars > 0 && x.min(y) < li && li <= x.max(y)
                    })
                    .map(|&(_, _, chars)| {
                        if right {
                            (chars as f64 * CHAR_W).min(0.24)
                        } else {
                            LINE_H
                        }
                    })
                    .fold(0.0, f64::max);
                let title = if right { 0.0 } else { FRAME_TITLE };
                gap = gap.max(2.0 * FRAME_PAD + title + label + 0.02);
            }
            pos += gap;
        }
        starts.push(pos);
        pos += deep;
    }
    for b in &blocks {
        let run = runs.iter().find(|r| r.0 <= b.lo() && b.lo() <= r.1);
        let shift = run.map_or(0.0, |r| (longest - r.2) / 2.0);
        let (lead, inner) = match b.group {
            Some(_) => (head, b.len - head - FRAME_PAD),
            None => (0.0, b.len),
        };
        for (&li, c) in &b.layers {
            let mut off = b.off + shift + lead + (inner - stack(c)) / 2.0;
            for &i in c {
                let across = (thick[li] - thick_of(&nodes[i])) / 2.0;
                let n = &mut nodes[i];
                let spare = if right { 0.0 } else { (room[i] - n.w) / 2.0 };
                if right {
                    n.x = origin.0 + starts[li] + across;
                    n.y = origin.1 + off;
                } else {
                    n.x = origin.0 + off + spare;
                    n.y = origin.1 + starts[li] + across;
                }
                off += room[i] + gap_node;
            }
        }
    }
}

/// A group, or one node in none, as a block of the dense layout.
struct Cluster {
    group: Option<String>,
    members: Vec<usize>,
}

/// The clusters of a dense layout in the order they are packed, each with its layer: the longest
/// path over the arrows between clusters, the order within a layer chosen to cut crossings.
/// Members are listed as a walk along their own arrows meets them.
fn clusters(nodes: &[Node], pairs: &[(usize, usize)]) -> Vec<(Cluster, usize)> {
    let mut list: Vec<Cluster> = Vec::new();
    let mut of = vec![0; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        let group = n.framed().map(str::to_string);
        let found = list
            .iter()
            .position(|c| group.is_some() && c.group == group);
        of[i] = found.unwrap_or_else(|| {
            list.push(Cluster {
                group,
                members: Vec::new(),
            });
            list.len() - 1
        });
        list[of[i]].members.push(i);
    }
    let mut near: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for &(a, b) in pairs.iter().filter(|&&(a, b)| of[a] == of[b]) {
        near[a].push(b);
        near[b].push(a);
    }
    let mut seen = vec![false; nodes.len()];
    for c in &mut list {
        let mut walked = Vec::with_capacity(c.members.len());
        for &root in &c.members {
            if std::mem::replace(&mut seen[root], true) {
                continue;
            }
            let mut at = walked.len();
            walked.push(root);
            while at < walked.len() {
                for &j in &near[walked[at]] {
                    if !std::mem::replace(&mut seen[j], true) {
                        walked.push(j);
                    }
                }
                at += 1;
            }
        }
        c.members = walked;
    }
    let count = list.len();
    let between: Vec<(usize, usize)> = pairs
        .iter()
        .map(|&(a, b)| (of[a], of[b]))
        .filter(|&(a, b)| a != b)
        .collect();
    let back = crate::order::back_edges(count, &between);
    let mut layer = vec![0; count];
    for _ in 0..count {
        let mut moved = false;
        for (&(a, b), _) in between.iter().zip(&back).filter(|(_, &back)| !back) {
            if layer[a] + 1 < count && layer[b] <= layer[a] {
                layer[b] = layer[a] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let depth = layer.iter().max().map_or(0, |d| d + 1);
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for (c, &l) in layer.iter().enumerate() {
        cols[l].push(c);
    }
    crate::order::untangle(&mut cols, &between, &vec![None; count]);
    let mut list: Vec<Option<Cluster>> = list.into_iter().map(Some).collect();
    cols.iter()
        .flatten()
        .filter_map(|&c| list[c].take().map(|x| (x, layer[c])))
        .collect()
}

/// Places for a dense diagram with groups (A-270 r6 15): each group is a block of rows with
/// room between its members for arrows, and the blocks are laid out along the flow in the order
/// of the arrows between them. Err names the first group the page had no room for.
fn place_blocks(
    nodes: &mut [Node],
    pairs: &[(usize, usize)],
    right: bool,
    origin: (f64, f64),
) -> Result<(), String> {
    let list = clusters(nodes, pairs);
    // the block each node is in
    let mut of = vec![0; nodes.len()];
    for (k, (c, _)) in list.iter().enumerate() {
        for &i in &c.members {
            of[i] = k;
        }
    }
    let (wide, high) = (
        crate::edit::PAGE_X.1 - origin.0,
        crate::edit::PAGE_Y.1 - origin.1,
    );
    // (along the flow, across it)
    let flip = |x: f64, y: f64| if right { (x, y) } else { (y, x) };
    let (long, cross) = flip(wide, high);
    let mut short = String::new();
    // the widest gutter that fits, then the shape of the blocks
    for gutter in [0.07, 0.055, 0.04, 0.03] {
        let apart = f64::max(gutter, 0.06);
        for shape in [1.6, 1.0, 2.5, 0.6] {
            // each block: its columns, its cell and its size
            let sizes: Vec<(usize, f64, f64, f64, f64)> = list
                .iter()
                .map(|(c, _)| {
                    let cw = c.members.iter().map(|&i| nodes[i].w).fold(0.0, f64::max);
                    let ch = c.members.iter().map(|&i| nodes[i].h).fold(0.0, f64::max);
                    let k = c.members.len();
                    let per = (k as f64 * shape * (ch + gutter) / (cw + gutter)).sqrt();
                    let per = (per.ceil() as usize).clamp(1, k.max(1));
                    let rows = k.div_ceil(per);
                    let mut w = per as f64 * cw + (per - 1) as f64 * gutter;
                    let mut h = rows as f64 * ch + (rows - 1) as f64 * gutter;
                    if c.group.is_some() {
                        let g = c.members.first().map_or("", |&i| nodes[i].title.as_str());
                        w = (w + 2.0 * FRAME_PAD).max(title_width(g));
                        h += 2.0 * FRAME_PAD + FRAME_TITLE;
                    }
                    (per, cw, ch, w, h)
                })
                .collect();
            // layer by layer first, then packed without regard to the layers
            for by_layer in [true, false] {
                // where each block goes when they are packed in this order, or the block that
                // did not fit
                let pack = |order: &[usize]| -> Result<Vec<(f64, f64)>, usize> {
                    // columns of blocks, each with its thickness and length
                    let mut cols: Vec<(Vec<usize>, f64, f64)> = Vec::new();
                    let mut used = 0.0;
                    for &k in order {
                        let layer = list[k].1;
                        let (deep, len) = flip(sizes[k].3, sizes[k].4);
                        let fits = cols.last().is_some_and(|col| {
                            col.2 + apart + len <= cross && (!by_layer || list[col.0[0]].1 == layer)
                        });
                        if fits {
                            let col = cols.last_mut().expect("fits a column");
                            col.0.push(k);
                            used += (deep - col.1).max(0.0);
                            col.1 = col.1.max(deep);
                            col.2 += apart + len;
                        } else {
                            used += deep + if cols.is_empty() { 0.0 } else { apart };
                            cols.push((vec![k], deep, len));
                        }
                        if len > cross || used > long {
                            return Err(k);
                        }
                    }
                    let longest = cols.iter().map(|c| c.2).fold(0.0, f64::max);
                    let mut at = vec![(0.0, 0.0); list.len()];
                    let mut along = 0.0;
                    for (ks, deep, len) in &cols {
                        let mut across = (longest - len) / 2.0;
                        for &k in ks {
                            let (bdeep, blen) = flip(sizes[k].3, sizes[k].4);
                            at[k] = flip(along + (deep - bdeep) / 2.0, across);
                            across += blen + apart;
                        }
                        along += deep + apart;
                    }
                    Ok(at)
                };
                let mut order: Vec<usize> = (0..list.len()).collect();
                let mut at = match pack(&order) {
                    Ok(at) => at,
                    Err(k) => {
                        let c = &list[k].0;
                        short = c
                            .group
                            .clone()
                            .unwrap_or_else(|| nodes[c.members[0]].name.clone());
                        continue;
                    }
                };
                // on a dense board, blocks with many arrows between them are brought together
                if pairs.len() > BIG && 2 * pairs.len() > 3 * nodes.len() {
                    let length = |at: &[(f64, f64)]| -> f64 {
                        let mid =
                            |k: usize| (at[k].0 + sizes[k].3 / 2.0, at[k].1 + sizes[k].4 / 2.0);
                        pairs
                            .iter()
                            .map(|&(a, b)| {
                                let (p, q) = (mid(of[a]), mid(of[b]));
                                (p.0 - q.0).abs() + (p.1 - q.1).abs()
                            })
                            .sum()
                    };
                    let mut best = length(&at);
                    for _round in 0..8 {
                        let mut better = false;
                        for x in 0..order.len() {
                            for y in x + 1..order.len() {
                                order.swap(x, y);
                                match pack(&order) {
                                    Ok(next) if length(&next) < best - 1e-9 => {
                                        best = length(&next);
                                        at = next;
                                        better = true;
                                    }
                                    _ => order.swap(x, y),
                                }
                            }
                        }
                        if !better {
                            break;
                        }
                    }
                }
                for (k, &(bx, by)) in at.iter().enumerate() {
                    let (c, (per, cw, ch, w, _)) = (&list[k].0, sizes[k]);
                    let inner = per as f64 * cw + (per - 1) as f64 * gutter;
                    let (lead, top) = match c.group {
                        Some(_) => ((w - inner) / 2.0, FRAME_PAD + FRAME_TITLE),
                        None => (0.0, 0.0),
                    };
                    for (m, &i) in c.members.iter().enumerate() {
                        let n = &mut nodes[i];
                        n.x = origin.0
                            + bx
                            + lead
                            + (m % per) as f64 * (cw + gutter)
                            + (cw - n.w) / 2.0;
                        n.y = origin.1
                            + by
                            + top
                            + (m / per) as f64 * (ch + gutter)
                            + (ch - n.h) / 2.0;
                    }
                }
                return Ok(());
            }
        }
    }
    Err(short)
}

/// Which side to leave `n` by and enter `m` by, for a layout that flows `right` or down.
fn sides(a: &Node, b: &Node, right: bool, forward: bool, same: bool) -> (u8, u8) {
    // Box sides run top, right, bottom, left; a triangle's run right edge, base, left edge.
    let pick = |n: &Node, boxs: u8, tri: u8| if n.kind == "tri" { tri } else { boxs };
    if same {
        // Two nodes in one layer: leave by the near cross side.
        return if right {
            (pick(a, 2, 1), pick(b, 0, 0))
        } else {
            (pick(a, 1, 0), pick(b, 3, 2))
        };
    }
    match (right, forward) {
        (true, true) => (pick(a, 1, 0), pick(b, 3, 2)),
        (true, false) => (pick(a, 3, 2), pick(b, 1, 0)),
        (false, true) => (pick(a, 2, 1), pick(b, 0, 0)),
        (false, false) => (pick(a, 0, 0), pick(b, 2, 1)),
    }
}

/// Sides from where two placed nodes actually are (A-270 G1): one above the other leave and enter
/// by the bottom and top; side by side by the facing sides; apart on both axes by the facing
/// sides when the side gap is the wider. The same rule as a free end's re-pick in a reroute.
fn placed_sides(a: &Node, b: &Node) -> (u8, u8) {
    let (ba, bb) = (
        [a.x, a.y, a.x + a.w, a.y + a.h],
        [b.x, b.y, b.x + b.w, b.y + b.h],
    );
    let (dx, dy) = (
        (bb[0] + bb[2] - ba[0] - ba[2]) / 2.0,
        (bb[1] + bb[3] - ba[1] - ba[3]) / 2.0,
    );
    let vgap = if dy >= 0.0 {
        bb[1] - ba[3]
    } else {
        ba[1] - bb[3]
    };
    let xgap = if dx >= 0.0 {
        bb[0] - ba[2]
    } else {
        ba[0] - bb[2]
    };
    let xover = ba[0] < bb[2] && bb[0] < ba[2];
    let level = (ba[1] < bb[3] && bb[1] < ba[3]) || (!xover && xgap > vgap.max(0.0));
    let (sa, sb) = match (level, if level { dx >= 0.0 } else { dy >= 0.0 }) {
        (true, true) => (1, 3),
        (true, false) => (3, 1),
        (false, true) => (2, 0),
        (false, false) => (0, 2),
    };
    let tri = |n: &Node, s: u8| {
        if n.kind == "tri" {
            match s {
                1 => 0,
                3 => 2,
                _ => 1,
            }
        } else {
            s
        }
    };
    (tri(a, sa), tri(b, sb))
}

/// The most meanings a colour key holds, and the most before a note says they are too many.
const MAX_KEY: usize = 12;
const KEY_KINDS: usize = 5;
/// The height of a key shape, and its room from the diagram.
const KEY_H: f64 = 0.045;
const KEY_GAP: f64 = 0.03;

/// `colours: {meaning: colour}`, as `(meaning, #rrggbb)`.
fn key_of(args: &Value) -> Result<Vec<(String, String)>, String> {
    let given = args.get("colours").or_else(|| args.get("colors"));
    let map = match given {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Object(m)) if m.len() <= MAX_KEY => m,
        Some(Value::Object(_)) => return Err(format!("colours: at most {MAX_KEY} meanings")),
        Some(_) => return Err("colours: {meaning: colour}".into()),
    };
    let mut key = Vec::new();
    for (meaning, colour) in map {
        let words = meaning.trim();
        if words.is_empty() || words.chars().count() > 40 || words.contains('\n') {
            return Err("colours: each meaning is one line of up to 40 characters".into());
        }
        let colour = look::colour(colour, &format!("colours.{words}"))?;
        key.push((words.to_string(), colour));
    }
    Ok(key)
}

/// The key: one small shape per meaning, filled with its colour and holding its words, in a
/// row under the diagram (over it when the page ends first). `spots` are the diagram's boxes.
fn key_items(
    key: &[(String, String)],
    spots: &[[f64; 4]],
    nonce: &str,
    auto: bool,
    mut id: impl FnMut() -> String,
) -> Result<Option<Vec<Value>>, String> {
    let (page_x, page_y) = (crate::edit::PAGE_X, crate::edit::PAGE_Y);
    let (left, top, bottom) = spots.iter().fold((f64::MAX, f64::MAX, f64::MIN), |m, b| {
        (m.0.min(b[0]), m.1.min(b[1]), m.2.max(b[3]))
    });
    let widths: Vec<f64> = key
        .iter()
        .map(|(words, _)| (words.chars().count() as f64 * CHAR_W + 0.03).max(0.07))
        .collect();
    // a chip wider than the room right of the diagram moves the key left, not off the page
    let widest = widths.iter().fold(0.0_f64, |m, w| m.max(*w));
    if widest > page_x.1 - page_x.0 {
        return Ok(None);
    }
    let left = left.min(page_x.1 - widest);
    let step = KEY_H + 0.01;
    let mut rows = 1.0;
    let mut x = left;
    for w in &widths {
        if x + w > page_x.1 && x > left {
            (x, rows) = (left, rows + 1.0);
        }
        x += w + 0.012;
    }
    let (below, above) = (bottom + KEY_GAP, top - KEY_GAP - rows * step);
    let mut y = if below + rows * step <= page_y.1 {
        below
    } else if above >= page_y.0 {
        above
    } else {
        return Ok(None);
    };
    let mut out = Vec::new();
    let mut x = left;
    for (j, ((words, fill), w)) in key.iter().zip(&widths).enumerate() {
        if x + w > page_x.1 && x > left {
            (x, y) = (left, y + step);
        }
        let edge = look::darker(fill).map_or(INK, |step| step.1);
        let st = look::requested(&json!({"style":{"fill":fill,"stroke":edge}}))?;
        let i = id();
        let name = format!("{}{nonce}-{j}", crate::readability::KEY_PREFIX);
        let sh = json!({"k":"rect","n":name,"f":false,"l":words,"rf":i});
        let mut f = json!({"t":"s","id":i,"c":INK,"w":LINE_W,
            "pts":[r(x),r(y),0.5,r(x + w),r(y + KEY_H),0.5],"sh":sh});
        look::apply(&mut f, &st)?;
        if auto {
            look::contrast(&mut f, &st);
        }
        out.push(f);
        x += w + 0.012;
    }
    Ok(Some(out))
}

/// Lay out a diagram. `args` is the tool's argument object; `nonce` makes the item ids
/// unique to this call. Err is a short plain reason the agent may be told (it never names
/// anything outside the call's own arguments).
pub fn layout(args: &Value, nonce: &str, auto: bool) -> Result<Laid, String> {
    let nodes_in = args
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= MAX_NODES)
        .ok_or(format!("nodes: give 1 to {MAX_NODES}"))?;
    let edges_in = match args.get("edges") {
        None | Some(Value::Null) => &Vec::new(),
        Some(e) => e
            .as_array()
            .filter(|a| a.len() <= MAX_EDGES)
            .ok_or(format!("edges: give at most {MAX_EDGES}"))?,
    };
    let right = match args.get("direction").and_then(Value::as_str) {
        None | Some("right") => true,
        Some("down") => false,
        _ => return Err("direction: right or down".into()),
    };
    let partners = match args.get("align").and_then(Value::as_str) {
        None => false,
        Some("partners") => true,
        Some("none") => false,
        _ => return Err("align: partners or none".into()),
    };
    let asked_frames = match args.get("group_frames") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return Err("group_frames: true or false".into()),
    };
    let ox = args
        .pointer("/origin/x")
        .and_then(Value::as_f64)
        .unwrap_or(0.05);
    let oy = args
        .pointer("/origin/y")
        .and_then(Value::as_f64)
        .unwrap_or(0.05);
    if !(crate::edit::PAGE_X.0..=crate::edit::PAGE_X.1).contains(&ox)
        || !(crate::edit::PAGE_Y.0..=crate::edit::PAGE_Y.1).contains(&oy)
    {
        return Err(format!(
            "origin: x {ox}, y {oy} is off the page ({}); the page corner is allowed",
            crate::edit::page_words()
        ));
    }

    // every style fault of every node and edge in one reply
    let mut bad = Vec::new();
    for n in nodes_in {
        let who = s(n, "name").unwrap_or("?");
        bad.extend(
            look::style_errors(n)
                .iter()
                .map(|e| format!("node {who}: {e}")),
        );
    }
    for e in edges_in {
        let (a, b) = (s(e, "from").unwrap_or("?"), s(e, "to").unwrap_or("?"));
        bad.extend(
            look::style_errors(e)
                .iter()
                .map(|x| format!("edge {a} to {b}: {x}")),
        );
    }
    if !bad.is_empty() {
        return Err(crate::edit::all_faults(bad));
    }

    // a text that came from Mermaid may be as long as a label on the board
    let mermaid = args.get("mermaid") == Some(&Value::Bool(true));
    let (longest, rows) = if mermaid {
        (crate::room::MAX_LABEL_CHARS, crate::room::MAX_TEXT_LINES)
    } else {
        (MAX_LABEL, 4)
    };
    let titles = match args.get("groups") {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(m)) => m.clone(),
        _ => return Err("groups: {group: frame title}".into()),
    };
    for (g, title) in &titles {
        let ok = title.as_str().is_some_and(|t| {
            !t.trim().is_empty() && t.chars().count() <= longest && !t.contains('\n')
        });
        if !ok {
            return Err(format!(
                "groups.{g}: a title, one line, up to {longest} characters"
            ));
        }
        if !nodes_in.iter().any(|n| s(n, "group") == Some(g.as_str())) {
            return Err(format!("groups.{g}: no node has that group"));
        }
    }

    let key = key_of(args)?;

    let mut nodes: Vec<Node> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for n in nodes_in {
        let name = s(n, "name").filter(|x| valid_id(x) && !x.starts_with("cyl_"));
        let name = name.ok_or("node name: letters, digits, - and _, up to 40")?;
        if at.insert(name.to_string(), nodes.len()).is_some() {
            return Err("node names must be different".into());
        }
        // A blank text means a shape without a label.
        let text = match s(n, "text") {
            Some(t) if t.trim().is_empty() => String::new(),
            t => t.unwrap_or(name).to_string(),
        };
        if text.chars().count() > longest || text.lines().count() > rows {
            return Err(format!(
                "node text: up to {longest} characters, {rows} lines"
            ));
        }
        let (kind, rr) = match s(n, "shape") {
            None => ("rect", None),
            Some("text") => ("text", None),
            Some(k) => look::kind(k).ok_or(format!("shape: {}, text", look::KINDS))?,
        };
        let mut style = look::requested(n)?;
        look::emphasise(n, &mut style)?;
        if kind != "text"
            && n.get("emphasis") == Some(&json!(true))
            && style.get("stroke") == Some(&json!("safe-blue"))
        {
            style
                .entry("fill")
                .or_insert_with(|| json!("light-safe-blue"));
        }
        let group = match s(n, "group") {
            None => None,
            Some(g) if valid_group(g) => Some(g.to_string()),
            _ => return Err("group: letters, digits, space, - _ ( ), up to 40".into()),
        };
        let title = group.as_deref().map_or_else(String::new, |g| {
            let given = titles.get(g).and_then(Value::as_str);
            given.map_or_else(|| default_title(g), str::to_string)
        });
        // The label wraps to the shape, so size it for its text: a shape that holds its text
        // in less of the box (an ellipse, a diamond, a triangle) is made bigger for it.
        let (cw, lines) = text_size(&text);
        let fac = match kind {
            "ellipse" | "diamond" | "tri" => 1.5,
            "hex" | "para" | "cyl" | "doc" => 1.25,
            _ => 1.0,
        };
        let pad = 0.03;
        let text_w = cw as f64 * CHAR_W * fac;
        let w = (text_w + pad * 2.0).clamp(MIN_W, 0.30);
        // text that does not fit one line wraps: count the lines it needs
        let per_line = ((w - pad * 2.0) / (fac * CHAR_W)).max(1.0);
        let wrapped: usize = text
            .lines()
            .map(|l| (l.chars().count() as f64 / per_line).ceil().max(1.0) as usize)
            .sum();
        let rows = wrapped.max(lines);
        let h = (rows as f64 * LINE_H * fac.max(1.1) + pad * 1.4).max(MIN_H);
        // optional plan: x and y together place the node, w and h size it
        let num = |k: &str| -> Result<Option<f64>, String> {
            match n.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .map(Some)
                    .ok_or(format!("node {k}: a number in page units")),
            }
        };
        let (px, py, pw, ph) = (num("x")?, num("y")?, num("w")?, num("h")?);
        if px.is_some() != py.is_some() {
            return Err("node x and y: give both or neither".into());
        }
        let w = match pw {
            Some(v) if (0.02..=3.0).contains(&v) => v,
            Some(_) => {
                return Err(format!(
                    "node {name}: w 0.02 to 3.0 page units (a frame may span the page)"
                ));
            }
            None => w,
        };
        // a text node with a width of its own wraps at it
        let (text, h) = if kind == "text" && pw.is_some() {
            let text = wrap(&text, (w / CHAR_W).floor() as usize);
            let rows = text.lines().count().max(1) as f64;
            (text, (rows * LINE_H * 1.1 + pad * 1.4).max(MIN_H))
        } else {
            (text, h)
        };
        let h = match ph {
            Some(v) if (0.02..=1.6875).contains(&v) => v,
            Some(_) => {
                return Err(format!(
                    "node {name}: h 0.02 to 1.6875 page units (a frame may span the page)"
                ));
            }
            None => h,
        };
        // wrapped text: the node is as tall as its lines need at this width
        let h = if kind != "text" && style.get("wrap") == Some(&json!(true)) {
            let mut v = json!({"id":"n","c":INK,"w":LINE_W,"pts":[0.0,0.0,0.5,w,h,0.5],
                "sh":{"k":kind,"l":text}});
            look::apply(&mut v, &style)?;
            look::grow_wrapped(&mut v);
            v["pts"][4].as_f64().unwrap_or(h)
        } else {
            h
        };
        let fixed = match (px, py) {
            (Some(x), Some(y)) => {
                if !(-1.0..=2.0).contains(&x)
                    || !(-0.5625..=1.125).contains(&y)
                    || x + w > 2.0
                    || y + h > 1.125
                {
                    return Err(format!(
                        "node {name}: x {x:.3}..{:.3}, y {y:.3}..{:.3} is past the page ({}); move it inside the page",
                        x + w,
                        y + h,
                        crate::edit::page_words()
                    ));
                }
                Some((x, y))
            }
            _ => None,
        };
        let level_with = match n.get("level_with") {
            None | Some(Value::Null) => None,
            Some(Value::String(x)) if valid_id(x) => Some(x.clone()),
            _ => return Err("node level_with: the name of another node of this call".into()),
        };
        nodes.push(Node {
            level_with,
            fixed,
            name: name.to_string(),
            text,
            kind,
            rr,
            style,
            group,
            title,
            w,
            h,
            layer: 0,
            x: 0.0,
            y: 0.0,
        });
    }

    let targets: Vec<Option<usize>> = nodes
        .iter()
        .map(|n| match &n.level_with {
            None => Ok(None),
            Some(t) => match at.get(t) {
                Some(&j) if t != &n.name => Ok(Some(j)),
                _ => Err("node level_with: the name of another node of this call".to_string()),
            },
        })
        .collect::<Result<_, _>>()?;
    struct Edge {
        a: usize,
        b: usize,
        label: String,
        heads: &'static str,
        style: serde_json::Map<String, Value>,
        name: Option<String>,
        /// The sides the caller chose (0 top, 1 right, 2 bottom, 3 left): pinned.
        from_side: Option<u8>,
        to_side: Option<u8>,
        /// Which side of its line the caller wants the label on, as a unit direction.
        label_side: Option<(&'static str, (f64, f64))>,
        /// Which end of its line the caller wants the label by.
        label_at: Option<End>,
    }
    let mut edges: Vec<Edge> = Vec::new();
    for e in edges_in {
        let find = |k: &str| s(e, k).and_then(|n| at.get(n).copied());
        let (a, b) = (find("from"), find("to"));
        let (Some(a), Some(b)) = (a, b) else {
            return Err("edge: from and to must name nodes of this call".into());
        };
        if nodes[a].kind == "text" || nodes[b].kind == "text" {
            return Err("edge: a text node is free text and takes no arrow; use a shape".into());
        }
        if a == b {
            return Err("edge: from and to must differ".into());
        }
        let label = s(e, "label").filter(|l| !l.trim().is_empty());
        let label = label.unwrap_or("").to_string();
        if label.chars().count() > longest || label.contains('\n') {
            return Err(format!("edge label: up to {longest} characters, one line"));
        }
        let heads = match s(e, "dir") {
            None | Some("forward") => "end",
            Some("back") => "start",
            Some("both") => "both",
            Some("none") => "none",
            _ => return Err("dir: forward, back, both or none".into()),
        };
        let mut style = look::requested(e)?;
        look::emphasise(e, &mut style)?;
        let name = match e.get("name").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => {
                let n = v
                    .as_str()
                    .filter(|n| valid_id(n) && !n.starts_with("cyl_"))
                    .ok_or("edge name: letters, digits, - and _, up to 40")?;
                if at.contains_key(n) || edges.iter().any(|x| x.name.as_deref() == Some(n)) {
                    return Err(format!(
                        "edge name {n}: already a node or edge of this call"
                    ));
                }
                Some(n.to_string())
            }
        };
        let side = |k: &str| {
            e.get(k)
                .filter(|v| !v.is_null())
                .map(|v| crate::edit::side_val(v, k))
                .transpose()
        };
        let (from_side, to_side) = (side("from_side")?, side("to_side")?);
        let label_side = match e.get("label_side").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => Some(match v.as_str() {
                Some("above" | "top") => ("above", (0.0, -1.0)),
                Some("below" | "bottom") => ("below", (0.0, 1.0)),
                Some("left") => ("left", (-1.0, 0.0)),
                Some("right") => ("right", (1.0, 0.0)),
                _ => return Err("label_side: above, below, left or right".into()),
            }),
        };
        let label_at = match e.get("label_at").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => Some(match v.as_str() {
                Some("start") => End::First,
                Some("end") => End::Last,
                _ => return Err("label_at: start or end".into()),
            }),
        };
        edges.push(Edge {
            a,
            b,
            label,
            heads,
            style,
            name,
            from_side,
            to_side,
            label_side,
            label_at,
        });
    }

    // Layers: the longest path from a node with nothing leading to it, over the edges that
    // do not close a cycle. n passes are enough for any acyclic graph.
    let n = nodes.len();
    let pairs: Vec<(usize, usize)> = edges.iter().map(|e| (e.a, e.b)).collect();
    let back = crate::order::back_edges(n, &pairs);
    for _ in 0..n {
        let mut moved = false;
        for (e, _) in edges.iter().zip(&back).filter(|(_, &back)| !back) {
            let want = nodes[e.a].layer + 1;
            if want < n && nodes[e.b].layer < want {
                nodes[e.b].layer = want;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let depth = nodes.iter().map(|n| n.layer).max().unwrap_or(0) + 1;
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for (i, nd) in nodes.iter().enumerate() {
        cols[nd.layer].push(i);
    }
    // Keep grouped nodes next to each other within a layer.
    for c in &mut cols {
        c.sort_by(|&i, &j| (&nodes[i].group, i).cmp(&(&nodes[j].group, j)));
    }
    // fewer crossings: reorder within the layers, groups kept together (A-281)
    let groups: Vec<Option<usize>> = nodes
        .iter()
        .map(|nd| {
            nd.group
                .as_ref()
                .and_then(|g| nodes.iter().position(|m| m.group.as_ref() == Some(g)))
        })
        .collect();
    crate::order::untangle(&mut cols, &pairs, &groups);
    // A layer longer than the page is cut into several columns (rows, going down), so a wide
    // tier uses the whole page instead of running off it. The nodes take the new layer numbers,
    // so their arrows leave and enter by the sides that face each other.
    let along: Vec<f64> = nodes
        .iter()
        .map(|n| if right { n.h } else { n.w })
        .collect();
    let cut = |cols: &[Vec<usize>], room: f64| -> Vec<Vec<usize>> {
        let mut cut: Vec<Vec<usize>> = Vec::new();
        for c in cols {
            let mut part: Vec<usize> = Vec::new();
            let mut len = 0.0;
            for &i in c {
                let add = along[i] + if part.is_empty() { 0.0 } else { GAP_NODE };
                if !part.is_empty() && len + add > room {
                    cut.push(std::mem::take(&mut part));
                    len = 0.0;
                }
                len += along[i] + if part.is_empty() { 0.0 } else { GAP_NODE };
                part.push(i);
            }
            if !part.is_empty() {
                cut.push(part);
            }
        }
        cut
    };
    let room = |ox: f64, oy: f64| if right { 1.05 - oy } else { 1.9 - ox };
    // A big diagram is never turned away for its size while the page can hold it: when the
    // layers do not fit from the default origin they start at the page corner, and when they
    // still do not fit the nodes fill a grid in layer order.
    let big = n > BIG;
    let mut tries = vec![(ox, oy, cut(&cols, room(ox, oy)), false)];
    // Mermaid text says nothing of a place, so a diagram from it starts at the corner too
    if big || mermaid {
        let (cx, cy) = if args.get("origin").is_some_and(|o| !o.is_null()) {
            (ox, oy)
        } else {
            (-0.95, -0.45)
        };
        tries.push((cx, cy, cut(&cols, room(cx, cy)), false));
        if big {
            tries.push((cx, cy, cut(&[cols.concat()], room(cx, cy)), true));
        }
    }
    // Each layer is as thick as its biggest node and as long as its nodes plus gaps; layers
    // are centred on the longest one. When the diagram is too big for the page the gaps are
    // tightened in steps before it is refused.
    // every node placed by hand: the caller chose the positions, so no fit check (each node is
    // checked against the page when it is read)
    let all_fixed = nodes.iter().all(|n| n.fixed.is_some());
    let mut fit = Err(String::new());
    let mut notes_first: Vec<String> = Vec::new();
    let links: Vec<(usize, usize, usize)> = edges
        .iter()
        .map(|e| (e.a, e.b, e.label.chars().count()))
        .collect();
    // a dense diagram with groups is laid out block by block, each group in its frame
    let distinct: std::collections::HashSet<&str> = nodes.iter().filter_map(Node::framed).collect();
    let dense_groups = distinct.len() > 1;
    let mut blocked = false;
    if big && dense_groups && asked_frames != Some(false) && nodes.iter().all(|n| n.fixed.is_none())
    {
        let from = if args.get("origin").is_some_and(|o| !o.is_null()) {
            (ox, oy)
        } else {
            (-0.95, -0.52)
        };
        match place_blocks(&mut nodes, &pairs, right, from) {
            Ok(()) => (blocked, fit) = (true, Ok(())),
            Err(g) => notes_first.push(format!(
                "group {g} did not fit the page as a block: draw it in its own call or shorten its text"
            )),
        }
    }
    let group_frames = blocked || asked_frames == Some(true);
    for (ox, oy, cols, grid) in tries.iter().filter(|_| !blocked) {
        let (ox, oy) = (*ox, *oy);
        // the layer numbers this try reads while it lines partners up
        for (li, c) in cols.iter().enumerate() {
            for &i in c {
                nodes[i].layer = li;
            }
        }
        let thick: Vec<f64> = cols
            .iter()
            .map(|c| {
                c.iter()
                    .map(|&i| if right { nodes[i].w } else { nodes[i].h })
                    .fold(0.0, f64::max)
            })
            .collect();
        let steps = [
            (GAP_LAYER, GAP_NODE),
            (0.08, 0.03),
            (0.065, 0.025),
            (0.04, 0.012),
        ];
        for &(gap_layer, gap_node) in &steps[..if big { 4 } else { 3 }] {
            let span = |c: &Vec<usize>| -> f64 {
                c.iter().map(|&i| along[i]).sum::<f64>()
                    + gap_node * (c.len().saturating_sub(1)) as f64
            };
            let longest = cols.iter().map(span).fold(0.0, f64::max);
            // a labelled fan-out keeps room for each label on the arrow's own last run; the
            // tighter steps drop it, so a diagram that fitted still fits
            let room = |li: usize| -> f64 {
                if !right || gap_layer < GAP_LAYER {
                    return 0.0;
                }
                edges
                    .iter()
                    .filter(|e| {
                        nodes[e.a].layer == li
                            && nodes[e.b].layer == li + 1
                            && edges.iter().filter(|o| o.a == e.a).count() > 1
                    })
                    .map(|e| 2.0 * label_room(&e.label))
                    .fold(0.0, f64::max)
            };
            let after: Vec<f64> = (0..cols.len()).map(room).collect();
            let mut pos = 0.0;
            for (li, c) in cols.iter().enumerate() {
                let mut off = (longest - span(c)) / 2.0;
                for &i in c {
                    let (w, h) = (nodes[i].w, nodes[i].h);
                    // Centre each node across its layer's thickness.
                    let across = (thick[li] - if right { w } else { h }) / 2.0;
                    if right {
                        nodes[i].x = ox + pos + across;
                        nodes[i].y = oy + off;
                        off += h + gap_node;
                    } else {
                        nodes[i].x = ox + off;
                        nodes[i].y = oy + pos + across;
                        off += w + gap_node;
                    }
                }
                pos += thick[li] + gap_layer.max(after[li]);
            }
            if group_frames {
                place_framed(
                    &mut nodes,
                    cols,
                    &links,
                    right,
                    (ox, oy),
                    gap_layer,
                    gap_node,
                );
            } else if partners || targets.iter().any(Option::is_some) {
                // line the layers up in order: a node sits level with the node it names, or with
                // the middle of its partners in the layers before it; then the nodes of a layer are
                // pushed apart by the gap, going down (or across)
                let size = |nodes: &[Node], i: usize| if right { nodes[i].h } else { nodes[i].w };
                let start = |nodes: &[Node], i: usize| if right { nodes[i].y } else { nodes[i].x };
                let base = if right { oy } else { ox };
                for (li, c) in cols.iter().enumerate() {
                    let mut want: Vec<(f64, usize)> = Vec::new();
                    for &i in c {
                        let mut centre = start(&nodes, i) + size(&nodes, i) / 2.0;
                        let before = |j: usize| nodes[j].layer < li;
                        if let Some(j) = targets[i].filter(|&j| before(j)) {
                            centre = start(&nodes, j) + size(&nodes, j) / 2.0;
                        } else if partners {
                            let ps: Vec<f64> = edges
                                .iter()
                                .filter(|e| e.b == i && before(e.a))
                                .map(|e| start(&nodes, e.a) + size(&nodes, e.a) / 2.0)
                                .collect();
                            if !ps.is_empty() {
                                centre = ps.iter().sum::<f64>() / ps.len() as f64;
                            }
                        }
                        want.push((centre, i));
                    }
                    want.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    let mut edge = f64::MIN;
                    let mut tops: Vec<(usize, f64)> = Vec::new();
                    for (centre, i) in want {
                        let top = (centre - size(&nodes, i) / 2.0).max(edge);
                        edge = top + size(&nodes, i) + gap_node;
                        tops.push((i, top));
                    }
                    let lift = tops.iter().map(|t| t.1).fold(f64::MAX, f64::min);
                    let down = if lift < base { base - lift } else { 0.0 };
                    for (i, top) in tops {
                        if right {
                            nodes[i].y = top + down;
                        } else {
                            nodes[i].x = top + down;
                        }
                    }
                }
            }
            for nd in nodes.iter_mut() {
                if let Some((x, y)) = nd.fixed {
                    nd.x = x;
                    nd.y = y;
                }
            }
            // every box that has to be on the page: the nodes, and the group frames when drawn
            let mut spots: Vec<[f64; 4]> = nodes
                .iter()
                .map(|n| [n.x, n.y, n.x + n.w, n.y + n.h])
                .collect();
            if group_frames {
                spots.extend(group_rects(&nodes).into_iter().map(|g| g.1));
            }
            let (far_x, far_y) = spots
                .iter()
                .fold((0.0f64, 0.0f64), |m, b| (m.0.max(b[2]), m.1.max(b[3])));
            // the bounding box only has to be on the page (A-270 91)
            let (page_x, page_y) = (crate::edit::PAGE_X, crate::edit::PAGE_Y);
            if !all_fixed
                && (far_x > page_x.1
                    || far_y > page_y.1
                    || spots.iter().any(|b| b[0] < page_x.0 || b[1] < page_y.0))
            {
                let hint = misfit_hint(&nodes, far_x - ox, far_y - oy);
                fit = Err(format!(
                    "the diagram does not fit: it needs {:.2} across and {:.2} down but the page gives {:.2} and {:.2} from the origin; {hint}",
                    far_x - ox,
                    far_y - oy,
                    page_x.1 - ox,
                    page_y.1 - oy
                ));
                continue;
            }
            fit = Ok(());
            break;
        }
        if fit.is_ok() {
            if *grid {
                notes_first.push("placed as a grid: the layers do not fit the page".into());
            }
            break;
        }
    }
    fit?;

    let mut frames: Vec<Value> = Vec::new();
    let mut lane_runs: Vec<(usize, Vec<(f64, f64)>)> = Vec::new();
    let mut k = 0usize;
    let mut id = || {
        k += 1;
        format!("{nonce}{k}")
    };
    // group frames go in first, so the members and arrows are drawn over them
    let mut framed: Vec<String> = Vec::new();
    let mut frame_notes: Vec<String> = Vec::new();
    if !group_frames && asked_frames.is_none() && nodes.iter().any(|n| n.group.is_some()) {
        frame_notes
            .push("groups are only tags: group_frames: true draws a frame round each".into());
    }
    if group_frames {
        let rects = group_rects(&nodes);
        if rects.is_empty() {
            frame_notes.push("group_frames: no node has a group, so no frame is drawn".into());
        }
        if partners || targets.iter().any(Option::is_some) {
            frame_notes.push("align and level_with are not applied with group_frames".into());
        }
        let untitled: Vec<&str> = rects
            .iter()
            .map(|(g, _)| g.as_str())
            .filter(|g| titles.get(*g).is_none())
            .take(5)
            .collect();
        if !untitled.is_empty() {
            frame_notes.push(format!(
                "no groups title for {}: titles are made from the group names; give groups: {{group: title}}",
                untitled.join(", ")
            ));
        }
        for (g, b) in &rects {
            // the frame goes by its group's name unless the call already uses it
            let taken =
                |w: &str| at.contains_key(w) || edges.iter().any(|e| e.name.as_deref() == Some(w));
            let id_of = g.replace([' ', '(', ')'], "-");
            let mut name = if taken(&id_of) || id_of.starts_with("cyl_") {
                format!("frame-{}", id_of.chars().take(34).collect::<String>())
            } else {
                id_of
            };
            // two titles may differ only in what a name cannot hold
            if framed.contains(&name) {
                name = format!(
                    "{}-{}",
                    name.chars().take(36).collect::<String>(),
                    framed.len()
                );
            }
            if taken(&name) {
                return Err(format!("group {g}: rename the node or edge called {name}"));
            }
            let i = id();
            let title = nodes.iter().find(|n| n.framed() == Some(g.as_str()));
            let title = title.map_or(g.as_str(), |n| n.title.as_str());
            let sh = json!({"k":"frame","n":name,"f":false,"l":title,"g":[g],"rf":i});
            frames.push(json!({"t":"s","id":i,"c":INK,"w":LINE_W,
                "pts":[r(b[0]),r(b[1]),0.5,r(b[2]),r(b[3]),0.5],"sh":sh}));
            framed.push(name);
        }
        // placed nodes are where the caller put them, so their frames may meet
        for (k, (g, a)) in rects.iter().enumerate() {
            for (h, b) in &rects[k + 1..] {
                if a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3] {
                    frame_notes.push(format!(
                        "group frames {g} and {h} overlap: move their nodes"
                    ));
                }
            }
        }
    }
    for (at_node, nd) in nodes.iter().enumerate() {
        if nd.kind == "text" && nd.text.is_empty() {
            if edges.iter().any(|e| e.a == at_node || e.b == at_node) {
                return Err(format!(
                    "node {}: an arrow needs some text to end on",
                    nd.name
                ));
            }
            frame_notes.push(format!("{}: empty text, nothing drawn", nd.name));
            continue;
        }
        if nd.kind == "text" {
            // a free text: no outline, ink text; it takes part in the layout like a shape
            let i = id();
            let mut f = json!({"t":"s","id":i,"c":INK,"w":0.02,"txt":nd.text,
                "sh":{"k":"text","rf":nd.name},"pts":[r(nd.x),r(nd.y),0.5]});
            look::apply(&mut f, &nd.style)?;
            frames.push(f);
            continue;
        }
        let mut sh = json!({"k":nd.kind,"n":nd.name,"f":false});
        if !nd.text.is_empty() {
            sh["l"] = json!(nd.text);
        }
        if let Some(rr) = nd.rr {
            sh["rr"] = json!(rr);
        }
        if let Some(g) = nd.group.as_ref().map(|g| json!([g])) {
            sh["g"] = g;
        }
        let i = id();
        sh["rf"] = json!(i);
        let mut f = json!({"t":"s","id":i,"c":INK,"w":LINE_W,
            "pts":[r(nd.x),r(nd.y),0.5,r(nd.x+nd.w),r(nd.y+nd.h),0.5],"sh":sh});
        look::apply(&mut f, &nd.style)?;
        if auto {
            look::contrast(&mut f, &nd.style);
        }
        frames.push(f);
    }
    // sides first, then spread the arrows that meet one side along it
    let mut picked: Vec<(u8, u8)> = edges
        .iter()
        .map(|e| {
            let (a, b) = (&nodes[e.a], &nodes[e.b]);
            let (sa, sb) = if blocked || a.fixed.is_some() || b.fixed.is_some() {
                placed_sides(a, b)
            } else {
                let same = a.layer == b.layer;
                let forward = a.layer < b.layer || (same && e.a < e.b);
                sides(a, b, right, forward, same)
            };
            (e.from_side.unwrap_or(sa), e.to_side.unwrap_or(sb))
        })
        .collect();
    // 4 or more arrows leaving one shape leave by one side, the one toward the middle of where
    // they go, each whose target lies wholly beyond that side; a pinned side stays
    for (i, a) in nodes.iter().enumerate().filter(|(_, a)| a.kind != "tri") {
        let out: Vec<usize> = (0..edges.len())
            .filter(|&k| edges[k].a == i && edges[k].from_side.is_none())
            .collect();
        if out.len() < 4 {
            continue;
        }
        let (dx, dy) = out.iter().fold((0.0, 0.0), |sum, &k| {
            let b = &nodes[edges[k].b];
            (
                sum.0 + (b.x + b.w / 2.0) - (a.x + a.w / 2.0),
                sum.1 + (b.y + b.h / 2.0) - (a.y + a.h / 2.0),
            )
        });
        let side: u8 = match (f64::abs(dx) >= f64::abs(dy), dx >= 0.0, dy >= 0.0) {
            (true, true, _) => 1,
            (true, false, _) => 3,
            (false, _, true) => 2,
            (false, _, false) => 0,
        };
        for k in out {
            let b = &nodes[edges[k].b];
            let beyond = match side {
                1 => b.x >= a.x + a.w,
                3 => b.x + b.w <= a.x,
                2 => b.y >= a.y + a.h,
                _ => b.y + b.h <= a.y,
            };
            if beyond {
                picked[k].0 = side;
            }
        }
    }
    let mut sp: Vec<look::SpreadEnd> = Vec::new();
    for (e, &(sa, sb)) in edges.iter().zip(&picked) {
        let (a, b) = (&nodes[e.a], &nodes[e.b]);
        let (pa, pb) = (mid(a, sa), mid(b, sb));
        sp.push((a.name.clone(), sa, look::along_side(sa, pb), None));
        sp.push((b.name.clone(), sb, look::along_side(sb, pa), None));
    }
    let mut ts = look::spread(&sp);
    // the page's own planner levels the free ends: a run whose partner lies across the side
    // meets it straight, and the ends that then collide move apart by the least gap
    {
        use wb_page::lanes::{replan, LEnd, Ln};
        use wb_page::shape::{BoxKind, Node as PNode};
        let mut pn: std::collections::HashMap<String, PNode> = std::collections::HashMap::new();
        for n in nodes.iter().filter(|n| n.kind != "frame") {
            if let Some(kind) = BoxKind::from_key(n.kind) {
                pn.insert(
                    n.name.clone(),
                    PNode {
                        kind,
                        bb: [n.x, n.y, n.x + n.w, n.y + n.h],
                    },
                );
            }
        }
        let lns: Vec<Ln> = edges
            .iter()
            .zip(&picked)
            .enumerate()
            .map(|(k, (e, &(sa, sb)))| Ln {
                id: k.to_string(),
                a: LEnd {
                    n: nodes[e.a].name.clone(),
                    s: sa,
                    t: ts[2 * k],
                    pin: 1,
                },
                b: LEnd {
                    n: nodes[e.b].name.clone(),
                    s: sb,
                    t: ts[2 * k + 1],
                    pin: 1,
                },
                p: [f64::MAX; 4],
                force: true,
            })
            .collect();
        // replan answers for the arrows whose ends are both known shapes, in order
        let known: Vec<usize> = (0..edges.len())
            .filter(|&k| {
                pn.contains_key(&nodes[edges[k].a].name) && pn.contains_key(&nodes[edges[k].b].name)
            })
            .collect();
        let sel: Vec<Ln> = known.iter().map(|&k| lns[k].clone()).collect();
        for (&k, d) in known.iter().zip(replan(&pn, &sel)) {
            if d.a.0 == picked[k].0 && d.b.0 == picked[k].1 {
                ts[2 * k] = d.a.1;
                ts[2 * k + 1] = d.b.1;
            }
        }
    }
    let mut said: Vec<Value> = Vec::new();
    let mut wanted: Vec<(usize, &str, (f64, f64))> = Vec::new();
    apart_facing(&nodes, &pairs, &picked, &mut ts);
    // the borders a routed arrow should cross, not run along
    let mut borders: Vec<[f64; 4]> = nodes
        .iter()
        .filter(|n| n.kind == "frame")
        .map(|n| [n.x, n.y, n.x + n.w, n.y + n.h])
        .collect();
    if group_frames {
        borders.extend(group_rects(&nodes).into_iter().map(|g| g.1));
    }
    let mut jobs: Vec<Job> = Vec::new();
    for (k, e) in edges.iter().enumerate() {
        let (a, b) = (&nodes[e.a], &nodes[e.b]);
        let (sa, sb) = picked[k];
        let (ta, tb) = (r(ts[2 * k]), r(ts[2 * k + 1]));
        let (pa, pb) = (mid_t(a, sa, ta), mid_t(b, sb, tb));
        let mut sh = json!({"k":"line","h":e.heads,
            "a":{"n":a.name,"s":sa,"t":ta},"b":{"n":b.name,"s":sb,"t":tb}});
        if !e.label.is_empty() {
            sh["l"] = json!(e.label);
        }
        for (end, side) in [("a", e.from_side), ("b", e.to_side)] {
            if side.is_some() {
                sh[end]["p"] = json!(1);
            }
        }
        let i = id();
        // a named arrow is known by its name from the start
        let known = e.name.clone().unwrap_or_else(|| i.clone());
        sh["rf"] = json!(known);
        said.push(json!({"from":a.name,"to":b.name,"id":known,"name":e.name}));
        if let Some((word, dir)) = e.label_side {
            wanted.push((frames.len(), word, dir));
        }
        let mut f = json!({"t":"s","id":i,"c":INK,"w":LINE_W,
            "pts":[r(pa.0),r(pa.1),0.5,r(pb.0),r(pb.1),0.5],"sh":sh});
        look::apply(&mut f, &e.style)?;
        // a coloured stroke colours the line, never the words (A-270 r7 127)
        if auto {
            look::contrast(&mut f, &e.style);
        }
        // an arrow to or from a placed node bends once by default; a plain straight run would
        // slant across the board when the two are not level
        let placed = blocked || nodes[e.a].fixed.is_some() || nodes[e.b].fixed.is_some();
        let route = e
            .style
            .get("route")
            .cloned()
            .or_else(|| placed.then(|| json!("elbow")));
        if let Some(rt) = route.as_ref() {
            let how = rt.as_str().unwrap_or("");
            match wb_page::route::RouteKind::from_key(how) {
                Some(wb_page::route::RouteKind::Smooth) => f["sh"]["rt"] = json!(how),
                Some(_) => {
                    let end = |n: &Node, s: u8, at: (f64, f64)| wb_page::route::End {
                        at,
                        out: Some(wb_page::route::normal(n.kind == "tri", s % 4)),
                    };
                    let rect = |n: &Node| [n.x, n.y, n.x + n.w, n.y + n.h];
                    let others: Vec<[f64; 4]> = nodes
                        .iter()
                        .filter(|n| n.name != a.name && n.name != b.name && n.kind != "frame")
                        .map(rect)
                        .collect();
                    f["sh"]["rt"] = json!(how);
                    jobs.push(Job {
                        frame: frames.len(),
                        a: end(a, sa, pa),
                        b: end(b, sb, pb),
                        others,
                        own: [rect(a), rect(b)],
                        avoid: f["sh"].get("av").is_none(),
                        elbow: how == "elbow",
                    });
                }
                None if how == "straight" => {}
                None => return Err("route: straight, elbow, curve, lazy or smooth".into()),
            }
        }
        frames.push(f);
    }
    for (i, run) in route_all(&jobs, &borders) {
        let w = &run[1..run.len() - 1];
        if !w.is_empty() {
            frames[i]["sh"]["w"] = json!(w.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>());
        }
    }
    for j in jobs.iter().filter(|j| j.elbow) {
        if let Some(w) = frames[j.frame]["sh"]["w"].as_array() {
            let at = |p: &Value| (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0));
            let mut run = vec![j.a.at];
            run.extend(w.iter().map(at));
            run.push(j.b.at);
            lane_runs.push((j.frame, run));
        }
    }
    // elbow runs that share a channel are pulled apart, as a later reroute would
    let gaps: Vec<f64> = lane_runs
        .iter()
        .map(|(i, _)| wb_page::lanes::lane_gap(frames[*i]["w"].as_f64().unwrap_or(LINE_W), None))
        .collect();
    let boxes: Vec<[f64; 4]> = nodes
        .iter()
        .filter(|n| n.kind != "frame")
        .map(|n| [n.x, n.y, n.x + n.w, n.y + n.h])
        .collect();
    let mut runs: Vec<Vec<(f64, f64)>> = lane_runs.iter().map(|(_, r)| r.clone()).collect();
    wb_page::lanes::separate_off(&mut runs, &gaps, &boxes, &borders);
    for ((i, _), run) in lane_runs.iter().zip(runs) {
        // a bend that lies on the line between its neighbours is no bend: a run that
        // levelled out to a straight line keeps no waypoints
        let mut kept: Vec<(f64, f64)> = vec![run[0]];
        for k in 1..run.len() - 1 {
            let (p, q, n) = (*kept.last().unwrap(), run[k], run[k + 1]);
            let cross = (q.0 - p.0) * (n.1 - q.1) - (q.1 - p.1) * (n.0 - q.0);
            if cross.abs() > 5e-4 * (n.0 - p.0).hypot(n.1 - p.1) {
                kept.push(q);
            }
        }
        let w: Vec<Value> = kept[1..]
            .iter()
            .map(|&(x, y)| {
                // a detour never leaves the page: both ends of a run share the coordinate, so a
                // clamped run stays straight (A-270 r8 135)
                let (px, py) = (crate::edit::PAGE_X, crate::edit::PAGE_Y);
                let x = x.clamp(px.0 + 0.002, px.1 - 0.002);
                let y = y.clamp(py.0 + 0.002, py.1 - 0.002);
                json!([r(x), r(y)])
            })
            .collect();
        if w.is_empty() {
            if let Some(sh) = frames[*i]["sh"].as_object_mut() {
                sh.remove("w");
            }
        } else {
            frames[*i]["sh"]["w"] = Value::Array(w);
        }
    }
    clear_titles(&mut frames);
    let mut notes = notes_first;
    notes.extend(frame_notes);
    notes.extend(place_labels(&mut frames, &wanted));
    // where along its line each label starts: the end the caller named, else for a fan-out the
    // arrow's own last run when the label fits there, clear of the shared trunk
    let label_faults = |frames: &[Value]| {
        let mut n: HashMap<String, usize> = HashMap::new();
        for f in crate::lint::lint(frames, 2000) {
            let kind = f["lint"].as_str().unwrap_or("");
            if let (true, Some(id)) = (kind.starts_with("label_"), f["id"].as_str()) {
                *n.entry(id.to_string()).or_default() += 1;
            }
        }
        n
    };
    let before = label_faults(&frames);
    // the labels moved without being asked, with the place each had
    let mut moved: Vec<(String, Option<Value>)> = Vec::new();
    for (e, said) in edges.iter().zip(&mut said) {
        let id = said["id"].clone();
        let Some(f) = frames.iter_mut().find(|f| f["sh"]["rf"] == id) else {
            continue;
        };
        if e.label.is_empty() {
            continue;
        }
        let fan = e.label_side.is_none() && edges.iter().filter(|o| o.a == e.a).count() > 1;
        let by_hand = ["lx", "ly", "ax", "ay", "lt"]
            .iter()
            .any(|k| f["sh"].get(*k).is_some());
        let end = e.label_at.or((fan && !by_hand).then_some(End::Last));
        let Some(end) = end else { continue };
        let need = e.label_at.map_or(label_room(&e.label), |_| 0.0);
        if let Some(t) = run_at(f, end, need) {
            let old = f["sh"].get("lt").cloned();
            f["sh"]["lt"] = json!(r(t));
            if let (None, Some(id)) = (e.label_at, id.as_str()) {
                moved.push((id.to_string(), old));
            }
        }
    }
    // a label that met new trouble on its own run goes back where it was
    if !moved.is_empty() {
        let after = label_faults(&frames);
        for (id, old) in moved {
            if after.get(&id) <= before.get(&id) {
                continue;
            }
            let f = frames.iter_mut().find(|f| f["sh"]["rf"] == id.as_str());
            if let Some(sh) = f.and_then(|f| f["sh"].as_object_mut()) {
                match old {
                    Some(t) => sh.insert("lt".into(), t),
                    None => sh.remove("lt"),
                };
            }
        }
    }
    let boxes = crate::lint::label_boxes(&frames);
    for said in &mut said {
        if let Some(b) = said["id"].as_str().and_then(|id| boxes.get(id)) {
            said["label_box"] = json!(b.map(r));
        }
    }
    if !key.is_empty() {
        // every box, arrow point, frame and arrow label: the key keeps off them all
        let mut spots: Vec<[f64; 4]> = nodes
            .iter()
            .map(|n| [n.x, n.y, n.x + n.w, n.y + n.h])
            .collect();
        for f in &frames {
            let pts = f["pts"].as_array().map_or(&[][..], Vec::as_slice);
            for p in pts.as_chunks::<3>().0 {
                if let (Some(x), Some(y)) = (p[0].as_f64(), p[1].as_f64()) {
                    spots.push([x, y, x, y]);
                }
            }
        }
        spots.extend(boxes.values().copied());
        match key_items(&key, &spots, nonce, auto, &mut id)? {
            Some(chips) => frames.extend(chips),
            None => notes.push(
                "colours: no room for the key off the diagram, so it is not drawn: add it by hand"
                    .into(),
            ),
        }
        if key.len() > KEY_KINDS {
            notes.push(format!(
                "colours: {} meanings; past {KEY_KINDS} they are hard to tell apart: group them or split the picture",
                key.len()
            ));
        }
    }
    debug_assert!(frames.len() <= MAX_ITEMS + MAX_KEY);
    Ok(Laid {
        frames,
        nodes: nodes.iter().map(|n| n.name.clone()).chain(framed).collect(),
        edges: said,
        notes,
    })
}

/// Each frame grown clear of the arrows through its title, but never over a shape or another
/// frame that it did not already meet.
fn clear_titles(items: &mut [Value]) {
    let corners = |v: &Value| {
        let p = |i: usize| v["pts"][i].as_f64();
        let (x, y) = (p(0).unwrap_or(0.0), p(1).unwrap_or(0.0));
        [x, y, p(3).unwrap_or(x), p(4).unwrap_or(y)]
    };
    let meets = |a: [f64; 4], b: [f64; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    // two frames keep the room of a line of text between them
    let spaced = |v: &Value| {
        let b = corners(v);
        let air = if v["sh"]["k"] == "frame" { LINE_H } else { 0.0 };
        [b[0] - air, b[1] - air, b[2] + air, b[3] + air]
    };
    for f in 0..items.len() {
        if items[f]["sh"]["k"] != "frame" {
            continue;
        }
        let Some(id) = items[f]["id"].as_str().map(String::from) else {
            continue;
        };
        let fitted = corners(&items[f]);
        // an arrow that ends outside the frame stays outside it: a title is not cleared by a
        // frame that grows over the arrow
        let runs = |v: &Value, bx: [f64; 4]| {
            let pair = |c: &Value| Some([c.get(0)?.as_f64()?, c.get(1)?.as_f64()?]);
            // the drawn route when the arrow keeps one, else its two ends
            let p: Vec<[f64; 2]> = match v["sh"]["w"].as_array() {
                Some(w) if w.len() > 1 => w.iter().filter_map(pair).collect(),
                _ => v["pts"]
                    .as_array()
                    .map(|a| a.chunks(3).filter_map(|c| pair(&json!(c))).collect())
                    .unwrap_or_default(),
            };
            p.windows(2).any(|w| {
                let lo = [w[0][0].min(w[1][0]), w[0][1].min(w[1][1])];
                let hi = [w[0][0].max(w[1][0]), w[0][1].max(w[1][1])];
                meets(bx, [lo[0], lo[1], hi[0], hi[1]])
            })
        };
        let clear = crate::lint::title_clear(items.to_vec(), &id, fitted, |bx| {
            items.iter().enumerate().any(|(i, v)| {
                i != f
                    && match v["sh"]["k"].as_str() {
                        Some("line") => runs(v, bx) && !runs(v, fitted),
                        Some(_) => meets(bx, spaced(v)) && !meets(fitted, spaced(v)),
                        None => false,
                    }
            })
        });
        if clear != fitted {
            items[f]["pts"] = json!([r(clear[0]), r(clear[1]), 0.5, r(clear[2]), r(clear[3]), 0.5]);
        }
    }
}

/// An end of an arrow's line.
#[derive(Clone, Copy)]
enum End {
    First,
    Last,
}

/// The length of line a label needs to sit beside it: its width, at most the usual column, and
/// some air.
fn label_room(label: &str) -> f64 {
    if label.is_empty() {
        0.0
    } else {
        (label.chars().count() as f64 * CHAR_W).min(wb_page::label::EDGE_WIDTH) + 0.02
    }
}

/// How far along its route (0 to 1) the middle of an arrow's first or last run lies, when
/// that run is at least `need` long.
fn run_at(f: &Value, end: End, need: f64) -> Option<f64> {
    let at = |v: &Value| v.as_f64().unwrap_or(0.0);
    let mut route = vec![(at(&f["pts"][0]), at(&f["pts"][1]))];
    if let Some(w) = f["sh"]["w"].as_array() {
        route.extend(w.iter().map(|p| (at(&p[0]), at(&p[1]))));
    }
    route.push((at(&f["pts"][3]), at(&f["pts"][4])));
    let runs: Vec<f64> = route
        .windows(2)
        .map(|p| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1))
        .collect();
    let total: f64 = runs.iter().sum();
    let run = match end {
        End::First => *runs.first()?,
        End::Last => *runs.last()?,
    };
    if total <= 0.0 || run < need {
        return None;
    }
    // a straight line is one run: the label goes toward the asked end
    if runs.len() == 1 {
        return Some(match end {
            End::First => 0.35,
            End::Last => 0.65,
        });
    }
    Some(match end {
        End::First => run / 2.0 / total,
        End::Last => 1.0 - run / 2.0 / total,
    })
}

/// A run of an arrow: its length, its midpoint, its normal on the asked side.
type LabelRun = (f64, (f64, f64), (f64, f64));

/// Put each wanted arrow label on the asked side of its line: at the middle of the longest run
/// that has that side. The place is kept as a nudge, so it follows the arrow; where a nudge
/// does not land there, as an exact place. Gives a note for each label it could not place.
pub(crate) fn place_labels(
    frames: &mut [Value],
    wanted: &[(usize, &str, (f64, f64))],
) -> Vec<String> {
    const CLEAR: f64 = 0.008;
    let mut notes = Vec::new();
    let mut todo = Vec::new();
    for &(i, word, dir) in wanted {
        let sh = &mut frames[i]["sh"];
        let id = sh["rf"].as_str().unwrap_or("").to_string();
        if sh.get("l").is_none() {
            notes.push(format!("{id}: label_side needs a label"));
        } else if ["lx", "ly", "ax", "ay"]
            .iter()
            .any(|k| sh.get(*k).is_some())
        {
            notes.push(format!("{id}: label_side ignored, label_dx/dy/x/y given"));
        } else {
            sh["lx"] = json!(0.0);
            sh["ly"] = json!(0.0);
            todo.push((i, id, word, dir));
        }
    }
    if todo.is_empty() {
        return notes;
    }
    let home = crate::lint::label_boxes(frames);
    let mut aimed = Vec::new();
    for (i, id, word, dir) in todo {
        let f = &frames[i];
        let at = |v: &Value| v.as_f64().unwrap_or(0.0);
        let mut run = vec![(at(&f["pts"][0]), at(&f["pts"][1]))];
        if let Some(w) = f["sh"]["w"].as_array() {
            run.extend(w.iter().map(|p| (at(&p[0]), at(&p[1]))));
        }
        run.push((at(&f["pts"][3]), at(&f["pts"][4])));
        // the longest run whose own side faces the asked way, and that side's direction
        let mut best: Option<LabelRun> = None;
        for p in run.windows(2) {
            let (dx, dy) = (p[1].0 - p[0].0, p[1].1 - p[0].1);
            let len = dx.hypot(dy);
            if len < 1e-6 {
                continue;
            }
            let mut n = (-dy / len, dx / len);
            if n.0 * dir.0 + n.1 * dir.1 < 0.0 {
                n = (-n.0, -n.1);
            }
            if n.0 * dir.0 + n.1 * dir.1 >= 0.7 && best.is_none_or(|b| len > b.0) {
                let mid = ((p[0].0 + p[1].0) / 2.0, (p[0].1 + p[1].1) / 2.0);
                best = Some((len, mid, n));
            }
        }
        match (best, home.get(&id)) {
            (Some((_, mid, n)), Some(b)) => {
                let (w, h) = (b[2] - b[0], b[3] - b[1]);
                let off = n.0.abs() * w / 2.0 + n.1.abs() * h / 2.0 + CLEAR;
                let to = (mid.0 + n.0 * off, mid.1 + n.1 * off);
                let c = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
                let sh = &mut frames[i]["sh"];
                sh["lx"] = json!(r((to.0 - c.0).clamp(-1.5, 1.5)));
                sh["ly"] = json!(r((to.1 - c.1).clamp(-1.5, 1.5)));
                aimed.push((i, id, to));
            }
            _ => {
                notes.push(format!(
                    "{id}: label_side {word} not used, no run of this arrow has that side"
                ));
                if let Some(sh) = frames[i]["sh"].as_object_mut() {
                    sh.remove("lx");
                    sh.remove("ly");
                }
            }
        }
    }
    let now = crate::lint::label_boxes(frames);
    for (i, id, to) in aimed {
        let off = now
            .get(&id)
            .is_none_or(|b| ((b[0] + b[2]) / 2.0 - to.0).hypot((b[1] + b[3]) / 2.0 - to.1) > 0.004);
        if off {
            if let Some(sh) = frames[i]["sh"].as_object_mut() {
                sh.remove("lx");
                sh.remove("ly");
                sh.insert("ax".into(), json!(r(to.0)));
                sh.insert("ay".into(), json!(r(to.1)));
            }
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_text_node_keeps_its_name_wraps_at_its_width_and_may_be_empty() {
        let v = json!({"nodes":[
            {"name":"note","shape":"text","text":"one two three four five six","w":0.1},
            {"name":"gap","shape":"text","text":""},
            {"name":"b"}]});
        let d = layout(&v, "t", true).unwrap();
        let texts: Vec<&Value> = d.frames.iter().filter(|f| f["sh"]["k"] == "text").collect();
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0]["sh"]["rf"], "note");
        let said = texts[0]["txt"].as_str().unwrap();
        assert_eq!(said, "one two\nthree four\nfive six");
        assert!(
            d.notes.iter().any(|n| n.starts_with("gap:")),
            "{:?}",
            d.notes
        );
        let v = json!({"nodes":[{"name":"a","shape":"text","text":" "},{"name":"b"}],
            "edges":[{"from":"a","to":"b"}]});
        assert!(layout(&v, "t", true).is_err());
    }

    #[test]
    fn a_blank_text_is_no_label() {
        let v = json!({"nodes":[{"name":"a","text":" "},{"name":"b"}],
            "edges":[{"from":"a","to":"b","label":" "}]});
        let f = frames(v);
        assert!(f
            .iter()
            .all(|f| f["sh"].get("l").is_none() || f["sh"]["n"] == "b"));
    }

    use super::*;

    fn frames(v: Value) -> Vec<Value> {
        layout(&v, "t", true).map(|l| l.frames).unwrap()
    }
    fn shape<'a>(f: &'a [Value], name: &str) -> &'a Value {
        f.iter()
            .find(|x| x.pointer("/sh/n").and_then(Value::as_str) == Some(name))
            .unwrap()
    }

    #[test]
    fn a_node_fill_stores_a_label_colour_unless_the_setting_is_off() {
        let v = json!({"nodes":[{"name":"a","text":"A","style":{"fill":"blue"}},
            {"name":"b","text":"B","style":{"fill":"light-blue"}}]});
        let f = frames(v.clone());
        let tone = |n: &str| {
            u8::from_str_radix(&shape(&f, n)["sh"]["tc"].as_str().unwrap()[1..3], 16).unwrap()
        };
        assert!(tone("a") >= 232, "near-white on blue");
        assert!(tone("b") <= 24, "near-black on light blue");
        let off = layout(&v, "t", false).unwrap().frames;
        assert!(shape(&off, "a")["sh"].get("tc").is_none());
    }

    #[test]
    fn an_edge_name_and_chosen_sides_are_kept_and_reported() {
        let d = layout(
            &json!({"nodes":[{"name":"a"},{"name":"b"}],
                "edges":[{"from":"a","to":"b","name":"uses","from_side":"top","to_side":"top"},
                    {"from":"b","to":"a"}]}),
            "t",
            true,
        )
        .unwrap();
        let line = d.frames.iter().find(|f| f["sh"]["rf"] == "uses").unwrap();
        for end in ["a", "b"] {
            assert_eq!(line["sh"][end]["s"], 0, "{line}");
            assert_eq!(line["sh"][end]["p"], 1, "{line}");
        }
        assert_eq!(
            d.edges[0],
            json!({"from":"a","to":"b","id":"uses","name":"uses"})
        );
        assert!(d.edges[1]["name"].is_null() && d.edges[1]["id"].is_string());
        for bad in [
            json!([{"from":"a","to":"b","name":"a"}]),
            json!([{"from":"a","to":"b","name":"x>y"}]),
            json!([{"from":"a","to":"b","name":"n"},{"from":"b","to":"a","name":"n"}]),
            json!([{"from":"a","to":"b","label_side":"middle"}]),
        ] {
            let v = json!({"nodes":[{"name":"a"},{"name":"b"}],"edges":bad});
            assert!(layout(&v, "t", true).is_err(), "{v}");
        }
    }

    #[test]
    fn a_labelled_fan_out_and_label_at_put_labels_on_the_end_run_and_give_their_boxes() {
        let d = layout(
            &json!({"nodes":[{"name":"a"},{"name":"b"},{"name":"c"}],
                "edges":[{"from":"a","to":"b","name":"x","label":"reads rows"},
                    {"from":"a","to":"c","name":"y","label":"writes","label_at":"start"}]}),
            "t",
            true,
        )
        .unwrap();
        let t = |n: &str| {
            let f = d.frames.iter().find(|f| f["sh"]["rf"] == n).unwrap();
            f["sh"]["lt"].as_f64().unwrap()
        };
        assert!(t("x") > 0.5 && t("y") < 0.5, "{} {}", t("x"), t("y"));
        assert!(d.edges.iter().all(|e| e["label_box"][2].as_f64().is_some()));
        assert!(layout(
            &json!({"nodes":[{"name":"a"},{"name":"b"}],
                "edges":[{"from":"a","to":"b","label":"l","label_at":"mid"}]}),
            "t",
            true
        )
        .is_err());
    }

    #[test]
    fn four_arrows_leaving_one_shape_leave_by_one_side() {
        let at = |name: &str, x: f64, y: f64| json!({"name":name,"x":x,"y":y,"w":0.2,"h":0.08});
        let d = layout(
            &json!({"nodes":[at("s", -0.9, -0.04), at("a", -0.45, -0.5), at("b", -0.45, -0.2),
                    at("c", -0.45, 0.12), at("e", -0.45, 0.42)],
                "edges":[{"from":"s","to":"a"},{"from":"s","to":"b"},{"from":"s","to":"c"},
                    {"from":"s","to":"e"}]}),
            "t",
            true,
        )
        .unwrap();
        let sides: Vec<&Value> = d
            .frames
            .iter()
            .filter(|f| f["sh"]["k"] == "line")
            .map(|f| &f["sh"]["a"]["s"])
            .collect();
        assert_eq!(sides.len(), 4);
        assert!(sides.iter().all(|s| *s == 1), "{sides:?}");
    }

    #[test]
    fn label_side_puts_the_label_on_the_asked_side_of_its_line() {
        for (direction, side) in [
            ("right", "above"),
            ("right", "below"),
            ("down", "left"),
            ("down", "right"),
        ] {
            let d = layout(
                &json!({"direction":direction,"nodes":[{"name":"a"},{"name":"b"}],
                    "edges":[{"from":"a","to":"b","name":"e","label":"calls","label_side":side}]}),
                "t",
                true,
            )
            .unwrap();
            assert!(d.notes.is_empty(), "{:?}", d.notes);
            let line = d.frames.iter().find(|f| f["sh"]["rf"] == "e").unwrap();
            let at = |i: usize| line["pts"][i].as_f64().unwrap();
            let b = crate::lint::label_boxes(&d.frames)["e"];
            let ok = match side {
                "above" => b[3] <= at(1).min(at(4)),
                "below" => b[1] >= at(1).max(at(4)),
                "left" => b[2] <= at(0).min(at(3)),
                _ => b[0] >= at(0).max(at(3)),
            };
            assert!(ok, "{side}: {b:?} {line}");
        }
        // a straight level arrow has no left side: said, not refused
        let d = layout(
            &json!({"direction":"right","nodes":[{"name":"a"},{"name":"b"}],
                "edges":[{"from":"a","to":"b","label":"calls","label_side":"left"}]}),
            "t",
            true,
        )
        .unwrap();
        assert_eq!(d.notes.len(), 1, "{:?}", d.notes);
    }

    #[test]
    fn emphasis_marks_a_node_and_an_edge_and_leaves_the_rest() {
        let f = frames(
            json!({"nodes":[{"name":"a","emphasis":true},{"name":"b","emphasis":false},
                {"name":"c","emphasis":true,"style":{"stroke":"safe-vermillion"}}],
            "edges":[{"from":"a","to":"b","emphasis":true},{"from":"b","to":"c"}]}),
        );
        let (a, b, c) = (shape(&f, "a"), shape(&f, "b"), shape(&f, "c"));
        assert_eq!(a["c"], "#0072b2");
        assert_eq!(a["w"], LINE_W);
        assert_eq!(a["sh"]["fc"], "#bfdcec");
        assert!(c["sh"].get("fc").is_none());
        assert_eq!(b["c"], INK);
        assert_eq!(b["w"], LINE_W);
        assert_eq!(c["c"], "#d55e00");
        assert_eq!(c["w"], LINE_W);
        let lines: Vec<&Value> = f.iter().filter(|x| x["sh"]["k"] == "line").collect();
        assert_eq!(
            (&lines[0]["c"], &lines[0]["w"]),
            (&json!("#0072b2"), &lines[1]["w"])
        );
        assert_eq!(lines[1]["c"], INK);
        assert!(
            layout(&json!({"nodes":[{"name":"a","emphasis":"yes"}]}), "n", true)
                .err()
                .unwrap()
                .contains("emphasis")
        );
    }

    #[test]
    fn layers_follow_the_edges_left_to_right() {
        let f = frames(json!({"nodes":[{"name":"a"},{"name":"b"},{"name":"c"}],
            "edges":[{"from":"a","to":"b"},{"from":"b","to":"c"}]}));
        let x = |n: &str| shape(&f, n)["pts"][0].as_f64().unwrap();
        assert!(x("a") < x("b") && x("b") < x("c"));
        // no two boxes overlap
        let right = |n: &str| shape(&f, n)["pts"][3].as_f64().unwrap();
        assert!(right("a") < x("b") && right("b") < x("c"));
    }

    #[test]
    fn down_puts_layers_in_rows() {
        let f = frames(
            json!({"direction":"down","nodes":[{"name":"a"},{"name":"b"}],
            "edges":[{"from":"a","to":"b"}]}),
        );
        assert!(shape(&f, "a")["pts"][1].as_f64() < shape(&f, "b")["pts"][1].as_f64());
    }

    #[test]
    fn arrows_attach_by_anchor_and_labels_are_bound_to_their_shapes() {
        let f = frames(
            json!({"nodes":[{"name":"app"},{"name":"db","shape":"cylinder","text":"Orders DB"}],
            "edges":[{"from":"app","to":"db","label":"sql","dir":"both"}]}),
        );
        let cyl = shape(&f, "db");
        assert_eq!(cyl["sh"]["k"], "cyl");
        assert_eq!(cyl["sh"]["l"], "Orders DB");
        let line = f.iter().find(|x| x["sh"]["k"] == "line").unwrap();
        assert_eq!(line["sh"]["a"], json!({"n":"app","s":1,"t":0.5}));
        assert_eq!(line["sh"]["b"], json!({"n":"db","s":3,"t":0.5}));
        assert_eq!(line["sh"]["h"], "both");
        assert_eq!(line["sh"]["l"], "sql");
        assert!(
            f.iter().all(|x| x.get("txt").is_none()),
            "no loose text items"
        );
    }

    #[test]
    fn styles_and_new_shapes_are_applied_and_refused_when_wrong() {
        let f = frames(
            json!({"nodes":[{"name":"a","shape":"diamond","style":{"fill":"light-green","stroke":"green"}},
            {"name":"b","shape":"rrect","fill":"light-blue","font_size":"L"},{"name":"c","shape":"frame"}],
            "edges":[{"from":"a","to":"b","style":{"dash":"dashed","route":"elbow"},"label":"yes"}]}),
        );
        let a = shape(&f, "a");
        assert_eq!(a["sh"]["k"], "diamond");
        assert_eq!(a["sh"]["fc"], "#dcfce7");
        assert_eq!(a["c"], "#16a34a");
        assert_eq!(shape(&f, "b")["sh"]["rr"], 0.25);
        assert_eq!(shape(&f, "b")["sh"]["fs"], 0.026);
        assert_eq!(shape(&f, "c")["sh"]["k"], "frame");
        let line = f.iter().find(|x| x["sh"]["k"] == "line").unwrap();
        assert_eq!(line["sh"]["d"], "dash");
        assert!(line["sh"]["w"].is_array(), "an elbow route has bends");
        let bad = |v: Value| layout(&v, "t", true).err().unwrap();
        assert!(bad(json!({"nodes":[{"name":"a","style":{"fill":"mauve"}}]})).contains("fill"));
        assert!(bad(json!({"nodes":[{"name":"a","style":{"nope":1}}]})).contains("style"));
    }

    fn boxed(f: &[Value], name: &str) -> [f64; 4] {
        let p = &shape(f, name)["pts"];
        let at = |i: usize| p[i].as_f64().unwrap();
        [at(0), at(1), at(3), at(4)]
    }
    fn meets(a: [f64; 4], b: [f64; 4]) -> bool {
        a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
    }

    #[test]
    fn group_frames_hold_their_members_apart_with_room_for_the_labels() {
        // two tiers as groups, one lane group spanning both, and a node in none
        let nodes = json!([
            {"name":"web","group":"front"},{"name":"app","group":"front"},
            {"name":"db","group":"back"},{"name":"cache","group":"back"},
            {"name":"log1","group":"ops"},{"name":"log2","group":"ops"},{"name":"lone"}]);
        let edges = json!([
            {"from":"web","to":"db","label":"reads and writes"},{"from":"app","to":"cache"},
            {"from":"log1","to":"log2"},{"from":"web","to":"lone"}]);
        let members = [
            ("front", vec!["web", "app"]),
            ("back", vec!["db", "cache"]),
            ("ops", vec!["log1", "log2"]),
        ];
        for dir in ["right", "down"] {
            let l = layout(
                &json!({"nodes":nodes,"edges":edges,"direction":dir,"group_frames":true}),
                "t",
                true,
            )
            .unwrap();
            let f = &l.frames;
            assert_eq!(l.nodes.len(), 10, "{dir}: the frames are named too");
            assert_eq!(f[0]["sh"]["k"], "frame", "{dir}: frames are under the rest");
            for (g, mine) in &members {
                let r = boxed(f, g);
                assert_eq!(shape(f, g)["sh"]["l"], default_title(g));
                for other in ["web", "app", "db", "cache", "log1", "log2", "lone"] {
                    let b = boxed(f, other);
                    if mine.contains(&other) {
                        assert!(
                            b[0] > r[0] && b[2] < r[2] && b[1] >= r[1] + 0.05 && b[3] < r[3],
                            "{dir}: {other} inside {g} under its title: {b:?} {r:?}"
                        );
                    } else {
                        assert!(!meets(b, r), "{dir}: {other} is not in {g}: {b:?} {r:?}");
                    }
                }
                for (h, _) in &members {
                    assert!(g == h || !meets(r, boxed(f, h)), "{dir}: {g} meets {h}");
                }
            }
            let (a, b) = (boxed(f, "front"), boxed(f, "back"));
            let (gap, need) = if dir == "right" {
                (b[0] - a[2], 16.0 * CHAR_W)
            } else {
                (b[1] - a[3], LINE_H)
            };
            assert!(
                gap > need,
                "{dir}: {gap} between the frames holds the label"
            );
            let faults: Vec<Value> = crate::lint::lint(f, 50)
                .into_iter()
                .filter(|x| x["lint"] == "frame_title_covered" || x["lint"] == "label_overlap")
                .collect();
            assert!(faults.is_empty(), "{dir}: {faults:?}");
        }
    }

    #[test]
    fn a_dense_grouped_diagram_gets_a_frame_per_group_and_arrows_that_go_round() {
        let nodes: Vec<Value> = (0..100)
            .map(|i| json!({"name":format!("n{i}"),"group":format!("g{}", i / 10)}))
            .collect();
        let edges: Vec<Value> = (0..200)
            .map(|i| {
                let (from, step) = if i < 100 { (i, 1) } else { (i - 100, 7) };
                json!({"from":format!("n{from}"),"to":format!("n{}", (from + step) % 100)})
            })
            .collect();
        for dir in ["right", "down"] {
            let l = layout(
                &json!({"nodes":nodes,"edges":edges,"direction":dir}),
                "t",
                true,
            )
            .unwrap();
            let framed = l.frames.iter().filter(|f| f["sh"]["k"] == "frame").count();
            assert_eq!(framed, 10, "{dir}: {:?}", l.notes);
            let through = crate::lint::lint(&l.frames, 2000)
                .into_iter()
                .filter(|x| x["lint"] == "arrow_crosses_shape")
                .count();
            assert!(through < 20, "{dir}: {through} arrows through shapes");
        }
    }

    #[test]
    fn edge_labels_share_the_ink_whatever_their_stroke() {
        let nodes: Vec<Value> = ["a", "b", "c", "d"]
            .iter()
            .map(|n| json!({ "name": n }))
            .collect();
        let edges = json!([
            {"from":"a","to":"b","label":"plain"},
            {"from":"b","to":"c","label":"pale","style":{"stroke":"safe-yellow"}},
            {"from":"c","to":"d","label":"main","emphasis":true},
        ]);
        let l = layout(&json!({"nodes":nodes,"edges":edges}), "t", true).unwrap();
        let inks: Vec<&str> = l
            .frames
            .iter()
            .filter(|f| f["sh"]["k"] == "line")
            .map(|f| {
                f["sh"]["tc"]
                    .as_str()
                    .unwrap_or_else(|| f["c"].as_str().unwrap())
            })
            .collect();
        assert_eq!(inks, [INK; 3]);
        let faults: Vec<Value> = crate::lint::lint(&l.frames, 200)
            .into_iter()
            .filter(|x| x["lint"] == "contrast" && x.to_string().contains("its text"))
            .collect();
        assert!(faults.is_empty(), "{faults:?}");
    }

    #[test]
    fn a_diagram_too_big_for_the_page_says_how_to_make_it_fit() {
        let nodes: Vec<Value> = (0..40)
            .map(|i| json!({"name":format!("n{i}"),"text":"a long node title to take room"}))
            .collect();
        let edges: Vec<Value> = (1..40)
            .map(|i| json!({"from":format!("n{}", i - 1),"to":format!("n{i}")}))
            .collect();
        let near = json!({"nodes":[{"name":"a"},{"name":"b"}],"edges":[{"from":"a","to":"b"}],
            "origin":{"x":1.9,"y":0.0}});
        let said = layout(&near, "t", true).err().unwrap();
        assert!(said.contains("holds it whole"), "{said}");
        let said = layout(&json!({"nodes":nodes,"edges":edges}), "t", true).err();
        assert!(said.is_none_or(|s| s.contains("in another") || s.contains("two calls")));
    }

    #[test]
    fn a_group_may_be_titled_with_spaces_and_brackets() {
        let nodes = json!([{"name":"a","group":"data (hot)"},{"name":"b","group":"data -hot-"}]);
        let l = layout(&json!({"nodes":nodes,"group_frames":true}), "t", true).unwrap();
        assert_eq!(l.nodes, ["a", "b", "data--hot-", "data--hot--1"]);
    }

    #[test]
    fn group_frames_is_opt_in_and_says_what_it_cannot_do() {
        assert_eq!(default_title("data_stores"), "Data stores");
        // a one-letter tag word is dropped, a lone letter stays (A-270 r8 136)
        assert_eq!(default_title("F_cust"), "Cust");
        assert_eq!(default_title("a"), "A");
        assert_eq!(default_title("b_"), "B");
        let two = json!([{"name":"x","group":"data_stores"},{"name":"y","group":"edge"}]);
        let long = "Where every request comes in";
        let call = json!({"nodes":two,"group_frames":true,"groups":{"edge":long}});
        let l = layout(&call, "t", true).unwrap();
        assert_eq!(shape(&l.frames, "data_stores")["sh"]["l"], "Data stores");
        let edge = shape(&l.frames, "edge");
        assert_eq!(edge["sh"]["l"], long);
        assert_eq!(edge["sh"]["g"], json!(["edge"]));
        let r = boxed(&l.frames, "edge");
        assert!(
            r[2] - r[0] >= title_width(long) - 1.0,
            "room for the title: {r:?}"
        );
        for bad in [json!({"nope":"x"}), json!({"edge":""}), json!(["edge"])] {
            let call = json!({"nodes":two,"groups":bad});
            assert!(layout(&call, "t", true).err().unwrap().contains("groups"));
        }
        let nodes = json!([{"name":"g","group":"g"},{"name":"b"}]);
        assert_eq!(frames(json!({"nodes":nodes})).len(), 2);
        let l = layout(
            &json!({"nodes":nodes,"group_frames":true,"align":"partners"}),
            "t",
            true,
        )
        .unwrap();
        assert_eq!(l.nodes, ["g", "b", "frame-g"]);
        assert!(
            l.notes.iter().any(|n| n.contains("not applied")),
            "{:?}",
            l.notes
        );
        let bad = layout(&json!({"nodes":nodes,"group_frames":"yes"}), "t", true);
        assert!(bad.err().unwrap().contains("group_frames"));
    }

    #[test]
    fn a_cycle_still_lays_out_and_groups_travel_with_their_text() {
        let f = frames(
            json!({"nodes":[{"name":"a","group":"g1"},{"name":"b","group":"g1"}],
            "edges":[{"from":"a","to":"b"},{"from":"b","to":"a"}]}),
        );
        assert_eq!(shape(&f, "a")["sh"]["g"], json!(["g1"]));
        assert_eq!(shape(&f, "a")["sh"]["l"], "a");
    }

    #[test]
    fn every_frame_is_one_the_relay_takes() {
        let f = frames(
            json!({"nodes":[{"name":"a","shape":"tri"},{"name":"b","shape":"ellipse"},
            {"name":"c","text":"two\nlines"}],
            "edges":[{"from":"a","to":"b"},{"from":"a","to":"c","label":"x"},{"from":"c","to":"b","dir":"none"}]}),
        );
        let mut ids = std::collections::HashSet::new();
        for fr in &f {
            assert!(valid_id(fr["id"].as_str().unwrap()));
            assert!(ids.insert(fr["id"].as_str().unwrap().to_string()));
            let pts: Vec<f32> = fr["pts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p.as_f64().unwrap() as f32)
                .collect();
            let txt = fr.get("txt").is_some();
            assert!(
                crate::room::clean_shape(&fr["sh"], &pts, txt).is_some(),
                "{fr}"
            );
        }
    }

    #[test]
    fn a_planned_node_keeps_its_x_y_w_h_and_a_half_plan_is_refused() {
        let f = frames(json!({"nodes":[
            {"name":"a","x":0.1,"y":0.2,"w":0.3,"h":0.1},{"name":"b"}],
            "edges":[{"from":"a","to":"b"}]}));
        let p = shape(&f, "a")["pts"].as_array().unwrap().clone();
        let v: Vec<f64> = p.iter().map(|x| x.as_f64().unwrap()).collect();
        assert_eq!([v[0], v[1], v[3], v[4]], [0.1, 0.2, 0.4, 0.3]);
        let bad = |v: Value| layout(&v, "t", true).err().unwrap();
        assert!(bad(json!({"nodes":[{"name":"a","x":0.1}]})).contains("both"));
        assert!(
            bad(json!({"nodes":[{"name":"a","x":1.9,"y":0.1,"w":0.5}]})).contains("past the page")
        );
        assert!(bad(json!({"nodes":[{"name":"a","w":9}]})).contains("w 0.02 to 3.0"));
    }

    #[test]
    fn partners_are_levelled_with_the_nodes_they_name_or_the_middle_of_their_sources() {
        let ymid = |f: &[Value], n: &str| {
            let p = shape(f, n)["pts"].as_array().unwrap().clone();
            (p[1].as_f64().unwrap() + p[4].as_f64().unwrap()) / 2.0
        };
        let nodes = json!([{"name":"a"},{"name":"b"},{"name":"c"},{"name":"d"},{"name":"z"}]);
        let edges = json!([{"from":"a","to":"d"},{"from":"b","to":"d"},{"from":"c","to":"z"}]);
        // without it d sits wherever the layer puts it; with it d is between a and b
        let f = frames(json!({"nodes":nodes,"edges":edges,"align":"partners"}));
        let want = (ymid(&f, "a") + ymid(&f, "b")) / 2.0;
        assert!((ymid(&f, "d") - want).abs() < 0.2, "{f:?}");
        // a named node is level with its partner, to the pixel when nothing is in the way
        let f = frames(
            json!({"nodes":[{"name":"a"},{"name":"b"},{"name":"c","level_with":"a"}],
            "edges":[{"from":"a","to":"b"},{"from":"b","to":"c"}]}),
        );
        assert!((ymid(&f, "c") - ymid(&f, "a")).abs() < 1e-3, "{f:?}");
        let bad = |v: Value| layout(&v, "t", true).err().unwrap();
        assert!(bad(json!({"nodes":[{"name":"a","level_with":"q"}]})).contains("level_with"));
        assert!(bad(json!({"nodes":[{"name":"a"}],"align":"x"})).contains("align"));
    }

    #[test]
    fn placed_nodes_get_sides_from_where_they_are_and_an_elbow_by_default() {
        let at = |nodes: Value| {
            let f = frames(json!({"nodes":nodes,"edges":[{"from":"a","to":"b"}]}));
            f.into_iter().find(|x| x["sh"]["k"] == "line").unwrap()
        };
        // below: bottom to top
        let l = at(json!([{"name":"a","x":0.0,"y":0.0,"w":0.2,"h":0.1},
            {"name":"b","x":0.0,"y":0.4,"w":0.2,"h":0.1}]));
        assert_eq!(
            (l["sh"]["a"]["s"].as_u64(), l["sh"]["b"]["s"].as_u64()),
            (Some(2), Some(0))
        );
        // beside: side to side
        let l = at(json!([{"name":"a","x":0.0,"y":0.0,"w":0.2,"h":0.1},
            {"name":"b","x":0.6,"y":0.0,"w":0.2,"h":0.1}]));
        assert_eq!(
            (l["sh"]["a"]["s"].as_u64(), l["sh"]["b"]["s"].as_u64()),
            (Some(1), Some(3))
        );
        // apart on both axes, the side gap wider: facing sides and one elbow
        let l = at(json!([{"name":"a","x":0.0,"y":0.0,"w":0.2,"h":0.1},
            {"name":"b","x":0.7,"y":0.3,"w":0.2,"h":0.1}]));
        assert_eq!(
            (l["sh"]["a"]["s"].as_u64(), l["sh"]["b"]["s"].as_u64()),
            (Some(1), Some(3))
        );
        assert!(l["sh"]["w"].is_array(), "{l}");
    }

    #[test]
    fn bad_input_is_refused_in_plain_words() {
        let bad = |v: Value| layout(&v, "t", true).err().unwrap();
        assert!(bad(json!({})).contains("nodes"));
        assert!(bad(json!({"nodes":[{"name":"a b"}]})).contains("name"));
        assert!(bad(json!({"nodes":[{"name":"a"},{"name":"a"}]})).contains("different"));
        assert!(
            bad(json!({"nodes":[{"name":"a"}],"edges":[{"from":"a","to":"zz"}]})).contains("edge")
        );
        assert!(
            bad(json!({"nodes":[{"name":"a"}],"edges":[{"from":"a","to":"a"}]})).contains("differ")
        );
        assert!(bad(json!({"nodes":[{"name":"a","shape":"star"}]})).contains("shape"));
        assert!(bad(json!({"nodes":[{"name":"cyl_a"}]})).contains("name"));
        let many: Vec<Value> = (0..=MAX_NODES)
            .map(|i| json!({"name":format!("n{i}")}))
            .collect();
        assert!(bad(json!({"nodes":many})).contains("nodes"));
    }

    /// A-270 91: a box that fits the page from its origin is not turned away.
    #[test]
    fn a_placed_diagram_that_fits_the_page_is_drawn() {
        let ok = layout(
            &json!({"origin":{"x":0.05,"y":0.05},"nodes":[
                {"name":"a","x":0.05,"y":0.05,"w":0.3,"h":0.1},
                {"name":"b","x":1.66,"y":0.52,"w":0.3,"h":0.1},
                {"name":"c"}]}),
            "t",
            true,
        );
        assert!(ok.is_ok(), "{:?}", ok.err());
    }

    #[test]
    fn hand_placed_nodes_skip_the_fit_check_and_errors_name_the_node() {
        // every node has x,y: a spread wider than 1.95 is the caller's choice
        let ok = layout(
            &json!({"nodes":[
                {"name":"big","shape":"frame","x":-1.0,"y":-0.5625,"w":3.0,"h":1.6875},
                {"name":"a","x":1.8,"y":1.0,"w":0.2,"h":0.125}]}),
            "t",
            true,
        );
        assert!(ok.is_ok(), "{:?}", ok.err());
        // the origin may be the page corner
        assert!(layout(
            &json!({"origin":{"x":-1.0,"y":-0.5625},"nodes":[{"name":"a","x":-1.0,"y":-0.5625,"w":0.2,"h":0.1}]}),
            "t",
            true
        )
        .is_ok());
        let e = layout(
            &json!({"nodes":[{"name":"far","x":1.9,"y":0.2,"w":0.3,"h":0.1}]}),
            "t",
            true,
        )
        .err()
        .unwrap();
        assert!(e.contains("far") && e.contains("x -1..2"), "{e}");
        // a node placed by hand and one left to the layout still get the fit check
        let e = layout(
            &json!({"origin":{"x":1.9,"y":0.0},"nodes":[{"name":"a"},{"name":"b"}],"edges":[{"from":"a","to":"b"}]}),
            "t",
            true,
        )
        .err()
        .unwrap();
        assert!(e.contains("fit"), "{e}");
    }

    #[test]
    fn the_biggest_diagram_fits_one_batch_and_the_board() {
        let n = MAX_NODES;
        let nodes: Vec<Value> = (0..n).map(|i| json!({"name":format!("n{i}")})).collect();
        let edges: Vec<Value> = (0..MAX_EDGES)
            .map(|i| json!({"from":format!("n{}", i % n),"to":format!("n{}", (i * 7 + 1) % n)}))
            .filter(|e| e["from"] != e["to"])
            .collect();
        match layout(&json!({"nodes":nodes,"edges":edges}), "t", true) {
            Ok(l) => assert!(l.frames.len() <= crate::room::MAX_BATCH),
            Err(e) => assert!(e.contains("fit"), "{e}"),
        }
    }
    #[test]
    fn a_text_node_is_free_text_and_takes_no_arrow() {
        let v = json!({"nodes":[{"name":"a","text":"A"},
            {"name":"t","shape":"text","text":"note","x":0.5,"y":0.3}]});
        let f = layout(&v, "n", true).unwrap();
        let t = f
            .frames
            .iter()
            .find(|f| f["txt"] == "note")
            .expect("text item");
        assert_eq!(t["sh"]["k"], "text");
        let bad = json!({"nodes":[{"name":"a","text":"A"},{"name":"t","shape":"text"}],
            "edges":[{"from":"a","to":"t"}]});
        assert!(layout(&bad, "n", true).err().unwrap().contains("text node"));
    }
}
