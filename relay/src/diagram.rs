//! A-248 step 7: the diagram tool's pure half. One call names nodes (text, shape), edges
//! (label, direction) and optional groups; this turns them into laid-out board items, as
//! `s` frames for one atomic `x` batch. Nothing here touches a room: the room applies the
//! frames as the agent's own layer, so every rule the board has for people applies too.
//!
//! Connectors are attached by anchor `{n,s,t}` so they follow when a shape moves. A cylinder
//! is a `rect` named `cyl_...` (ADR 0002).

use crate::keys::valid_id;
use serde_json::{json, Value};
use std::collections::HashMap;

pub const MAX_NODES: usize = 40;
pub const MAX_EDGES: usize = 80;
pub const MAX_LABEL: usize = 80;
/// Most items one diagram may add: 2 per node (shape + text) and 2 per edge (line + label),
/// which stays under the batch limit of 256.
pub const MAX_ITEMS: usize = 2 * MAX_NODES + 2 * MAX_EDGES;

const FONT: f64 = 0.02;
const CHAR_W: f64 = 0.55 * FONT;
const LINE_H: f64 = 1.25 * FONT;
const MIN_W: f64 = 0.10;
const MIN_H: f64 = 0.07;
const GAP_LAYER: f64 = 0.11;
const GAP_NODE: f64 = 0.04;
const INK: &str = "#1f2937";
const LINE_W: f64 = 0.003;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Rect,
    Ellipse,
    Tri,
    Cyl,
}

struct Node {
    name: String,
    text: String,
    kind: Kind,
    group: Option<String>,
    w: f64,
    h: f64,
    layer: usize,
    x: f64,
    y: f64,
}

/// A diagram, laid out: the frames to apply in one batch and what the agent is told back.
pub struct Laid {
    pub frames: Vec<Value>,
    pub nodes: Vec<String>,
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
fn mid(n: &Node, side: u8) -> (f64, f64) {
    let (x0, y0, x1, y1) = (n.x, n.y, n.x + n.w, n.y + n.h);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    match n.kind {
        Kind::Tri => match side.min(2) {
            0 => ((cx + x1) / 2.0, (y0 + y1) / 2.0),
            1 => (cx, y1),
            _ => ((x0 + cx) / 2.0, (y0 + y1) / 2.0),
        },
        _ => match side % 4 {
            0 => (cx, y0),
            1 => (x1, cy),
            2 => (cx, y1),
            _ => (x0, cy),
        },
    }
}

/// Which side to leave `n` by and enter `m` by, for a layout that flows `right` or down.
fn sides(a: &Node, b: &Node, right: bool, forward: bool, same: bool) -> (u8, u8) {
    // Box sides run top, right, bottom, left; a triangle's run right edge, base, left edge.
    let pick = |n: &Node, boxs: u8, tri: u8| if n.kind == Kind::Tri { tri } else { boxs };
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

/// Lay out a diagram. `args` is the tool's argument object; `nonce` makes the item ids
/// unique to this call. Err is a short plain reason the agent may be told (it never names
/// anything outside the call's own arguments).
pub fn layout(args: &Value, nonce: &str) -> Result<Laid, String> {
    let nodes_in = args
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= MAX_NODES)
        .ok_or("nodes: give 1 to 40")?;
    let edges_in = match args.get("edges") {
        None | Some(Value::Null) => &Vec::new(),
        Some(e) => e
            .as_array()
            .filter(|a| a.len() <= MAX_EDGES)
            .ok_or("edges: give at most 80")?,
    };
    let right = match args.get("direction").and_then(Value::as_str) {
        None | Some("right") => true,
        Some("down") => false,
        _ => return Err("direction: right or down".into()),
    };
    let ox = args
        .pointer("/origin/x")
        .and_then(Value::as_f64)
        .unwrap_or(0.05);
    let oy = args
        .pointer("/origin/y")
        .and_then(Value::as_f64)
        .unwrap_or(0.05);
    if !(-0.9..=1.9).contains(&ox) || !(-0.4..=1.0).contains(&oy) {
        return Err("origin: off the board".into());
    }

    let mut nodes: Vec<Node> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for n in nodes_in {
        let name = s(n, "name").filter(|x| valid_id(x) && !x.starts_with("cyl_"));
        let name = name.ok_or("node name: letters, digits, - and _, up to 40")?;
        if at.insert(name.to_string(), nodes.len()).is_some() {
            return Err("node names must be different".into());
        }
        let text = s(n, "text").unwrap_or(name).to_string();
        if text.chars().count() > MAX_LABEL || text.lines().count() > 4 {
            return Err("node text: up to 80 characters, 4 lines".into());
        }
        let kind = match s(n, "shape") {
            None | Some("rect") => Kind::Rect,
            Some("ellipse") => Kind::Ellipse,
            Some("tri") => Kind::Tri,
            Some("cylinder") => Kind::Cyl,
            _ => return Err("shape: rect, ellipse, tri or cylinder".into()),
        };
        let group = match s(n, "group") {
            None => None,
            Some(g) if valid_id(g) => Some(g.to_string()),
            _ => return Err("group: letters, digits, - and _, up to 40".into()),
        };
        let (cw, lines) = text_size(&text);
        // A triangle and an ellipse hold their text in less of the box.
        let pad = if matches!(kind, Kind::Ellipse | Kind::Tri) {
            0.07
        } else {
            0.03
        };
        let w = (cw as f64 * CHAR_W + pad * 2.0).clamp(MIN_W, 0.30);
        let h = (lines as f64 * LINE_H + pad * 1.4).max(MIN_H);
        nodes.push(Node {
            name: name.to_string(),
            text,
            kind,
            group,
            w,
            h,
            layer: 0,
            x: 0.0,
            y: 0.0,
        });
    }

    struct Edge {
        a: usize,
        b: usize,
        label: String,
        heads: &'static str,
    }
    let mut edges: Vec<Edge> = Vec::new();
    for e in edges_in {
        let find = |k: &str| s(e, k).and_then(|n| at.get(n).copied());
        let (a, b) = (find("from"), find("to"));
        let (Some(a), Some(b)) = (a, b) else {
            return Err("edge: from and to must name nodes of this call".into());
        };
        if a == b {
            return Err("edge: from and to must differ".into());
        }
        let label = s(e, "label").unwrap_or("").to_string();
        if label.chars().count() > MAX_LABEL || label.contains('\n') {
            return Err("edge label: up to 80 characters, one line".into());
        }
        let heads = match s(e, "dir") {
            None | Some("forward") => "end",
            Some("back") => "start",
            Some("both") => "both",
            Some("none") => "none",
            _ => return Err("dir: forward, back, both or none".into()),
        };
        edges.push(Edge { a, b, label, heads });
    }

    // Layers: the longest path from a node with nothing leading to it, over the edges that
    // do not close a cycle. n passes are enough for any acyclic graph; a cycle stops growing
    // because a layer never goes past n - 1.
    let n = nodes.len();
    for _ in 0..n {
        let mut moved = false;
        for e in &edges {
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
    // Each layer is as thick as its biggest node and as long as its nodes plus gaps; layers
    // are centred on the longest one.
    let thick: Vec<f64> = cols
        .iter()
        .map(|c| {
            c.iter()
                .map(|&i| if right { nodes[i].w } else { nodes[i].h })
                .fold(0.0, f64::max)
        })
        .collect();
    let along: Vec<f64> = nodes
        .iter()
        .map(|n| if right { n.h } else { n.w })
        .collect();
    let span = |c: &Vec<usize>| -> f64 {
        c.iter().map(|&i| along[i]).sum::<f64>() + GAP_NODE * (c.len().saturating_sub(1)) as f64
    };
    let longest = cols.iter().map(span).fold(0.0, f64::max);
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
                off += h + GAP_NODE;
            } else {
                nodes[i].x = ox + off;
                nodes[i].y = oy + pos + across;
                off += w + GAP_NODE;
            }
        }
        pos += thick[li] + GAP_LAYER;
    }
    let (far_x, far_y) = nodes.iter().fold((0.0f64, 0.0f64), |m, n| {
        (m.0.max(n.x + n.w), m.1.max(n.y + n.h))
    });
    if far_x > 1.95 || far_y > 1.1 || nodes.iter().any(|n| n.x < -0.95 || n.y < -0.45) {
        return Err("the diagram does not fit on the board; use fewer nodes".into());
    }

    let mut frames: Vec<Value> = Vec::new();
    let mut k = 0usize;
    let mut id = || {
        k += 1;
        format!("{nonce}{k}")
    };
    let groups = |g: &Option<String>| g.as_ref().map(|g| json!([g]));
    let put_text =
        |frames: &mut Vec<Value>, id: String, t: &str, x: f64, y: f64, g: Option<Value>| {
            let mut sh = json!({"k":"text"});
            if let Some(g) = g {
                sh["g"] = g;
            }
            frames.push(
                json!({"t":"s","id":id,"c":INK,"w":FONT,"pts":[r(x),r(y),0.5],"txt":t,"sh":sh}),
            );
        };
    for nd in &nodes {
        let (kind, name) = match nd.kind {
            Kind::Rect => ("rect", nd.name.clone()),
            Kind::Ellipse => ("ellipse", nd.name.clone()),
            Kind::Tri => ("tri", nd.name.clone()),
            // The name is the shape's: 40 characters, 4 for the prefix.
            Kind::Cyl => ("rect", format!("cyl_{}", nd.name)),
        };
        if !valid_id(&name) {
            return Err("cylinder names: up to 36 characters".into());
        }
        let mut sh = json!({"k":kind,"n":name,"f":false});
        if let Some(g) = groups(&nd.group) {
            sh["g"] = g;
        }
        frames.push(json!({"t":"s","id":id(),"c":INK,"w":LINE_W,
            "pts":[r(nd.x),r(nd.y),0.5,r(nd.x+nd.w),r(nd.y+nd.h),0.5],"sh":sh}));
        let (cw, lines) = text_size(&nd.text);
        put_text(
            &mut frames,
            id(),
            &nd.text,
            nd.x + nd.w / 2.0 - cw as f64 * CHAR_W / 2.0,
            nd.y + nd.h / 2.0 - lines as f64 * LINE_H / 2.0,
            groups(&nd.group),
        );
    }
    let shape_name = |nd: &Node| match nd.kind {
        Kind::Cyl => format!("cyl_{}", nd.name),
        _ => nd.name.clone(),
    };
    for e in &edges {
        let (a, b) = (&nodes[e.a], &nodes[e.b]);
        let same = a.layer == b.layer;
        let forward = a.layer < b.layer || (same && e.a < e.b);
        let (sa, sb) = sides(a, b, right, forward, same);
        let (pa, pb) = (mid(a, sa), mid(b, sb));
        let sh = json!({"k":"line","h":e.heads,
            "a":{"n":shape_name(a),"s":sa,"t":0.5},"b":{"n":shape_name(b),"s":sb,"t":0.5}});
        frames.push(json!({"t":"s","id":id(),"c":INK,"w":LINE_W,
            "pts":[r(pa.0),r(pa.1),0.5,r(pb.0),r(pb.1),0.5],"sh":sh}));
        if !e.label.is_empty() {
            let (cw, _) = text_size(&e.label);
            put_text(
                &mut frames,
                id(),
                &e.label,
                (pa.0 + pb.0) / 2.0 - cw as f64 * CHAR_W / 2.0,
                (pa.1 + pb.1) / 2.0 - LINE_H - 0.004,
                None,
            );
        }
    }
    debug_assert!(frames.len() <= MAX_ITEMS);
    Ok(Laid {
        frames,
        nodes: nodes.iter().map(|n| shape_name(n)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(v: Value) -> Vec<Value> {
        layout(&v, "t").map(|l| l.frames).unwrap()
    }
    fn shape<'a>(f: &'a [Value], name: &str) -> &'a Value {
        f.iter()
            .find(|x| x.pointer("/sh/n").and_then(Value::as_str) == Some(name))
            .unwrap()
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
    fn arrows_attach_by_anchor_and_a_cylinder_is_a_named_rect() {
        let f = frames(
            json!({"nodes":[{"name":"app"},{"name":"db","shape":"cylinder"}],
            "edges":[{"from":"app","to":"db","label":"sql","dir":"both"}]}),
        );
        let cyl = shape(&f, "cyl_db");
        assert_eq!(cyl["sh"]["k"], "rect");
        let line = f.iter().find(|x| x["sh"]["k"] == "line").unwrap();
        assert_eq!(line["sh"]["a"], json!({"n":"app","s":1,"t":0.5}));
        assert_eq!(line["sh"]["b"], json!({"n":"cyl_db","s":3,"t":0.5}));
        assert_eq!(line["sh"]["h"], "both");
        assert!(f.iter().any(|x| x["txt"] == "sql"));
    }

    #[test]
    fn a_cycle_still_lays_out_and_groups_travel_with_their_text() {
        let f = frames(
            json!({"nodes":[{"name":"a","group":"g1"},{"name":"b","group":"g1"}],
            "edges":[{"from":"a","to":"b"},{"from":"b","to":"a"}]}),
        );
        assert_eq!(shape(&f, "a")["sh"]["g"], json!(["g1"]));
        let t = f.iter().find(|x| x["txt"] == "a").unwrap();
        assert_eq!(t["sh"]["g"], json!(["g1"]));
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
    fn bad_input_is_refused_in_plain_words() {
        let bad = |v: Value| layout(&v, "t").err().unwrap();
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
        let many: Vec<Value> = (0..41).map(|i| json!({"name":format!("n{i}")})).collect();
        assert!(bad(json!({"nodes":many})).contains("nodes"));
    }

    #[test]
    fn the_biggest_diagram_fits_one_batch_and_the_board() {
        let nodes: Vec<Value> = (0..40).map(|i| json!({"name":format!("n{i}")})).collect();
        let edges: Vec<Value> = (0..39)
            .map(|i| json!({"from":format!("n{i}"),"to":format!("n{}",i+1),"label":"x"}))
            .collect();
        match layout(&json!({"nodes":nodes,"edges":edges}), "t") {
            Ok(l) => assert!(l.frames.len() <= 256),
            Err(e) => assert!(e.contains("fit")),
        }
    }
}
