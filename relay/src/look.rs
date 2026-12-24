//! How things look, in the words an agent uses: shape kinds, a palette, sizes, and the style
//! object `wb_edit`, `wb_diagram` and `wb_import` accept. Everything here is pure: it turns
//! those words into the `c`, `w` and `sh` keys of an item (PROTOCOL.md), which the board then
//! checks like any other. Nothing here touches a room.

use serde_json::{json, Map, Value};

/// The default outline and text colour.
pub const INK: &str = "#1f2937";
/// The default outline width, board units.
pub const LINE_W: f64 = 0.003;

/// Named colours that read on the white board. `x` is the colour for outlines and text; the
/// `light-x` tint is for fills.
pub const PALETTE: &[(&str, &str)] = &[
    ("ink", INK),
    ("black", "#000000"),
    ("white", "#ffffff"),
    ("blue", "#2563eb"),
    ("green", "#16a34a"),
    ("amber", "#d97706"),
    ("red", "#dc2626"),
    ("purple", "#7c3aed"),
    ("teal", "#0d9488"),
    ("grey", "#6b7280"),
    ("light-blue", "#dbeafe"),
    ("light-green", "#dcfce7"),
    ("light-amber", "#fef3c7"),
    ("light-red", "#fee2e2"),
    ("light-purple", "#ede9fe"),
    ("light-teal", "#ccfbf1"),
    ("light-grey", "#f3f4f6"),
    // Okabe-Ito: eight colours that stay apart under colour blindness
    ("safe-black", "#000000"),
    ("safe-orange", "#e69f00"),
    ("safe-sky", "#56b4e9"),
    ("safe-green", "#009e73"),
    ("safe-yellow", "#f0e442"),
    ("safe-blue", "#0072b2"),
    ("safe-vermillion", "#d55e00"),
    ("safe-purple", "#cc79a7"),
    // and a quarter-strength tint of each, for fills
    ("light-safe-black", "#d9d9d9"),
    ("light-safe-orange", "#fae8bf"),
    ("light-safe-sky", "#d5ecf9"),
    ("light-safe-green", "#bfe7dc"),
    ("light-safe-yellow", "#fbf8c6"),
    ("light-safe-blue", "#bfdcec"),
    ("light-safe-vermillion", "#f5d7bf"),
    ("light-safe-purple", "#f2dde9"),
    // the darker step of a hue, for a line or text that is too faint: 4.5:1 on its own
    // tint, so also on white (A-281)
    ("dark-blue", "#235ee0"),
    ("dark-green", "#11803a"),
    ("dark-amber", "#a75b04"),
    ("dark-red", "#ca2222"),
    ("dark-purple", "#7c3aed"),
    ("dark-teal", "#0a7b71"),
    ("dark-grey", "#686f7d"),
    ("dark-safe-orange", "#8c6000"),
    ("dark-safe-sky", "#346e8f"),
    ("dark-safe-green", "#007052"),
    ("dark-safe-yellow", "#777120"),
    ("dark-safe-blue", "#006299"),
    ("dark-safe-vermillion", "#a04600"),
    ("dark-safe-purple", "#8b5272"),
];

/// The darker step of the hue `hex` names (`dark-x` for `x` or `light-x`), with its name. None
/// for a colour that has none: ink, black, white and any hex of its own.
pub fn darker(hex: &str) -> Option<(&'static str, &'static str)> {
    let name = PALETTE.iter().find(|p| p.1.eq_ignore_ascii_case(hex))?.0;
    let hue = name.strip_prefix("light-").unwrap_or(name);
    PALETTE
        .iter()
        .find(|p| p.0.strip_prefix("dark-") == Some(hue))
        .copied()
}

/// A colour by name (`blue`, `light-blue`, `blue-light`, `gray`) or `#rrggbb` / `#rgb`, as
/// `#rrggbb` in lower case.
pub fn colour(v: &Value, key: &str) -> Result<String, String> {
    let bad = || {
        format!(
            "{key}: a colour name ({}, or dark-<hue>) or #rrggbb",
            PALETTE
                .iter()
                .map(|p| p.0)
                .filter(|n| !n.starts_with("dark-"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let s = v.as_str().ok_or_else(bad)?.trim().to_ascii_lowercase();
    if let Some(h) = s.strip_prefix('#') {
        let ok = h.bytes().all(|b| b.is_ascii_hexdigit());
        return match (ok, h.len()) {
            (true, 6) => Ok(s),
            (true, 3) => Ok(format!(
                "#{}",
                h.chars().flat_map(|c| [c, c]).collect::<String>()
            )),
            _ => Err(bad()),
        };
    }
    let s = s.replace("gray", "grey").replace([' ', '_'], "-");
    let s = match s.strip_suffix("-light") {
        Some(base) => format!("light-{base}"),
        None => s,
    };
    let s = match s.strip_suffix("-dark") {
        Some(base) => format!("dark-{base}"),
        None => s,
    };
    PALETTE
        .iter()
        .find(|p| p.0 == s)
        .map(|p| p.1.to_string())
        .ok_or_else(bad)
}

/// The wire kind, and the corner radius a name implies, for a shape kind as an agent says it.
pub fn kind(name: &str) -> Option<(&'static str, Option<f64>)> {
    Some(match name {
        "rect" | "rectangle" | "box" => ("rect", None),
        "rrect" | "rounded" | "rounded_rect" | "rounded-rect" => ("rect", Some(0.25)),
        "ellipse" | "oval" | "circle" => ("ellipse", None),
        "tri" | "triangle" => ("tri", None),
        "cylinder" | "cyl" | "database" => ("cyl", None),
        "diamond" | "decision" => ("diamond", None),
        "hexagon" | "hex" => ("hex", None),
        "parallelogram" | "para" | "io" => ("para", None),
        "document" | "doc" => ("doc", None),
        "frame" => ("frame", None),
        _ => return None,
    })
}

/// What an agent calls a wire kind.
pub fn kind_name(wire: &str, rr: Option<f64>) -> &'static str {
    match (wire, rr) {
        ("rect", Some(r)) if r > 0.0 => "rrect",
        ("rect", _) => "rect",
        ("ellipse", _) => "ellipse",
        ("tri", _) => "tri",
        ("cyl", _) => "cylinder",
        ("diamond", _) => "diamond",
        ("hex", _) => "hexagon",
        ("para", _) => "parallelogram",
        ("doc", _) => "document",
        ("frame", _) => "frame",
        _ => "rect",
    }
}

/// The names of the shape kinds, for error messages.
pub const KINDS: &str =
    "rect, rrect, ellipse, tri, cylinder, diamond, hexagon, parallelogram, document, frame";

/// A font size: S, M, L, XL, or board units from 0.006 to 0.1.
pub fn font_size(v: &Value) -> Result<f64, String> {
    match v {
        Value::String(s) => match s.to_ascii_uppercase().as_str() {
            "XS" => Ok(0.011),
            "S" => Ok(0.014),
            "M" => Ok(0.018),
            "L" => Ok(0.026),
            "XL" => Ok(0.038),
            _ => Err("font_size: XS, S, M, L, XL or a number from 0.006 to 0.1".into()),
        },
        Value::Number(n) => n
            .as_f64()
            .filter(|x| (0.006..=0.1).contains(x))
            .ok_or_else(|| "font_size: a number from 0.006 to 0.1".to_string()),
        _ => Err("font_size: XS, S, M, L, XL or a number from 0.006 to 0.1".into()),
    }
}

/// What an agent calls a font size, for `wb_read`.
pub fn size_name(fs: f64) -> Value {
    for (n, x) in [
        ("XS", 0.011),
        ("S", 0.014),
        ("M", 0.018),
        ("L", 0.026),
        ("XL", 0.038),
    ] {
        if (fs - x).abs() < 1e-9 {
            return json!(n);
        }
    }
    json!(fs)
}

const WIDTH_WORDS: &str = "stroke_width: thin, normal, thick, heavy or a number from 0.0005 \
     to 0.05 in page units (normal is 0.003)";

/// An outline width: thin, normal, thick, heavy, or board units from 0.0005 to 0.05.
pub fn stroke_width(v: &Value) -> Result<f64, String> {
    match v {
        Value::String(s) => match s.as_str() {
            "thin" => Ok(0.0015),
            "normal" => Ok(LINE_W),
            "thick" => Ok(0.006),
            "heavy" => Ok(0.01),
            _ => Err(WIDTH_WORDS.into()),
        },
        Value::Number(n) => n
            .as_f64()
            .filter(|x| (0.0005..=0.05).contains(x))
            .ok_or_else(|| WIDTH_WORDS.to_string()),
        _ => Err(WIDTH_WORDS.into()),
    }
}

/// The style keys of an op, and of a `style` object.
pub const STYLE_KEYS: &[&str] = &[
    "fill",
    "stroke",
    "stroke_width",
    "dash",
    "text_color",
    "font_size",
    "bold",
    "italic",
    "align",
    "radius",
    "opacity",
    "route",
    "avoid",
    "return",
    "label_max_width",
    "label_dx",
    "label_dy",
    "label_t",
    "label_x",
    "label_y",
    "shadow",
    "wrap",
    "gradient",
];

/// The style an op asks for: its `style` object with the style keys written on the op itself
/// laid over it. An unknown key inside `style` is an error (a typo must not pass silently).
pub fn requested(o: &Value) -> Result<Map<String, Value>, String> {
    let mut m = Map::new();
    match o.get("style") {
        None | Some(Value::Null) => {}
        Some(Value::Object(s)) => {
            if let Some(e) = unknown_style_keys(s) {
                return Err(e);
            }
            for (k, v) in s {
                m.insert(k.clone(), v.clone());
            }
        }
        Some(_) => return Err("style: give an object".into()),
    }
    if let Some(ob) = o.as_object() {
        for k in STYLE_KEYS {
            if let Some(v) = ob.get(*k) {
                m.insert((*k).to_string(), v.clone());
            }
        }
    }
    Ok(m)
}

/// The refusal for the keys of a `style` object that are not style keys, all of them at once.
fn unknown_style_keys(s: &Map<String, Value>) -> Option<String> {
    let bad: Vec<String> = s
        .keys()
        .filter(|k| !STYLE_KEYS.contains(&k.as_str()))
        .map(|k| format!("style.{k}"))
        .collect();
    let what = match bad.len() {
        0 => return None,
        1 => "not a style key",
        _ => "not style keys",
    };
    Some(format!(
        "{}: {what}; use {}",
        bad.join(", "),
        STYLE_KEYS.join(", ")
    ))
}

/// Every style fault of an op, not only the first: the unknown keys of `style`, `emphasis`,
/// and each value that does not parse. [`apply`] stops at its first, which made an agent
/// learn them one refusal at a time.
pub fn style_errors(o: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut o = o.clone();
    if let Some(Value::Object(s)) = o.get_mut("style") {
        if let Some(e) = unknown_style_keys(s) {
            out.push(e);
            s.retain(|k, _| STYLE_KEYS.contains(&k.as_str()));
        }
    }
    if let Err(e) = emphasise(&o, &mut Map::new()) {
        out.push(e);
    }
    let st = match requested(&o) {
        Ok(st) => st,
        Err(e) => {
            out.push(e);
            return out;
        }
    };
    for (key, val) in &st {
        if key == "route" {
            if !matches!(
                val.as_str(),
                Some("straight" | "elbow" | "curve" | "lazy" | "smooth")
            ) {
                out.push("route: straight, elbow, curve, lazy or smooth".into());
            }
            continue;
        }
        // try the value on an item of a kind that takes the key
        let line = key == "avoid" || key == "return" || key.starts_with("label_");
        let k = if line { "line" } else { "rect" };
        let mut v = json!({"c":INK,"w":LINE_W,"pts":[0.0,0.0,0.5,0.1,0.1,0.5],"sh":{"k":k}});
        let one = std::iter::once((key.clone(), val.clone())).collect();
        if let Err(e) = apply(&mut v, &one) {
            out.push(e);
        }
    }
    out
}

/// `emphasis: true` on a node or edge marks the main path by colour, never by width (a heavy
/// line is a class of its own in a legend): an accent stroke, and on a node a light fill of it.
/// A `stroke` or `fill` of its own wins.
pub fn emphasise(o: &Value, st: &mut Map<String, Value>) -> Result<(), String> {
    match o.get("emphasis") {
        None | Some(Value::Null) => {}
        Some(v) if truth(v, "emphasis")? => {
            st.entry("stroke").or_insert_with(|| json!("safe-blue"));
        }
        Some(_) => {}
    }
    Ok(())
}

/// A stored box with wrapped text made tall enough for it (never wider).
pub fn grow_wrapped(v: &mut Value) {
    let Some(mut it) = wb_page::proto::Item::from_value(v) else {
        return;
    };
    if wb_page::shape::grow_wrapped(&mut it) {
        v["pts"] = json!(it.pts);
    }
}

/// Where side `side` of a shape of wire kind `kind` meets its box `b` (x0, y0, x1, y1), at the
/// middle of the side: the page's own anchor, so an arrow stored here lands where the page
/// draws it. A kind the page does not know gets the middle of the box side.
pub fn anchor(kind: &str, b: (f64, f64, f64, f64), side: u8) -> (f64, f64) {
    anchor_t(kind, b, side, 0.5)
}

/// The point at fraction `t` along a shape's side (0.5 is the middle).
pub fn anchor_t(kind: &str, b: (f64, f64, f64, f64), side: u8, t: f64) -> (f64, f64) {
    use wb_page::shape::{anchor_point, BoxKind};
    let bb = [b.0, b.1, b.2, b.3];
    anchor_point(
        BoxKind::from_key(kind).unwrap_or(BoxKind::Rect),
        &bb,
        side,
        t,
    )
}

/// One arrow end for [`spread`]: the shape, the side, the coordinate of the arrow's other end
/// across that side, and the `t` the end was pinned at (`None`: free).
pub type SpreadEnd = (String, u8, f64, Option<f64>);

/// Where along its side each arrow end meets a shape. Ends alone on a side stay in the middle;
/// several on one side are spread at 1/(n+1), 2/(n+1) ... in the order that keeps them from
/// crossing. A pinned end keeps its `t` and takes the slot nearest it; the free ends take the rest
/// (as the page's own planner, `wb_page::lanes`, does).
pub fn spread(ends: &[SpreadEnd]) -> Vec<f64> {
    let mut t: Vec<f64> = ends.iter().map(|e| e.3.unwrap_or(0.5)).collect();
    let mut done = vec![false; ends.len()];
    for i in 0..ends.len() {
        if done[i] {
            continue;
        }
        let g: Vec<usize> = (0..ends.len())
            .filter(|&j| ends[j].0 == ends[i].0 && ends[j].1 == ends[i].1)
            .collect();
        for &j in &g {
            done[j] = true;
        }
        if g.len() < 2 {
            continue;
        }
        let n = g.len() as f64 + 1.0;
        let mut slots: Vec<f64> = (1..=g.len()).map(|k| k as f64 / n).collect();
        for &j in g.iter().filter(|&&j| ends[j].3.is_some()) {
            let at = t[j];
            if let Some(k) = slots
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1 - at).abs().total_cmp(&(b.1 - at).abs()))
                .map(|x| x.0)
            {
                slots.remove(k);
            }
        }
        let mut free: Vec<usize> = g.iter().copied().filter(|&j| ends[j].3.is_none()).collect();
        free.sort_by(|&a, &b| ends[a].2.total_cmp(&ends[b].2).then(a.cmp(&b)));
        // sides 2 and 3 run against the axes
        if matches!(ends[i].1 % 4, 2 | 3) {
            free.reverse();
        }
        for (&j, slot) in free.iter().zip(slots) {
            t[j] = slot;
        }
    }
    t
}

/// The coordinate that orders arrow ends along `side`: x for top and bottom, else y.
pub fn along_side(side: u8, p: (f64, f64)) -> f64 {
    if horizontal("rect", side) {
        p.1
    } else {
        p.0
    }
}

/// How many sides a shape of wire kind `kind` offers.
pub fn sides(kind: &str) -> u8 {
    if kind == "tri" {
        3
    } else {
        4
    }
}

/// The bends of an elbow route from `a` to `b` (empty when they are level).
pub fn elbow(a: (f64, f64), b: (f64, f64)) -> Vec<(f64, f64)> {
    wb_page::shape::elbow(&[a.0, a.1, b.0, b.1])
}

/// Whether the side `s` of a shape of kind `k` faces left or right (the line meets it going
/// across), as opposed to up or down. A triangle's sides run right edge, base, left edge.
pub fn horizontal(k: &str, s: u8) -> bool {
    if k == "tri" {
        s != 1
    } else {
        s == 1 || s == 3
    }
}

/// The bends of an elbow route that leaves `a` and enters `b` square to the sides they sit
/// on: `ha` and `hb` say whether each side faces across (true) or up/down. Across and across,
/// or up/down and up/down, take two bends (a Z); mixed take one (an L). The last piece always
/// meets the entered side at a right angle. Empty when the ends are level.
pub fn elbow_sides(a: (f64, f64), ha: bool, b: (f64, f64), hb: bool) -> Vec<(f64, f64)> {
    let r = |v: f64| (v * 1e4).round() / 1e4;
    let (dx, dy) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
    match (ha, hb) {
        (true, true) if dy >= 1e-4 => {
            let mx = r((a.0 + b.0) / 2.0);
            vec![(mx, r(a.1)), (mx, r(b.1))]
        }
        (false, false) if dx >= 1e-4 => {
            let my = r((a.1 + b.1) / 2.0);
            vec![(r(a.0), my), (r(b.0), my)]
        }
        (true, false) if dx >= 1e-4 && dy >= 1e-4 => vec![(r(b.0), r(a.1))],
        (false, true) if dx >= 1e-4 && dy >= 1e-4 => vec![(r(a.0), r(b.1))],
        _ => vec![],
    }
}

/// Whether `bends` are what [`elbow_sides`] writes for these ends, to the page's tolerance.
pub fn is_auto_sides(
    a: (f64, f64),
    ha: bool,
    b: (f64, f64),
    hb: bool,
    bends: &[(f64, f64)],
) -> bool {
    let e = elbow_sides(a, ha, b, hb);
    !bends.is_empty()
        && e.len() == bends.len()
        && e.iter()
            .zip(bends)
            .all(|(x, y)| (x.0 - y.0).hypot(x.1 - y.1) <= wb_page::shape::AUTO_TOL)
}

/// Route an arrow: `elbow` writes bends for its ends (square to the sides it is attached to
/// when `sides` gives whether the exit and entry sides face across; the page's rule otherwise),
/// `straight` takes them away. `v` is the stored form (`pts` and `sh`).
pub fn route(v: &mut Value, how: &str, sides: Option<(bool, bool)>) -> Result<(), String> {
    let p: Vec<f64> = v["pts"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if v.pointer("/sh/k").and_then(Value::as_str) != Some("line") || p.len() < 6 {
        return Ok(());
    }
    let Some(sh) = v["sh"].as_object_mut() else {
        return Ok(());
    };
    match how {
        "straight" => {
            sh.remove("w");
        }
        "elbow" => {
            let e = match sides {
                Some((ha, hb)) => elbow_sides((p[0], p[1]), ha, (p[3], p[4]), hb),
                None => elbow((p[0], p[1]), (p[3], p[4])),
            };
            if e.is_empty() {
                sh.remove("w");
            } else {
                sh.insert(
                    "w".into(),
                    json!(e.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>()),
                );
            }
        }
        _ => return Err("route: straight or elbow".into()),
    }
    Ok(())
}

fn truth(v: &Value, key: &str) -> Result<bool, String> {
    v.as_bool().ok_or_else(|| format!("{key}: true or false"))
}

fn unit(v: &Value, key: &str, lo: f64, hi: f64) -> Result<f64, String> {
    v.as_f64()
        .filter(|x| x.is_finite() && (lo..=hi).contains(x))
        .ok_or_else(|| format!("{key}: a number from {lo} to {hi}"))
}

fn sh_of(v: &mut Value) -> &mut Map<String, Value> {
    if !v["sh"].is_object() {
        v["sh"] = json!({});
    }
    v["sh"].as_object_mut().expect("just made an object")
}

fn set_or_clear(sh: &mut Map<String, Value>, key: &str, v: Option<Value>) {
    match v {
        Some(v) => {
            sh.insert(key.to_string(), v);
        }
        None => {
            sh.remove(key);
        }
    }
}

/// Lay a style over an item (`c`, `w` and `sh` of its stored form). Keys that do not apply to
/// the item (a fill on an arrow, a radius on anything but a box) are skipped, so one style can
/// go to a mixed selection. `route` is not here: it needs geometry, and `edit` does it.
pub fn apply(v: &mut Value, st: &Map<String, Value>) -> Result<(), String> {
    let k = v
        .pointer("/sh/k")
        .and_then(Value::as_str)
        .unwrap_or(if v.get("txt").is_some() {
            "text"
        } else {
            "ink"
        })
        .to_string();
    let boxy = crate::room::is_box_kind(&k);
    let line = k == "line";
    let text = k == "text";
    for (key, val) in st {
        let clear = val.is_null();
        match key.as_str() {
            "stroke" => {
                v["c"] = json!(colour(val, key)?);
            }
            "stroke_width" if !text => {
                v["w"] = json!(stroke_width(val)?);
            }
            "dash" if boxy || line => {
                let d = match val.as_str() {
                    Some("solid") => None,
                    Some("dashed" | "dash") => Some(json!("dash")),
                    Some("dotted" | "dot") => Some(json!("dot")),
                    _ => return Err("dash: solid, dashed or dotted".into()),
                };
                set_or_clear(sh_of(v), "d", d);
            }
            "fill" if boxy => {
                let none = clear || matches!(val.as_str(), Some("none" | "transparent"));
                let c = if none {
                    None
                } else {
                    Some(json!(colour(val, key)?))
                };
                set_or_clear(sh_of(v), "fc", c);
                set_or_clear(sh_of(v), "gr", None);
            }
            "gradient" if boxy => {
                if clear || val == &json!(false) || val == &json!("none") {
                    set_or_clear(sh_of(v), "gr", None);
                } else {
                    let o = val
                        .as_object()
                        .ok_or("gradient: give {from, to, angle?, hardness?} or false")?;
                    if let Some(k) = o
                        .keys()
                        .find(|k| !matches!(k.as_str(), "from" | "to" | "angle" | "hardness"))
                    {
                        return Err(format!("gradient.{k}: use from, to, angle, hardness"));
                    }
                    let col = |k: &str| -> Result<String, String> {
                        colour(o.get(k).ok_or(format!("gradient.{k}: needed"))?, k)
                    };
                    let (f, t) = (col("from")?, col("to")?);
                    let a = match o.get("angle") {
                        None => 180.0,
                        Some(x) => x
                            .as_f64()
                            .filter(|x| x.is_finite())
                            .ok_or("gradient.angle: degrees clockwise from 12 o'clock")?
                            .rem_euclid(360.0),
                    };
                    let h = match o.get("hardness") {
                        None => 0.0,
                        Some(_) => unit(&o["hardness"], "gradient.hardness", 0.0, 1.0)?,
                    };
                    let ch = |c: &str, i: usize| u32::from_str_radix(&c[i..i + 2], 16).unwrap_or(0);
                    let mid = format!(
                        "#{:02x}{:02x}{:02x}",
                        (ch(&f, 1) + ch(&t, 1)).div_ceil(2),
                        (ch(&f, 3) + ch(&t, 3)).div_ceil(2),
                        (ch(&f, 5) + ch(&t, 5)).div_ceil(2)
                    );
                    set_or_clear(
                        sh_of(v),
                        "gr",
                        Some(json!({"f": f, "t": t, "a": a, "h": h})),
                    );
                    set_or_clear(sh_of(v), "fc", Some(json!(mid)));
                }
            }
            "text_color" if text => {
                v["c"] = json!(colour(val, key)?);
            }
            "text_color" if boxy || line => {
                let c = if clear {
                    None
                } else {
                    Some(json!(colour(val, key)?))
                };
                set_or_clear(sh_of(v), "tc", c);
            }
            "font_size" if text => {
                v["w"] = json!(font_size(val)?);
            }
            "font_size" if boxy || line => {
                let f = if clear || val == "auto" {
                    None
                } else {
                    Some(json!(font_size(val)?))
                };
                set_or_clear(sh_of(v), "fs", f);
            }
            "bold" | "italic" if text || boxy || line => {
                let name = match (key.as_str(), text) {
                    ("bold", true) => "b",
                    ("italic", true) => "i",
                    ("bold", false) => "tb",
                    _ => "ti",
                };
                let on = truth(val, key)?;
                if text || on {
                    set_or_clear(sh_of(v), name, on.then(|| json!(true)));
                } else {
                    set_or_clear(sh_of(v), name, None);
                }
            }
            "align" if boxy || line => {
                let a = match val.as_str() {
                    Some("left") => "l",
                    Some("center" | "centre") => "c",
                    Some("right") => "r",
                    _ => return Err("align: left, center or right".into()),
                };
                set_or_clear(sh_of(v), "ta", Some(json!(a)));
            }
            "avoid" if line => {
                let on = truth(val, key)?;
                set_or_clear(sh_of(v), "av", (!on).then(|| json!(false)));
            }
            "return" if line => {
                // a deliberate return path: the flow lint leaves it be
                let on = truth(val, key)?;
                set_or_clear(sh_of(v), "rtn", on.then(|| json!(true)));
            }
            "label_max_width" if line => {
                // how wide an arrow's label may grow before it wraps, a share of the board
                // width (0.05 to 3); null goes back to the page's own rule
                let lw = if clear {
                    None
                } else {
                    Some(json!(unit(val, key, 0.05, 3.0)?))
                };
                set_or_clear(sh_of(v), "lw", lw);
            }
            "label_dx" | "label_dy" | "label_t" | "label_x" | "label_y" if line => {
                // a hand placement of an arrow's label: a nudge from where the line puts it
                // (a share of the board width, -1.5 to 1.5) and where along the route it starts
                // (0 to 1); null puts it back to the placer's own choice
                let (wire, lo, hi) = match key.as_str() {
                    "label_dx" => ("lx", -1.5, 1.5),
                    "label_dy" => ("ly", -1.5, 1.5),
                    "label_x" => ("ax", -1.0, 2.0),
                    "label_y" => ("ay", -0.5625, 1.125),
                    _ => ("lt", 0.0, 1.0),
                };
                let x = if clear {
                    None
                } else {
                    Some(json!(unit(val, key, lo, hi)?))
                };
                set_or_clear(sh_of(v), wire, x);
            }
            "shadow" if boxy => {
                let on = truth(val, key)?;
                set_or_clear(sh_of(v), "sd", on.then(|| json!(true)));
            }
            "wrap" if boxy => {
                let on = truth(val, key)?;
                set_or_clear(sh_of(v), "wr", on.then(|| json!(true)));
            }
            "radius" if boxy => {
                let r = unit(val, key, 0.0, 0.5)?;
                set_or_clear(sh_of(v), "rr", (r > 0.0).then(|| json!(r)));
            }
            "opacity" if boxy || line => {
                let o = unit(val, key, 0.05, 1.0)?;
                set_or_clear(sh_of(v), "o", (o < 1.0).then(|| json!(o)));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Auto-contrast text: after a style that set a fill or an opacity, store the label colour
/// that reads on the result as the item's `tc`. Evaluated once, here, like any text colour; a
/// `text_color` in the same style wins, and one set later wins until the next fill change.
/// No fill clears the stored colour, as the label then sits on the plain board. An arrow's
/// label is written in ink: after a `stroke` of another colour, `tc` is ink, so that the stroke
/// colours the line and the words stay easy to read.
pub fn contrast(v: &mut Value, st: &Map<String, Value>) {
    if st.contains_key("text_color") {
        return;
    }
    let k = v.pointer("/sh/k").and_then(Value::as_str).unwrap_or("");
    if k == "line" {
        if st.contains_key("stroke") {
            let c = v
                .get("c")
                .and_then(Value::as_str)
                .unwrap_or(INK)
                .to_string();
            let tc = (c != INK).then(|| json!(INK));
            set_or_clear(sh_of(v), "tc", tc);
        }
        return;
    }
    if !(st.contains_key("fill") || st.contains_key("opacity") || st.contains_key("gradient")) {
        return;
    }
    if !crate::room::is_box_kind(k) {
        return;
    }
    let fill = v
        .pointer("/sh/fc")
        .and_then(Value::as_str)
        .map(String::from);
    let o = v.pointer("/sh/o").and_then(Value::as_f64).unwrap_or(1.0);
    let tc = fill
        .and_then(|f| wb_page::colour::label_colour(&f, o))
        .map(|(c, _)| json!(c));
    set_or_clear(sh_of(v), "tc", tc);
}

/// The style of a stored item in an agent's words, for `wb_read`: only what is set.
pub fn describe(k: &str, c: &str, w: f64, sh: Option<&Value>) -> Value {
    let mut m = Map::new();
    if k == "text" {
        if c != INK {
            m.insert("text_color".into(), json!(c));
        }
        if (w - 0.02).abs() > 1e-9 {
            m.insert("font_size".into(), size_name(w));
        }
        for (key, name) in [("b", "bold"), ("i", "italic")] {
            if sh.and_then(|s| s.get(key)) == Some(&json!(true)) {
                m.insert(name.into(), json!(true));
            }
        }
        return Value::Object(m);
    }
    if k == "ink" {
        return Value::Object(m);
    }
    if c != INK {
        m.insert("stroke".into(), json!(c));
    }
    if (w - LINE_W).abs() > 1e-9 {
        m.insert("stroke_width".into(), json!(w));
    }
    if let Some(s) = sh {
        let get = |key: &str| s.get(key);
        if let Some(x) = get("fc") {
            m.insert("fill".into(), x.clone());
        }
        match get("d").and_then(Value::as_str) {
            Some("dash") => m.insert("dash".into(), json!("dashed")),
            Some("dot") => m.insert("dash".into(), json!("dotted")),
            _ => None,
        };
        if let Some(x) = get("tc") {
            m.insert("text_color".into(), x.clone());
        }
        if let Some(x) = get("fs").and_then(Value::as_f64) {
            m.insert("font_size".into(), size_name(x));
        }
        let (b, i) = if k == "text" {
            ("b", "i")
        } else {
            ("tb", "ti")
        };
        if get(b) == Some(&json!(true)) {
            m.insert("bold".into(), json!(true));
        }
        if get(i) == Some(&json!(true)) {
            m.insert("italic".into(), json!(true));
        }
        match get("ta").and_then(Value::as_str) {
            Some("l") => m.insert("align".into(), json!("left")),
            Some("r") => m.insert("align".into(), json!("right")),
            _ => None,
        };
        if let Some(x) = get("rr") {
            m.insert("radius".into(), x.clone());
        }
        if let Some(x) = get("o") {
            m.insert("opacity".into(), x.clone());
        }
        if let Some(x) = get("lw") {
            m.insert("label_max_width".into(), x.clone());
        }
        for (wire, said) in [
            ("lx", "label_dx"),
            ("ly", "label_dy"),
            ("lt", "label_t"),
            ("ax", "label_x"),
            ("ay", "label_y"),
        ] {
            if let Some(x) = get(wire) {
                m.insert(said.into(), x.clone());
            }
        }
        if let Some(g) = get("gr").and_then(Value::as_object) {
            m.insert(
                "gradient".into(),
                json!({"from": g.get("f"), "to": g.get("t"), "angle": g.get("a"), "hardness": g.get("h")}),
            );
        }
        if get("sd") == Some(&json!(true)) {
            m.insert("shadow".into(), json!(true));
        }
        if get("wr") == Some(&json!(true)) {
            m.insert("wrap".into(), json!(true));
        }
    }
    Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_by_name_tint_and_hex() {
        assert_eq!(colour(&json!("blue"), "c").unwrap(), "#2563eb");
        assert_eq!(colour(&json!("light-blue"), "c").unwrap(), "#dbeafe");
        assert_eq!(colour(&json!("Blue-Light"), "c").unwrap(), "#dbeafe");
        assert_eq!(colour(&json!("gray"), "c").unwrap(), "#6b7280");
        // the light safe tints are names of their own, not the light of a plain colour
        assert_eq!(colour(&json!("light-safe-orange"), "c").unwrap(), "#fae8bf");
        assert_eq!(colour(&json!("#ABC"), "c").unwrap(), "#aabbcc");
        assert_eq!(colour(&json!("#12ab34"), "c").unwrap(), "#12ab34");
        for bad in [json!("mauve"), json!("#12"), json!("#12345g"), json!(3)] {
            assert!(colour(&bad, "fill").is_err(), "{bad}");
        }
    }

    #[test]
    fn every_palette_colour_is_a_valid_board_colour() {
        for (n, c) in PALETTE {
            assert!(crate::keys::valid_color(c), "{n}");
        }
    }

    #[test]
    fn every_darker_step_reads_on_its_own_tint() {
        let lum = |hex: &str| {
            let c = |i: usize| {
                let v = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * c(1) + 0.7152 * c(3) + 0.0722 * c(5)
        };
        for (name, hex) in PALETTE {
            let Some(hue) = name.strip_prefix("dark-") else {
                continue;
            };
            let tint = format!("light-{hue}");
            let back = PALETTE
                .iter()
                .find(|p| p.0 == tint)
                .map_or("#ffffff", |p| p.1);
            let ratio = (lum(back) + 0.05) / (lum(hex) + 0.05);
            assert!(ratio >= 4.5, "{name} on {tint}: {ratio:.2}");
        }
        let step = |n: &str| darker(&colour(&json!(n), "fill").unwrap()).map(|s| s.0);
        assert_eq!(step("light-safe-orange"), Some("dark-safe-orange"));
        assert_eq!(step("blue"), Some("dark-blue"));
        assert_eq!(step("ink"), None);
        assert_eq!(colour(&json!("blue-dark"), "fill").unwrap(), "#235ee0");
    }

    #[test]
    fn every_palette_fill_gets_a_label_colour_that_reads() {
        for (name, hex) in PALETTE {
            for o in [1.0, 0.5, 0.2] {
                let (c, r) = wb_page::colour::label_colour(hex, o).unwrap();
                assert!(r >= 4.5, "{name} at {o}: {c} only {r:.2}");
            }
            let mut v = json!({"c":INK,"w":LINE_W,"sh":{"k":"rect","n":"a","f":false}});
            let st = requested(&json!({"fill":name})).unwrap();
            apply(&mut v, &st).unwrap();
            contrast(&mut v, &st);
            assert!(v["sh"]["tc"].is_string(), "{name}");
        }
        // dark text on light, light on dark, an explicit colour wins, no fill clears
        let tone = |f: &str, o: f64| {
            u8::from_str_radix(&wb_page::colour::label_colour(f, o).unwrap().0[1..3], 16).unwrap()
        };
        assert!(tone("#dbeafe", 1.0) <= 24);
        assert!(tone("#1f2937", 1.0) >= 232);
        let mut v = json!({"c":INK,"w":LINE_W,"sh":{"k":"rect","n":"a","f":false}});
        let st = requested(&json!({"fill":"blue","text_color":"red"})).unwrap();
        apply(&mut v, &st).unwrap();
        contrast(&mut v, &st);
        assert_eq!(v["sh"]["tc"], "#dc2626");
        let st = requested(&json!({"fill":"none"})).unwrap();
        apply(&mut v, &st).unwrap();
        contrast(&mut v, &st);
        assert!(v["sh"].get("tc").is_none());
        // a faint dark fill reads as light: the opacity counts
        assert!(tone("#1f2937", 0.1) <= 24);
    }

    #[test]
    fn a_gradient_sets_its_middle_as_the_fill_reads_back_and_a_flat_fill_clears_it() {
        let mut v = json!({"c":INK,"w":LINE_W,"sh":{"k":"rect","n":"a","f":false}});
        let st = requested(
            &json!({"gradient":{"from":"#000000","to":"#ffffff","angle":90,"hardness":0.5}}),
        )
        .unwrap();
        apply(&mut v, &st).unwrap();
        contrast(&mut v, &st);
        assert_eq!(
            v["sh"]["gr"],
            json!({"f":"#000000","t":"#ffffff","a":90.0,"h":0.5})
        );
        assert_eq!(v["sh"]["fc"], "#808080");
        assert!(v["sh"].get("tc").is_some(), "a label colour was worked out");
        let d = describe("rect", INK, LINE_W, v.get("sh"));
        assert_eq!(d["gradient"]["angle"], 90.0);
        assert_eq!(d["gradient"]["from"], "#000000");
        let bad = requested(&json!({"gradient":{"from":"red"}})).unwrap();
        assert!(apply(&mut v.clone(), &bad).is_err(), "to is needed");
        apply(&mut v, &requested(&json!({"fill":"blue"})).unwrap()).unwrap();
        assert!(v["sh"].get("gr").is_none());
    }

    #[test]
    fn a_shadow_is_a_boxs_own_and_reads_back() {
        let mut v = json!({"c":INK,"w":LINE_W,"sh":{"k":"rect","n":"a","f":false}});
        apply(&mut v, &requested(&json!({"shadow":true})).unwrap()).unwrap();
        assert_eq!(v["sh"]["sd"], true);
        assert_eq!(describe("rect", INK, LINE_W, v.get("sh"))["shadow"], true);
        apply(&mut v, &requested(&json!({"shadow":false})).unwrap()).unwrap();
        assert!(v["sh"].get("sd").is_none());
        let mut ln = json!({"c":INK,"w":LINE_W,"sh":{"k":"line","h":"end"}});
        apply(&mut ln, &requested(&json!({"shadow":true})).unwrap()).unwrap();
        assert!(ln["sh"].get("sd").is_none());
    }

    #[test]
    fn a_style_lays_over_a_shape_and_an_unknown_key_is_refused() {
        let o = json!({"op":"set_style","style":{"fill":"light-green","dash":"dashed","bold":true},
            "stroke":"red","font_size":"L","radius":0.3,"opacity":0.5});
        let st = requested(&o).unwrap();
        let mut v = json!({"c":INK,"w":LINE_W,"sh":{"k":"rect","n":"a","f":false}});
        apply(&mut v, &st).unwrap();
        assert_eq!(v["c"], "#dc2626");
        assert_eq!(v["sh"]["fc"], "#dcfce7");
        assert_eq!(v["sh"]["d"], "dash");
        assert_eq!(v["sh"]["tb"], true);
        assert_eq!(v["sh"]["fs"], 0.026);
        assert_eq!(v["sh"]["rr"], 0.3);
        assert_eq!(v["sh"]["o"], 0.5);
        // fill none clears it; an arrow skips what is a box's
        let mut v2 = v.clone();
        apply(
            &mut v2,
            &requested(&json!({"fill":"none","bold":false})).unwrap(),
        )
        .unwrap();
        assert!(v2["sh"].get("fc").is_none() && v2["sh"].get("tb").is_none());
        let mut ln = json!({"c":INK,"w":LINE_W,"sh":{"k":"line","h":"end"}});
        apply(&mut ln, &st).unwrap();
        assert!(ln["sh"].get("fc").is_none() && ln["sh"].get("rr").is_none());
        assert_eq!(ln["sh"]["d"], "dash");
        assert!(requested(&json!({"style":{"colour":"red"}})).is_err());
    }

    #[test]
    fn describe_reads_back_what_was_set() {
        let sh = json!({"k":"rect","n":"a","f":false,"fc":"#dcfce7","d":"dash","fs":0.026,"tb":true,"rr":0.3});
        let d = describe("rect", "#dc2626", 0.006, Some(&sh));
        assert_eq!(d["stroke"], "#dc2626");
        assert_eq!(d["fill"], "#dcfce7");
        assert_eq!(d["dash"], "dashed");
        assert_eq!(d["font_size"], "L");
        assert_eq!(d["bold"], true);
        assert_eq!(
            describe("rect", INK, LINE_W, Some(&json!({"k":"rect"}))),
            json!({})
        );
    }
}

#[cfg(test)]
mod spread_tests {
    use super::*;

    fn end(side: u8, far: f64, pin: Option<f64>) -> SpreadEnd {
        ("a".to_string(), side, far, pin)
    }

    #[test]
    fn free_ends_spread_in_the_order_of_their_far_ends_and_a_lone_end_stays_in_the_middle() {
        let t = spread(&[end(1, 0.9, None), end(1, 0.1, None), end(1, 0.5, None)]);
        assert_eq!(t, vec![0.75, 0.25, 0.5]);
        assert_eq!(spread(&[end(1, 0.3, None)]), vec![0.5]);
        // sides 2 and 3 run the other way
        let t = spread(&[end(2, 0.9, None), end(2, 0.1, None)]);
        assert!(t[0] < t[1], "{t:?}");
    }

    #[test]
    fn a_pinned_end_keeps_its_t_and_the_others_take_the_free_slots() {
        // three ends on one side: slots 0.25, 0.5, 0.75; the pin at 0.26 takes 0.25
        let t = spread(&[
            end(1, 0.1, None),
            end(1, 0.2, Some(0.26)),
            end(1, 0.3, None),
        ]);
        assert_eq!(t[1], 0.26);
        assert_eq!((t[0], t[2]), (0.5, 0.75));
    }
}
