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

/// A-270 round 6, fixture 2: apply each printed advice op once, as printed. Its fault does not
/// come back and no crossing is added.
#[test]
fn golden_printed_fixes_work_when_applied_once() {
    let crossings = |v: &[Value]| {
        lint::quality(v, true)["crossings"]
            .as_u64()
            .unwrap_or_default()
    };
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
    for (name, args) in boards {
        let items = settle(args).unwrap();
        let faults = |v: &[Value]| {
            let mut all = lint::printed(v, 2000, true);
            // as `grouped` prints it: an op is there only once `checked` has tried it
            let advice = crate::readability::readability(v);
            all.extend(crate::readability::checked(v, advice));
            all
        };
        let before = crossings(&items);
        for f in faults(&items) {
            let fix = f["fix"].as_str().unwrap_or_default();
            // every op the line prints; a line with a blank to fill in is not one to paste
            let ops: Result<Vec<Value>, _> = fix
                .match_indices("{\"op\"")
                .map(|(at, _)| {
                    serde_json::Deserializer::from_str(&fix[at..])
                        .into_iter()
                        .next()
                        .unwrap()
                })
                .collect();
            let Ok(ops) = ops else { continue };
            if ops.is_empty() {
                continue;
            }
            let stored: Vec<Item> = items
                .iter()
                .map(|v| Item {
                    id: v["id"].as_str().unwrap().into(),
                    json: v.to_string(),
                })
                .collect();
            let p = plan(&stored, &json!(ops), "w", &Last::default(), true)
                .unwrap_or_else(|e| panic!("{name}: {f}: {e}"));
            let mut after: Vec<Value> = items
                .iter()
                .filter(|v| !p.undo.iter().any(|u| v["id"] == *u))
                .cloned()
                .collect();
            after.extend(p.frames);
            assert!(crossings(&after) <= before, "{name}: {f} adds a crossing");
            assert!(!faults(&after).contains(&f), "{name}: {f} came back");
        }
    }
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
    {
        let its: Vec<wb_page::proto::Item> = items
            .iter()
            .filter_map(wb_page::proto::Item::from_value)
            .collect();
        let scene = wb_page::shape::Scene::build(its.iter(), |_| false);
        for i in &its {
            if let Some(s) = scene.seg(&i.id) {
                eprintln!("DIAG route {} {:?} {:?}", i.id, s.p, s.bends);
            }
        }
        eprintln!(
            "DIAG {} items {} {:?}",
            items.len(),
            its.len(),
            lint::lint(&items, 50)
        );
    }
    assert!(crossings > 0, "pq runs through lr");
    let fix = fix_of(&items);
    let at = fix
        .find("{\"op\"")
        .unwrap_or_else(|| panic!("no op: {fix}"));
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
fn one_arrow_gets_one_op_however_many_lines_name_it() {
    let mut list = vec![
        json!({"fix":"one: {\"op\":\"reroute\",\"ids\":[\"a\"]}"}),
        json!({"fix":"two: {\"op\":\"repoint\",\"id\":\"a\",\"to_side\":\"top\"}, or move"}),
        json!({"fix":"three: {\"op\":\"set_style\",\"ids\":[\"a\",\"b\"],\"route\":\"elbow\"}"}),
    ];
    lint::one_op_per_arrow(&mut list);
    assert_eq!(list[1]["fix"], "two: see the op for a above, or move");
    let third = list[2]["fix"].as_str().unwrap();
    assert!(
        third.contains("[\"b\"]") && !third.contains("\"a\""),
        "{third}"
    );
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
        crate::readability::checked(v, crate::readability::readability(v))
            .into_iter()
            .filter(|f| f["lint"] == "frame_size" || f["lint"] == "group_gap")
            .collect::<Vec<_>>()
    };
    let before = said(&items);
    assert_eq!(before.len(), 1, "{before:?}");
    let fix = before[0]["fix"].as_str().unwrap();
    let ops: Value = serde_json::from_str(&fix[fix.find('[').unwrap()..]).expect(fix);
    let lists = ops
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["op"] == "fit_frame")
        .count();
    assert_eq!(lists, 2, "{fix}");
    let after = crate::readability::applied(&items, &ops).unwrap();
    assert!(said(&after).is_empty(), "{:?}", said(&after));
    assert!(
        lint::tally(&after, false).0 <= lint::tally(&items, false).0,
        "{:?}",
        lint::lint(&after, 50)
    );
}
