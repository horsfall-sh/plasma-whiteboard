//! Strokes of a shared board that the relay has not confirmed, kept in this browser so a tab
//! that is closed or reloaded before they got there does not lose them.
//!
//! The store is the JSON array of the items' `s` frames, one store per board. Two tabs of one
//! board share it: each only removes what it held itself.

use crate::proto::{Item, Out};
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashSet;

/// Where a board's unsent strokes are kept.
pub fn storage_key(board: &str) -> String {
    format!("wb.unsent.{board}")
}

/// The kept items this tab does not hold yet; it holds them from now on. What it holds already
/// is as its pending items say, whatever the store still has: one undone there since the last
/// write must not come back. A store that cannot be read holds none.
pub fn take(stored: Option<&str>, held: &mut HashSet<String>) -> Vec<Item> {
    let mut items = read(stored);
    items.retain(|s| !held.contains(&s.id));
    held.extend(items.iter().map(|s| s.id.clone()));
    items
}

fn read(stored: Option<&str>) -> Vec<Item> {
    let Some(Ok(Value::Array(a))) = stored.map(serde_json::from_str::<Value>) else {
        return Vec::new();
    };
    a.iter().filter_map(Item::from_value).collect()
}

/// The item as it goes to the relay, which is also how it is stored.
fn frame(s: &Item) -> String {
    Out::Stroke {
        id: s.id.clone(),
        c: s.c.clone(),
        w: s.w,
        pts: s.pts.clone(),
        txt: s.txt.clone(),
        sh: s.sh.clone(),
        st: s.st.clone(),
    }
    .frame()
}

/// What to store now: `stored` without what this tab held or holds, then what is pending here.
/// `held` becomes the pending ids. `None`: nothing is left to keep.
pub fn keep(
    stored: Option<&str>,
    pending: &IndexMap<String, Item>,
    held: &mut HashSet<String>,
) -> Option<String> {
    let mut frames: Vec<String> = read(stored)
        .iter()
        .filter(|s| !held.contains(&s.id) && !pending.contains_key(&s.id))
        .map(frame)
        .collect();
    frames.extend(pending.values().map(frame));
    held.clear();
    held.extend(pending.keys().cloned());
    (!frames.is_empty()).then(|| format!("[{}]", frames.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(ids: &[&str]) -> IndexMap<String, Item> {
        ids.iter()
            .map(|id| {
                let item = Item {
                    id: (*id).into(),
                    c: "#111111".into(),
                    w: 0.004,
                    pts: vec![0.1, 0.2, 0.5],
                    ..Item::default()
                };
                ((*id).to_string(), item)
            })
            .collect()
    }

    fn ids(stored: Option<&str>) -> Vec<String> {
        take(stored, &mut HashSet::new())
            .into_iter()
            .map(|s| s.id)
            .collect()
    }

    #[test]
    fn what_is_pending_is_kept_and_read_back() {
        let text = keep(None, &pending(&["a", "b"]), &mut HashSet::new()).expect("kept");
        let back = take(Some(&text), &mut HashSet::new());
        assert_eq!(back.len(), 2);
        assert_eq!((back[0].id.as_str(), back[1].id.as_str()), ("a", "b"));
        assert_eq!(back[0].pts, [0.1, 0.2, 0.5]);
        assert_eq!((back[0].c.as_str(), back[0].w), ("#111111", 0.004));
    }

    #[test]
    fn a_confirmed_or_undone_item_leaves_the_store() {
        let mut held = HashSet::new();
        let text = keep(None, &pending(&["a", "b"]), &mut held).expect("kept");
        let text = keep(Some(&text), &pending(&["b"]), &mut held).expect("b stays");
        assert_eq!(ids(Some(&text)), ["b"]);
        assert_eq!(keep(Some(&text), &pending(&[]), &mut held), None);
    }

    #[test]
    fn what_was_taken_leaves_the_store_once_it_is_no_longer_pending() {
        let text = keep(None, &pending(&["a"]), &mut HashSet::new()).expect("kept");
        let mut held = HashSet::new();
        assert_eq!(take(Some(&text), &mut held).len(), 1);
        assert_eq!(keep(Some(&text), &pending(&[]), &mut held), None);
    }

    #[test]
    fn another_tabs_items_stay() {
        let other = keep(None, &pending(&["t"]), &mut HashSet::new()).expect("kept");
        let mut held = HashSet::new();
        let text = keep(Some(&other), &pending(&["a"]), &mut held).expect("both");
        assert_eq!(ids(Some(&text)), ["t", "a"]);
        let text = keep(Some(&text), &pending(&[]), &mut held).expect("t stays");
        assert_eq!(ids(Some(&text)), ["t"]);
    }

    #[test]
    fn a_store_that_cannot_be_read_holds_nothing() {
        assert!(ids(None).is_empty());
        assert!(ids(Some("{oops")).is_empty());
        assert!(ids(Some(r#"{"a":1}"#)).is_empty());
        assert_eq!(storage_key("k"), "wb.unsent.k");
    }
}
