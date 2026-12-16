//! A-248 step 9: import. A Mermaid flowchart (a plain subset) becomes the same
//! `{nodes, edges, direction}` arguments `diagram::layout` takes, so an imported diagram is
//! editable shapes and attached arrows like any other. Nodes-and-edges JSON needs no
//! conversion: `wb_import` hands it to `layout` as it is. Nothing is drawn as a picture.
//!
//! Subset: `graph`/`flowchart` + `TD|TB|BT|LR|RL`; nodes `A`, `A[t]`, `A(t)`, `A([t])`,
//! `A((t))`, `A[(t)]`, `A{t}`, `A>t]`; links `-->`, `---`, `-.->`, `-.-`, `==>`, `===`,
//! `<-->`, each with an optional `|label|`; chains `A --> B --> C`; `subgraph X ... end` as a
//! group; `%%` comments. `style`, `classDef`, `class`, `linkStyle`, `click` lines are
//! skipped. Anything else is refused by name, never guessed at.

use serde_json::{json, Map, Value};

pub const MAX_SRC: usize = 8000;

struct N {
    name: String,
    text: Option<String>,
    shape: Option<&'static str>,
    group: Option<String>,
}

fn idc(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// One node reference at the start of `s`: (name, text, shape, rest).
type Parsed<'a> = (String, Option<String>, Option<&'static str>, &'a str);

fn node(s: &str) -> Result<Parsed<'_>, String> {
    let s = s.trim_start();
    let end = s.find(|c: char| !idc(c)).unwrap_or(s.len());
    if end == 0 {
        return Err(format!("not a node near: {}", clip(s)));
    }
    let (name, rest) = s.split_at(end);
    let (open, close, shape): (&str, &str, &'static str) = if rest.starts_with("[(") {
        ("[(", ")]", "cylinder")
    } else if rest.starts_with("([") {
        ("([", "])", "ellipse")
    } else if rest.starts_with("((") {
        ("((", "))", "ellipse")
    } else if rest.starts_with('[') {
        ("[", "]", "rect")
    } else if rest.starts_with('(') {
        ("(", ")", "ellipse")
    } else if rest.starts_with('{') {
        ("{", "}", "diamond")
    } else if rest.starts_with(">") {
        (">", "]", "rect")
    } else {
        return Ok((name.to_string(), None, None, rest));
    };
    let inner = &rest[open.len()..];
    let Some(at) = inner.find(close) else {
        return Err(format!("unclosed {open} near: {}", clip(name)));
    };
    let t = inner[..at].trim();
    let t = t
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(t);
    let t = t.replace("<br/>", "\n").replace("<br>", "\n");
    Ok((
        name.to_string(),
        Some(t),
        Some(shape),
        &inner[at + close.len()..],
    ))
}

fn clip(s: &str) -> String {
    s.chars().take(20).collect()
}

/// A link at the start of `s`: (dir, label, rest).
fn link(s: &str) -> Result<(&'static str, String, &str), String> {
    let s = s.trim_start();
    let end = s
        .find(|c: char| !matches!(c, '-' | '=' | '.' | '<' | '>'))
        .unwrap_or(s.len());
    let (op, rest) = s.split_at(end);
    if op.len() < 3 || !op.contains(['-', '=']) {
        return Err(format!(
            "link text: write -->|text| not -- text --> (near: {})",
            clip(s)
        ));
    }
    let dir = match (op.starts_with('<'), op.ends_with('>')) {
        (true, true) => "both",
        (true, false) => "back",
        (false, true) => "forward",
        (false, false) => "none",
    };
    let rest = rest.trim_start();
    if let Some(r) = rest.strip_prefix('|') {
        let Some(at) = r.find('|') else {
            return Err("unclosed link label".into());
        };
        let l = r[..at].trim();
        let l = l
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .unwrap_or(l);
        return Ok((dir, l.to_string(), &r[at + 1..]));
    }
    Ok((dir, String::new(), rest))
}

/// Mermaid source to `layout` arguments.
pub fn mermaid_to_args(src: &str) -> Result<Value, String> {
    if src.len() > MAX_SRC {
        return Err("mermaid: up to 8000 characters".into());
    }
    let mut nodes: Vec<N> = Vec::new();
    let mut edges: Vec<Value> = Vec::new();
    let mut direction = "down";
    let mut seen_head = false;
    let mut groups: Vec<String> = Vec::new();
    let put = |nodes: &mut Vec<N>,
               name: String,
               text: Option<String>,
               shape: Option<&'static str>,
               group: Option<&String>| {
        if let Some(n) = nodes.iter_mut().find(|n| n.name == name) {
            if text.is_some() {
                n.text = text;
                n.shape = shape;
            }
            return;
        }
        nodes.push(N {
            name,
            text,
            shape,
            group: group.cloned(),
        });
    };
    for raw in src.split(['\n', ';']) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        if !seen_head {
            let mut w = line.split_whitespace();
            if !matches!(w.next(), Some("graph" | "flowchart")) {
                return Err("mermaid: start with graph or flowchart (only flowcharts)".into());
            }
            direction = match w.next() {
                None | Some("TD" | "TB" | "BT") => "down",
                Some("LR" | "RL") => "right",
                Some(_) => return Err("mermaid: direction TD, TB, BT, LR or RL".into()),
            };
            seen_head = true;
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or("");
        if matches!(
            first,
            "style" | "classDef" | "class" | "linkStyle" | "click" | "direction"
        ) {
            continue;
        }
        if first == "subgraph" {
            let id: String = line[8..].trim().chars().take_while(|&c| idc(c)).collect();
            if id.is_empty() {
                return Err("subgraph: give it a plain name".into());
            }
            groups.push(id);
            continue;
        }
        if line == "end" {
            if groups.pop().is_none() {
                return Err("end without subgraph".into());
            }
            continue;
        }
        let grp = groups.last().cloned();
        let (n0, t0, s0, mut rest) = node(line)?;
        put(&mut nodes, n0.clone(), t0, s0, grp.as_ref());
        let mut prev = n0;
        while !rest.trim().is_empty() {
            let (dir, label, r) = link(rest)?;
            let (n1, t1, s1, r) = node(r)?;
            put(&mut nodes, n1.clone(), t1, s1, grp.as_ref());
            let mut e = Map::new();
            e.insert("from".into(), json!(prev));
            e.insert("to".into(), json!(n1));
            if !label.is_empty() {
                e.insert("label".into(), json!(label));
            }
            if dir != "forward" {
                e.insert("dir".into(), json!(dir));
            }
            edges.push(Value::Object(e));
            prev = n1;
            rest = r;
            if edges.len() > crate::diagram::MAX_EDGES {
                return Err(format!("edges: give at most {}", crate::diagram::MAX_EDGES));
            }
        }
    }
    if !seen_head {
        return Err("mermaid: empty".into());
    }
    let nodes: Vec<Value> = nodes
        .into_iter()
        .map(|n| {
            let mut o = Map::new();
            o.insert("name".into(), json!(n.name));
            if let Some(t) = n.text {
                o.insert("text".into(), json!(t));
            }
            if let Some(s) = n.shape {
                if s != "rect" {
                    o.insert("shape".into(), json!(s));
                }
            }
            if let Some(g) = n.group {
                o.insert("group".into(), json!(g));
            }
            Value::Object(o)
        })
        .collect();
    Ok(json!({"nodes":nodes,"edges":edges,"direction":direction}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flowchart_becomes_nodes_edges_and_a_direction() {
        let a = mermaid_to_args(
            "flowchart LR\n  A[Web] -->|calls| B(API) --> C[(DB)]\n  C -.- D([Cache])\n",
        )
        .unwrap();
        assert_eq!(a["direction"], "right");
        let n = a["nodes"].as_array().unwrap();
        assert_eq!(n.len(), 4);
        assert_eq!(n[0]["text"], "Web");
        assert_eq!(n[1]["shape"], "ellipse");
        assert_eq!(n[2]["shape"], "cylinder");
        let e = a["edges"].as_array().unwrap();
        assert_eq!(e.len(), 3);
        assert_eq!(e[0]["label"], "calls");
        assert_eq!(e[2]["dir"], "none");
        // and it lays out as ordinary editable shapes
        let laid = crate::diagram::layout(&a, "dtest", true).unwrap();
        assert!(!laid.frames.is_empty());
    }

    #[test]
    fn a_later_text_wins_and_subgraphs_group() {
        let a = mermaid_to_args("graph TD\nA-->B\nsubgraph g1\nB[Two]\nC\nend\nA[One]").unwrap();
        assert_eq!(a["direction"], "down");
        let n = a["nodes"].as_array().unwrap();
        assert_eq!(n[0]["text"], "One");
        assert_eq!(n[1]["text"], "Two");
        assert_eq!(n[2]["group"], "g1");
    }

    #[test]
    fn style_lines_comments_and_semicolons_are_skipped() {
        let a = mermaid_to_args("graph LR;%% hi\nstyle A fill:#f00\nA-->B;B==>C\nclassDef x y")
            .unwrap();
        assert_eq!(a["edges"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn what_is_not_in_the_subset_is_refused_by_name() {
        for bad in [
            "sequenceDiagram\nA->>B: hi",
            "graph XX\nA-->B",
            "graph TD\nA -- text --> B",
            "graph TD\nA[open --> B",
            "graph TD\n--> B",
            "graph TD\nend",
            "graph TD\nsubgraph\nA\nend",
            "",
        ] {
            assert!(mermaid_to_args(bad).is_err(), "{bad:?}");
        }
        assert!(mermaid_to_args(&"A-->B\n".repeat(2000)).is_err());
    }

    #[test]
    fn the_caps_hold_through_layout() {
        let many: String = (0..=crate::diagram::MAX_NODES)
            .map(|i| format!("N{i}\n"))
            .collect();
        let a = mermaid_to_args(&format!("graph TD\n{many}")).unwrap();
        assert!(crate::diagram::layout(&a, "dtest", true).is_err());
        let chain: String = (0..=crate::diagram::MAX_EDGES)
            .map(|i| format!("a{i}-->b{i}\n"))
            .collect();
        assert!(mermaid_to_args(&format!("graph TD\n{chain}")).is_err());
    }
}
