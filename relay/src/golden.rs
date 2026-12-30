//! A-270 batch 4: the golden layout set. Eight small boards built in code (generic names, no
//! board file behind them), each laid out by `diagram::layout`, then settled by one `reroute`
//! of every arrow, then linted. Every lint count has a recorded ceiling; the aim is 0. Set
//! `WB_GOLDEN_DUMP` to a directory to write each board's frames there as JSON for a look.

use crate::edit::{plan, Item, Last};
use crate::{diagram, lint};
use serde_json::{json, Value};

fn node(name: &str, text: &str, shape: &str) -> Value {
    json!({"name":name,"text":text,"shape":shape})
}

fn edge(from: &str, to: &str, label: &str, w: &str) -> Value {
    let mut style = json!({"route":"elbow"});
    if w != "normal" {
        style["stroke_width"] = json!(w);
    }
    json!({"from":from,"to":to,"label":label,"style":style})
}

/// The board a diagram call draws, then every arrow rerouted once.
fn settle(args: Value) -> Result<Vec<Value>, String> {
    let frames = diagram::layout(&args, "g", true)?.frames;
    let mut items: Vec<Item> = frames
        .iter()
        .map(|f| Item {
            id: f["id"].as_str().unwrap().into(),
            json: f.to_string(),
        })
        .collect();
    // a reroute that finds every arrow already where it would put it says "nothing changed"
    match plan(
        &items,
        &json!([{"op":"reroute","all":true}]),
        "r",
        &Last::default(),
        true,
    ) {
        Ok(p) => {
            items.retain(|it| !p.undo.contains(&it.id));
            items.extend(p.frames.iter().map(|f| Item {
                id: f["id"].as_str().unwrap().into(),
                json: f.to_string(),
            }));
        }
        Err(e) if e.contains("nothing changed") => {}
        Err(e) => return Err(format!("reroute: {e}")),
    }
    Ok(items
        .iter()
        .map(|i| serde_json::from_str(&i.json).unwrap())
        .collect())
}

/// (name, board args)
fn fixtures() -> Vec<(&'static str, Value)> {
    let chain = |n: usize| -> Vec<Value> {
        (0..n)
            .map(|i| node(&format!("s{i}"), &format!("step {i}"), "rect"))
            .collect()
    };
    let mut f = Vec::new();
    f.push((
        "1-thick-elbow-two-line-label",
        json!({"nodes":[node("a","svc-a","rect"),node("b","svc-b","rect"),node("c","svc-c","rect")],
            "edges":[edge("a","b","","normal"),edge("b","c","","normal"),
              edge("a","c","validates the request and then hands it on to the next stage","heavy")]}),
    ));
    f.push((
        "2-heavy-arrow-at-a-corner",
        json!({"nodes":[node("a","svc-a","rect"),node("b","svc-b","diamond"),node("c","svc-c","tri")],
            "edges":[edge("a","b","go","heavy"),edge("a","c","","heavy")]}),
    ));
    f.push((
        "3-stacked-boxes-narrow-gaps",
        json!({"direction":"down","nodes":chain(4),
            "edges":[edge("s0","s1","","normal"),edge("s1","s2","","normal"),edge("s2","s3","","normal"),
              edge("s0","s2","skip","normal"),edge("s1","s3","skip","normal")]}),
    ));
    f.push((
        "4-two-arrows-end-at-one-point",
        json!({"nodes":[node("a","svc-a","rect"),node("b","svc-b","rect"),node("c","svc-c","rect")],
            "edges":[edge("a","c","","normal"),edge("b","c","","normal")]}),
    ));
    f.push((
        "5-thin-beside-thick",
        json!({"nodes":[node("a","svc-a","rect"),node("b","svc-b","rect"),node("c","svc-c","rect")],
            "edges":[edge("a","b","bulk","heavy"),edge("a","c","","thin"),edge("b","c","","thin")]}),
    ));
    f.push((
        "6-routes-near-a-frame",
        json!({"nodes":[node("zone","zone","frame"),node("a","svc-a","rect"),node("b","svc-b","rect"),
              node("c","svc-c","rect")],
            "edges":[edge("a","b","","normal"),edge("b","c","","normal"),edge("a","c","","normal")]}),
    ));
    f.push((
        "7-pipeline",
        json!({"nodes":[
            node("src-1","svc-a","rect"),node("src-2","svc-b","rect"),node("src-3","svc-c","rect"),
            node("src-4","svc-d","rect"),node("fwd","svc-e","rect"),node("relay","svc-f","rect"),
            node("queue","svc-g","cylinder"),node("parser","svc-h","rect"),node("enrich","svc-i","rect"),
            node("store-1","svc-j","cylinder"),node("store-2","svc-k","cylinder"),
            node("alerts","svc-l","rect"),node("dash","svc-m","rect"),node("pager","svc-n","rect"),
            node("zone-a","zone a","frame"),node("zone-b","zone b","frame"),node("zone-c","zone c","frame")],
          "edges":[edge("src-1","fwd","logs","normal"),edge("src-2","fwd","logs","normal"),
            edge("src-3","fwd","metrics","normal"),edge("src-4","fwd","metrics","normal"),
            edge("fwd","relay","batches","normal"),edge("relay","queue","events","normal"),
            edge("queue","parser","pull","normal"),edge("parser","enrich","parsed","normal"),
            edge("enrich","store-1","write","normal"),edge("enrich","store-2","write","normal"),
            edge("store-1","alerts","read","normal"),edge("store-2","dash","read","normal"),
            edge("alerts","pager","page","normal"),edge("alerts","dash","status","normal")]}),
    ));
    f.push((
        "8-three-line-label-on-a-short-box",
        json!({"nodes":[node("a","line one\nline two\nline three","rect"),node("b","svc-b","rect")],
            "edges":[edge("a","b","","normal")]}),
    ));
    f
}

/// Lint counts per kind for one board, with the crossings count.
fn counts(items: &[Value]) -> Value {
    lint::quality(items, true)
}

/// (fixture, lint findings, crossings): the counts at the head that recorded them. A ceiling only
/// goes down; a board that lints worse than its ceiling fails.
/// Re-recorded once when `jog` began to fault every visible elbow step (A-270 items 89, 90): boards
/// 1, 5, 6 and 7 still carry 12 px steps from the layout, and board 7 has one arrow (g31) whose
/// label overlaps and clips since the crossing-reduction pass. Both are open layout follow-ups.
const CEILINGS: [(&str, u64, u64); 8] = [
    ("1-thick-elbow-two-line-label", 3, 0),
    ("2-heavy-arrow-at-a-corner", 0, 0),
    ("3-stacked-boxes-narrow-gaps", 1, 1),
    ("4-two-arrows-end-at-one-point", 0, 0),
    ("5-thin-beside-thick", 2, 1),
    ("6-routes-near-a-frame", 1, 0),
    // 5 -> 7: the item 19 jog rules name two steps these routes already had (g28 44, g29 4),
    // same geometry as at 340390504f
    ("7-pipeline", 7, 1),
    ("8-three-line-label-on-a-short-box", 0, 0),
];

#[test]
fn golden_boards_stay_under_their_lint_ceilings() {
    let mut report = String::new();
    let mut over = String::new();
    for (name, args) in fixtures() {
        let items = match settle(args) {
            Ok(i) => i,
            Err(e) => {
                over.push_str(&format!("\n{name}: LAYOUT REFUSED: {e}"));
                continue;
            }
        };
        if let Ok(d) = std::env::var("WB_GOLDEN_DUMP") {
            let _ = std::fs::write(
                format!("{d}/{name}.json"),
                Value::Array(items.clone()).to_string(),
            );
        }
        let q = counts(&items);
        report.push_str(&format!("\n{name}: {q}"));
        let (total, crossings) = (
            q["total"].as_u64().unwrap(),
            q["crossings"].as_u64().unwrap(),
        );
        if let Some(&(_, t, x)) = CEILINGS.iter().find(|c| c.0 == name) {
            if total > t || crossings > x {
                over.push_str(&format!(
                    "\n{name}: {total} findings (ceiling {t}), {crossings} crossings (ceiling {x})"
                ));
            }
        } else {
            over.push_str(&format!("\n{name}: no ceiling recorded"));
        }
        if name.starts_with("3-") || name.starts_with("7-") {
            for it in &items {
                let j = it.to_string();
                report.push_str(&format!("\n        {}", &j[..j.len().min(640)]));
            }
        }
        for f in lint::lint_with(&items, usize::MAX, true) {
            let t = f.to_string();
            report.push_str(&format!("\n    {}", &t[..t.len().min(230)]));
            for id in f
                .get("id")
                .into_iter()
                .chain(f.get("with"))
                .filter_map(|v| v.as_str())
            {
                if let Some(it) = items.iter().find(|i| i["id"] == id) {
                    let j = it.to_string();
                    report.push_str(&format!("\n        {}", &j[..j.len().min(420)]));
                }
            }
        }
    }
    assert!(over.is_empty(), "GOLDEN OVER CEILING{over}\nREPORT{report}");
}

/// One hand-built defect board per lint that once went unflagged (R56-R60): each must fire its
/// lint, and the repaired twin of the board must not. R58 (number and unit never split) is held
/// by the `glue` test in the page crate.
fn rect(id: &str, kind: &str, p: [f64; 4], text: Option<&str>) -> Value {
    let mut sh = json!({"k":kind,"n":id,"f":false});
    if let Some(t) = text {
        sh["l"] = json!(t);
    }
    json!({"id":id,"l":1,"q":1,"c":"#1f2937","w":0.003,
        "pts":[p[0],p[1],0.5,p[2],p[3],0.5],"sh":sh})
}

fn run(id: &str, p: [f64; 4], label: Option<&str>) -> Value {
    let mut sh = json!({"k":"line","h":"end"});
    if let Some(l) = label {
        sh["l"] = json!(l);
    }
    json!({"id":id,"l":1,"q":2,"c":"#1f2937","w":0.003,
        "pts":[p[0],p[1],0.5,p[2],p[3],0.5],"sh":sh})
}

fn fires(items: &[Value], kind: &str) -> bool {
    lint::lint_with(items, usize::MAX, true)
        .iter()
        .any(|f| f["lint"] == kind)
}

#[test]
fn golden_defect_boards_fire_their_lint() {
    // R56: a route along the border of its own end shape.
    let hug = |y: f64| {
        let mut l = run("l", [0.2, y, 0.48, y], None);
        l["sh"]["b"] = json!({"n":"h","s":0,"t":0.9});
        vec![rect("h", "rect", [0.3, 0.2, 0.5, 0.4], None), l]
    };
    assert!(fires(&hug(0.2), "border_hug"));
    assert!(!fires(&hug(0.1), "border_hug"));
    // R57: the last run meets the border at a shallow angle.
    let entry = |x: f64| {
        let mut l = run("l", [x, 0.1, 0.6, 0.3], None);
        l["sh"]["b"] = json!({"n":"b","s":1,"t":0.5});
        vec![rect("b", "rect", [0.4, 0.25, 0.6, 0.35], None), l]
    };
    assert!(fires(&entry(0.62), "shallow_entry"));
    assert!(!fires(&entry(0.9), "shallow_entry"));
    // R59: a shape over a frame's title.
    let title = |y: f64| {
        vec![
            rect("f", "frame", [0.1, 0.1, 0.5, 0.4], Some("Zone title")),
            rect("m", "rect", [0.12, y, 0.3, y + 0.08], Some("M")),
        ]
    };
    assert!(fires(&title(0.1), "frame_title_covered"));
    assert!(!fires(&title(0.2), "frame_title_covered"));
    // R60: a label far from its own line.
    let label = |ly: f64| {
        let mut a = run("m", [0.1, 0.3, 0.5, 0.3], Some("calls"));
        a["sh"]["lx"] = json!(0.0);
        a["sh"]["ly"] = json!(ly);
        a["sh"]["lt"] = json!(0.5);
        vec![a]
    };
    assert!(fires(&label(-0.12), "label_detached"));
    assert!(!fires(&label(0.0), "label_detached"));
}

/// A-270 round 3, items 65 and 66: the free ends of an arrow settle level with their partners, and
/// neighbours apart on both axes use the facing sides. Each board fails without the rule.
#[test]
fn golden_free_ends_level_and_facing_sides() {
    let planned = |name: &str, p: [f64; 4]| {
        json!({"name":name,"text":name,"shape":"rect",
            "x":p[0],"y":p[1],"w":p[2],"h":p[3]})
    };
    let arrow = |items: &[Value]| -> Value {
        items
            .iter()
            .find(|i| i["sh"]["k"] == "line")
            .cloned()
            .expect("an arrow")
    };
    // 65: a tall box and a short one side by side, the short one inside the tall one's height
    let items = settle(
        json!({"nodes":[planned("a",[0.0,0.0,0.2,0.4]),planned("b",[0.6,0.12,0.2,0.1])],
        "edges":[{"from":"a","to":"b","style":{"route":"straight"}}]}),
    )
    .unwrap();
    let a = arrow(&items);
    let p = a["pts"].as_array().unwrap();
    let (y0, y1) = (p[1].as_f64().unwrap(), p[4].as_f64().unwrap());
    assert!((y0 - y1).abs() < 0.002, "ends not level: {y0} vs {y1}");
    assert!(
        y0 > 0.12 && y0 < 0.22,
        "level run outside the short box: {y0}"
    );
    // 66: neighbours apart on both axes, the side gap wider than the vertical gap
    let items = settle(
        json!({"nodes":[planned("a",[0.0,0.0,0.2,0.1]),planned("b",[0.7,0.3,0.2,0.1])],
        "edges":[{"from":"a","to":"b","style":{"route":"elbow"}}]}),
    )
    .unwrap();
    let a = arrow(&items);
    assert_eq!(a["sh"]["a"]["s"], 1, "{a}");
    assert_eq!(a["sh"]["b"]["s"], 3, "{a}");
}

/// A-270 round 3, item 70: a wrap never cuts inside a token; a token wider than its room is kept
/// whole and the board says so with `label_overflow`.
#[test]
fn golden_wrap_keeps_tokens_whole_and_flags_the_overflow() {
    let tight = vec![rect(
        "b",
        "rect",
        [0.1, 0.1, 0.2, 0.16],
        Some("calls unbreakable_identifier_value (see the notes) twice"),
    )];
    assert!(fires(&tight, "label_overflow"));
    let roomy = vec![rect(
        "b",
        "rect",
        [0.1, 0.1, 0.9, 0.4],
        Some("calls unbreakable_identifier_value (see the notes) twice"),
    )];
    assert!(!fires(&roomy, "label_overflow"));
}

/// A-270 item 20: text pushed out of its box is `text_overflow`, also when no ellipsis says so.
#[test]
fn golden_text_pushed_out_of_its_box_is_flagged() {
    let boxed = |h: f64| vec![rect("b", "rect", [0.1, 0.1, 0.4, 0.1 + h], Some("svc-a"))];
    // one short line in a box lower than the smallest text: it runs over, nothing is cut
    assert!(fires(&boxed(0.012), "text_overflow"));
    // a box with no room for text at all: the label is not drawn
    assert!(fires(&boxed(0.006), "text_overflow"));
    assert!(!fires(&boxed(0.08), "text_overflow"));
}

/// A-270 round 3, item 69: elbows leaving one side must not share one jog x, or their vertical
/// runs touch end to end and read as one path. Each gets its own channel; `junction` flags it
/// where two runs still meet on one line.
#[test]
fn golden_elbows_from_one_side_get_their_own_channel() {
    // the lint fires on two runs that meet end to end on one line
    let meet = vec![
        run("p", [0.5, 0.1, 0.5, 0.2], None),
        run("q", [0.5, 0.2, 0.5, 0.3], None),
    ];
    assert!(fires(&meet, "junction"));
    let apart = vec![
        run("p", [0.5, 0.1, 0.5, 0.2], None),
        run("q", [0.6, 0.2, 0.6, 0.3], None),
    ];
    assert!(!fires(&apart, "junction"));
    // one source, two targets above and below it: the two jogs are on their own channels
    let at = |name: &str, x: f64, y: f64| {
        let mut n = node(name, name, "rect");
        n["x"] = json!(x);
        n["y"] = json!(y);
        n["w"] = json!(0.15);
        n["h"] = json!(0.1);
        n
    };
    let items = settle(json!({
        "nodes":[at("s",0.1,0.25),at("t1",0.6,0.05),at("t2",0.6,0.45)],
        "edges":[edge("s","t1","","normal"),edge("s","t2","","normal")]}))
    .unwrap();
    assert!(!fires(&items, "junction"));
    assert!(!fires(&items, "collinear_overlap"));
}

/// A-270 round 3, H1: the real paths level free ends. A hub with four targets at distinct heights
/// to its right, and a two-target fan-out, drawn through the diagram entry and then rerouted:
/// every run is straight (the ends at one height, no bends) when the target's centre lies within
/// the hub's side.
#[test]
fn golden_hub_fan_out_runs_are_straight() {
    let planned = |name: &str, p: [f64; 4]| {
        json!({"name":name,"text":name,"shape":"rect",
            "x":p[0],"y":p[1],"w":p[2],"h":p[3]})
    };
    let args = json!({"nodes":[
        planned("hub",[0.0,0.0,0.2,0.5]),
        planned("t1",[0.6,0.05,0.2,0.08]),
        planned("t2",[0.6,0.15,0.2,0.08]),
        planned("t3",[0.6,0.25,0.2,0.08]),
        planned("t4",[0.6,0.40,0.2,0.08]),
        planned("h2",[0.0,0.7,0.2,0.3]),
        planned("u1",[0.6,0.72,0.2,0.08]),
        planned("u2",[0.6,0.88,0.2,0.08])],
        "edges":[
        {"from":"hub","to":"t1","style":{"route":"elbow"}},
        {"from":"hub","to":"t2","style":{"route":"elbow"}},
        {"from":"hub","to":"t3","style":{"route":"elbow"}},
        {"from":"hub","to":"t4","style":{"route":"elbow"}},
        {"from":"h2","to":"u1","style":{"route":"elbow"}},
        {"from":"h2","to":"u2","style":{"route":"elbow"}}]});
    let drawn = diagram::layout(&args, "g", true).unwrap().frames;
    for (what, items) in [("drawn", drawn), ("rerouted", settle(args).unwrap())] {
        let arrows: Vec<&Value> = items.iter().filter(|i| i["sh"]["k"] == "line").collect();
        assert_eq!(arrows.len(), 6, "{what}");
        for a in arrows {
            let p = a["pts"].as_array().unwrap();
            let (y0, y1) = (p[1].as_f64().unwrap(), p[4].as_f64().unwrap());
            assert!(
                (y0 - y1).abs() < 0.002,
                "{what}: not level {y0} vs {y1}: {a}"
            );
            let bends = a["sh"]["w"].as_array().map_or(0, Vec::len);
            assert_eq!(
                bends, 0,
                "{what}: a jog in a run that could be straight: {a}"
            );
        }
    }
}

/// A-270 round 4, item 88: three arrows leave one side of a tall hub; two partners overlap each
/// other's heights (their centres are closer than the least gap between ends). Each partner's
/// centre lies within the hub's side, so every run is straight at creation and after a reroute:
/// the ends go to the centres, only the colliding two move apart, and the lone ends follow.
#[test]
fn golden_ends_at_partner_centres_with_two_partners_overlapping() {
    let planned = |name: &str, p: [f64; 4]| {
        json!({"name":name,"text":name,"shape":"rect",
            "x":p[0],"y":p[1],"w":p[2],"h":p[3]})
    };
    let args = json!({"nodes":[
        planned("hub",[0.0,0.0,0.2,0.5]),
        planned("t1",[0.6,0.14,0.2,0.12]),
        planned("t2",[0.6,0.17,0.2,0.12]),
        planned("t3",[0.6,0.40,0.2,0.08])],
        "edges":[
        {"from":"hub","to":"t1","style":{"route":"elbow"}},
        {"from":"hub","to":"t2","style":{"route":"elbow"}},
        {"from":"hub","to":"t3","style":{"route":"elbow"}}]});
    let drawn = diagram::layout(&args, "g", true).unwrap().frames;
    for (what, items) in [("drawn", drawn), ("rerouted", settle(args).unwrap())] {
        let arrows: Vec<&Value> = items.iter().filter(|i| i["sh"]["k"] == "line").collect();
        assert_eq!(arrows.len(), 3, "{what}");
        for a in arrows {
            let p = a["pts"].as_array().unwrap();
            let (y0, y1) = (p[1].as_f64().unwrap(), p[4].as_f64().unwrap());
            assert!(
                (y0 - y1).abs() < 0.002,
                "{what}: not level {y0} vs {y1}: {a}"
            );
            let bends = a["sh"]["w"].as_array().map_or(0, Vec::len);
            assert_eq!(
                bends, 0,
                "{what}: a jog in a run that could be straight: {a}"
            );
        }
    }
}

/// A-270 round 8, item 132: the shared-side fan-out fixture in the order an author is likely to
/// write it, the lower partner named first and the arrows listed against the far ends' order.
/// Ends on the shared side are ordered by the far ends' positions, never by the order written:
/// both overlapping arrows are straight at creation, with no crossing and no jog fault.
#[test]
fn golden_shared_side_fan_out_orders_ends_by_far_end_position() {
    let planned = |name: &str, p: [f64; 4]| {
        json!({"name":name,"text":name,"shape":"rect",
            "x":p[0],"y":p[1],"w":p[2],"h":p[3]})
    };
    let args = json!({"nodes":[
        planned("hub",[0.0,0.0,0.2,0.5]),
        planned("t3",[0.6,0.40,0.2,0.08]),
        planned("t2",[0.6,0.17,0.2,0.12]),
        planned("t1",[0.6,0.14,0.2,0.12])],
        "edges":[
        {"from":"hub","to":"t3","style":{"route":"elbow"}},
        {"from":"hub","to":"t2","style":{"route":"elbow"}},
        {"from":"hub","to":"t1","style":{"route":"elbow"}}]});
    let drawn = diagram::layout(&args, "g", true).unwrap().frames;
    for (what, items) in [("drawn", drawn), ("rerouted", settle(args).unwrap())] {
        let arrows: Vec<&Value> = items.iter().filter(|i| i["sh"]["k"] == "line").collect();
        assert_eq!(arrows.len(), 3, "{what}");
        for a in &arrows {
            let p = a["pts"].as_array().unwrap();
            let (y0, y1) = (p[1].as_f64().unwrap(), p[4].as_f64().unwrap());
            if (y0 - y1).abs() >= 0.002 {
                // only the arrow to the lower partner may bend; the two overlapping are level
                let end = a["sh"]["b"]["n"].as_str().unwrap_or("");
                panic!("{what}: {end} not level {y0} vs {y1}: {a}");
            }
        }
        let said = crate::lint::lint_with(&items, 50, false);
        let n = |k: &str| said.iter().filter(|f| f["lint"] == k).count();
        assert_eq!(n("crossings"), 0, "{what}: {said:#?}");
        assert_eq!(n("jog"), 0, "{what}: {said:#?}");
    }
}

/// A-270 round 8, item 135: frames follow the arrows between them, sources first, and the flow
/// lint names a grid packing. Four groups in a chain, written out of order, run left to right;
/// the same four packed 2 by 2 with the arrows going every way draw the lint.
#[test]
fn golden_frames_run_along_the_arrows_and_the_flow_lint_names_a_grid() {
    let group = |g: &str| -> Vec<Value> {
        (0..2)
            .map(|k| json!({"name":format!("{g}{k}"),"text":format!("{g}{k}"),"group":g}))
            .collect()
    };
    let mut nodes = Vec::new();
    for g in ["d", "b", "a", "c"] {
        nodes.extend(group(g));
    }
    let mut edges: Vec<Value> = Vec::new();
    for g in ["a", "b", "c", "d"] {
        edges.push(json!({"from":format!("{g}0"),"to":format!("{g}1")}));
    }
    for (x, y) in [("a", "b"), ("b", "c"), ("c", "d")] {
        edges.push(json!({"from":format!("{x}1"),"to":format!("{y}0")}));
    }
    let args = json!({"direction":"right","nodes":nodes,"edges":edges,"group_frames":true});
    let l = diagram::layout(&args, "f", true).unwrap();
    let centre = |g: &str| -> f64 {
        let f = l
            .frames
            .iter()
            .find(|v| v["sh"]["k"] == "frame" && v["sh"]["g"][0] == g)
            .unwrap_or_else(|| panic!("frame {g}"));
        let p = f["pts"].as_array().unwrap();
        (p[0].as_f64().unwrap() + p[3].as_f64().unwrap()) / 2.0
    };
    let (a, b, c, d) = (centre("a"), centre("b"), centre("c"), centre("d"));
    assert!(a < b && b < c && c < d, "{a} {b} {c} {d}");
    let said = crate::readability::readability(&l.frames);
    assert!(said.iter().all(|f| f["lint"] != "flow"), "{said:#?}");
    // the grid: the four frames in two rows and two columns, the arrows going every way
    let at = |g: &str, x: f64, y: f64| -> Vec<Value> {
        let mut v = vec![json!({"name":format!("{g}f"),"text":g,"shape":"frame",
            "x":x,"y":y,"w":0.4,"h":0.2})];
        for k in 0..2 {
            v.push(json!({"name":format!("{g}{k}"),"text":format!("{g}{k}"),
                "x":x + 0.05 + 0.18 * f64::from(k),"y":y + 0.08,"w":0.14,"h":0.07}));
        }
        v
    };
    let mut nodes = Vec::new();
    nodes.extend(at("a", 0.0, 0.0));
    nodes.extend(at("b", 0.5, 0.0));
    nodes.extend(at("c", 0.0, 0.3));
    nodes.extend(at("d", 0.5, 0.3));
    let edges: Vec<Value> = [
        ("a0", "b0"),
        ("b1", "c0"),
        ("c1", "d0"),
        ("d1", "a1"),
        ("a1", "c1"),
        ("d0", "b1"),
    ]
    .iter()
    .map(|(x, y)| json!({"from":x,"to":y}))
    .collect();
    let items = settle(json!({"nodes":nodes,"edges":edges})).unwrap();
    let said = crate::readability::readability(&items);
    assert!(
        said.iter().any(|f| f["lint"] == "flow"
            && f["fix"]
                .as_str()
                .is_some_and(|s| s.contains("packed in a grid"))),
        "{said:#?}"
    );
}

/// A-270 r9: three frames whose arrows run the way their rank says draw no flow advice; the same
/// frames in a different order, with the arrows going back and forth, draw one.
#[test]
fn golden_frames_out_of_rank_order_get_flow_advice() {
    let board = |xs: [f64; 3]| -> Vec<Value> {
        let mut nodes = Vec::new();
        for (g, x) in ["a", "b", "c"].iter().zip(xs) {
            nodes.push(json!({"name":format!("{g}f"),"text":g,"shape":"frame",
                "x":x,"y":0.0,"w":0.4,"h":0.2}));
            for k in 0..2 {
                nodes.push(json!({"name":format!("{g}{k}"),"text":format!("{g}{k}"),
                    "x":x + 0.05 + 0.18 * f64::from(k),"y":0.08,"w":0.14,"h":0.07}));
            }
        }
        let edges: Vec<Value> = [("a0", "b0"), ("a1", "c0"), ("b1", "c1"), ("b0", "c0")]
            .iter()
            .map(|(x, y)| json!({"from":x,"to":y}))
            .collect();
        settle(json!({"nodes":nodes,"edges":edges})).unwrap()
    };
    let flow = |items: &[Value]| -> Vec<Value> {
        crate::readability::readability(items)
            .into_iter()
            .filter(|f| f["lint"] == "flow")
            .collect()
    };
    let ranked = board([0.0, 0.5, 1.0]);
    assert!(flow(&ranked).is_empty(), "{:#?}", flow(&ranked));
    let (total, along, way) = crate::readability::flow_forward_of(&ranked).unwrap();
    assert_eq!((total, along, way), (4, 4, 0));
    let mixed = board([0.0, 1.0, 0.5]);
    let said = flow(&mixed);
    assert!(
        said.iter().any(|f| f["fix"]
            .as_str()
            .is_some_and(|s| s.contains("not counting cycles"))),
        "{said:#?}"
    );
}

/// A-281: the golden boards draw no advice about their looks or grouping.
#[test]
fn golden_boards_get_no_advice_on_looks_or_grouping() {
    let quiet = [
        "colour",
        "decoration",
        "frame_size",
        "group_gap",
        "label_style",
        "mixed_edge_style",
    ];
    let mut said = Vec::new();
    for (name, args) in fixtures() {
        let items = settle(args).unwrap();
        for f in crate::readability::contrast_faults(&items) {
            said.push(format!("{name}: {f}"));
        }
        for f in crate::readability::readability(&items) {
            if quiet.iter().any(|q| f["lint"] == *q) {
                said.push(format!("{name}: {f}"));
            }
        }
    }
    assert!(said.is_empty(), "{said:#?}");
}

/// `items` after `ops`, as one edit.
fn edited(items: &[Value], ops: &[Value]) -> Vec<Value> {
    let stored: Vec<Item> = items
        .iter()
        .map(|v| Item {
            id: v["id"].as_str().unwrap().into(),
            json: v.to_string(),
        })
        .collect();
    let w = crate::readability::nonce(items, 'w');
    let p = match plan(&stored, &json!(ops), &w, &Last::default(), true) {
        Ok(p) => p,
        Err(e) if e.contains("nothing changed") => return items.to_vec(),
        Err(e) => panic!("{ops:?}: {e}"),
    };
    let mut after: Vec<Value> = items
        .iter()
        .filter(|v| !p.undo.iter().any(|u| v["id"] == *u))
        .cloned()
        .collect();
    after.extend(p.frames);
    after
}

/// Every fault line a caller can read: the lint lines, then the advice.
fn read_faults(items: &[Value]) -> Vec<Value> {
    let mut all = lint::printed(items, 2000, true);
    if let Some(a) = lint::quality(items, true)["readability"]["faults"].as_array() {
        all.extend(a.iter().cloned());
    }
    all
}

/// The op a fault line prints, if it prints one to paste.
fn printed_op(f: &Value) -> Option<Value> {
    let fix = f["fix"].as_str()?;
    let at = fix.find("{\"op\"")?;
    serde_json::Deserializer::from_str(&fix[at..])
        .into_iter()
        .next()?
        .ok()
}

/// How often each (lint, id) is on the board, and the crossings.
fn counted(items: &[Value]) -> (std::collections::HashMap<(String, String), usize>, u64) {
    let mut n = std::collections::HashMap::new();
    let mut crossings = 0;
    let advice = crate::readability::readability(items);
    for f in lint::lint_with(items, usize::MAX, true)
        .into_iter()
        .chain(advice)
    {
        let kind = f["lint"].as_str().unwrap_or_default().to_string();
        match kind.as_str() {
            "crossings" => crossings = f["count"].as_u64().unwrap_or_default(),
            "pair_lints_capped" => {}
            _ => *n.entry((kind, f["id"].to_string())).or_insert(0) += 1,
        }
    }
    (n, crossings)
}

/// Pastes every printed fix once, in order. No step may add a crossing or a kind of fault on
/// an item, or raise the faults in total; no arrow is
/// given two fixes and no fixed line comes back. Returns the board and how many were pasted.
fn fix_round(name: &str, mut items: Vec<Value>) -> (Vec<Value>, usize) {
    use std::io::Write;
    let offered: Vec<(Value, Value)> = read_faults(&items)
        .into_iter()
        .filter_map(|f| printed_op(&f).map(|op| (f, op)))
        .collect();
    let mut arrows = std::collections::HashSet::new();
    let start = counted(&items);
    let (mut was, mut was_crossings) = start.clone();
    let mut done: Vec<String> = Vec::new();
    for (f, op) in &offered {
        if op["op"] == "repoint" {
            let id = op["id"].to_string();
            assert!(arrows.insert(id), "{name}: {f}: a second fix for one arrow");
        }
        items = edited(&items, std::slice::from_ref(op));
        let (now, crossings) = counted(&items);
        done.push(format!("{}:{}", f["lint"], f["id"]));
        assert!(
            crossings <= was_crossings,
            "{name}: {f} adds a crossing ({was_crossings} to {crossings}) after {done:?}"
        );
        for k in now.keys() {
            assert!(was.contains_key(k), "{name}: {f} adds {k:?}");
        }
        let (all, before): (usize, usize) = (now.values().sum(), was.values().sum());
        assert!(all <= before, "{name}: {f} raises the faults");
        was = now;
        was_crossings = crossings;
    }
    let left = read_faults(&items);
    for (f, _) in &offered {
        assert!(!left.contains(f), "{name}: {f} came back");
    }
    let _ = writeln!(
        std::io::stderr(),
        "FIXES {name}: faults {} -> {}, crossings {} -> {}, pasted {}",
        start.0.values().sum::<usize>(),
        was.values().sum::<usize>(),
        start.1,
        was_crossings,
        offered.len()
    );
    (items, offered.len())
}

/// 18 shapes placed a little out of line in a 6 by 3 grid, with 22 arrows.
fn medium() -> Value {
    let nodes: Vec<Value> = (0..18)
        .map(|i| {
            json!({"name":format!("s{i}"),"text":format!("step {i}"),
                "x":-0.85 + (i % 6) as f64 * 0.30,
                "y":-0.20 + (i / 6) as f64 * 0.40 + (i % 3) as f64 * 0.025,
                "w":0.18,"h":0.09})
        })
        .collect();
    let mut rnd = Seeded(0x0270_0718);
    let mut seen = std::collections::HashSet::new();
    let mut edges = Vec::new();
    while edges.len() < 22 {
        let a = rnd.below(18);
        // mostly neighbours in the grid, as a drawn flow is
        let b = [a + 1, a + 6, a + 7, rnd.below(18)][rnd.below(4)];
        if b < 18 && a != b && seen.insert((a.min(b), a.max(b))) {
            edges.push(json!({"from":format!("s{a}"),"to":format!("s{b}"),
                "style":{"route":"elbow"}}));
        }
    }
    json!({"nodes":nodes,"edges":edges})
}

/// A-270 round 6 fixture 2 and round 7 items 116 to 118: paste every printed fix once, then
/// those of a second reading. A fix never counts as a side the caller pinned.
#[test]
fn golden_printed_fixes_work_when_applied_once() {
    // a detour and two bends from sides the caller gave, then the golden boards
    let mut boards = vec![
        (
            "pinned-detour",
            json!({"nodes":[
                {"name":"a","text":"a","x":0.0,"y":0.0,"w":0.2,"h":0.3},
                {"name":"b","text":"b","x":0.34,"y":0.0,"w":0.2,"h":0.3}],
                "edges":[{"from":"a","to":"b","from_side":"left","to_side":"right","route":"elbow"}]}),
        ),
        (
            "pinned-bends",
            json!({"nodes":[
                {"name":"a","text":"a","x":0.0,"y":0.0,"w":0.2,"h":0.1},
                {"name":"b","text":"b","x":0.5,"y":0.3,"w":0.2,"h":0.1}],
                "edges":[{"from":"a","to":"b","from_side":"right","to_side":"left","route":"elbow"}]}),
        ),
    ];
    boards.extend(fixtures());
    boards.push(("medium-18", medium()));
    for (name, args) in boards {
        let caller_pins = args.to_string().contains("_side");
        let (items, _) = fix_round(name, settle(args).unwrap());
        let (items, _) = fix_round(name, items);
        if !caller_pins {
            for f in read_faults(&items) {
                let fix = f["fix"].as_str().unwrap_or_default();
                assert!(!fix.contains("side the caller"), "{name}: {f}");
            }
        }
    }
}

/// A-270 round 9 item 146: a printed repoint carries `soft: true`, so applying it never pins
/// the arrow as the caller's.
#[test]
fn golden_every_printed_repoint_is_soft() {
    let mut boards = fixtures();
    boards.push(("medium-18", medium()));
    for (name, args) in boards {
        let items = settle(args).unwrap();
        for f in read_faults(&items) {
            let mut text = f["fix"].as_str().unwrap_or_default().to_string();
            if let Some(op) = printed_op(&f) {
                if op["op"] == "repoint" {
                    assert_eq!(op["soft"], true, "{name}: {f}");
                }
                text.clear();
            }
            assert!(
                !text.contains("\"repoint\"") || text.contains("\"soft\":true"),
                "{name}: {f}"
            );
        }
    }
}

/// A-270 round 9 item 151: on the dense boards every printed entry has a fix line, and none
/// says "above" unless an op is printed above it on its page.
fn check_dense_entries(what: &str, placed: bool) {
    let l = dense_laid(placed);
    let mut memo = std::collections::HashMap::new();
    let mut from = 0;
    loop {
        let (page, _, next) = lint::printed_page(&l.frames, true, None, None, from, 60, &mut memo);
        let mut seen_op = false;
        for f in &page {
            let fix = f["fix"].as_str().unwrap_or_default();
            assert!(!fix.trim().is_empty(), "{what}: no fix line: {f}");
            assert!(
                seen_op || !fix.contains("above"),
                "{what}: gate with no op above: {f}"
            );
            seen_op |= fix.contains("{\"op\"");
        }
        match next {
            Some(n) => from = n,
            None => break,
        }
    }
}

#[test]
fn golden_dense_auto_entries_have_a_fix_and_no_empty_gate() {
    check_dense_entries("dense-auto-80", false);
}

#[test]
fn golden_dense_placed_entries_have_a_fix_and_no_empty_gate() {
    check_dense_entries("dense-placed-80", true);
}

/// A seeded generator, so the dense board is the same on every build.
struct Seeded(u64);

impl Seeded {
    fn below(&mut self, n: usize) -> usize {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const DENSE_SHAPES: usize = 80;
const DENSE_GROUPS: usize = 12;
const DENSE_ARROWS: usize = 154;

/// 80 shapes in 12 groups with 154 arrows, two in three inside a group. `placed` gives every
/// shape a place: the groups in a 4 by 3 grid, the members of each in 3 columns.
fn dense(placed: bool) -> Value {
    let mut members = vec![Vec::new(); DENSE_GROUPS];
    let nodes: Vec<Value> = (0..DENSE_SHAPES)
        .map(|i| {
            let g = i * DENSE_GROUPS / DENSE_SHAPES;
            let k = members[g].len();
            members[g].push(i);
            let mut n = json!({"name":format!("s{i}"),"group":format!("group {}", g + 1)});
            if placed {
                n["x"] = json!(-0.87 + (g % 4) as f64 * 0.74 + (k % 3) as f64 * 0.22);
                n["y"] = json!(-0.41 + (g / 4) as f64 * 0.50 + (k / 3) as f64 * 0.12);
                n["w"] = json!(0.16);
                n["h"] = json!(0.07);
            }
            n
        })
        .collect();
    let mut rnd = Seeded(0x0270_0720);
    let mut seen = std::collections::HashSet::new();
    let mut edges = Vec::new();
    while edges.len() < DENSE_ARROWS {
        let a = rnd.below(DENSE_SHAPES);
        let b = if rnd.below(3) < 2 {
            let m = &members[a * DENSE_GROUPS / DENSE_SHAPES];
            m[rnd.below(m.len())]
        } else {
            rnd.below(DENSE_SHAPES)
        };
        if a != b && seen.insert((a.min(b), a.max(b))) {
            edges.push(json!({"from":format!("s{a}"),"to":format!("s{b}"),
                "style":{"route":"elbow"}}));
        }
    }
    json!({"nodes":nodes,"edges":edges,"group_frames":true})
}

/// Cached dense layouts so the split dense tests run `diagram::layout` once per board.
fn dense_laid(placed: bool) -> &'static diagram::Laid {
    static AUTO: std::sync::OnceLock<diagram::Laid> = std::sync::OnceLock::new();
    static PLACED: std::sync::OnceLock<diagram::Laid> = std::sync::OnceLock::new();
    let (cell, what) = if placed {
        (&PLACED, "dense-placed-80")
    } else {
        (&AUTO, "dense-auto-80")
    };
    cell.get_or_init(|| diagram::layout(&dense(placed), "d", true).expect(what))
}

/// (arrows between two frames, of them those whose target frame lies to the right of the source
/// frame, arrows with a point past the page) of a board drawn by `diagram::layout`.
fn flow_numbers(items: &[Value]) -> (usize, usize, usize) {
    use std::io::Write;
    let rect = |v: &Value| {
        let p: Vec<f64> = v["pts"]
            .as_array()
            .map_or(Vec::new(), |a| a.iter().filter_map(Value::as_f64).collect());
        (p.len() == 6).then(|| {
            [
                p[0].min(p[3]),
                p[1].min(p[4]),
                p[0].max(p[3]),
                p[1].max(p[4]),
            ]
        })
    };
    let frames: Vec<[f64; 4]> = items
        .iter()
        .filter(|v| v["sh"]["k"] == "frame")
        .filter_map(rect)
        .collect();
    let frame_of = |name: &Value| {
        let r = items
            .iter()
            .find(|v| v["sh"]["n"] == *name && v["sh"]["k"] != "frame")
            .and_then(rect)?;
        let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        frames
            .iter()
            .position(|f| cx >= f[0] && cx <= f[2] && cy >= f[1] && cy <= f[3])
    };
    let (mut between, mut right, mut out) = (0, 0, 0);
    for a in items.iter().filter(|v| v["sh"]["k"] == "line") {
        if let (Some(x), Some(y)) = (frame_of(&a["sh"]["a"]["n"]), frame_of(&a["sh"]["b"]["n"])) {
            if x != y {
                between += 1;
                let mid = |f: usize| (frames[f][0] + frames[f][2]) / 2.0;
                if mid(y) > mid(x) {
                    right += 1;
                }
            }
        }
        let mut pts: Vec<(f64, f64)> = Vec::new();
        if let Some(p) = a["pts"].as_array() {
            pts.push((p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0)));
            pts.push((p[3].as_f64().unwrap_or(0.0), p[4].as_f64().unwrap_or(0.0)));
        }
        for w in a["sh"]["w"].as_array().into_iter().flatten() {
            pts.push((w[0].as_f64().unwrap_or(0.0), w[1].as_f64().unwrap_or(0.0)));
        }
        let (px, py) = (crate::edit::PAGE_X, crate::edit::PAGE_Y);
        if pts
            .iter()
            .any(|p| p.0 < px.0 || p.0 > px.1 || p.1 < py.0 || p.1 > py.1)
        {
            out += 1;
            let _ = writeln!(std::io::stderr(), "DENSE out of bounds: {a}");
        }
    }
    (between, right, out)
}

/// Written past the test harness's capture, so a passing build's log carries the numbers.
fn report_dense(what: &str, items: &[Value], q: &Value) {
    use std::io::Write;
    let n = |k: &str| q["counts"][k].as_u64().unwrap_or(0);
    let _ = writeln!(
        std::io::stderr(),
        "DENSE {what}: crossings={} through_frame={} border_hug={} collinear_overlap={}",
        q["crossings"],
        n("arrow_through_frame"),
        n("border_hug"),
        n("collinear_overlap")
    );
    // the first runs along an outline, with what the router saw of them
    let faults = read_faults(items);
    let (between, right, out) = flow_numbers(items);
    let _ = writeln!(
        std::io::stderr(),
        "DENSE {what} flow: between_frames={between} to_the_right={right} out_of_bounds={out}"
    );
    if let Some((total, along, way)) = crate::readability::flow_forward_of(items) {
        let _ = writeln!(
            std::io::stderr(),
            "DENSE {what} forward: total={total} along={along} way={way} ratio_pct={}",
            along * 100 / total.max(1)
        );
    }
    let _ = writeln!(
        std::io::stderr(),
        "DENSE {what} offered ops: {}",
        faults.iter().filter_map(printed_op).count()
    );
    for f in faults.iter().filter(|f| f["lint"] == "crossings") {
        let fix = f["fix"].as_str().unwrap_or_default();
        let _ = writeln!(std::io::stderr(), "DENSE {what} crossings fix: {fix}");
    }
    for kind in ["arrow_through_frame", "border_hug"] {
        for f in faults
            .iter()
            .filter(|f| f["lint"] == kind)
            .take(if kind == "border_hug" { 8 } else { 4 })
        {
            let name = |v: &Value| {
                v["id"] == f["frame"]
                    || v["sh"]["rf"] == f["frame"]
                    || v["sh"]["n"] == f["shape"]
                    || (v["sh"]["n"] == f["frame"] && v["sh"]["k"] == "frame")
            };
            let arrow = |v: &Value| v["id"] == f["id"] || v["sh"]["rf"] == f["id"];
            let _ = writeln!(
                std::io::stderr(),
                "DENSE {what} {kind}: {f} arrow={:?} shape={:?}",
                items.iter().find(|v| arrow(v)).map(|v| v["sh"].to_string()),
                items
                    .iter()
                    .find(|v| name(v))
                    .map(|v| (v["pts"].to_string(), v["sh"]["k"].to_string())),
            );
        }
    }
}

/// A-270 fix-list 15 and 16: how good a dense board comes out, measured on every build. The
/// auto layout holds A-270 115 and 112's ceilings; the other numbers are only reported. Each
/// layout is measured as drawn: a reroute of every arrow takes minutes on a board this size
/// and barely moves the crossing count.
fn check_dense_quality(what: &str, placed: bool) {
    use std::io::Write;
    let t = std::time::Instant::now();
    let l = dense_laid(placed);
    let count = |k: &str| l.frames.iter().filter(|f| f["sh"]["k"] == k).count();
    assert_eq!(
        (count("rect"), count("frame"), count("line")),
        (DENSE_SHAPES, DENSE_GROUPS, DENSE_ARROWS),
        "{what}: {:?}",
        l.notes
    );
    let q = lint::quality(&l.frames, true);
    report_dense(what, &l.frames, &q);
    // A-270 r9 ratchet, at the measured forward-right share (dense-auto-80 11 of 33, dense-placed-80
    // 13 of 33 as drawn); raise it when the layout follows the arrow rank
    let (total, along, way) = crate::readability::flow_forward_of(&l.frames).expect(what);
    let floor = if placed { 39 } else { 33 };
    assert!(
        way == 0 && along * 100 >= total * floor,
        "{what}: forward {along} of {total} way {way}, floor {floor}%"
    );
    if placed {
        let all = lint::lint_with(&l.frames, usize::MAX, true);
        let x = all
            .iter()
            .find(|f| f["lint"] == "crossings")
            .expect("crossings");
        let _ = writeln!(std::io::stderr(), "DENSE {what}: crossings fault {x}");
        let fix = x["fix"].as_str().unwrap_or_default();
        assert!(fix.contains("mostly positional"), "{x}");
    } else {
        assert_eq!(q["counts"]["arrow_through_frame"].as_u64().unwrap_or(0), 0);
        assert!(q["crossings"].as_u64().is_some_and(|n| n <= 483), "{q}");
        assert_eq!(flow_numbers(&l.frames).2, 0, "arrows leave the board");
    }
    let _ = writeln!(
        std::io::stderr(),
        "DENSE {what}: took {:?}, notes {:?}",
        t.elapsed(),
        l.notes
    );
}

fn check_dense_fix_round(what: &str, placed: bool) {
    use std::io::Write;
    let l = dense_laid(placed);
    let t = std::time::Instant::now();
    let mut items = l.frames.clone();
    if placed {
        items = edited(&items, &[json!({"op":"reroute","all":true})]);
    }
    let _ = fix_round(what, items);
    let _ = writeln!(
        std::io::stderr(),
        "DENSE {what}: round took {:?}",
        t.elapsed()
    );
}

#[test]
fn golden_dense_auto_quality_is_reported() {
    check_dense_quality("dense-auto-80", false);
}

#[test]
fn golden_dense_placed_quality_is_reported() {
    check_dense_quality("dense-placed-80", true);
}

#[test]
fn golden_dense_auto_fix_round() {
    check_dense_fix_round("dense-auto-80", false);
}

#[test]
fn golden_dense_placed_fix_round() {
    check_dense_fix_round("dense-placed-80", true);
}

/// A-270 r8 131, 136, 139: on both dense boards every counted fault can be paged to with its
/// fix, `kinds` filters the list, a cut page says it is cut, no frame is named by a one-letter
/// word, and a label fault always carries an op or says why it has none.
fn check_dense_faults_reachable(what: &str, placed: bool) {
    let l = dense_laid(placed);
    for f in l.frames.iter().filter(|f| f["sh"]["k"] == "frame") {
        let t = f["text"].as_str().unwrap_or_default();
        let first = t.split_whitespace().next().unwrap_or_default();
        assert!(
            first.chars().count() > 1 || t.is_empty(),
            "{what}: title {t:?}"
        );
    }
    let q = lint::quality(&l.frames, true);
    let mut memo = std::collections::HashMap::new();
    for (kind, n) in q["counts"].as_object().into_iter().flatten() {
        let n = n.as_u64().unwrap_or(0) as usize;
        if n == 0 || kind == "crossings" {
            continue;
        }
        let (page, total, next) = lint::printed_page(
            &l.frames,
            true,
            Some(&[kind.as_str()]),
            None,
            0,
            3,
            &mut memo,
        );
        assert_eq!(total, n, "{what}: kinds:[{kind}] total vs quality count");
        assert!(
            page.iter().all(|f| f["lint"] == kind.as_str()),
            "{what} {kind}"
        );
        assert_eq!(
            next.is_some(),
            total > 3,
            "{what} {kind}: cut page must have a cursor"
        );
        // page to the end: every fault is read
        let mut seen = page.len();
        let mut at = next;
        while let Some(from) = at {
            let (pg, _, nx) = lint::printed_page(
                &l.frames,
                true,
                Some(&[kind.as_str()]),
                None,
                from,
                25,
                &mut memo,
            );
            seen += pg.len();
            for f in &pg {
                let fix = f["fix"].as_str().unwrap_or_default();
                if kind.starts_with("label_") {
                    assert!(
                        fix.contains("{\"op\"") || fix.contains("no clear spot"),
                        "{what}: {f}"
                    );
                }
            }
            at = nx;
        }
        assert_eq!(seen, n, "{what} {kind}: paging reaches every fault");
    }
    for f in lint::lint_with(&l.frames, usize::MAX, true) {
        if f["lint"] == "arrow_through_frame" {
            let fr = f["frame"].as_str().unwrap_or_default();
            assert!(fr.contains('"') || !fr.is_empty(), "{what}: {f}");
        }
    }
}

#[test]
fn golden_dense_auto_faults_are_all_reachable_and_named() {
    check_dense_faults_reachable("dense-auto-80", false);
}

#[test]
fn golden_dense_placed_faults_are_all_reachable_and_named() {
    check_dense_faults_reachable("dense-placed-80", true);
}

/// A-270 r8 140: the same geometry gives the same fix text on every read, whether or not the
/// memo of earlier prints is carried, and a read after an edit keeps the text of the faults the
/// edit did not touch.
#[test]
fn golden_same_geometry_gives_the_same_fix_text() {
    let items = settle(medium()).unwrap();
    let texts = |memo: &mut std::collections::HashMap<String, Value>| {
        let (page, _, _) = lint::printed_page(&items, true, None, None, 0, 40, memo);
        page.iter()
            .map(|f| {
                (
                    f["lint"].to_string(),
                    f["id"].to_string(),
                    f["fix"].to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    let mut memo = std::collections::HashMap::new();
    let first = texts(&mut memo);
    assert!(!first.is_empty());
    assert_eq!(first, texts(&mut memo), "second read, memo carried");
    assert_eq!(
        first,
        texts(&mut std::collections::HashMap::new()),
        "fresh memo"
    );
}

#[test]
fn the_crossing_line_has_an_op_that_removes_one() {
    let at = |name: &str, x: f64, y: f64, w: f64| json!({"name":name,"text":name,"x":x,"y":y,"w":w,"h":0.08});
    let fix_of = |items: &[Value]| {
        let said = lint::printed(items, 50, false);
        let fix = said.iter().find(|f| f["lint"] == "crossings").unwrap()["fix"].clone();
        fix.as_str().unwrap().to_string()
    };
    // two diagonals of a rectangle: no choice of sides parts them, and the line says so
    let x = settle(json!({
        "nodes":[at("a", 0.0, 0.0, 0.2), at("b", 0.6, 0.0, 0.2), at("c", 0.0, 0.3, 0.2),
            at("d", 0.6, 0.3, 0.2)],
        "edges":[{"from":"a","to":"d","name":"ad","style":{"route":"straight"}},
                 {"from":"c","to":"b","name":"cb","style":{"route":"straight"}}]
    }))
    .unwrap();
    assert!(fix_of(&x).contains("removes a crossing"), "{}", fix_of(&x));
    // an arrow to a wide shape can end at its far side and go round the other arrow
    let items = settle(json!({
        "nodes":[at("l", 0.0, 0.2, 0.2), at("r", 0.85, 0.2, 0.2), at("p", 0.45, 0.0, 0.1),
            at("q", 0.0, 0.4, 1.9)],
        "edges":[{"from":"l","to":"r","name":"lr"}, {"from":"p","to":"q","name":"pq"}]
    }))
    .unwrap();
    let (faults, crossings) = lint::tally(&items, false);
    assert!(crossings > 0, "pq runs through lr");
    let fix = fix_of(&items);
    // the trial keeps an op only if it adds no new fault kind; when none passes, the line
    // says so rather than print an op that would trade one fault for another
    let Some(at) = fix.find("{\"op\"") else {
        assert!(
            fix.contains("no single op removes a crossing"),
            "no op: {fix}"
        );
        return;
    };
    let op: Value = serde_json::Deserializer::from_str(&fix[at..])
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    let after = crate::readability::applied(&items, &op).unwrap();
    let now = lint::tally(&after, false);
    assert!(now.1 < crossings && now.0 <= faults, "{fix}: {now:?}");
}

#[test]
fn an_arrow_through_a_frames_title_is_found_and_fit_frame_steps_aside() {
    let at =
        |name: &str, x: f64, y: f64| json!({"name":name,"text":name,"x":x,"y":y,"w":0.2,"h":0.1});
    let mut items = settle(json!({
        "nodes":[at("top", 0.3, 0.0), at("low", 0.3, 0.3)],
        "edges":[{"from":"top","to":"low","name":"down"}]
    }))
    .unwrap();
    let stored: Vec<Item> = items
        .iter()
        .map(|v| Item {
            id: v["id"].as_str().unwrap().into(),
            json: v.to_string(),
        })
        .collect();
    let ops = json!([
        {"op":"add_shape","name":"fr","kind":"frame","x":0.0,"y":0.0,"w":0.1,"h":0.1,
         "text":"A title long enough to reach the arrow"},
        {"op":"fit_frame","id":"fr","members":["low"]}]);
    let p = plan(&stored, &ops, "w", &Last::default(), true).unwrap();
    items.retain(|v| !p.undo.iter().any(|u| v["id"] == *u));
    items.extend(p.frames);
    let said = lint::printed(&items, 50, false);
    assert!(
        !said.iter().any(|f| f["lint"] == "frame_title_covered"),
        "{said:?}"
    );
}

#[test]
fn an_overfull_frame_has_ops_that_split_it() {
    let nodes: Vec<Value> = (0..12)
        .map(|i| {
            json!({"name":format!("n{i}"),"text":format!("Step {i}"),
                "x":0.05 + 0.2 * f64::from(i % 4),"y":0.1 + 0.11 * f64::from(i / 4),
                "w":0.15,"h":0.08,"group":"work"})
        })
        .collect();
    let items = settle(json!({"nodes":nodes,"group_frames":true})).unwrap();
    let said = |v: &[Value]| {
        crate::readability::checked(
            &mut crate::readability::Trial::new(v, false),
            crate::readability::readability(v),
        )
        .into_iter()
        .filter(|f| f["lint"] == "frame_size" || f["lint"] == "group_gap")
        .collect::<Vec<_>>()
    };
    let before = said(&items);
    assert_eq!(before.len(), 1, "{before:?}");
    let fix = before[0]["fix"].as_str().unwrap();
    let ops: Value =
        serde_json::from_str(&fix[fix.find('[').unwrap()..=fix.rfind(']').unwrap()]).expect(fix);
    // the one op that splits the frame by its arrows
    assert_eq!(
        ops,
        json!([{"op":"split_frame","id":ops[0]["id"],"by":"arrows"}]),
        "{fix}"
    );
    let after = crate::readability::applied(&items, &ops).unwrap();
    assert!(said(&after).is_empty(), "{:?}", said(&after));
    assert!(
        lint::tally(&after, false).0 <= lint::tally(&items, false).0,
        "{:?}",
        lint::lint(&after, 50)
    );
}

/// The plan of a split of twelve boxes in a frame whose stable reference is `name`. It runs on
/// its own thread, and the test waits for it only so long.
fn split_named(name: &str) -> Result<Vec<Value>, String> {
    let nodes: Vec<Value> = (0..12)
        .map(|i| {
            let (col, row) = (i % 6, i / 6);
            json!({"name":format!("n{i}"),"text":format!("Step {i}"),
                "x":0.05 + 0.13 * f64::from(col),"y":0.1 + 0.11 * f64::from(row),
                "w":0.1,"h":0.08,"group":"work"})
        })
        .collect();
    let mut edges: Vec<Value> = [0, 1, 3, 4, 6, 7, 9, 10]
        .iter()
        .map(|i| json!({"from":format!("n{i}"),"to":format!("n{}", i + 1)}))
        .collect();
    edges.push(json!({"from":"n2","to":"n3"}));
    let mut items = settle(json!({"nodes":nodes,"edges":edges,"group_frames":true})).unwrap();
    let frame = items.iter_mut().find(|i| i["sh"]["k"] == "frame").unwrap();
    frame["id"] = json!(name);
    frame["sh"]["rf"] = json!(name);
    let stored: Vec<Item> = items
        .iter()
        .map(|v| Item {
            id: v["id"].as_str().unwrap().into(),
            json: v.to_string(),
        })
        .collect();
    let ops = json!([{"op":"split_frame","id":name,"by":"arrows"}]);
    let w = crate::readability::nonce(&items, 'w');
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(plan(&stored, &ops, &w, &Last::default(), true).map(|p| p.frames));
    });
    rx.recv_timeout(std::time::Duration::from_secs(60))
        .expect("no plan in time")
}

#[test]
fn split_frame_names_its_new_frames() {
    for long in [39, 40] {
        let frames = split_named(&"a".repeat(long)).unwrap();
        let want = format!("{}-2", "a".repeat(38));
        assert!(
            frames.iter().any(|f| f["sh"]["n"] == want.as_str()),
            "{long}: {frames:?}"
        );
    }
}

#[test]
fn split_frame_checks_the_frame_it_is_given() {
    let e = split_named("cyl_1").unwrap_err();
    assert!(e.contains("may not start with cyl_"), "{e}");
}

/// Item 137: the frame_size fix is an op that applies, and cuts the frame where the fewest
/// arrows cross.
#[test]
fn split_frame_cuts_an_overfull_frame_along_its_fewest_arrows() {
    // two clusters of 6 side by side (columns 0-2 and 3-5), one arrow between them
    let nodes: Vec<Value> = (0..12)
        .map(|i| {
            let (col, row) = (i % 6, i / 6);
            json!({"name":format!("n{i}"),"text":format!("Step {i}"),
                "x":0.05 + 0.13 * f64::from(col),"y":0.1 + 0.11 * f64::from(row),
                "w":0.1,"h":0.08,"group":"work"})
        })
        .collect();
    let mut edges: Vec<Value> = Vec::new();
    for i in [0, 1, 3, 4, 6, 7, 9, 10] {
        edges.push(json!({"from":format!("n{i}"),"to":format!("n{}", i + 1)}));
    }
    edges.push(json!({"from":"n2","to":"n3"}));
    let items = settle(json!({"nodes":nodes,"edges":edges,"group_frames":true})).unwrap();
    let frame = items
        .iter()
        .find(|i| i["sh"]["k"] == "frame")
        .map(|i| {
            i["sh"]["rf"]
                .as_str()
                .unwrap_or(i["id"].as_str().unwrap())
                .to_string()
        })
        .unwrap();
    let after = edited(
        &items,
        &[json!({"op":"split_frame","id":frame,"by":"arrows"})],
    );
    let frames: Vec<&Value> = after.iter().filter(|i| i["sh"]["k"] == "frame").collect();
    assert_eq!(frames.len(), 2, "two frames of 6");
    let held = |f: &Value| {
        let p = f["pts"].as_array().unwrap();
        let (x0, y0, x1, y1) = (
            p[0].as_f64().unwrap(),
            p[1].as_f64().unwrap(),
            p[3].as_f64().unwrap(),
            p[4].as_f64().unwrap(),
        );
        after
            .iter()
            .filter(|i| i["sh"]["k"] == "rect")
            .filter(|i| {
                let q = i["pts"].as_array().unwrap();
                let (cx, cy) = (
                    (q[0].as_f64().unwrap() + q[3].as_f64().unwrap()) / 2.0,
                    (q[1].as_f64().unwrap() + q[4].as_f64().unwrap()) / 2.0,
                );
                x0 <= cx && cx <= x1 && y0 <= cy && cy <= y1
            })
            .count()
    };
    assert!(
        frames.iter().all(|f| held(f) <= 7 && held(f) >= 4),
        "{frames:?}"
    );
    let said: Vec<Value> = crate::readability::readability(&after)
        .into_iter()
        .filter(|f| f["lint"] == "frame_size")
        .collect();
    assert!(said.is_empty(), "{said:?}");
}

/// A-270 round 9, item 147: no printed fix routes an arrow through the inside of its own end
/// box, and a run built that way is a fault.
#[test]
fn golden_printed_fixes_never_run_through_the_own_end_box() {
    let planned = |name: &str, p: [f64; 4]| {
        json!({"name":name,"text":name,"shape":"rect",
            "x":p[0],"y":p[1],"w":p[2],"h":p[3]})
    };
    let args = json!({"nodes":[
        planned("hub",[0.0,0.0,0.2,0.5]),
        planned("t1",[0.6,0.05,0.2,0.08]),
        planned("t2",[0.6,0.20,0.2,0.08]),
        planned("t3",[0.6,0.35,0.2,0.08]),
        planned("t4",[0.6,0.50,0.2,0.08])],
        "edges":[
        {"from":"hub","to":"t1"},{"from":"hub","to":"t2"},
        {"from":"hub","to":"t3"},{"from":"t4","to":"hub"}]});
    let own = |items: &[Value]| {
        lint::lint_with(items, usize::MAX, true)
            .into_iter()
            .filter(|f| f["lint"] == "arrow_crosses_shape" && f["own"] == true)
            .count()
    };
    let items = settle(args).unwrap();
    let (items, pasted) = fix_round("own-end", items);
    assert_eq!(
        own(&items),
        0,
        "a fix ran an arrow through its own box ({pasted} pasted)"
    );
    // a hand-built run bent through the middle of the hub, which is its own end box
    let mid = {
        let h = items.iter().find(|i| i["sh"]["n"] == "hub").unwrap()["pts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_f64)
            .collect::<Vec<_>>();
        ((h[0] + h[3]) / 2.0, (h[1] + h[4]) / 2.0)
    };
    let mut bad = items.clone();
    let a = bad
        .iter_mut()
        .find(|i| i["sh"]["k"] == "line" && i["sh"]["a"]["n"] == "hub")
        .unwrap();
    a["sh"]["w"] = json!([[mid.0, mid.1]]);
    // a routed arrow is drawn again from its ends; a written one keeps its nodes
    a["sh"].as_object_mut().unwrap().remove("rt");
    assert_eq!(
        own(&bad),
        1,
        "{:?}",
        lint::lint_with(&bad, usize::MAX, true)
    );
    assert_eq!(lint::quality(&bad, true)["clean"], json!(false));
}

// A-281: colour says what it means, and the tool helps.

/// A diagram of `n` boxes, each with its own safe fill, and `colours` when given.
fn coloured(n: usize, colours: Option<Value>) -> diagram::Laid {
    const FILLS: [&str; 3] = ["light-safe-orange", "light-safe-sky", "light-safe-green"];
    let nodes: Vec<Value> = (0..n)
        .map(|i| {
            json!({"name":format!("s{i}"),"text":format!("part {i}"),"style":{"fill":FILLS[i % 3]}})
        })
        .collect();
    let mut args = json!({"nodes":nodes});
    if let Some(c) = colours {
        args["colours"] = c;
    }
    diagram::layout(&args, "k", true).unwrap()
}

fn chips(frames: &[Value]) -> Vec<&Value> {
    frames
        .iter()
        .filter(|f| {
            f["sh"]["n"]
                .as_str()
                .is_some_and(|n| n.starts_with(crate::readability::KEY_PREFIX))
        })
        .collect()
}

fn unexplained(items: &[Value]) -> bool {
    crate::readability::readability(items)
        .iter()
        .any(|f| f["lint"] == "colour" && f.to_string().contains("no key says"))
}

#[test]
fn colours_draw_a_key_off_the_diagram() {
    let laid = coloured(
        2,
        Some(json!({"a store":"light-safe-orange","a service":"light-safe-sky"})),
    );
    let key = chips(&laid.frames);
    let words: Vec<&str> = key.iter().filter_map(|c| c["sh"]["l"].as_str()).collect();
    assert_eq!(words.len(), 2, "{words:?}");
    assert!(words.contains(&"a store") && words.contains(&"a service"));
    assert!(laid.nodes.iter().all(|n| !n.starts_with("colourkey")));
    let y = |f: &Value, i: usize| f["pts"][i].as_f64().unwrap();
    let lowest = laid
        .frames
        .iter()
        .filter(|f| f["sh"]["n"].as_str().is_some_and(|n| n.starts_with('s')))
        .map(|f| y(f, 4))
        .fold(f64::MIN, f64::max);
    for c in &key {
        assert!(y(c, 1) > lowest, "{c}");
    }
    assert!(!unexplained(&laid.frames));
    let faults = lint::lint(&laid.frames, 2000);
    assert!(faults.is_empty(), "{faults:#?}");
    // a re-layout of all shapes leaves the key where it is
    let after = edited(
        &laid.frames,
        &[json!({"op":"layout","mode":"columns","all":true,"x":-0.5,"y":-0.3})],
    );
    for c in &key {
        let now = after.iter().find(|v| v["id"] == c["id"]).unwrap();
        assert_eq!(now["pts"], c["pts"]);
    }
}

#[test]
fn a_wide_key_at_the_page_edge_moves_left() {
    // one box at the far right: a long meaning would run past the page from the box's left edge
    let args = json!({"nodes":[{"name":"a","x":1.7,"y":0.0,"w":0.2}],
        "colours":{"a meaning that is forty characters long!":"light-safe-sky"}});
    let laid = diagram::layout(&args, "k", true).unwrap();
    let key = chips(&laid.frames);
    assert_eq!(key.len(), 1);
    assert!(key[0]["pts"][3].as_f64().unwrap() <= crate::edit::PAGE_X.1 + 1e-9);
    crate::edit::check_bounds(&laid.frames).unwrap();
}

#[test]
fn mermaid_takes_the_key_in_either_spelling() {
    for word in ["colours", "colors"] {
        let given = json!({word:{"a store":"light-safe-sky"}});
        let laid = crate::import::draw("graph TD\nA --> B", &given, "0", true).unwrap();
        assert_eq!(chips(&laid.frames).len(), 1, "{word}");
    }
}

#[test]
fn two_fills_and_no_words_are_advised_about() {
    assert!(unexplained(&coloured(2, None).frames));
    assert!(!unexplained(&coloured(1, None).frames));
    let mut items = coloured(2, None).frames;
    items.push(
        json!({"t":"s","id":"w1","c":"#1f2937","w":0.02,"txt":"orange: a store",
        "sh":{"k":"text"},"pts":[0.0,0.5,0.5]}),
    );
    assert!(!unexplained(&items));
}

#[test]
fn a_key_is_refused_or_noted_when_it_cannot_help() {
    let many: serde_json::Map<String, Value> = (0..6)
        .map(|i| (format!("kind {i}"), json!("light-safe-sky")))
        .collect();
    let laid = coloured(2, Some(Value::Object(many)));
    assert_eq!(chips(&laid.frames).len(), 6);
    assert!(
        laid.notes.iter().any(|n| n.contains("6 meanings")),
        "{:?}",
        laid.notes
    );
    for bad in [json!(["a"]), json!({"":"blue"}), json!({"a":"no-such"})] {
        let args = json!({"nodes":[{"name":"a"}],"colours":bad});
        let said = diagram::layout(&args, "k", true).err().unwrap();
        assert!(said.contains("colours"), "{said}");
    }
    // a diagram that fills the page's height leaves no room: said, not drawn over it
    let full = json!({"nodes":[{"name":"a","x":0.0,"y":-0.5625,"w":0.2,"h":1.6875}],
        "colours":{"a store":"blue"}});
    let laid = diagram::layout(&full, "k", true).unwrap();
    assert!(chips(&laid.frames).is_empty());
    assert!(
        laid.notes.iter().any(|n| n.contains("no room")),
        "{:?}",
        laid.notes
    );
}

#[test]
fn a_faint_colour_is_offered_its_own_darker_step() {
    let args = json!({"nodes":[{"name":"a","text":"faint","x":0.0,"y":0.0,"w":0.3,"h":0.1,
        "style":{"stroke":"safe-sky","text_color":"safe-orange"}}]});
    let frames = diagram::layout(&args, "k", false).unwrap().frames;
    let said = json!(crate::readability::contrast_faults(&frames)).to_string();
    assert!(said.contains("dark-safe-orange"), "{said}");
    assert!(said.contains("dark-safe-sky"), "{said}");
}
