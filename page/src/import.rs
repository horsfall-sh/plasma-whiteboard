//! Diagram import (A-250, ADR 0004): a file the person chose becomes the items of a new board.
//!
//! This is the model only. It reads the text of the file and returns the items to send, or one
//! line saying why it cannot; nothing is created until the whole file has been read, so a
//! refused file makes no board. Nothing in the file is executed, and every colour is checked.
//!
//! Two formats, told apart by their keys: `board_json` (the page's own wire items, under
//! `"items"`) and `simple_json` (`"format": "wb-diagram"`: shapes and connectors in pixels on a
//! 1000-wide canvas).

use crate::colour::SWATCHES;
use crate::geom::r5;
use crate::proto::Item;
use crate::shape::{self, Anchor, BoxKind, Dash, Heads, Shape, Style};
use crate::view::ASPECT;
use serde_json::Value;
use std::collections::HashMap;

pub const MAX_SHAPES: usize = 200;
pub const MAX_CONNECTORS: usize = 400;
pub const MAX_BYTES: usize = 512 * 1024;
/// The largest x, y, width or height (in the file's pixels) the simple format may carry. Beyond it
/// sums and scales can overflow to infinity, and every board point becomes NaN.
pub const MAX_COORD: f64 = 1.0e7;
pub const MAX_TEXT: usize = 200;
/// The most items a `board_json` file may carry: every shape, connector and its text.
pub const MAX_ITEMS: usize = 2 * MAX_SHAPES + MAX_CONNECTORS;
/// The canvas the pixels of a `simple_json` file are on.
const CANVAS_W: f64 = 1000.0;
/// How much of the first screen a diagram may fill.
const FILL: f64 = 0.9;
const BOX_W: f64 = 0.004;
const TEXT_W: f64 = 0.02;
const LINE_HEIGHT: f64 = crate::geom::LINE_HEIGHT;

/// A named swatch, or `#rrggbb`, as `#rrggbb`; anything else is `None`.
fn colour_of(c: &str) -> Option<String> {
    if shape::is_colour(c) {
        return Some(c.to_ascii_lowercase());
    }
    SWATCHES
        .iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(c))
        .map(|(h, _)| h.to_string())
}

/// The items `text` makes. `colour` is the pen colour, which anything uncoloured (or coloured
/// with something that is not a colour) gets; `new_id` makes a fresh item id.
pub fn parse(
    text: &str,
    colour: &str,
    new_id: &mut dyn FnMut() -> String,
) -> Result<Vec<Item>, String> {
    if text.len() > MAX_BYTES {
        return Err(format!(
            "That file is over {} KB, which is the most I can import.",
            MAX_BYTES / 1024
        ));
    }
    let v: Value = serde_json::from_str(text)
        .map_err(|_| "That file is not JSON, so there is nothing to import.".to_string())?;
    if v.get("format").and_then(Value::as_str) == Some("wb-diagram") {
        simple(&v, colour, new_id)
    } else if v.get("items").is_some_and(Value::is_array) {
        board(&v, colour)
    } else {
        Err(
            "That file is not a diagram I know: it has neither \"items\" nor \
             \"format\": \"wb-diagram\"."
                .to_string(),
        )
    }
}

/// `board_json`: the page's own items. Ids are kept, so an export imports to the same items; the
/// layer and the relay's order are the new board's to give.
fn board(v: &Value, colour: &str) -> Result<Vec<Item>, String> {
    let a = v.get("items").and_then(Value::as_array).expect("checked");
    if a.len() > MAX_ITEMS {
        return Err(format!(
            "That file has {} items; the most I can import is {MAX_ITEMS}.",
            a.len()
        ));
    }
    if a.is_empty() {
        return Err("That file has no items, so there is nothing to import.".to_string());
    }
    let mut out: Vec<Item> = Vec::with_capacity(a.len());
    for (i, m) in a.iter().enumerate() {
        let mut it =
            Item::from_value(m).ok_or_else(|| format!("Item {} in that file has no id.", i + 1))?;
        // what the relay checks (`keys::valid_id`, `valid_width`, `MAX_POINTS`), so a refusal does
        // not leave a half-drawn board
        if !(1..=40).contains(&it.id.len())
            || !it
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!(
                "Item {} in that file has an id the board cannot hold.",
                i + 1
            ));
        }
        if !(it.w.is_finite() && it.w > 0.0 && it.w <= 0.2) {
            return Err(format!(
                "Item {} in that file has a width the board cannot hold.",
                i + 1
            ));
        }
        if it.pts.len() > 20_000 * 3 {
            return Err(format!("Item {} in that file has too many points.", i + 1));
        }
        if it.pts.len() < 3 || it.pts.len() % 3 != 0 || it.pts.iter().any(|p| !p.is_finite()) {
            return Err(format!("Item {} in that file has no usable points.", i + 1));
        }
        if it
            .txt
            .as_ref()
            .is_some_and(|t| t.chars().count() > MAX_TEXT)
        {
            return Err(format!(
                "Item {} in that file has text over {MAX_TEXT} characters.",
                i + 1
            ));
        }
        if out.iter().any(|o| o.id == it.id) {
            return Err(format!(
                "Two items in that file share the id \"{}\".",
                it.id
            ));
        }
        it.c = colour_of(&it.c).unwrap_or_else(|| colour.to_string());
        it.st.fc = it.st.fc.as_deref().and_then(colour_of);
        it.l = None;
        it.q = None;
        out.push(it);
    }
    Ok(out)
}

struct Placed {
    kind: BoxKind,
    node: String,
    bb: [f64; 4],
}

fn num(m: &Value, k: &str, what: &str) -> Result<f64, String> {
    m.get(k)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("{what} has no number for \"{k}\"."))
}

/// `simple_json`.
fn simple(
    v: &Value,
    colour: &str,
    new_id: &mut dyn FnMut() -> String,
) -> Result<Vec<Item>, String> {
    let shapes = v
        .get("shapes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let conns = v
        .get("connectors")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if shapes.len() > MAX_SHAPES {
        return Err(format!(
            "That file has {} shapes; the most I can import is {MAX_SHAPES}.",
            shapes.len()
        ));
    }
    if conns.len() > MAX_CONNECTORS {
        return Err(format!(
            "That file has {} connectors; the most I can import is {MAX_CONNECTORS}.",
            conns.len()
        ));
    }
    if shapes.is_empty() {
        return Err("That file has no shapes, so there is nothing to import.".to_string());
    }

    // read and check everything first, in the file's own units
    struct Raw {
        id: String,
        kind: BoxKind,
        px: [f64; 4],
        text: String,
        colour: Option<String>,
    }
    let mut raw: Vec<Raw> = Vec::with_capacity(shapes.len());
    for (i, m) in shapes.iter().enumerate() {
        let what = format!("Shape {}", i + 1);
        let id = m
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{what} has no id."))?
            .to_string();
        if raw.iter().any(|r| r.id == id) {
            return Err(format!("Two shapes in that file share the id \"{id}\"."));
        }
        let kind = match m.get("kind").and_then(Value::as_str) {
            Some("rect") => BoxKind::Rect,
            Some("ellipse") => BoxKind::Ellipse,
            Some("triangle") => BoxKind::Tri,
            Some("cylinder") => BoxKind::Cyl,
            _ => {
                return Err(format!(
                    "Shape \"{id}\" has a kind I do not know (rect, ellipse, triangle, cylinder)."
                ))
            }
        };
        let (x, y) = (num(m, "x", &what)?, num(m, "y", &what)?);
        let (w, h) = (num(m, "w", &what)?, num(m, "h", &what)?);
        if w <= 0.0 || h <= 0.0 {
            return Err(format!("Shape \"{id}\" has no size."));
        }
        if [x, y, w, h].iter().any(|n| n.abs() > MAX_COORD) {
            return Err(format!(
                "Shape \"{id}\" is too large or too far out: a position or size is outside the range of plus or minus {} pixels.",
                MAX_COORD as u64
            ));
        }
        let text = m
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if text.chars().count() > MAX_TEXT {
            return Err(format!(
                "Shape \"{id}\" has text over {MAX_TEXT} characters."
            ));
        }
        let colour = m.get("colour").and_then(Value::as_str).and_then(colour_of);
        raw.push(Raw {
            id,
            kind,
            px: [x, y, x + w, y + h],
            text,
            colour,
        });
    }
    let by_id: HashMap<&str, usize> = raw
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id.as_str(), i))
        .collect();
    let mut links = Vec::with_capacity(conns.len());
    for (i, m) in conns.iter().enumerate() {
        let end = |k: &str| {
            let name = m.get(k).and_then(Value::as_str).unwrap_or_default();
            by_id.get(name).copied().ok_or_else(|| {
                format!(
                    "Connector {} names a shape \"{name}\" that is not in the file.",
                    i + 1
                )
            })
        };
        let (a, b) = (end("from")?, end("to")?);
        if a == b {
            // the relay refuses a line from a shape to itself, after part of the board was drawn
            return Err(format!(
                "Connector {} joins a shape to itself, which a board cannot hold.",
                i + 1
            ));
        }
        links.push((a, b, m));
    }

    // scale to board units and centre: at most 1000 px to a board width, and inside the first
    // screen with a margin
    let bb = raw
        .iter()
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, r| {
            [
                b[0].min(r.px[0]),
                b[1].min(r.px[1]),
                b[2].max(r.px[2]),
                b[3].max(r.px[3]),
            ]
        });
    let (dw, dh) = (bb[2] - bb[0], bb[3] - bb[1]);
    if !(dw.is_finite() && dh.is_finite() && dw > 0.0 && dh > 0.0) {
        return Err("That diagram's size is outside the range I can place on a board.".to_string());
    }
    let k = (1.0 / CANVAS_W).min(FILL / dw).min(FILL * ASPECT / dh);
    let (ox, oy) = (
        0.5 - (bb[0] + bb[2]) / 2.0 * k,
        ASPECT / 2.0 - (bb[1] + bb[3]) / 2.0 * k,
    );
    if ![k, ox, oy].iter().all(|n| n.is_finite()) || k <= 0.0 {
        return Err("That diagram's size is outside the range I can place on a board.".to_string());
    }
    let to_board = |p: [f64; 4]| {
        [
            r5(p[0] * k + ox),
            r5(p[1] * k + oy),
            r5(p[2] * k + ox),
            r5(p[3] * k + oy),
        ]
    };

    let mut items: Vec<Item> = Vec::new();
    let mut placed: Vec<Placed> = Vec::with_capacity(raw.len());
    let mut texts: Vec<Item> = Vec::new();
    for r in &raw {
        let bbx = to_board(r.px);
        let node = r.kind.node_name(&new_id());
        let g = if r.text.is_empty() {
            vec![]
        } else {
            vec![bind_group(&node)]
        };
        let c = r.colour.clone().unwrap_or_else(|| colour.to_string());
        items.push(Item {
            id: new_id(),
            l: None,
            q: None,
            c: c.clone(),
            w: BOX_W,
            pts: vec![bbx[0], bbx[1], 0.5, bbx[2], bbx[3], 0.5],
            txt: None,
            sh: Some(Shape::Box {
                kind: r.kind,
                fill: false,
                n: node.clone(),
            }),
            st: Style {
                g: g.clone(),
                ..Style::default()
            },
        });
        if !r.text.is_empty() {
            let width = r.text.chars().count() as f64 * 0.55 * TEXT_W;
            let x = r5(((bbx[0] + bbx[2]) / 2.0 - width / 2.0).max(bbx[0]));
            let y = r5((bbx[1] + bbx[3]) / 2.0 - TEXT_W * LINE_HEIGHT / 2.0);
            texts.push(Item {
                id: new_id(),
                l: None,
                q: None,
                c,
                w: TEXT_W,
                pts: vec![x, y, 0.5],
                txt: Some(r.text.clone()),
                sh: None,
                st: Style {
                    g,
                    ..Style::default()
                },
            });
        }
        placed.push(Placed {
            kind: r.kind,
            node,
            bb: bbx,
        });
    }

    for (a, b, m) in links {
        let (pa, pb) = (&placed[a], &placed[b]);
        let (sa, sb, ea, eb) = nearest(pa, pb);
        let heads = match m.get("head").and_then(Value::as_str) {
            Some("both") => Heads::Both,
            Some("none") => Heads::None,
            _ => Heads::End,
        };
        let d = match m.get("dash").and_then(Value::as_str) {
            Some("dashed") => Dash::Dash,
            Some("dotted") => Dash::Dot,
            _ => Dash::Solid,
        };
        let bent = m.get("bend").and_then(Value::as_bool).unwrap_or(false);
        let ends = [r5(ea.0), r5(ea.1), r5(eb.0), r5(eb.1)];
        let bends = if bent { shape::elbow(&ends) } else { vec![] };
        items.push(Item {
            id: new_id(),
            l: None,
            q: None,
            c: colour.to_string(),
            w: BOX_W,
            pts: vec![ends[0], ends[1], 0.5, ends[2], ends[3], 0.5],
            txt: None,
            sh: Some(Shape::Line {
                h: heads,
                a: Some(Anchor {
                    n: pa.node.clone(),
                    s: sa,
                    t: 0.5,
                }),
                b: Some(Anchor {
                    n: pb.node.clone(),
                    s: sb,
                    t: 0.5,
                }),
                bends,
            }),
            st: Style {
                d,
                ..Style::default()
            },
        });
    }
    items.extend(texts);
    Ok(items)
}

/// The group that binds a box's text to the box (A-247): `bt_` and the node name.
fn bind_group(node: &str) -> String {
    format!("bt_{node}")
}

/// The pair of middle-of-side anchors, one on each box, that are closest together: the sides
/// and the points on them.
#[allow(clippy::type_complexity)]
fn nearest(a: &Placed, b: &Placed) -> (u8, u8, (f64, f64), (f64, f64)) {
    let mut best: Option<(f64, u8, u8, (f64, f64), (f64, f64))> = None;
    for sa in 0..a.kind.sides() {
        let pa = shape::anchor_point(a.kind, &a.bb, sa, 0.5);
        for sb in 0..b.kind.sides() {
            let pb = shape::anchor_point(b.kind, &b.bb, sb, 0.5);
            let d = (pa.0 - pb.0).hypot(pa.1 - pb.1);
            if best.as_ref().is_none_or(|x| d < x.0 - 1e-12) {
                best = Some((d, sa, sb, pa, pb));
            }
        }
    }
    let (_, sa, sb, pa, pb) = best.expect("a box has sides");
    (sa, sb, pa, pb)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOW: &str = include_str!("../../docs/examples/flow.json");

    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("i{n}")
        }
    }

    fn run(text: &str) -> Result<Vec<Item>, String> {
        parse(text, "#111111", &mut ids())
    }

    fn boxes(items: &[Item]) -> Vec<&Item> {
        items
            .iter()
            .filter(|i| matches!(i.sh, Some(Shape::Box { .. })))
            .collect()
    }

    type LineRow<'a> = (
        &'a Item,
        Option<&'a Anchor>,
        Option<&'a Anchor>,
        &'a Vec<(f64, f64)>,
    );

    fn lines(items: &[Item]) -> Vec<LineRow<'_>> {
        items
            .iter()
            .filter_map(|i| match &i.sh {
                Some(Shape::Line { a, b, bends, .. }) => Some((i, a.as_ref(), b.as_ref(), bends)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_example_flow_is_six_boxes_and_five_attached_connectors() {
        let items = run(FLOW).expect("flow.json imports");
        let bx = boxes(&items);
        assert_eq!(bx.len(), 6);
        let nodes: Vec<&str> = bx
            .iter()
            .filter_map(|b| b.sh.as_ref().and_then(Shape::node))
            .collect();
        let ln = lines(&items);
        assert_eq!(ln.len(), 5);
        for (_, a, b, _) in &ln {
            let (a, b) = (a.expect("start attached"), b.expect("end attached"));
            assert!(nodes.contains(&a.n.as_str()) && nodes.contains(&b.n.as_str()));
            assert_ne!(a.n, b.n);
        }
        // six texts, each bound to its box
        let texts: Vec<_> = items.iter().filter(|i| i.txt.is_some()).collect();
        assert_eq!(texts.len(), 6);
        for t in texts {
            let g = t.st.g.last().expect("bound");
            assert!(bx.iter().any(|b| b.st.g.last() == Some(g)));
        }
    }

    #[test]
    fn kinds_bends_heads_and_dashes_are_read() {
        let items = run(FLOW).unwrap();
        let kinds: Vec<BoxKind> = boxes(&items)
            .iter()
            .filter_map(|b| match &b.sh {
                Some(Shape::Box { kind, .. }) => Some(*kind),
                _ => None,
            })
            .collect();
        assert_eq!(kinds.iter().filter(|k| **k == BoxKind::Cyl).count(), 2);
        assert_eq!(kinds.iter().filter(|k| **k == BoxKind::Ellipse).count(), 1);
        // cylinders are rects named cyl_ on the wire
        for b in boxes(&items) {
            if let Some(Shape::Box {
                kind: BoxKind::Cyl,
                n,
                ..
            }) = &b.sh
            {
                assert!(n.starts_with(shape::CYL_PREFIX));
            }
        }
        let ln = lines(&items);
        // gateway->auth and gateway->svc are bent; the rest straight
        assert_eq!(ln.iter().filter(|l| !l.3.is_empty()).count(), 2);
        let heads: Vec<Heads> = items
            .iter()
            .filter_map(|i| match &i.sh {
                Some(Shape::Line { h, .. }) => Some(*h),
                _ => None,
            })
            .collect();
        assert_eq!(heads.iter().filter(|h| **h == Heads::Both).count(), 1);
        assert_eq!(
            lines(&items)
                .iter()
                .filter(|l| l.0.st.d == Dash::Dash)
                .count(),
            1
        );
        // a bent line is on its automatic route, so it re-routes when a box moves
        for (i, _, _, bends) in ln.iter().filter(|l| !l.3.is_empty()) {
            let p = [i.pts[0], i.pts[1], i.pts[3], i.pts[4]];
            assert!(shape::is_auto(&p, bends));
        }
    }

    #[test]
    fn the_diagram_is_on_the_first_screen_and_centred() {
        let items = run(FLOW).unwrap();
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for b in boxes(&items) {
            let bb = shape::norm_box(&b.pts).unwrap();
            x0 = x0.min(bb[0]);
            y0 = y0.min(bb[1]);
            x1 = x1.max(bb[2]);
            y1 = y1.max(bb[3]);
        }
        assert!(x0 > 0.0 && x1 < 1.0 && y0 > 0.0 && y1 < ASPECT);
        assert!(((x0 + x1) / 2.0 - 0.5).abs() < 1e-3);
        assert!(((y0 + y1) / 2.0 - ASPECT / 2.0).abs() < 1e-3);
    }

    #[test]
    fn a_second_run_is_the_same_diagram() {
        let shape_of =
            |items: &[Item]| -> Vec<Vec<f64>> { items.iter().map(|i| i.pts.clone()).collect() };
        assert_eq!(shape_of(&run(FLOW).unwrap()), shape_of(&run(FLOW).unwrap()));
    }

    #[test]
    fn a_board_json_export_round_trips_on_the_wire_items() {
        let items = run(FLOW).unwrap();
        let wire: Vec<String> = items.iter().map(|i| i.stored().stringify()).collect();
        let file = format!("{{\"items\":[{}]}}", wire.join(","));
        let back = run(&file).expect("board_json imports");
        assert_eq!(back.len(), items.len());
        for (a, b) in items.iter().zip(&back) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.pts, b.pts);
            assert_eq!(a.txt, b.txt);
            assert_eq!(a.sh, b.sh);
            assert_eq!(a.st, b.st);
            assert_eq!(a.c, b.c);
        }
    }

    #[test]
    fn a_file_that_is_not_a_diagram_is_refused_with_a_line() {
        for (text, want) in [
            ("not json at all", "not JSON"),
            ("[1,2,3]", "not a diagram"),
            ("{\"hello\":1}", "not a diagram"),
            (
                "{\"format\":\"wb-diagram\",\"version\":1,\"shapes\":[]}",
                "no shapes",
            ),
        ] {
            let e = run(text).expect_err(text);
            assert!(e.contains(want), "{e}");
            assert!(!e.contains('\n'));
        }
    }

    #[test]
    fn a_connector_naming_a_missing_shape_makes_nothing() {
        let f = r#"{"format":"wb-diagram","version":1,
            "shapes":[{"id":"a","kind":"rect","x":0,"y":0,"w":10,"h":10}],
            "connectors":[{"from":"a","to":"ghost"}]}"#;
        let e = run(f).unwrap_err();
        assert!(e.contains("ghost"), "{e}");
    }

    #[test]
    fn a_board_file_the_relay_would_refuse_makes_nothing() {
        let item = |id: &str, w: &str| {
            format!(r##"{{"items":[{{"id":"{id}","c":"#111111","w":{w},"pts":[0.1,0.1,0.5]}}]}}"##)
        };
        assert!(run(&item("ok_1-a", "0.004")).is_ok());
        for bad in ["", "a b", "a/b", &"x".repeat(41)] {
            let e = run(&item(bad, "0.004")).unwrap_err();
            assert!(e.contains("id"), "{bad}: {e}");
        }
        for w in ["0", "-1", "0.3"] {
            let e = run(&item("a", w)).unwrap_err();
            assert!(e.contains("width"), "{w}: {e}");
        }
        let pts = vec!["0.5"; 20_001 * 3].join(",");
        let big = format!(r##"{{"items":[{{"id":"a","c":"#111111","w":0.004,"pts":[{pts}]}}]}}"##);
        assert!(run(&big).unwrap_err().contains("points"));
    }

    #[test]
    fn an_empty_board_file_and_a_self_loop_make_nothing() {
        let e = run(r#"{"items":[]}"#).unwrap_err();
        assert!(e.contains("nothing to import"), "{e}");
        let f = r#"{"format":"wb-diagram","version":1,
            "shapes":[{"id":"a","kind":"rect","x":0,"y":0,"w":10,"h":10}],
            "connectors":[{"from":"a","to":"a"}]}"#;
        let e = run(f).unwrap_err();
        assert!(e.contains("itself"), "{e}");
    }

    #[test]
    fn the_limits_are_enforced() {
        let shape =
            |i: usize| format!(r#"{{"id":"s{i}","kind":"rect","x":{i},"y":0,"w":5,"h":5}}"#);
        let many = |n: usize| (0..n).map(shape).collect::<Vec<_>>().join(",");
        let ok = format!(
            r#"{{"format":"wb-diagram","version":1,"shapes":[{}]}}"#,
            many(MAX_SHAPES)
        );
        assert_eq!(run(&ok).unwrap().len(), MAX_SHAPES);
        let over = format!(
            r#"{{"format":"wb-diagram","version":1,"shapes":[{}]}}"#,
            many(MAX_SHAPES + 1)
        );
        assert!(run(&over).unwrap_err().contains("shapes"));

        let conn = r#"{"from":"s0","to":"s1"}"#;
        let cs = |n: usize| vec![conn; n].join(",");
        let ok = format!(
            r#"{{"format":"wb-diagram","version":1,"shapes":[{}],"connectors":[{}]}}"#,
            many(2),
            cs(MAX_CONNECTORS)
        );
        assert!(run(&ok).is_ok());
        let over = format!(
            r#"{{"format":"wb-diagram","version":1,"shapes":[{}],"connectors":[{}]}}"#,
            many(2),
            cs(MAX_CONNECTORS + 1)
        );
        assert!(run(&over).unwrap_err().contains("connectors"));

        let long = "x".repeat(MAX_TEXT + 1);
        let f = format!(
            r#"{{"format":"wb-diagram","version":1,"shapes":[{{"id":"a","kind":"rect","x":0,"y":0,"w":9,"h":9,"text":"{long}"}}]}}"#
        );
        assert!(run(&f).unwrap_err().contains("characters"));

        let big = format!("{{\"items\":[],\"pad\":\"{}\"}}", "x".repeat(MAX_BYTES));
        assert!(run(&big).unwrap_err().contains("KB"));
    }

    #[test]
    fn colours_are_checked_and_unknown_keys_are_ignored() {
        let f = r##"{"format":"wb-diagram","version":1,"extra":{"a":1},
            "shapes":[
              {"id":"a","kind":"rect","x":0,"y":0,"w":9,"h":9,"colour":"#AA00ff","zzz":true},
              {"id":"b","kind":"rect","x":20,"y":0,"w":9,"h":9,"colour":"Red"},
              {"id":"c","kind":"rect","x":40,"y":0,"w":9,"h":9,"colour":"url(javascript:1)"}]}"##;
        let items = run(f).unwrap();
        let c: Vec<&str> = items.iter().map(|i| i.c.as_str()).collect();
        assert_eq!(c, vec!["#aa00ff", "#d63031", "#111111"]);
    }

    #[test]
    fn a_board_json_item_with_a_bad_colour_gets_the_pen_colour() {
        let f =
            r##"{"items":[{"id":"x","c":"red; drop","w":0.004,"pts":[0.1,0.1,0.5,0.2,0.2,0.5]}]}"##;
        let items = run(f).unwrap();
        assert_eq!(items[0].c, "#111111");
        let dup = r##"{"items":[{"id":"x","c":"#111111","w":0.004,"pts":[0.1,0.1,0.5]},
                              {"id":"x","c":"#111111","w":0.004,"pts":[0.1,0.1,0.5]}]}"##;
        assert!(run(dup).unwrap_err().contains("share the id"));
    }

    #[test]
    fn two_boxes_side_by_side_join_at_facing_sides() {
        let f = r#"{"format":"wb-diagram","version":1,
            "shapes":[{"id":"a","kind":"rect","x":0,"y":0,"w":100,"h":50},
                      {"id":"b","kind":"rect","x":300,"y":0,"w":100,"h":50}],
            "connectors":[{"from":"a","to":"b"}]}"#;
        let items = run(f).unwrap();
        let ln = lines(&items);
        assert_eq!(ln[0].1.unwrap().s, 1, "a's right side");
        assert_eq!(ln[0].2.unwrap().s, 3, "b's left side");
    }

    #[test]
    fn huge_coordinates_are_refused_not_turned_into_nan() {
        // x+w overflows to infinity, and the scale then makes NaN of every point
        for (x, y, w, h) in [
            ("1e308", "0", "1e308", "9"),
            ("0", "1e308", "9", "1e308"),
            ("-1e308", "0", "9", "9"),
            ("0", "0", "1.7e308", "9"),
            ("1e300", "0", "9", "9"),
        ] {
            let f = format!(
                r#"{{"format":"wb-diagram","version":1,"shapes":[{{"id":"a","kind":"rect","x":{x},"y":{y},"w":{w},"h":{h}}},{{"id":"b","kind":"rect","x":0,"y":0,"w":9,"h":9}}]}}"#
            );
            let err = run(&f).expect_err(&format!("{x} {y} {w} {h} must be refused"));
            assert!(err.contains("too large") || err.contains("range"), "{err}");
        }
        // an ordinary big diagram still imports and every point is finite
        let ok = r#"{"format":"wb-diagram","version":1,"shapes":[{"id":"a","kind":"rect","x":-5000000,"y":0,"w":9,"h":9},{"id":"b","kind":"rect","x":5000000,"y":0,"w":9,"h":9}]}"#;
        let items = run(ok).unwrap();
        assert!(items.iter().all(|i| i.pts.iter().all(|p| p.is_finite())));
    }
}
