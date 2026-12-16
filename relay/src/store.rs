//! A-265: a board as one JSON document (`boards/<name>.wb.json` in a local store).
//! The format is this project's own; `to_json` is canonical, so the same board always
//! gives the same text and a reload can be compared byte for byte.

use crate::db::{Loaded, StrokeRow};
use serde_json::{json, Value};

pub const FORMAT: &str = "wb-board/1";
/// A document larger than this is refused on load.
pub const MAX_DOC: usize = 64 << 20;
/// Limits on one stroke's fields and on the whole board; a document past them is refused.
const MAX_SHEET: u32 = 1 << 30;
const MAX_LAYER_N: u32 = 1 << 20;
const MAX_PTS: usize = 1 << 20;
const MAX_TXT: usize = 1 << 16;
const MAX_LAYERS: usize = 4096;
const MAX_STROKES: usize = 1_000_000;
const MAX_SEQ: u64 = 1 << 53;
const MAX_WIDTH: f64 = 1000.0;

fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// `pts` is written into a frame as it stands, so it must be one JSON array of finite numbers.
fn pts_ok(p: &str) -> bool {
    p.len() <= MAX_PTS
        && matches!(serde_json::from_str::<Value>(p), Ok(Value::Array(a))
            if a.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)))
}

/// `sh` is written into a frame as it stands, so it must be one JSON object.
fn sh_ok(p: &str) -> bool {
    p.len() <= MAX_TXT && matches!(serde_json::from_str::<Value>(p), Ok(Value::Object(_)))
}

/// The board as a JSON value: layers by number, strokes in `seq` order.
pub fn to_json(l: &Loaded) -> Value {
    let mut layers: Vec<_> = l.layers.iter().collect();
    layers.sort_by_key(|x| x.0);
    let mut strokes: Vec<&StrokeRow> = l.strokes.iter().collect();
    strokes.sort_by_key(|r| r.seq);
    let mut doc = json!({
        "format": FORMAT,
        "layers": layers.iter().map(|(n, who, color)| json!({"n": n, "who": hex(who), "color": color})).collect::<Vec<_>>(),
        "strokes": strokes.iter().map(|r| json!({
            "seq": r.seq, "id": r.id, "layer": r.layer, "color": r.color, "width": r.width,
            "pts": r.pts, "txt": r.txt, "sh": r.sh, "state": r.state, "sheet": r.sheet,
        })).collect::<Vec<_>>(),
    });
    // each live arrow's resolved ends, for anything that reads the file without the page's
    // router; written only when there are arrows, and ignored on load (the strokes hold it all)
    let arrows: Vec<Value> = strokes
        .iter()
        .filter(|r| r.state == 0)
        .filter_map(|r| arrow_ends(r))
        .collect();
    if !arrows.is_empty() {
        doc["arrows"] = Value::Array(arrows);
    }
    // board settings are written only when there are some, so an old file reads back unchanged
    if !l.settings.is_empty() {
        doc["settings"] = l
            .settings
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    doc
}

/// One arrow's ends as the router resolved them: `{id, from: {n, s, t, pinned}, to: {...}}`.
/// `pinned` is 0 (free), 1 (side fixed) or 2 (side and position fixed). None for anything that
/// is not an arrow with two attached ends.
fn arrow_ends(r: &StrokeRow) -> Option<Value> {
    let sh: Value = serde_json::from_str(r.sh.as_deref()?).ok()?;
    if sh.get("k")? != "line" {
        return None;
    }
    let end = |k: &str| -> Option<Value> {
        let e = sh.get(k)?;
        Some(json!({
            "n": e.get("n")?,
            "s": e.get("s")?,
            "t": e.get("t")?,
            "pinned": e.get("p").and_then(Value::as_u64).filter(|p| *p <= 2).unwrap_or(0),
        }))
    };
    Some(json!({"id": r.id, "from": end("a")?, "to": end("b")?}))
}

/// Read a document written by [`to_json`]. Err: what is wrong with it.
pub fn from_json(v: &Value) -> Result<Loaded, String> {
    if v.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err("not a whiteboard file (wrong format)".into());
    }
    let arr = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("missing {k}"))
    };
    let mut out = Loaded::default();
    if arr("layers")?.len() > MAX_LAYERS || arr("strokes")?.len() > MAX_STROKES {
        return Err("too many layers or strokes".into());
    }
    for l in arr("layers")? {
        let n = l.get("n").and_then(Value::as_u64).ok_or("bad layer n")?;
        let who = l
            .get("who")
            .and_then(Value::as_str)
            .and_then(unhex)
            .ok_or("bad layer who")?;
        let color = l
            .get("color")
            .and_then(Value::as_str)
            .ok_or("bad layer color")?;
        if !crate::keys::valid_color(color) {
            return Err("bad layer color".into());
        }
        let n = u32::try_from(n).map_err(|_| "bad layer n")?;
        if n > MAX_LAYER_N {
            return Err("bad layer n".into());
        }
        if out.layers.iter().any(|x| x.0 == n) {
            return Err("duplicate layer".into());
        }
        out.layers.push((n, who, color.to_string()));
    }
    if let Some(m) = v.get("settings").and_then(Value::as_object) {
        for (k, val) in m {
            let ok = k.len() <= 32 && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
            match val.as_str() {
                Some(s) if ok && s.len() <= 16 && out.settings.len() < 16 => {
                    out.settings.push((k.clone(), s.to_string()));
                }
                _ => return Err("bad setting".into()),
            }
        }
    }
    let mut last = None;
    for s in arr("strokes")? {
        let u = |k: &str| {
            s.get(k)
                .and_then(Value::as_u64)
                .ok_or(format!("bad stroke {k}"))
        };
        let t = |k: &str| {
            s.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or(format!("bad stroke {k}"))
        };
        let opt = |k: &str| s.get(k).and_then(Value::as_str).map(str::to_string);
        let seq = u("seq")?;
        if seq > MAX_SEQ {
            return Err("bad stroke seq".into());
        }
        if last.is_some_and(|p| seq <= p) {
            return Err("strokes out of order".into());
        }
        last = Some(seq);
        let state = u("state")?;
        if state > 2 {
            return Err("bad stroke state".into());
        }
        let id = t("id")?;
        let color = t("color")?;
        let pts = t("pts")?;
        let txt = opt("txt");
        let sh = opt("sh");
        let width = s
            .get("width")
            .and_then(Value::as_f64)
            .ok_or("bad stroke width")?;
        let sheet = u32::try_from(u("sheet")?).map_err(|_| "bad stroke sheet")?;
        let layer = u32::try_from(u("layer")?).map_err(|_| "bad stroke layer")?;
        if !crate::keys::valid_id(&id)
            || !crate::keys::valid_color(&color)
            || !pts_ok(&pts)
            || !sh.as_deref().is_none_or(sh_ok)
            || sheet > MAX_SHEET
            || layer > MAX_LAYER_N
            || txt.as_ref().is_some_and(|x| x.len() > MAX_TXT)
            || !width.is_finite()
            || !(0.0..=MAX_WIDTH).contains(&width)
        {
            return Err("bad stroke".into());
        }
        if !out.layers.iter().any(|x| x.0 == layer) {
            return Err("stroke on a layer that is not in the file".into());
        }
        out.strokes.push(StrokeRow {
            seq,
            id,
            layer,
            color,
            width,
            pts,
            txt,
            sh,
            state: state as u8,
            sheet,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Loaded {
        Loaded {
            layers: vec![
                (2, [7; 32], "#0000ff".into()),
                (1, [9; 32], "#ff0000".into()),
            ],
            settings: vec![("auto_contrast".into(), "0".into())],
            strokes: vec![
                StrokeRow {
                    seq: 2,
                    id: "b".into(),
                    layer: 2,
                    color: "#0000ff".into(),
                    width: 2.5,
                    pts: "[]".into(),
                    txt: Some("hi".into()),
                    sh: None,
                    state: 1,
                    sheet: 0,
                },
                StrokeRow {
                    seq: 1,
                    id: "a".into(),
                    layer: 1,
                    color: "#ff0000".into(),
                    width: 1.0,
                    pts: "[0,0,1,1]".into(),
                    txt: None,
                    sh: Some("{\"k\":1}".into()),
                    state: 0,
                    sheet: 3,
                },
            ],
        }
    }

    #[test]
    fn round_trips_and_is_canonical() {
        let j = to_json(&sample());
        assert_eq!(j["layers"][0]["n"], 1);
        assert_eq!(j["strokes"][0]["id"], "a");
        let back = from_json(&j).unwrap();
        assert_eq!(to_json(&back), j);
        assert_eq!(to_json(&back).to_string(), j.to_string());
    }

    #[test]
    fn the_file_lists_each_arrows_resolved_sides_and_an_old_file_still_loads() {
        let mut l = sample();
        l.strokes.push(StrokeRow {
            seq: 3,
            id: "ar".into(),
            layer: 1,
            color: "#000000".into(),
            width: 0.004,
            pts: "[0.1,0.1,0.5,0.5,0.5,0.5]".into(),
            txt: None,
            sh: Some(
                r#"{"k":"line","h":"end","a":{"n":"x","s":1,"t":0.25,"p":2},"b":{"n":"y","s":3,"t":0.5}}"#
                    .into(),
            ),
            state: 0,
            sheet: 0,
        });
        let j = to_json(&l);
        assert_eq!(
            j["arrows"],
            json!([{"id":"ar",
                "from":{"n":"x","s":1,"t":0.25,"pinned":2},
                "to":{"n":"y","s":3,"t":0.5,"pinned":0}}])
        );
        // it is derived: loading ignores it, and the board writes it again the same
        let back = from_json(&j).unwrap();
        assert_eq!(to_json(&back), j);
        // a file with no arrows has no list, and one from before it existed loads as it did
        assert!(to_json(&sample()).get("arrows").is_none());
        let mut old = j.clone();
        old.as_object_mut().unwrap().remove("arrows");
        assert!(from_json(&old).is_ok());
    }

    #[test]
    fn refuses_bad_documents() {
        assert!(from_json(&json!({"format": "other"})).is_err());
        let mut j = to_json(&sample());
        j["strokes"][0]["state"] = json!(9);
        assert!(from_json(&j).is_err());
        let mut j = to_json(&sample());
        j["strokes"][1]["seq"] = json!(1);
        assert!(from_json(&j).is_err());
        let mut j = to_json(&sample());
        j["layers"][0]["who"] = json!("zz");
        assert!(from_json(&j).is_err());
    }

    #[test]
    fn a_hostile_document_is_refused() {
        let ok = to_json(&sample());
        assert!(from_json(&ok).is_ok());
        let mut j = ok.clone();
        j["strokes"][0]["seq"] = json!(u64::MAX);
        assert!(from_json(&j).is_err());
        let mut j = ok.clone();
        j["strokes"][0]["id"] = json!("../x");
        assert!(from_json(&j).is_err());
        for (k, bad) in [
            ("color", json!("red\",\"x\":\"")),
            ("pts", json!("[1,2],\"x\":3")),
            ("pts", json!("[1,\"a\"]")),
            ("sh", json!("{\"k\":1},\"y\":2")),
            ("sheet", json!(u32::MAX)),
        ] {
            let mut j = ok.clone();
            j["strokes"][0][k] = bad;
            assert!(from_json(&j).is_err(), "{k}");
        }
        let mut j = ok.clone();
        j["strokes"][0]["width"] = json!(1e30);
        assert!(from_json(&j).is_err());
        let mut j = ok.clone();
        j["strokes"][0]["layer"] = json!(77);
        assert!(from_json(&j).is_err());
        let mut j = ok;
        j["layers"][1]["n"] = j["layers"][0]["n"].clone();
        assert!(from_json(&j).is_err());
    }
}
