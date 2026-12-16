//! Board history: snapshots of a board under `<data folder>/history/<board>/`, so any earlier
//! version of a board can be listed, compared and brought back.
//!
//! One snapshot is one file, `NNNNNN-<kind>-<hash>.json`, holding `{"snapshot": meta, "doc": the
//! board document}`. `kind` is `auto` (taken by the bridge before a change or an overwrite) or
//! `named` (asked for). A snapshot is never changed. The newest automatic ones are kept up to
//! [`KEEP_AUTO`]; named ones are never removed. A snapshot of exactly the content of an earlier
//! one is not stored again (named ones always are, as a label for a version already kept).
//! Restoring a version is the caller's job and always writes it as a new version on top.

use crate::keys;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

/// Automatic snapshots kept per board; older ones are removed (named ones never are).
pub const KEEP_AUTO: usize = 50;

/// Named snapshots are never pruned, so they are capped: a new name past this many is refused.
pub const MAX_NAMED: usize = 200;

/// What is known about one snapshot without opening its board.
#[derive(Debug, Clone, PartialEq)]
pub struct Meta {
    pub seq: u64,
    pub ts: u64,
    pub who: String,
    pub what: String,
    pub name: Option<String>,
    pub items: usize,
    pub hash: String,
}

impl Meta {
    pub fn to_json(&self) -> Value {
        json!({"id":self.seq,"time":self.ts,"who":self.who,"what":self.what,
            "name":self.name,"items":self.items,"hash":self.hash})
    }
}

/// The folder of one board's snapshots.
pub struct History {
    dir: PathBuf,
}

/// A hash of what a board holds, whatever else the document carries.
pub fn content_hash(doc: &Value) -> String {
    let mut d = doc.clone();
    if let Some(o) = d.as_object_mut() {
        o.remove("board");
    }
    keys::hash(&d.to_string())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// How many live items a board document holds (strokes that are not erased or undone).
pub fn live_items(doc: &Value) -> usize {
    doc.get("strokes")
        .and_then(Value::as_array)
        .map_or(0, |a| a.iter().filter(|s| s["state"] == 0).count())
}

impl History {
    pub fn new(root: &Path, board: &str) -> History {
        History {
            dir: root.join("history").join(board),
        }
    }

    /// Refuse a history folder, or the one above it, that is a symbolic link: a snapshot is
    /// written, and old ones deleted, under it.
    fn refuse_links(&self) -> io::Result<()> {
        let up = self.dir.parent().map(Path::to_path_buf);
        for p in up.iter().chain(std::iter::once(&self.dir)) {
            if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(io::Error::other(
                    "refusing to use a history folder that is a symbolic link",
                ));
            }
        }
        Ok(())
    }

    fn files(&self) -> Vec<(u64, String, PathBuf)> {
        let mut v: Vec<(u64, String, PathBuf)> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let stem = n.strip_suffix(".json")?;
                let seq = stem.split('-').next()?.parse().ok()?;
                Some((seq, stem.to_string(), e.path()))
            })
            .collect();
        v.sort();
        v
    }

    /// Take a snapshot of `doc`. `None`: it holds what an earlier snapshot already holds and no
    /// `name` was given. A name already used on this board is refused.
    pub fn take(
        &self,
        doc: &Value,
        who: &str,
        what: &str,
        name: Option<&str>,
        now: u64,
    ) -> io::Result<Option<Meta>> {
        self.refuse_links()?;
        let hash = content_hash(doc);
        let files = self.files();
        if name.is_none() && files.iter().any(|f| f.1.ends_with(&format!("-{hash}"))) {
            return Ok(None);
        }
        if name.is_some() && files.iter().filter(|f| f.1.contains("-named-")).count() >= MAX_NAMED {
            return Err(io::Error::other(format!(
                "this board already has {MAX_NAMED} named snapshots; delete none, name fewer"
            )));
        }
        if let Some(n) = name {
            if self.list().iter().any(|m| m.name.as_deref() == Some(n)) {
                return Err(io::Error::other(format!(
                    "a snapshot named {n} already exists on this board"
                )));
            }
        }
        std::fs::create_dir_all(&self.dir)?;
        let seq = files.last().map_or(1, |f| f.0 + 1);
        let meta = Meta {
            seq,
            ts: now,
            who: who.chars().take(40).collect(),
            what: what.chars().take(200).collect(),
            name: name.map(String::from),
            items: live_items(doc),
            hash: hash.clone(),
        };
        let kind = if name.is_some() { "named" } else { "auto" };
        let file = self.dir.join(format!("{seq:06}-{kind}-{hash}.json"));
        let body = json!({"snapshot":meta.to_json(),"doc":doc});
        crate::bridge::write_private(&file, body.to_string().as_bytes())?;
        self.prune();
        Ok(Some(meta))
    }

    /// The number of the stored snapshot with exactly this content, if there is one.
    pub fn same_as(&self, doc: &Value) -> Option<u64> {
        let hash = content_hash(doc);
        self.files()
            .iter()
            .rev()
            .find(|f| f.1.ends_with(&format!("-{hash}")))
            .map(|f| f.0)
    }

    /// Remove the oldest automatic snapshots past [`KEEP_AUTO`].
    fn prune(&self) {
        let auto: Vec<PathBuf> = self
            .files()
            .into_iter()
            .filter(|f| f.1.contains("-auto-"))
            .map(|f| f.2)
            .collect();
        if auto.len() > KEEP_AUTO {
            for p in &auto[..auto.len() - KEEP_AUTO] {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    fn read(&self, path: &Path) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    /// Every snapshot, oldest first.
    pub fn list(&self) -> Vec<Meta> {
        self.files()
            .into_iter()
            .filter_map(|(seq, _, p)| {
                let v = self.read(&p)?;
                let m = v.get("snapshot")?;
                Some(Meta {
                    seq,
                    ts: m["time"].as_u64().unwrap_or(0),
                    who: m["who"].as_str().unwrap_or("").into(),
                    what: m["what"].as_str().unwrap_or("").into(),
                    name: m["name"].as_str().map(String::from),
                    items: m["items"].as_u64().unwrap_or(0) as usize,
                    hash: m["hash"].as_str().unwrap_or("").into(),
                })
            })
            .collect()
    }

    /// The board document of a snapshot, by its id (a number) or its name.
    pub fn doc(&self, which: &str) -> Result<(Meta, Value), String> {
        if let Ok(n) = which.parse::<u64>() {
            // by id: open that one file, not every snapshot
            if let Some((_, _, path)) = self.files().into_iter().find(|f| f.0 == n) {
                let v = self.read(&path).ok_or("the snapshot file is unreadable")?;
                let m = v.get("snapshot").ok_or("the snapshot file is unreadable")?;
                let meta = Meta {
                    seq: n,
                    ts: m["time"].as_u64().unwrap_or(0),
                    who: m["who"].as_str().unwrap_or("").into(),
                    what: m["what"].as_str().unwrap_or("").into(),
                    name: m["name"].as_str().map(String::from),
                    items: m["items"].as_u64().unwrap_or(0) as usize,
                    hash: m["hash"].as_str().unwrap_or("").into(),
                };
                return Ok((meta, v["doc"].clone()));
            }
        }
        let metas = self.list();
        let meta = match which.parse::<u64>() {
            Ok(n) => metas.iter().find(|m| m.seq == n),
            Err(_) => metas.iter().find(|m| m.name.as_deref() == Some(which)),
        }
        .ok_or_else(|| format!("no snapshot {which}: call wb_history to list them"))?;
        let path = self
            .files()
            .into_iter()
            .find(|f| f.0 == meta.seq)
            .map(|f| f.2)
            .ok_or("the snapshot file is gone")?;
        let v = self.read(&path).ok_or("the snapshot file is unreadable")?;
        Ok((meta.clone(), v["doc"].clone()))
    }
}

/// The name an agent knows a stroke by: its shape name, else its stable reference.
fn name_of(s: &Value) -> Option<String> {
    let sh: Option<Value> = s["sh"].as_str().and_then(|t| serde_json::from_str(t).ok());
    sh.as_ref().and_then(|v| {
        v.get("n")
            .and_then(Value::as_str)
            .or_else(|| v.get("rf").and_then(Value::as_str))
            .map(String::from)
    })
}

/// The one key a diff uses for an item: its stroke id.
fn key_of(s: &Value) -> String {
    s["id"]
        .as_str()
        .map(String::from)
        .or_else(|| name_of(s))
        .unwrap_or_default()
}

/// What differs between two board documents, by item: `{added, removed, changed}` as stroke ids
/// (one kind of key everywhere), `names` giving the shape name or reference of each id listed,
/// and the counts. `from` is the older one.
pub fn diff(from: &Value, to: &Value) -> Value {
    type Index = BTreeMap<String, (String, Option<String>)>;
    let index = |d: &Value| -> Index {
        d.get("strokes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|s| s["state"] == 0)
            .map(|s| {
                let body = format!(
                    "{}|{}|{}|{}|{}",
                    s["pts"], s["sh"], s["txt"], s["color"], s["width"]
                );
                (key_of(s), (body, name_of(s)))
            })
            .collect()
    };
    let (a, b) = (index(from), index(to));
    let added: Vec<&String> = b.keys().filter(|k| !a.contains_key(*k)).collect();
    let removed: Vec<&String> = a.keys().filter(|k| !b.contains_key(*k)).collect();
    let changed: Vec<&String> = b
        .iter()
        .filter(|(k, v)| a.get(*k).is_some_and(|o| o.0 != v.0))
        .map(|(k, _)| k)
        .collect();
    fn cap(v: &[&String]) -> Vec<String> {
        v.iter().take(100).map(|s| (*s).clone()).collect()
    }
    let mut names = serde_json::Map::new();
    for (list, side) in [(&added, &b), (&removed, &a), (&changed, &b)] {
        for k in list.iter().take(100) {
            if let Some(Some(n)) = side.get(*k).map(|x| x.1.clone()) {
                names.insert((*k).clone(), json!(n));
            }
        }
    }
    json!({"added":cap(&added),"removed":cap(&removed),"changed":cap(&changed),
        "names":names,"key":"stroke id",
        "counts":{"added":added.len(),"removed":removed.len(),"changed":changed.len()}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(items: &[(&str, &str)]) -> Value {
        json!({"format":"wb-board/1","layers":[],"strokes":items.iter().enumerate().map(|(i,(rf,pts))|
            json!({"seq":i,"id":format!("id-{rf}"),"layer":1,"color":"#000000","width":0.003,
                "pts":pts,"txt":null,"sh":format!("{{\"k\":\"rect\",\"n\":\"{rf}\",\"rf\":\"{rf}\"}}"),
                "state":0,"sheet":0})).collect::<Vec<_>>()})
    }

    fn tmp() -> PathBuf {
        let p = std::env::temp_dir().join(format!("wb-hist-{}", keys::random_key()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn snapshots_list_dedupe_name_and_come_back_whole() {
        let root = tmp();
        let h = History::new(&root, "b");
        let d1 = doc(&[("a", "[0,0,0.5]")]);
        let m = h
            .take(&d1, "claude", "before wb_edit", None, 10)
            .unwrap()
            .unwrap();
        assert_eq!((m.seq, m.items), (1, 1));
        // the same content again is not stored twice
        assert!(h.take(&d1, "page", "again", None, 11).unwrap().is_none());
        // a name always labels, and may not be used twice
        let n = h
            .take(&d1, "claude", "keep", Some("v1"), 12)
            .unwrap()
            .unwrap();
        assert_eq!(n.name.as_deref(), Some("v1"));
        assert!(h.take(&d1, "claude", "x", Some("v1"), 13).is_err());
        let (meta, back) = h.doc("v1").unwrap();
        assert_eq!(meta.seq, 2);
        assert_eq!(back, d1);
        assert_eq!(h.doc("1").unwrap().1, d1);
        assert!(h.doc("9").is_err());
        assert_eq!(h.list().len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn automatic_snapshots_are_capped_and_named_ones_stay() {
        let root = tmp();
        let h = History::new(&root, "b");
        h.take(
            &doc(&[("keep", "[0]")]),
            "claude",
            "the one",
            Some("keep"),
            1,
        )
        .unwrap();
        for i in 0..KEEP_AUTO + 8 {
            h.take(&doc(&[("a", &format!("[{i}]"))]), "claude", "x", None, 2)
                .unwrap();
        }
        let l = h.list();
        assert_eq!(l.iter().filter(|m| m.name.is_none()).count(), KEEP_AUTO);
        assert!(l.iter().any(|m| m.name.as_deref() == Some("keep")));
        // the oldest automatic ones went, the newest stayed
        assert!(l.last().unwrap().seq > KEEP_AUTO as u64);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_reopened_history_lists_the_same_snapshots_and_numbers_on() {
        let root = tmp();
        let h = History::new(&root, "b");
        h.take(&doc(&[("a", "[1]")]), "claude", "x", Some("kept"), 1)
            .unwrap();
        h.take(&doc(&[("a", "[2]")]), "page", "y", None, 2).unwrap();
        let before: Vec<_> = h.list().iter().map(|m| (m.seq, m.who.clone())).collect();
        let again = History::new(&root, "b");
        let after: Vec<_> = again
            .list()
            .iter()
            .map(|m| (m.seq, m.who.clone()))
            .collect();
        assert_eq!(before, after);
        again
            .take(&doc(&[("a", "[3]")]), "claude", "z", None, 3)
            .unwrap();
        assert_eq!(
            again.list().last().unwrap().seq,
            before.last().unwrap().0 + 1
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_diff_names_added_removed_and_changed_items() {
        let a = doc(&[("one", "[0]"), ("two", "[1]"), ("three", "[2]")]);
        let b = doc(&[("one", "[0]"), ("two", "[9]"), ("four", "[3]")]);
        let d = diff(&a, &b);
        assert_eq!(d["added"], json!(["id-four"]));
        assert_eq!(d["removed"], json!(["id-three"]));
        assert_eq!(d["changed"], json!(["id-two"]));
        // ids are the one key; the names ride alongside
        assert_eq!(d["names"]["id-four"], "four");
        assert_eq!(d["names"]["id-three"], "three");
        assert_eq!(d["counts"]["changed"], 1);
        assert_eq!(content_hash(&a), content_hash(&a.clone()));
        assert_ne!(content_hash(&a), content_hash(&b));
    }

    #[test]
    fn a_symlinked_history_folder_is_refused_and_named_snapshots_are_capped() {
        let root = std::env::temp_dir().join(format!("wb-hist-{}", crate::keys::random_key()));
        std::fs::create_dir_all(root.join("history")).unwrap();
        let target = root.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, root.join("history").join("lnk")).unwrap();
            let h = History::new(&root, "lnk");
            let r = h.take(&doc(&[("a", "[]")]), "claude", "x", None, 1);
            assert!(r.is_err(), "a symlinked board folder is refused");
            assert_eq!(
                std::fs::read_dir(&target).unwrap().count(),
                0,
                "nothing written through it"
            );
        }
        let h = History::new(&root, "capped");
        for i in 0..MAX_NAMED {
            let d = doc(&[(&format!("r{i}"), "[]")]);
            assert!(h
                .take(&d, "claude", "x", Some(&format!("n{i}")), 1)
                .unwrap()
                .is_some());
        }
        let d = doc(&[("over", "[]")]);
        assert!(h.take(&d, "claude", "x", Some("one-more"), 1).is_err());
        assert!(
            h.take(&d, "claude", "x", None, 1).is_ok(),
            "automatic snapshots still work"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
