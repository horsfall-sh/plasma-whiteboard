//! `wb_ribbon` (ADR 0005-01, steps 3 to 5): rows through ordered stages drawn as one board.
//!
//! `build` is pure: it turns the call into the operations `edit::plan_cap` runs (shapes for the
//! boxes, bound smooth lines for the flows, text for the headers), plus the answer. Marks:
//! "lines" draws one line per row and stage pair; "bands" draws one band per (from, to, colour)
//! flow as a bundle of abutting strands (the page has no polygon, and a stroke stops at 0.05).
//! Everything drawn carries the group `ribbon-<name>`, so a repeat call replaces it in one step.

#![allow(clippy::needless_range_loop)]

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const MAX_ROWS: usize = 600;
pub const MAX_LINE_ROWS: usize = 230;
/// Items one call may add; a redraw also removes as many, and a batch holds 1024 frames.
pub const MAX_ITEMS: usize = 510;
pub const MAX_STAGES: usize = 6;
pub const MAX_LABEL: usize = 200;
/// What a ribbon's operations may number (one `wb_ribbon` call counts as one for the caller).
pub const OPS_CAP: usize = 1500;
const MAX_VALUE: usize = 180;

const MIN_ALONG: f64 = 0.104;
const BOX_GAP: f64 = 0.03;
const PAD: f64 = 0.004;
const STRAND: f64 = 0.04;
const SIZE_TARGET: f64 = 0.017;
const SIZE_FLOOR: f64 = 0.012;
const SIZE_WARN: f64 = 0.014;
const MERGE_GAP: f64 = 0.003;
pub(crate) const PRINT_PT: f64 = 8.0;
const PAGE_IN_PT: f64 = 468.0; // 6.5 inches
const KEYS: [&str; 10] = [
    "name",
    "title",
    "color_by",
    "colors",
    "stages",
    "rows",
    "mark",
    "direction",
    "weight",
    "footer",
];

#[derive(Debug)]
pub struct Built {
    pub group: String,
    pub ops: Vec<Value>,
    pub out: Value,
}

struct Stage {
    key: String,
    label: String,
    note: String,
    fixed: Option<Vec<String>>,
}

struct Unit {
    a: usize,
    b: usize,
    colour: String,
    id: usize,
    j: usize,
    slot: f64,
    stroke: f64,
}

pub fn group_of(name: &str) -> String {
    format!("ribbon-{name}")
}

fn val_text(v: &Value, what: &str) -> Result<String, String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        Value::Number(n) => Ok(match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        }),
        _ => Err(format!("{what}: give a non-empty string or a number")),
    }
}

fn opt_text(o: &Map<String, Value>, k: &str, max: usize) -> Result<Option<String>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() && s.chars().count() <= max => {
            Ok(Some(s.clone()))
        }
        _ => Err(format!("{k}: give text of 1 to {max} characters")),
    }
}

/// The size on paper, in points, of text of size `size` in a picture `width` wide (same units)
/// that is printed `page_pt` points wide.
pub(crate) fn print_pt(size: f64, width: f64, page_pt: f64) -> f64 {
    size * page_pt / width
}

fn hex(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn r4(x: f64) -> f64 {
    (x * 10000.0).round() / 10000.0
}

/// Crossings of the flows between neighbouring stages: `pos[s][box]` is a box's place in its
/// stage, `pairs[s]` the (box in s, box in s+1, weight) flows.
fn crossings(pos: &[Vec<usize>], pairs: &[Vec<(usize, usize, f64)>]) -> f64 {
    let mut total = 0.0;
    for (s, es) in pairs.iter().enumerate() {
        let mut v: Vec<(usize, usize, f64)> = es
            .iter()
            .map(|&(a, b, w)| (pos[s][a], pos[s + 1][b], w))
            .collect();
        v.sort_by_key(|e| e.0);
        let mut cum = vec![0.0; pos[s + 1].len()];
        let mut i = 0;
        while i < v.len() {
            let mut k = i;
            while k < v.len() && v[k].0 == v[i].0 {
                k += 1;
            }
            for e in &v[i..k] {
                total += e.2 * cum[e.1 + 1..].iter().sum::<f64>();
            }
            for e in &v[i..k] {
                cum[e.1] += e.2;
            }
            i = k;
        }
    }
    total
}

/// Barycenter order of stage `s` against the stage `t`: boxes sorted by the weighted mean place
/// of what they join, boxes that join nothing keeping their place.
fn bary(pos: &mut [Vec<usize>], pairs: &[Vec<(usize, usize, f64)>], s: usize, t: usize) {
    let n = pos[s].len();
    let mut sum = vec![0.0; n];
    let mut wt = vec![0.0; n];
    let es = if t < s { &pairs[t] } else { &pairs[s] };
    for &(a, b, w) in es {
        let (me, other) = if t < s { (b, a) } else { (a, b) };
        sum[me] += w * pos[t][other] as f64;
        wt[me] += w;
    }
    let mut ids: Vec<usize> = (0..n).collect();
    let key = |i: usize| {
        if wt[i] > 0.0 {
            sum[i] / wt[i]
        } else {
            pos[s][i] as f64
        }
    };
    ids.sort_by(|&x, &y| {
        key(x)
            .partial_cmp(&key(y))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(pos[s][x].cmp(&pos[s][y]))
    });
    for (p, i) in ids.into_iter().enumerate() {
        pos[s][i] = p;
    }
}

/// Stage totals that should be equal; the names of the stages that are not.
pub fn total_check(totals: &[f64]) -> bool {
    totals.windows(2).all(|w| (w[0] - w[1]).abs() < 1e-6)
}

/// Whether a gap between neighbouring lines is too small to stay visible.
pub fn merge_check(gap: f64) -> bool {
    gap < MERGE_GAP
}

fn split_value(v: &str, cpl: usize) -> Vec<String> {
    let chars: Vec<char> = v.chars().collect();
    if chars.len() <= cpl {
        return vec![v.to_string()];
    }
    let mid = chars.len() / 2;
    let cut = (0..chars.len())
        .filter(|&i| chars[i] == ' ' && i > 0 && i + 1 < chars.len())
        .min_by_key(|&i| i.abs_diff(mid));
    match cut {
        Some(i) => vec![
            chars[..i].iter().collect::<String>(),
            chars[i + 1..].iter().collect::<String>(),
        ],
        None => vec![
            chars[..mid].iter().collect::<String>(),
            chars[mid..].iter().collect::<String>(),
        ],
    }
}

fn fmt_w(w: f64) -> String {
    if (w - w.round()).abs() < 1e-9 {
        format!("{}", w.round() as i64)
    } else {
        format!("{:.2}", w)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub fn build(a: &Value) -> Result<Built, String> {
    let o = a.as_object().ok_or("wb_ribbon: give an object")?;
    if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(format!(
            "{k}: not a key of wb_ribbon; use {}",
            KEYS.join(", ")
        ));
    }
    let name = o
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| {
            (1..=24).contains(&n.len())
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or("name: 1 to 24 letters, digits, - or _")?
        .to_string();
    let group = group_of(&name);
    let title = opt_text(o, "title", MAX_LABEL)?;
    let footer = opt_text(o, "footer", MAX_LABEL)?;
    let down = match o.get("direction").and_then(Value::as_str) {
        None | Some("down") => true,
        Some("right") => false,
        _ => return Err("direction: down or right".into()),
    };
    // stages
    let sv = o
        .get("stages")
        .and_then(Value::as_array)
        .filter(|s| (2..=MAX_STAGES).contains(&s.len()))
        .ok_or_else(|| format!("stages: give 2 to {MAX_STAGES} stages"))?;
    let mut stages = Vec::new();
    for (i, s) in sv.iter().enumerate() {
        let m = s
            .as_object()
            .ok_or(format!("stages[{i}]: give an object"))?;
        if let Some(k) = m
            .keys()
            .find(|k| !matches!(k.as_str(), "key" | "label" | "note" | "order"))
        {
            return Err(format!("stages[{i}].{k}: use key, label, note, order"));
        }
        let key = m
            .get("key")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty() && k.len() <= 40)
            .ok_or(format!("stages[{i}].key: needed"))?
            .to_string();
        if stages.iter().any(|s: &Stage| s.key == key) {
            return Err(format!("stages[{i}].key: {key} is used twice"));
        }
        let fixed = match m.get("order") {
            None | Some(Value::Null) => None,
            Some(Value::String(w)) if w == "auto" => None,
            Some(Value::Array(l)) if !l.is_empty() => Some(
                l.iter()
                    .map(|v| val_text(v, &format!("stages[{i}].order")))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => return Err(format!("stages[{i}].order: auto or a list of values")),
        };
        stages.push(Stage {
            label: opt_text(m, "label", 60)?.unwrap_or_else(|| key.clone()),
            note: opt_text(m, "note", 100)?.unwrap_or_default(),
            key,
            fixed,
        });
    }
    let ns = stages.len();
    // rows
    let rv = o
        .get("rows")
        .and_then(Value::as_array)
        .filter(|r| !r.is_empty())
        .ok_or("rows: give a list of rows")?;
    if rv.len() > MAX_ROWS {
        return Err(format!("rows: {} given, {MAX_ROWS} is the most", rv.len()));
    }
    let mark = match o.get("mark").and_then(Value::as_str) {
        None => {
            // only bands are sized by weight: a caller who names one means those
            let weighed = o.get("weight").is_some_and(|w| !w.is_null());
            if rv.len() <= 150 && !weighed {
                "lines"
            } else {
                "bands"
            }
        }
        Some("lines") => "lines",
        Some("bands") => "bands",
        _ => return Err("mark: lines or bands".into()),
    };
    let bands = mark == "bands";
    if !bands && rv.len() > MAX_LINE_ROWS {
        return Err(format!(
            "rows: {} rows as lines; {MAX_LINE_ROWS} is the most, use mark bands",
            rv.len()
        ));
    }
    let wkey = match o.get("weight") {
        None | Some(Value::Null) => None,
        Some(Value::String(k)) => Some(k.clone()),
        _ => return Err("weight: the name of a numeric field of the rows".into()),
    };
    let color_by = match o.get("color_by") {
        None | Some(Value::Null) => None,
        Some(Value::String(k)) if stages.iter().any(|s| &s.key == k) => {
            Some(stages.iter().position(|s| &s.key == k).unwrap_or(0))
        }
        _ => return Err("color_by: the key of one of the stages".into()),
    };
    let mut colors: BTreeMap<String, String> = BTreeMap::new();
    if let Some(m) = o.get("colors") {
        for (k, v) in m.as_object().ok_or("colors: {value: \"#rrggbb\"}")? {
            let c = v
                .as_str()
                .filter(|c| hex(c))
                .ok_or(format!("colors.{k}: give #rrggbb"))?;
            colors.insert(k.clone(), c.to_string());
        }
    }
    // names[s]: values in order of first appearance; vals[r][s]: the box a row passes through
    let mut names: Vec<Vec<String>> = vec![Vec::new(); ns];
    let mut vals: Vec<Vec<usize>> = Vec::new();
    let mut wts: Vec<f64> = Vec::new();
    let mut cols: Vec<String> = Vec::new();
    for (ri, r) in rv.iter().enumerate() {
        let m = r.as_object().ok_or(format!("rows[{ri}]: give an object"))?;
        let mut row = Vec::new();
        let mut text = Vec::new();
        for (si, s) in stages.iter().enumerate() {
            let v = m
                .get(&s.key)
                .ok_or(format!("rows[{ri}].{}: needed", s.key))?;
            let t = val_text(v, &format!("rows[{ri}].{}", s.key))?;
            if t.chars().count() > MAX_VALUE {
                return Err(format!(
                    "rows[{ri}].{}: {} characters; a label holds {MAX_LABEL} with its count, so {MAX_VALUE} is the most",
                    s.key,
                    t.chars().count()
                ));
            }
            let bi = match names[si].iter().position(|n| *n == t) {
                Some(b) => b,
                None => {
                    names[si].push(t.clone());
                    names[si].len() - 1
                }
            };
            row.push(bi);
            text.push(t);
        }
        let w = match (&wkey, bands) {
            (Some(k), true) => m
                .get(k)
                .and_then(Value::as_f64)
                .filter(|w| w.is_finite() && *w > 0.0)
                .ok_or(format!("rows[{ri}].{k}: a number above 0"))?,
            _ => 1.0,
        };
        let col = match color_by {
            Some(ci) => colors
                .get(&text[ci])
                .cloned()
                .ok_or(format!("colors: no colour for {:?}", text[ci]))?,
            None => "#64748b".to_string(),
        };
        vals.push(row);
        wts.push(w);
        cols.push(col);
    }
    // box weights and flows
    let nb: Vec<usize> = names.iter().map(Vec::len).collect();
    let mut bw: Vec<Vec<f64>> = nb.iter().map(|n| vec![0.0; *n]).collect();
    let mut bc: Vec<Vec<usize>> = nb.iter().map(|n| vec![0; *n]).collect();
    for (ri, row) in vals.iter().enumerate() {
        for (s, &b) in row.iter().enumerate() {
            bw[s][b] += wts[ri];
            bc[s][b] += 1;
        }
    }
    let totals: Vec<f64> = bw.iter().map(|w| w.iter().sum()).collect();
    let mut pairs: Vec<Vec<(usize, usize, f64)>> = Vec::new();
    for s in 0..ns - 1 {
        let mut m: BTreeMap<(usize, usize), f64> = BTreeMap::new();
        for (ri, row) in vals.iter().enumerate() {
            *m.entry((row[s], row[s + 1])).or_insert(0.0) += wts[ri];
        }
        pairs.push(m.into_iter().map(|((a, b), w)| (a, b, w)).collect());
    }
    // order: fixed lists as given; auto starts from heaviest first and is improved by sweeps
    let mut pos: Vec<Vec<usize>> = Vec::new();
    for s in 0..ns {
        let mut ids: Vec<usize> = (0..nb[s]).collect();
        let mut p = vec![0; nb[s]];
        if let Some(list) = &stages[s].fixed {
            let mut at: Vec<usize> = Vec::new();
            for v in list {
                if let Some(b) = names[s].iter().position(|n| n == v) {
                    if !at.contains(&b) {
                        at.push(b);
                    }
                }
            }
            if let Some(b) = ids.iter().find(|b| !at.contains(b)) {
                return Err(format!(
                    "stages[{s}].order: {:?} is in the rows but not in the list",
                    names[s][*b]
                ));
            }
            for (i, b) in at.into_iter().enumerate() {
                p[b] = i;
            }
        } else {
            ids.sort_by(|&x, &y| {
                bw[s][y]
                    .partial_cmp(&bw[s][x])
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(x.cmp(&y))
            });
            for (i, b) in ids.into_iter().enumerate() {
                p[b] = i;
            }
        }
        pos.push(p);
    }
    let auto: Vec<bool> = stages.iter().map(|s| s.fixed.is_none()).collect();
    let mut best = crossings(&pos, &pairs);
    if auto.iter().any(|a| *a) && best > 0.0 {
        let mut cur = pos.clone();
        for _ in 0..12 {
            for s in 1..ns {
                if auto[s] {
                    bary(&mut cur, &pairs, s, s - 1);
                }
            }
            for s in (0..ns - 1).rev() {
                if auto[s] {
                    bary(&mut cur, &pairs, s, s + 1);
                }
            }
            let c = crossings(&cur, &pairs);
            if c + 1e-9 < best {
                best = c;
                pos = cur.clone();
            }
        }
    }
    let crossing_count = best;
    // sizes along each stage
    let (line_w, gap) = if rv.len() <= 60 {
        (0.0046, 0.009)
    } else {
        (0.0033, 0.0046)
    };
    let pitch = line_w + gap;
    let extent = if down { 2.9 } else { 1.6 };
    let length = |k: f64| -> Vec<f64> {
        (0..ns)
            .map(|s| {
                (0..nb[s])
                    .map(|b| {
                        if bands {
                            (bw[s][b] * k).max(MIN_ALONG)
                        } else {
                            (bc[s][b] as f64 * pitch).max(MIN_ALONG)
                        }
                    })
                    .sum::<f64>()
                    + BOX_GAP * (nb[s] - 1) as f64
            })
            .collect()
    };
    let mut k = 0.0;
    if bands {
        let top = totals.iter().cloned().fold(0.0, f64::max);
        let want = if down { 1.6 } else { 0.9 };
        let (mut lo, mut hi) = (0.0, 1.0e6 / top.max(1e-9));
        let want = length(0.0).iter().cloned().fold(0.0, f64::max).max(want);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            if length(mid).iter().cloned().fold(0.0, f64::max) <= want {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        k = lo;
    }
    let lens = length(k);
    let widest = lens.iter().cloned().fold(0.0, f64::max);
    if widest > extent {
        return Err(format!(
            "stages: the widest stage needs {widest:.2} page widths, {extent} is the most; use fewer boxes or mark bands"
        ));
    }
    let alongs: Vec<Vec<f64>> = (0..ns)
        .map(|s| {
            (0..nb[s])
                .map(|b| {
                    if bands {
                        (bw[s][b] * k).max(MIN_ALONG)
                    } else {
                        (bc[s][b] as f64 * pitch).max(MIN_ALONG)
                    }
                })
                .collect()
        })
        .collect();
    let depth = if down { 0.09 } else { 0.2 };
    // text: one size per stage row
    let mut labels: Vec<Vec<String>> = vec![Vec::new(); ns];
    let mut sizes = vec![SIZE_TARGET; ns];
    let mut warns: Vec<Value> = Vec::new();
    for s in 0..ns {
        let mut narrow: Option<(f64, usize)> = None;
        for b in 0..nb[s] {
            let tw = if down { alongs[s][b] } else { depth } - 2.0 * PAD;
            let cpl = ((tw / (0.55 * SIZE_TARGET)).floor() as usize).max(4);
            let parts = split_value(&names[s][b], cpl);
            let longest = parts.iter().map(|p| p.chars().count()).max().unwrap_or(1);
            let fit = tw / (0.55 * longest as f64);
            if narrow.is_none_or(|n| fit < n.0) {
                narrow = Some((fit, b));
            }
            let count = if bands {
                fmt_w(bw[s][b])
            } else {
                bc[s][b].to_string()
            };
            labels[s].push(format!("{}\n{count}", parts.join("\n")));
        }
        if let Some((fit, b)) = narrow {
            sizes[s] = fit.clamp(SIZE_FLOOR, SIZE_TARGET);
            if fit < SIZE_WARN {
                warns.push(json!({"check":"row_text_size","detail":format!(
                    "stage {:?}: the text had to shrink to {:.3} for the box {:?}; {}",
                    stages[s].label, sizes[s], names[s][b],
                    if fit < SIZE_FLOOR { "it may spill out of the box (below 0.012 it is cut off at the floor)" } else { "shorten the value or give the stage fewer boxes" })}));
            }
        }
    }
    // places of the boxes: (x, y, w, h)
    let chart_len = if down {
        widest
    } else {
        (ns - 1) as f64 * 0.28 + depth
    };
    let mut rect: Vec<Vec<(f64, f64, f64, f64)>> = Vec::new();
    for s in 0..ns {
        let mut by_pos: Vec<usize> = (0..nb[s]).collect();
        by_pos.sort_by_key(|b| pos[s][*b]);
        let mut at = vec![(0.0, 0.0, 0.0, 0.0); nb[s]];
        let mut cur = if down {
            0.5 - lens[s] / 2.0
        } else if title.is_none() {
            0.28125 - lens[s] / 2.0
        } else {
            // a tall stage moves down to leave the title and header room, as far as the page
            // below (and a footer there) allows
            let low = if footer.is_some() { 1.06 } else { 1.12 };
            (0.28125 - lens[s] / 2.0).max((low - lens[s]).min(-0.47))
        };
        for b in by_pos {
            let al = alongs[s][b];
            at[b] = if down {
                (cur, -0.36 + s as f64 * 0.17, al, depth)
            } else {
                (0.5 - chart_len / 2.0 + s as f64 * 0.28, cur, depth, al)
            };
            cur += al + BOX_GAP;
        }
        rect.push(at);
    }
    // units: one per row (lines) or per strand of a (from, to, colour) flow (bands)
    let mut units: Vec<Vec<Unit>> = Vec::new();
    for s in 0..ns - 1 {
        let mut u = Vec::new();
        if bands {
            let mut flows: BTreeMap<(usize, usize, String), f64> = BTreeMap::new();
            for (ri, row) in vals.iter().enumerate() {
                *flows
                    .entry((row[s], row[s + 1], cols[ri].clone()))
                    .or_insert(0.0) += wts[ri];
            }
            for (id, ((a, b, colour), w)) in flows.into_iter().enumerate() {
                let width = w * k;
                let m = ((width / STRAND).ceil() as usize).max(1);
                for j in 0..m {
                    let slot = width / m as f64;
                    u.push(Unit {
                        a,
                        b,
                        colour: colour.clone(),
                        id,
                        j,
                        slot,
                        stroke: (slot * 1.04).clamp(0.0005, 0.05),
                    });
                }
            }
        } else {
            for (ri, row) in vals.iter().enumerate() {
                u.push(Unit {
                    a: row[s],
                    b: row[s + 1],
                    colour: cols[ri].clone(),
                    id: ri,
                    j: 0,
                    slot: pitch,
                    stroke: line_w,
                });
            }
        }
        units.push(u);
    }
    let items = units.iter().map(Vec::len).sum::<usize>()
        + nb.iter().sum::<usize>()
        + ns
        + usize::from(title.is_some())
        + usize::from(footer.is_some());
    if items > MAX_ITEMS {
        return Err(format!(
            "this ribbon needs {items} items in one call; {MAX_ITEMS} is the most (fewer rows, or mark bands)"
        ));
    }
    // slots along each box side
    let (out_side, in_side) = if down {
        ("bottom", "top")
    } else {
        ("right", "left")
    };
    let mut ends: Vec<Vec<(f64, f64)>> = Vec::new(); // (out at, in at) per unit
    for s in 0..ns - 1 {
        let u = &units[s];
        let mut e = vec![(0.5, 0.5); u.len()];
        for b in 0..nb[s] {
            let mut ix: Vec<usize> = (0..u.len()).filter(|&i| u[i].a == b).collect();
            ix.sort_by(|&x, &y| {
                (pos[s + 1][u[x].b], &u[x].colour, u[x].id, u[x].j).cmp(&(
                    pos[s + 1][u[y].b],
                    &u[y].colour,
                    u[y].id,
                    u[y].j,
                ))
            });
            let total: f64 = ix.iter().map(|&i| u[i].slot).sum();
            let mut cum = (alongs[s][b] - total) / 2.0;
            for i in ix {
                e[i].0 = (cum + u[i].slot / 2.0) / alongs[s][b];
                cum += u[i].slot;
            }
        }
        for b in 0..nb[s + 1] {
            let mut ix: Vec<usize> = (0..u.len()).filter(|&i| u[i].b == b).collect();
            ix.sort_by(|&x, &y| {
                (pos[s][u[x].a], &u[x].colour, u[x].id, u[x].j).cmp(&(
                    pos[s][u[y].a],
                    &u[y].colour,
                    u[y].id,
                    u[y].j,
                ))
            });
            let total: f64 = ix.iter().map(|&i| u[i].slot).sum();
            let mut cum = (alongs[s + 1][b] - total) / 2.0;
            for i in ix {
                e[i].1 = (cum + u[i].slot / 2.0) / alongs[s + 1][b];
                cum += u[i].slot;
            }
        }
        ends.push(e);
    }
    // operations
    let bname = |s: usize, b: usize| format!("{name}-{s}-{b}");
    let mut ops: Vec<Value> = Vec::new();
    for s in 0..ns {
        for b in 0..nb[s] {
            let (x, y, w, h) = rect[s][b];
            ops.push(json!({"op":"add_shape","name":bname(s,b),"kind":"rrect",
                "x":r4(x),"y":r4(y),"w":r4(w),"h":r4(h),"text":labels[s][b],
                "group":group,"fill":"#ffffff","stroke":"#94a3b8","stroke_width":0.002,
                "font_size":r4(sizes[s]*10000.0) / 10000.0}));
        }
    }
    for s in 0..ns - 1 {
        for (i, u) in units[s].iter().enumerate() {
            ops.push(json!({"op":"add_line","from":{"n":bname(s,u.a),"s":out_side,"at":r4(ends[s][i].0)},
                "to":{"n":bname(s+1,u.b),"s":in_side,"at":r4(ends[s][i].1)},
                "heads":"none","group":group,"stroke":u.colour,"stroke_width":r4(u.stroke * 10000.0) / 10000.0,
                "opacity":if bands {0.8} else {0.6},"route":"smooth","avoid":false}));
        }
    }
    for s in 0..ns {
        let (x, y, _, _) = rect[s].iter().fold((f64::MAX, f64::MAX, 0.0, 0.0), |m, r| {
            (m.0.min(r.0), m.1.min(r.1), 0.0, 0.0)
        });
        let head = if stages[s].note.is_empty() {
            stages[s].label.clone()
        } else {
            format!("{} - {}", stages[s].label, stages[s].note)
        };
        let (hx, hy) = if down {
            (x, y - 0.04)
        } else {
            (
                x,
                rect.iter().flatten().map(|r| r.1).fold(f64::MAX, f64::min) - 0.05,
            )
        };
        ops.push(
            json!({"op":"add_text","x":r4(hx),"y":r4(hy),"text":head,"group":group,
            "font_size":0.013,"bold":true}),
        );
    }
    if let Some(t) = &title {
        let ytop = rect.iter().flatten().map(|r| r.1).fold(f64::MAX, f64::min);
        // above the headers, which in a right flow sit on top of their own boxes
        let ty = if down {
            -0.5
        } else {
            (ytop - 0.09).min(-0.5).max(crate::edit::PAGE_Y.0)
        };
        ops.push(
            json!({"op":"add_text","x":r4(0.5 - chart_len / 2.0),"y":r4(ty),"text":t,
            "group":group,"font_size":0.025,"bold":true}),
        );
    }
    if let Some(t) = &footer {
        let ybot = rect
            .iter()
            .flatten()
            .map(|r| r.1 + r.3)
            .fold(f64::MIN, f64::max);
        ops.push(
            json!({"op":"add_text","x":r4(0.5 - chart_len / 2.0),"y":r4(ybot + 0.05),"text":t,
            "group":group,"font_size":0.012}),
        );
    }
    // checks
    if !total_check(&totals) {
        warns.push(
            json!({"check":"ribbon_total","detail":"the stages do not add to the same total"}),
        );
    }
    if !bands && merge_check(gap) {
        warns.push(json!({"check":"ribbon_merge","detail":format!("neighbouring lines are {gap:.4} apart, below {MERGE_GAP}")}));
    }
    for s in 0..ns {
        if stages[s].fixed.is_none() || nb[s] < 2 {
            continue;
        }
        let mut best_swap: Option<(f64, usize, usize)> = None;
        for p in 0..nb[s] - 1 {
            let mut alt = pos.clone();
            for v in alt[s].iter_mut() {
                if *v == p {
                    *v = p + 1;
                } else if *v == p + 1 {
                    *v = p;
                }
            }
            let gain = crossing_count - crossings(&alt, &pairs);
            if best_swap.is_none_or(|b| gain > b.0) {
                let a = pos[s].iter().position(|v| *v == p).unwrap_or(0);
                let b = pos[s].iter().position(|v| *v == p + 1).unwrap_or(0);
                best_swap = Some((gain, a, b));
            }
        }
        if let Some((gain, a, b)) = best_swap {
            if gain >= 20.0 && gain >= 0.1 * crossing_count {
                warns.push(json!({"check":"ribbon_order","detail":format!(
                    "stage {:?}: swapping {:?} and {:?} removes {} crossings of {}",
                    stages[s].label, names[s][a], names[s][b], gain.round(), crossing_count.round())}));
            }
        }
    }
    let smallest = sizes.iter().cloned().fold(f64::MAX, f64::min);
    let pt = print_pt(smallest, chart_len.max(0.1), PAGE_IN_PT);
    if pt < PRINT_PT {
        warns.push(json!({"check":"print_text","detail":format!(
            "the smallest text is {pt:.1} pt on a page 6.5 inches wide, below {PRINT_PT}; a chart {chart_len:.2} wide shrinks it")}));
    }
    let mut boxes = Vec::new();
    for s in 0..ns {
        let mut by_pos: Vec<usize> = (0..nb[s]).collect();
        by_pos.sort_by_key(|b| pos[s][*b]);
        for b in by_pos {
            boxes.push(json!({"stage":stages[s].key,"name":names[s][b],
                "count":bc[s][b],"size":r4(sizes[s]*10000.0)/10000.0}));
        }
    }
    let out = json!({"ribbon":name,"mark":mark,"direction":if down {"down"} else {"right"},
        "boxes":boxes,
        "totals":(0..ns).map(|s| json!({"stage":stages[s].key,"total":totals[s]})).collect::<Vec<_>>(),
        "items_added":ops.len(),"crossings":crossing_count.round(),"checks":warns});
    Ok(Built { group, ops, out })
}

/// The `delete` operations that remove what an earlier call of the same ribbon drew: its lines
/// first (so no shape is deleted under a line), then the rest, fifty ids to an operation.
pub fn redraw_ops(items: &[crate::edit::Item], group: &str) -> Vec<Value> {
    let mut lines = Vec::new();
    let mut rest = Vec::new();
    for it in items {
        let Ok(v) = serde_json::from_str::<Value>(&it.json) else {
            continue;
        };
        let mine = v
            .pointer("/sh/g")
            .and_then(Value::as_array)
            .is_some_and(|g| g.iter().any(|x| x.as_str() == Some(group)));
        if !mine {
            continue;
        }
        if v.pointer("/sh/k").and_then(Value::as_str) == Some("line") {
            lines.push(it.id.clone());
        } else {
            rest.push(it.id.clone());
        }
    }
    lines
        .chunks(50)
        .chain(rest.chunks(50))
        .map(|c| json!({"op":"delete","ids":c}))
        .collect()
}

/// Whether a stored item is part of a ribbon (its lines are not arrows for the arrow lints).
pub fn is_ribbon_item(v: &Value) -> bool {
    v.pointer("/sh/g")
        .and_then(Value::as_array)
        .is_some_and(|g| {
            g.iter()
                .any(|x| x.as_str().is_some_and(|s| s.starts_with("ribbon-")))
        })
}

/// A line a ribbon drew: the arrow lints leave these out (they are strands, not arrows).
pub fn is_ribbon_line(v: &Value) -> bool {
    v.pointer("/sh/k").and_then(Value::as_str) == Some("line") && is_ribbon_item(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(rows: usize, extra: Value) -> Value {
        let mut rs = Vec::new();
        for i in 0..rows {
            rs.push(
                json!({"a":format!("A{}", i % 4),"b":format!("B{}", (i * 3) % 5),
                "c":format!("C{}", i % 3),"w":(i % 7 + 1) as f64}),
            );
        }
        let mut v = json!({"name":"t1","title":"A finding","color_by":"a",
            "colors":{"A0":"#1d4ed8","A1":"#dc2626","A2":"#16a34a","A3":"#9333ea"},
            "stages":[{"key":"a","label":"First"},{"key":"b","label":"Second"},{"key":"c","label":"Third"}],
            "rows":rs});
        if let (Some(m), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            for (k, x) in e {
                m.insert(k.clone(), x.clone());
            }
        }
        v
    }

    fn count(b: &Built, op: &str) -> usize {
        b.ops.iter().filter(|o| o["op"] == op).count()
    }

    #[test]
    fn sixty_rows_one_line_per_row_and_pair() {
        let b = build(&call(60, json!({}))).unwrap();
        assert_eq!(count(&b, "add_line"), 120);
        assert_eq!(b.out["totals"][0]["total"], 60.0);
        assert_eq!(b.out["totals"][2]["total"], 60.0);
        let n: usize = b.out["boxes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["stage"] == "a")
            .map(|x| x["count"].as_u64().unwrap() as usize)
            .sum();
        assert_eq!(n, 60);
        assert!(b.ops.iter().all(|o| o["group"] == "ribbon-t1"));
    }

    #[test]
    fn boxes_of_a_stage_row_share_one_size() {
        let b = build(&call(40, json!({}))).unwrap();
        for st in ["a", "b", "c"] {
            let sz: Vec<f64> = b.out["boxes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|x| x["stage"] == st)
                .map(|x| x["size"].as_f64().unwrap())
                .collect();
            assert!(sz.windows(2).all(|w| w[0] == w[1]), "{st}: {sz:?}");
        }
        // a label of up to three lines is one box
        for o in b.ops.iter().filter(|o| o["op"] == "add_shape") {
            assert!(o["text"].as_str().unwrap().lines().count() <= 3);
        }
    }

    #[test]
    fn long_value_is_split_and_shrinks_the_row() {
        let mut v = call(10, json!({}));
        v["rows"][0]["b"] = json!("a very long value that wants more room than a box has at all");
        let b = build(&v).unwrap();
        let sh = b
            .ops
            .iter()
            .find(|o| o["text"].as_str().is_some_and(|t| t.starts_with("a very")))
            .unwrap();
        assert!(sh["text"].as_str().unwrap().lines().count() == 3);
        assert!(sh["font_size"].as_f64().unwrap() < 0.017);
    }

    #[test]
    fn lines_leave_sorted_by_where_they_go() {
        let b = build(&call(
            30,
            json!({"stages":[{"key":"a","order":["A0","A1","A2","A3"]},
            {"key":"b"},{"key":"c"}]}),
        ))
        .unwrap();
        // every line is pinned at both ends and smooth
        for o in b.ops.iter().filter(|o| o["op"] == "add_line") {
            assert_eq!(o["route"], "smooth");
            assert!(
                o["from"]["at"].as_f64().unwrap() > 0.0 && o["from"]["at"].as_f64().unwrap() < 1.0
            );
        }
        // the lines leaving one box do not repeat a slot
        let mut seen = std::collections::HashSet::new();
        for o in b.ops.iter().filter(|o| o["op"] == "add_line") {
            let k = format!("{}{}", o["from"]["n"], o["from"]["at"]);
            assert!(seen.insert(k), "slot used twice");
        }
    }

    #[test]
    fn refusals_name_the_limit() {
        assert!(build(&call(231, json!({"mark":"lines"})))
            .unwrap_err()
            .contains("230"));
        assert!(build(&call(601, json!({}))).unwrap_err().contains("600"));
        let e = build(&call(5, json!({"colors":{"A0":"#1d4ed8"}}))).unwrap_err();
        assert!(
            e.contains("A1") || e.contains("A2") || e.contains("A3"),
            "{e}"
        );
        assert!(build(&call(5, json!({"name":"bad name"}))).is_err());
        assert!(build(&call(5, json!({"bogus":1})))
            .unwrap_err()
            .contains("bogus"));
        let mut one = call(5, json!({}));
        one["stages"] = json!([{"key":"a"}]);
        assert!(build(&one).unwrap_err().contains("2 to 6"));
        let e = build(&call(
            5,
            json!({"stages":[{"key":"a","order":["A0"]},{"key":"b"},{"key":"c"}]}),
        ))
        .unwrap_err();
        assert!(e.contains("not in the list"), "{e}");
    }

    #[test]
    fn items_cap_is_named() {
        let e = build(&call(
            230,
            json!({"mark":"lines","stages":[{"key":"a"},{"key":"b"},{"key":"c"},
            {"key":"a","label":"x"}]}),
        ))
        .unwrap_err();
        assert!(e.contains("used twice") || e.contains("510"), "{e}");
        let mut v = call(230, json!({"mark":"lines"}));
        v["stages"] = json!([{"key":"a"},{"key":"b"},{"key":"c"}]);
        // 230 rows over three stages: 460 lines and the boxes fit in 510
        let b = build(&v).unwrap();
        assert!(b.ops.len() <= MAX_ITEMS);
        assert_eq!(count(&b, "add_line"), 460);
    }

    #[test]
    fn bands_are_bundles_of_strands_under_the_stroke_cap() {
        let mut v = call(300, json!({"mark":"bands","weight":"w"}));
        v["stages"] = json!([{"key":"a"},{"key":"b"},{"key":"c"}]);
        let b = build(&v).unwrap();
        assert!(count(&b, "add_line") > 0);
        for o in b.ops.iter().filter(|o| o["op"] == "add_line") {
            assert!(o["stroke_width"].as_f64().unwrap() <= 0.05);
        }
        assert!(b.ops.len() <= MAX_ITEMS);
        // weights add up per stage
        assert_eq!(b.out["totals"][0]["total"], b.out["totals"][1]["total"]);
        let e = build(&call(5, json!({"mark":"bands","weight":"a"}))).unwrap_err();
        assert!(e.contains("number"), "{e}");
    }

    #[test]
    fn a_weight_given_without_a_mark_sizes_the_flows() {
        let b = build(&call(10, json!({"weight":"w"}))).unwrap();
        // the rows weigh 1..7 and then 1, 2, 3: not ten rows of one
        assert_eq!(b.out["totals"][0]["total"], 34.0);
    }

    #[test]
    fn the_title_of_a_tall_right_flow_is_clear_of_its_headers_and_boxes() {
        let rows: Vec<Value> = (0..12)
            .map(|i| json!({"a":format!("v{i}"),"b":"all"}))
            .collect();
        let b = build(
            &json!({"name":"tall","title":"A finding","direction":"right",
            "stages":[{"key":"a"},{"key":"b"}],"rows":rows}),
        )
        .unwrap();
        let y = |o: &Value| o["y"].as_f64().unwrap();
        let title = b.ops.iter().find(|o| o["text"] == "A finding").unwrap();
        let top = b
            .ops
            .iter()
            .filter(|o| o["op"] == "add_shape")
            .map(y)
            .fold(f64::MAX, f64::min);
        let head = b
            .ops
            .iter()
            .filter(|o| o["op"] == "add_text" && o["text"] != "A finding")
            .map(y)
            .fold(f64::MAX, f64::min);
        // a line of text is about 1.2 of its size tall
        assert!(
            y(title) + 0.03 <= head && head + 0.016 <= top,
            "{} {head} {top}",
            y(title)
        );
        assert!(y(title) >= crate::edit::PAGE_Y.0, "{}", y(title));
    }

    #[test]
    fn crossing_count_and_auto_order() {
        // two stages, a perfect crossing: 0->1 and 1->0, weight 1 each: 1 crossing
        let pos = vec![vec![0, 1], vec![0, 1]];
        let pairs = vec![vec![(0, 1, 1.0), (1, 0, 1.0)]];
        assert_eq!(crossings(&pos, &pairs), 1.0);
        let pos2 = vec![vec![0, 1], vec![1, 0]];
        assert_eq!(crossings(&pos2, &pairs), 0.0);
        // auto order finds the uncrossed layout of rows that would cross when ordered by weight
        let mut rows = Vec::new();
        for _ in 0..5 {
            rows.push(json!({"a":"x","b":"q"}));
        }
        for _ in 0..4 {
            rows.push(json!({"a":"y","b":"p"}));
        }
        let b = build(&json!({"name":"o","stages":[{"key":"a"},{"key":"b"}],"rows":rows})).unwrap();
        assert_eq!(b.out["crossings"], 0.0);
    }

    #[test]
    fn order_warning_names_two_boxes() {
        let mut rows = Vec::new();
        for _ in 0..30 {
            rows.push(json!({"a":"x","b":"q"}));
            rows.push(json!({"a":"y","b":"p"}));
        }
        let b = build(&json!({"name":"o","stages":[{"key":"a","order":["x","y"]},
            {"key":"b","order":["p","q"]}],"rows":rows}))
        .unwrap();
        let w = b.out["checks"].to_string();
        assert!(w.contains("ribbon_order"), "{w}");
    }

    #[test]
    fn small_checks() {
        assert!(total_check(&[3.0, 3.0, 3.0]));
        assert!(!total_check(&[3.0, 3.5]));
        assert!(merge_check(0.002) && !merge_check(0.004));
        // 0.017 text on a chart 1.0 wide is under 8 pt
        let b = build(&call(150, json!({"mark":"lines"}))).unwrap();
        assert!(b.out["checks"].to_string().contains("print_text"));
    }

    #[test]
    fn redraw_deletes_lines_before_shapes() {
        let items = vec![
            crate::edit::Item {
                id: "s1".into(),
                json: json!({"sh":{"k":"rrect","g":["ribbon-t1"]}}).to_string(),
            },
            crate::edit::Item {
                id: "l1".into(),
                json: json!({"sh":{"k":"line","g":["ribbon-t1"]}}).to_string(),
            },
            crate::edit::Item {
                id: "z".into(),
                json: json!({"sh":{"k":"rrect","g":["other"]}}).to_string(),
            },
        ];
        let d = redraw_ops(&items, "ribbon-t1");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0]["ids"][0], "l1");
        assert_eq!(d[1]["ids"][0], "s1");
        assert!(is_ribbon_item(&json!({"sh":{"g":["ribbon-q"]}})));
    }

    #[test]
    fn right_direction_stays_on_the_page() {
        let b = build(&call(30, json!({"direction":"right"}))).unwrap();
        for o in b.ops.iter().filter(|o| o["op"] == "add_shape") {
            let (x, y) = (o["x"].as_f64().unwrap(), o["y"].as_f64().unwrap());
            assert!(
                (-1.0..=2.0).contains(&x) && (-0.5625..=1.125).contains(&y),
                "{x} {y}"
            );
        }
    }
}
