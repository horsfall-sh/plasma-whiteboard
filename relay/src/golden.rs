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
const CEILINGS: [(&str, u64, u64); 8] = [
    ("1-thick-elbow-two-line-label", 1, 0),
    ("2-heavy-arrow-at-a-corner", 0, 0),
    ("3-stacked-boxes-narrow-gaps", 1, 1),
    ("4-two-arrows-end-at-one-point", 0, 0),
    ("5-thin-beside-thick", 0, 1),
    ("6-routes-near-a-frame", 0, 0),
    ("7-pipeline", 4, 4),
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
