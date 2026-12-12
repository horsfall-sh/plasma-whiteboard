//! A-248: the agent endpoint. One JSON-RPC POST at a time (MCP over plain HTTP, no streaming).
//! The agent's secret travels only in the `Mcp-Session-Id` header, over HTTPS, and is never
//! logged. Every refusal of `wb_join` reads the same, so a wrong handle, a board with access
//! switched off and a full queue cannot be told apart.

use crate::rooms::Rooms;
use axum::http::HeaderMap;
use serde_json::{json, Value};

/// A request body larger than this is refused unread.
pub const MAX_BODY: usize = 8 * 1024;

/// The one answer to every refused `wb_join`.
const NOPE: &str = "not available";

/// Whether the request came in over HTTPS. Only the trusted proxy can say so: the last
/// X-Forwarded-Proto entry. Without a trusted proxy the relay cannot know, so it refuses.
pub fn is_https(headers: &HeaderMap, trust_proxy: bool) -> bool {
    trust_proxy
        && headers
            .get_all("x-forwarded-proto")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

/// The agent's secret: one `Mcp-Session-Id` header, as text. Nothing else carries it.
pub fn session_secret(headers: &HeaderMap) -> Option<&str> {
    let mut all = headers.get_all("mcp-session-id").iter();
    let (Some(v), None) = (all.next(), all.next()) else {
        return None;
    };
    v.to_str().ok()
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn err(id: &Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}})
}

fn tools() -> Value {
    json!({"tools":[{
        "name":"wb_read",
        "description":"Read the board you were let into: every item with id, kind, place, size, text and what arrows join, and what changed since your last read.",
        "inputSchema":{"type":"object","properties":{}}
    },{
        "name":"wb_join",
        "description":"Ask to join a whiteboard. Needs the board's agent handle and a label. Returns a code to show the person at the board; they type it to let you in.",
        "inputSchema":{"type":"object","properties":{
            "handle":{"type":"string"},
            "label":{"type":"string"}
        },"required":["handle","label"]}
    }]})
}

fn text(id: &Value, t: &str, bad: bool) -> Value {
    ok(
        id,
        json!({"content":[{"type":"text","text":t}],"isError":bad}),
    )
}

/// Answer one JSON-RPC message. `None` is a notification: no body goes back.
/// `secret` is the `Mcp-Session-Id` value and `addr` the real client address.
pub fn answer(body: &[u8], secret: Option<&str>, addr: &str, rooms: &Rooms) -> Option<Value> {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return Some(err(&Value::Null, -32700, "parse error"));
    };
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return Some(err(&Value::Null, -32600, "invalid request"));
    };
    let id = req.get("id").filter(|i| i.is_string() || i.is_number())?;
    match method {
        "initialize" => Some(ok(
            id,
            json!({
                "protocolVersion":"2025-03-26",
                "capabilities":{"tools":{}},
                "serverInfo":{"name":"plasma-whiteboard","version":env!("CARGO_PKG_VERSION")}
            }),
        )),
        "ping" => Some(ok(id, json!({}))),
        "tools/list" => Some(ok(id, tools())),
        "tools/call" => {
            let p = req.get("params");
            let name = p.and_then(|p| p.get("name")).and_then(Value::as_str);
            if name == Some("wb_read") {
                let read = secret
                    .and_then(|s| rooms.by_secret(s).map(|r| (r, s)))
                    .and_then(|(r, s)| r.agent_read(s));
                return Some(match read {
                    Some(v) => text(id, &v.to_string(), false),
                    None => text(id, NOPE, true),
                });
            }
            if name != Some("wb_join") {
                return Some(err(id, -32602, "unknown tool"));
            }
            let arg = |k: &str| {
                p.and_then(|p| p.get("arguments"))
                    .and_then(|a| a.get(k))
                    .and_then(Value::as_str)
                    .unwrap_or("")
            };
            let handle = arg("handle");
            let (Some(secret), Some(room)) = (secret, rooms.by_handle(handle)) else {
                return Some(text(id, NOPE, true));
            };
            match room.agent_request(handle, arg("label"), secret, addr) {
                Ok(code) => Some(text(
                    id,
                    &format!("Show this code to the person at the board: {code}"),
                    false,
                )),
                Err(_) => Some(text(id, NOPE, true)),
            }
        }
        _ => Some(err(id, -32601, "method not found")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn h(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(*k, HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn https_only_from_the_trusted_proxy() {
        assert!(is_https(&h(&[("x-forwarded-proto", "https")]), true));
        assert!(!is_https(&h(&[("x-forwarded-proto", "https")]), false));
        assert!(!is_https(&h(&[("x-forwarded-proto", "http")]), true));
        assert!(!is_https(&h(&[]), true));
        // The proxy's entry is the last: a client's "https" in front does not count.
        assert!(!is_https(&h(&[("x-forwarded-proto", "https, http")]), true));
        assert!(is_https(&h(&[("x-forwarded-proto", "http, https")]), true));
    }

    #[test]
    fn the_secret_comes_from_one_header_only() {
        assert_eq!(
            session_secret(&h(&[("mcp-session-id", "abc")])),
            Some("abc")
        );
        assert_eq!(session_secret(&h(&[])), None);
        assert_eq!(
            session_secret(&h(&[("mcp-session-id", "a"), ("mcp-session-id", "b")])),
            None
        );
    }

    #[tokio::test]
    async fn answers_and_refusals() {
        let rooms = Rooms::new(
            std::time::Duration::from_secs(60),
            crate::memory::Memory::new(usize::MAX / 2, 100),
        );
        let a = |b: &str, s: Option<&str>| answer(b.as_bytes(), s, "1.2.3.4", &rooms);
        let v = a(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#, None).unwrap();
        assert_eq!(v["result"]["serverInfo"]["name"], "plasma-whiteboard");
        let v = a(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, None).unwrap();
        assert_eq!(v["result"]["tools"][1]["name"], "wb_join");
        // A notification gets no body.
        assert!(a(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            None
        )
        .is_none());
        assert_eq!(a("{", None).unwrap()["error"]["code"], -32700);
        assert_eq!(a(r#"{"id":1}"#, None).unwrap()["error"]["code"], -32600);
        assert_eq!(
            a(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#, None).unwrap()["error"]["code"],
            -32601
        );
        // No board has this handle, with or without a secret: the same refusal.
        let call = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"wb_join","arguments":{"handle":"0123456789abcdef01","label":"x"}}}"#;
        let one = a(call, Some("0123456789abcdef0123456789abcdef")).unwrap();
        let two = a(call, None).unwrap();
        assert_eq!(one["result"]["isError"], true);
        assert_eq!(one["result"]["content"], two["result"]["content"]);
    }

    #[tokio::test]
    async fn a_live_board_hands_out_a_code_and_the_rest_look_alike() {
        use crate::db::{Db, Role};
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-{}.db", std::process::id()));
        let db = Db::open(&path.to_string_lossy()).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let rooms = Rooms::new(
            std::time::Duration::from_secs(60),
            crate::memory::Memory::new(usize::MAX / 2, 100),
        );
        let (room, _j) = rooms
            .join(&db, board, |r| {
                r.join(1, Role::Edit, Some([3; 32]), None, &db, || true)
            })
            .await
            .unwrap();
        let handle = room.test_enable_agents();
        let secret = "0123456789abcdef0123456789abcdef";
        let call = |hd: &str, label: &str, s: Option<&str>| {
            let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"wb_join","arguments":{"handle":hd,"label":label}}});
            answer(b.to_string().as_bytes(), s, "192.0.2.9", &rooms).unwrap()
        };
        let v = call(&handle, "my agent", Some(secret));
        assert_eq!(v["result"]["isError"], false);
        let t = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(t.contains("code"), "{t}");
        // Wrong handle, no secret, a bad label and a short secret: one answer.
        let nope = call("ffffffffffffffffff", "my agent", Some(secret));
        for w in [
            nope.clone(),
            call(&handle, "my agent", None),
            call(&handle, "", Some(secret)),
            call(&handle, "my agent", Some("short")),
        ] {
            assert_eq!(w["result"], nope["result"]);
        }
        assert_eq!(nope["result"]["isError"], true);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn an_approved_agent_reads_the_board_and_its_changes() {
        use crate::db::{Db, Role};
        use crate::limits::{Bucket, Budget};
        use std::sync::{Arc, Mutex};
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-read-{}.db", std::process::id()));
        let db = Db::open(&path.to_string_lossy()).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let rooms = Rooms::new(
            std::time::Duration::from_secs(60),
            crate::memory::Memory::new(usize::MAX / 2, 100),
        );
        let (room, j) = rooms
            .join(&db, board, |r| {
                r.join(1, Role::Edit, Some([3; 32]), None, &db, || true)
            })
            .await
            .unwrap();
        let mut budget = Budget::new(
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let handle = room.test_enable_agents();
        let secret = "0123456789abcdef0123456789abcdef";
        let rpc = |name: &str, args: Value, s: Option<&str>| {
            let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":args}});
            answer(b.to_string().as_bytes(), s, "192.0.2.9", &rooms).unwrap()
        };
        // Before approval the secret reads nothing.
        let no = rpc("wb_read", json!({}), Some(secret));
        assert_eq!(no["result"]["isError"], true);
        let v = rpc(
            "wb_join",
            json!({"handle":handle,"label":"me"}),
            Some(secret),
        );
        let t = v["result"]["content"][0]["text"].as_str().unwrap();
        let code = t.rsplit(' ').next().unwrap();
        assert!(room.test_approve_agent(code));
        // The owner draws a cylinder.
        room.handle(
            j.peer,
            r##"{"t":"s","id":"b1","c":"#000000","w":0.004,"pts":[0.1,0.1,0,0.3,0.4,0],"sh":{"k":"rect","n":"cyl_db","f":false}}"##,
            &db,
            &mut budget,
        );
        let read = |s| {
            let v = rpc("wb_read", json!({}), s);
            assert_eq!(v["result"]["isError"], false, "{v}");
            let t = v["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string();
            serde_json::from_str::<Value>(&t).unwrap()
        };
        let first = read(Some(secret));
        assert_eq!(first["first"], true);
        assert_eq!(first["items"][0]["kind"], "cylinder");
        assert_eq!(first["items"][0]["node"], "cyl_db");
        // Nothing moved: no changes. Then a second item and a delete show up as changes.
        let again = read(Some(secret));
        assert_eq!(again["first"], false);
        assert_eq!(again["changes"]["added"], json!([]));
        room.handle(
            j.peer,
            r##"{"t":"s","id":"b2","c":"#000000","w":0.004,"pts":[0.5,0.5,0,0.7,0.7,0],"sh":{"k":"ellipse","n":"web","f":true}}"##,
            &db,
            &mut budget,
        );
        let c = read(Some(secret));
        assert_eq!(c["changes"]["added"], json!(["b2"]));
        // Another secret reads nothing.
        let other = rpc(
            "wb_read",
            json!({}),
            Some("ffffffffffffffffffffffffffffffff"),
        );
        assert_eq!(other["result"]["isError"], true);
        let _ = std::fs::remove_file(path);
    }
}
