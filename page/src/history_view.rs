//! A-270 S2: the text of the history panel, kept apart from the DOM so it is tested on the host.
//! The relay's `/api/history` sends one JSON object per snapshot
//! (`{id, time, who, what, name, items, hash}`) and, for a diff, `{added, removed, changed, counts}`.

use serde_json::Value;

/// How long ago, in words a person reads at a glance.
pub fn ago(now: u64, then: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86400),
    }
}

/// One snapshot as a line of text: `#id · time · who · name · N items · what`. A bad row is
/// shown as far as it goes, never a panic: the text comes from a file on disk.
pub fn row(snapshot: &str, now: u64) -> String {
    let v: Value = serde_json::from_str(snapshot).unwrap_or(Value::Null);
    let id = v["id"].as_u64().unwrap_or(0);
    let mut parts = vec![format!("#{id}")];
    parts.push(ago(now, v["time"].as_u64().unwrap_or(0)));
    let who = v["who"].as_str().unwrap_or("");
    parts.push(if who.is_empty() { "unknown" } else { who }.to_string());
    if let Some(n) = v["name"].as_str() {
        parts.push(format!("\"{n}\""));
    }
    let items = v["items"].as_u64().unwrap_or(0);
    parts.push(format!("{items} item{}", if items == 1 { "" } else { "s" }));
    if let Some(w) = v["what"].as_str().filter(|w| !w.is_empty()) {
        parts.push(w.to_string());
    }
    parts.join(" · ")
}

/// A diff as one line: `N added, N removed, N changed` (or `no difference`).
pub fn diff(summary: &str) -> String {
    let v: Value = serde_json::from_str(summary).unwrap_or(Value::Null);
    let n = |k: &str| {
        v["counts"][k]
            .as_u64()
            .or_else(|| v[k].as_array().map(|a| a.len() as u64))
            .unwrap_or(0)
    };
    let (a, r, c) = (n("added"), n("removed"), n("changed"));
    if a + r + c == 0 {
        "no difference".to_string()
    } else {
        format!("{a} added, {r} removed, {c} changed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_row_reads_in_one_line() {
        let s = r#"{"id":4,"time":940,"who":"claude","what":"before wb_edit","name":"v1","items":14,"hash":"x"}"#;
        assert_eq!(
            row(s, 1000),
            "#4 · 1 min ago · claude · \"v1\" · 14 items · before wb_edit"
        );
        let auto = r#"{"id":5,"time":1000,"who":"page","what":"","name":null,"items":1}"#;
        assert_eq!(row(auto, 1000), "#5 · just now · page · 1 item");
        assert_eq!(row("not json", 5), "#0 · just now · unknown · 0 items");
    }

    #[test]
    fn ages_and_diffs_are_worded() {
        assert_eq!(ago(100_000, 100_000 - 7200), "2 h ago");
        assert_eq!(ago(200_000, 100_000), "1 d ago");
        assert_eq!(ago(5, 10), "just now");
        assert_eq!(
            diff(
                r#"{"added":["a"],"removed":[],"changed":["b","c"],"counts":{"added":1,"removed":0,"changed":2}}"#
            ),
            "1 added, 0 removed, 2 changed"
        );
        assert_eq!(
            diff(r#"{"added":[],"removed":[],"changed":[]}"#),
            "no difference"
        );
        assert_eq!(diff("junk"), "no difference");
    }
}
