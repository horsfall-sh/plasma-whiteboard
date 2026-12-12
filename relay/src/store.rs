//! A-265: a board as one JSON document (`boards/<name>.wb.json` in a local store).
//! The format is this project's own; `to_json` is canonical, so the same board always
//! gives the same text and a reload can be compared byte for byte.

use crate::db::{Loaded, StrokeRow};
use serde_json::{json, Value};

pub const FORMAT: &str = "wb-board/1";
/// A document larger than this is refused on load.
pub const MAX_DOC: usize = 64 << 20;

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

/// The board as a JSON value: layers by number, strokes in `seq` order.
pub fn to_json(l: &Loaded) -> Value {
    let mut layers: Vec<_> = l.layers.iter().collect();
    layers.sort_by_key(|x| x.0);
    let mut strokes: Vec<&StrokeRow> = l.strokes.iter().collect();
    strokes.sort_by_key(|r| r.seq);
    json!({
        "format": FORMAT,
        "layers": layers.iter().map(|(n, who, color)| json!({"n": n, "who": hex(who), "color": color})).collect::<Vec<_>>(),
        "strokes": strokes.iter().map(|r| json!({
            "seq": r.seq, "id": r.id, "layer": r.layer, "color": r.color, "width": r.width,
            "pts": r.pts, "txt": r.txt, "sh": r.sh, "state": r.state, "sheet": r.sheet,
        })).collect::<Vec<_>>(),
    })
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
        out.layers.push((
            u32::try_from(n).map_err(|_| "bad layer n")?,
            who,
            color.to_string(),
        ));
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
        if last.is_some_and(|p| seq <= p) {
            return Err("strokes out of order".into());
        }
        last = Some(seq);
        let state = u("state")?;
        if state > 2 {
            return Err("bad stroke state".into());
        }
        out.strokes.push(StrokeRow {
            seq,
            id: t("id")?,
            layer: u32::try_from(u("layer")?).map_err(|_| "bad stroke layer")?,
            color: t("color")?,
            width: s
                .get("width")
                .and_then(Value::as_f64)
                .ok_or("bad stroke width")?,
            pts: t("pts")?,
            txt: opt("txt"),
            sh: opt("sh"),
            state: state as u8,
            sheet: u32::try_from(u("sheet")?).map_err(|_| "bad stroke sheet")?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Loaded {
        Loaded {
            layers: vec![(2, [7; 32], "#00f".into()), (1, [9; 32], "#f00".into())],
            strokes: vec![
                StrokeRow {
                    seq: 2,
                    id: "b".into(),
                    layer: 2,
                    color: "#00f".into(),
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
                    color: "#f00".into(),
                    width: 1.0,
                    pts: "[[0,0],[1,1]]".into(),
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
}
