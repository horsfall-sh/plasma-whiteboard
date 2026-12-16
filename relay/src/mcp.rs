//! A-248: the agent endpoint. One JSON-RPC POST at a time (MCP over plain HTTP, no streaming).
//! The agent's secret travels only in the `Mcp-Session-Id` header, over HTTPS, and is never
//! logged. Every refusal of `wb_join` reads the same, so a wrong handle, a board with access
//! switched off and a full queue cannot be told apart.

use crate::db::Db;
use crate::limits::Budget;
use crate::room::Room;
use crate::rooms::Rooms;
use axum::http::HeaderMap;
use serde_json::{json, Value};

/// A request body larger than this is refused unread.
pub const MAX_BODY: usize = 8 * 1024;
/// The same on the local relay (one user on one machine): a batch of 100 ops or a 40-node
/// diagram is well over 8 KiB.
pub const MAX_BODY_LOCAL: usize = 512 * 1024;

/// How long the whole body of one request may take to arrive.
pub const READ_TIME: std::time::Duration = std::time::Duration::from_secs(5);

/// The one answer to every refused `wb_join`.
const NOPE: &str = "not available";

/// The board that holds a live agent session for `secret`, and the secret: None for anything
/// else, whatever the reason (no header, no board, a board that stayed busy).
async fn session<'a>(
    rooms: &Rooms,
    secret: Option<&'a str>,
) -> Option<(std::sync::Arc<Room>, &'a str)> {
    let s = secret?;
    let r = rooms.by_secret(s).await?;
    r.agent_has_session(s).then_some((r, s))
}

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
        "description":"Read the board you were let into: every item with id, kind, place, size, label, style and what arrows join, and what changed since your last read. A shape's or an arrow's text is its `label`; `style` lists only what is not the default (stroke, stroke_width, fill, dash, text_color, font_size, bold, italic, align, radius, opacity); an arrow has route straight|elbow|curve|lazy (elbow: square corners, curve: rounded corners, lazy: a smooth spline; all three keep off other shapes unless avoid is false) and avoid. An item's id stays the same when it is moved, resized or restyled. `lint` lists layout faults on the board: text_overflow (a label cut with an ellipsis), label_overflow (one word is wider than its room: kept whole, so it runs over; shorten it or widen the shape), label_overlap (an arrow label still on a shape, frame border, line or another label), arrow_crosses_shape, collinear_overlap (two arrows' strokes lie on each other for `shared` px; the top fault), facing_heads (two arrowheads point at each other across a gap smaller than both heads), junction (two arrows' runs meet end to end on one line and read as one path; each elbow gets its own channel on reroute), parallel_segments (two arrows run side by side with less than their stroke widths plus a pad between them), short_final_run and end_at_corner (an arrowhead has less straight run behind it than its own length, or lands within a head length of a corner), border_hug (a route runs along a shape's outline, its own end shapes included), shallow_entry (the last run meets its shape's border at under about 30 degrees; end square to it), near_level (a straight run a few pixels off level or plumb; line the ends up), label_detached (a label is over a label height from its own line, or nearer another arrow), frame_title_covered (a shape sits over a frame's title), label_at (item reads carry label_box [x0,y0,x1,y1] in page units, the label as drawn; set label_x/label_y in wb_edit to put its centre exactly there; a placed label is never moved, a lint reports its overlaps), label_clip (a label box is over a shape outline or an arrow's stroke) , label_ambiguous (another arrow runs within a label's height of it), shared_anchor (two arrows on one attachment point), crossings (a fault: a count of arrows crossing each other, with `pairs` naming the arrows and a `fix` line; wb_edit returns the count too), crosses_page_line (off unless the board has set_board lint_page_lines true), and pair_lints_capped (more than 500 arrows: the pair lints looked at the first 500; a note, not a fault); fix them with wb_edit. `board.page` gives the page bounds (x and y, min and max); `changes` lists added, changed and removed ids since your last read. LIMITS: the page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625); an item placed past it is refused with an error naming the item and the bounds. Names and groups: 1 to 40 letters, digits, - or _ (no spaces; a group is only a tag, it draws nothing, so draw tier frames yourself as frame shapes). Text: in wb_diagram a node's text is up to 80 characters and 4 lines and an edge label up to 80 characters; in wb_edit a label or add_text is up to 200 characters; every op that takes ids (delete, move, set_style, reroute, order) takes up to 50 per op; a call carries up to 100 ops (wb_edit) or 40 nodes and 80 edges (wb_diagram), and the whole request may be up to 512 KiB on the local relay only (a shared board's request stays at 8 KiB).",
        "inputSchema":{"type":"object","properties":{}}
    },{
        "name":"wb_diagram",
        "description":"Draw a diagram on the board you were let into, in one call. nodes: [{name, text?, shape?: rect|rrect|ellipse|tri|cylinder|diamond|hexagon|parallelogram|document|frame, group?, x?, y?, w?, h?, style?} (x and y together, in page units, place the node's top-left corner; w and h size it; a planned board is one call: give every node its box and the arrows route themselves)]; edges: [{from, to, label?, dir?: forward|back|both|none, style?}] naming nodes of this call; direction?: right|down; origin?: {x,y}. A node's text is a label bound to its shape (centred, wrapped, shrunk to fit), and an edge's label is bound to its arrow. style = {fill, stroke, stroke_width, dash, text_color, font_size, bold, italic, align, radius, opacity, route, avoid}: colours are blue|green|amber|red|purple|teal|grey|ink|black|white, light-<colour> for fills, or #rrggbb; stroke_width thin|normal|thick|heavy or a number; dash solid|dashed|dotted; font_size XS|S|M|L|XL or a number 0.006-0.1; align left|center|right; radius 0-0.5; opacity 0.05-1; route (arrows) straight|elbow|curve|lazy, avoid (arrows, true|false: keep off the other shapes). The same keys may also be written directly on the node or edge. Laid out for you; arrows stay attached when the shapes are moved. Returns the node names drawn and `quality` (fault counts for the whole board, see wb_read lint). A failed call says why in words. LIMITS: the page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625); an item placed past it is refused with an error naming the item and the bounds. Names and groups: 1 to 40 letters, digits, - or _ (no spaces; a group is only a tag, it draws nothing, so draw tier frames yourself as frame shapes). Text: in wb_diagram a node's text is up to 80 characters and 4 lines and an edge label up to 80 characters; in wb_edit a label or add_text is up to 200 characters; every op that takes ids (delete, move, set_style, reroute, order) takes up to 50 per op; a call carries up to 100 ops (wb_edit) or 40 nodes and 80 edges (wb_diagram), and the whole request may be up to 512 KiB on the local relay only (a shared board's request stays at 8 KiB).",
        "inputSchema":{"type":"object","properties":{
            "nodes":{"type":"array","maxItems":40,"items":{"type":"object"}},
            "edges":{"type":"array","maxItems":80,"items":{"type":"object"}},
            "direction":{"type":"string"},
            "origin":{"type":"object"}
        },"required":["nodes"]}
    },{
        "name":"wb_import",
        "description":"Import a diagram as editable shapes. Give mermaid: a flowchart (graph/flowchart TD|LR; nodes A[t] A(t) A([t]) A[(t)] A{t}; links --> --- -.-> ==> with |label|; subgraph) or the same nodes/edges/direction/origin as wb_diagram. Up to 40 nodes and 80 edges; no pictures. Returns the node names drawn.",
        "inputSchema":{"type":"object","properties":{
            "mermaid":{"type":"string","maxLength":8000},
            "nodes":{"type":"array","maxItems":40,"items":{"type":"object"}},
            "edges":{"type":"array","maxItems":80,"items":{"type":"object"}},
            "direction":{"type":"string"},
            "origin":{"type":"object"}
        }}
    },{
        "name":"wb_edit",
        "description":"Change items on the board, in one call (on a shared board only items YOU drew; in local mode any item) (all or nothing). ops: [{op, ...}] with op = add_shape {name, kind?: rect|rrect|ellipse|tri|cylinder|diamond|hexagon|parallelogram|document|frame, x, y, w?, h?, text? (the label bound to the shape; a frame's is its title), group? (a tag), style?} | set_group {id|ids, group (a tag, or null to clear)} (every op takes a shape by name OR id; a key an op does not take is refused with the valid list) | add_line {from, to, heads?: end|start|both|none, label? (bound to the arrow), style?} (from/to are shape names) | add_text {x, y, text, style? (text_color, font_size, bold, italic)} (free text) | set_style {id|ids, style?: {...}, heads?} | move {id|ids, dx, dy} (RELATIVE: moves by dx, dy from where the item is now, not to a place; `move_by` is the same op under a plainer name) | fit_frame {id (a frame), members: [shape names or ids], pad? (default 0.02), title_pad? (extra room on top for the frame title, default 0.04)} (sizes the frame to the union box of its members plus the padding; refused if it would pass the page) | resize {id, w, h} | repoint {id, from?, to?} (each end is a shape name, or {n, s, t}: n the shape, s the side 0 top, 1 right, 2 bottom, 3 left (or top|right|bottom|left), t 0-1 along that side, running clockwise (top: left to right, right: top to bottom, bottom: right to left, left: bottom to top); an end you give s or t for is PINNED and keeps that side and position through later moves and resizes, an end given as a plain name is free and is re-picked whenever a shape moves; a shape added earlier in the same call can be named) | reroute {id? | ids?: [..] | all?: true, unpin?: true} (re-pick the sides of the free ends and re-route; id or ids may name arrows, or shapes (every arrow on them); unpin first frees the pinned ends) | layout {mode?: columns|rows|tiers (columns: tiers run left to right and a tier's shapes stack; rows or tiers: tiers run top to bottom), tiers?: [[shape names or ids]..] | by?: group|arrows (group: + tier_order?: [group names]; arrows, the default: tiers from the arrows between the shapes, ordered to cut crossings; any other value is refused) | ids?: [..] | all?: true (frames excluded; not with tiers; at most 500 shapes in one layout; a frame named in tiers or ids is refused), order?: [shape names] (inside a tier), gap?, tier_gap?, align?: start|center|end, x?, y? (top left; default round where the shapes are now)} (puts shapes in tiers, keeps sizes, stays inside the page, re-routes the arrows; one undo step; refused with the page bounds if it cannot fit). add_line takes the same {n, s, t} per end. Arrows that share a side fan out in the order of their far ends, and parallel elbow runs keep a gap. Style label_dx / label_dy (-1.5..1.5, a nudge of an arrow's label from where the line puts it, in board units (page units: the page is 1 wide); the label then stays there; null clears), label_x / label_y (the label centre at an exact place, page units: x -1..2, y -0.5625..1.125; wins over label_dx/dy; the label stays and is never moved) and label_t (0-1, where along the route the label starts); label_max_width (0.05-3, a share of the board width) sets how wide a label grows before it wraps: it widens a label on a long level run and also narrows one; keep an arrow label to ONE line (a second line costs room and is flagged when it crowds); `layout {mode}` names a style of layout (columns|rows|tiers) while `tiers` is the list of shape names per tier; avoid:true (the default) keeps elbow and curve routes off every shape; with auto-contrast on, an arrow label's colour is its stroke darkened to 4.5:1 | copy {id, name? (shapes), dx?, dy?} | delete {id|ids} | set_text {id, text} (a shape's or arrow's label, or a text item; text null clears a label) | order {id|ids, to: front|back|forward|backward} (the stack: later items sit on top; shared boards: your own items only) | set_board {auto_contrast?: true|false, lint_page_lines?: true|false} (board settings; auto_contrast is on by default, lint_page_lines off; see below) | undo (takes back your last edit; it must be the FIRST op of the call, and any ops after it then run on the result; undo in any other place is refused). Auto-contrast: when on, setting a fill or opacity on a shape also stores a label colour that reads on it (ink or white, WCAG contrast >= 4.5 over the board) as its text colour; a text_color given later wins until the next fill change. wb_read reports board.auto_contrast. style = {fill, stroke, stroke_width, dash, text_color, font_size, bold, italic, align, radius, opacity, route, avoid}: colours blue|green|amber|red|purple|teal|grey|ink|black|white, light-<colour> for fills, or #rrggbb; fill none clears; stroke_width thin|normal|thick|heavy or a number; dash solid|dashed|dotted; font_size XS|S|M|L|XL or a number 0.006-0.1; align left|center|right; radius 0-0.5 (boxes); opacity 0.05-1; route straight|elbow|curve|lazy (arrows); avoid true|false (a routed arrow keeps off other shapes; default true). The same keys may be written directly on the op. Ids come from wb_read and stay the same when an item is moved, resized or restyled. Arrows stay joined to their shapes. On a shared board items of other people cannot be edited; in local mode anyone may edit anything, and an edited item is then yours. Returns `added` (new items), `changed` (items that existed and were edited) and `removed`, as ids, a lint list when what you added or changed has a layout fault (see wb_read lint), `label_box` ({arrow id: [x0,y0,x1,y1]} in page units, for each labelled arrow you added or changed, so a label can be placed in one edit), and `quality` ({total, counts per lint kind, crossings} for the whole board), which wb_diagram and wb_import return too. A refused call changes nothing and says which op failed as `op N (name): reason`. LIMITS: the page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625); an item placed past it is refused with an error naming the item and the bounds. Names and groups: 1 to 40 letters, digits, - or _ (no spaces; a group is only a tag, it draws nothing, so draw tier frames yourself as frame shapes). Text: in wb_diagram a node's text is up to 80 characters and 4 lines and an edge label up to 80 characters; in wb_edit a label or add_text is up to 200 characters; every op that takes ids (delete, move, set_style, reroute, order) takes up to 50 per op; a call carries up to 100 ops (wb_edit) or 40 nodes and 80 edges (wb_diagram), and the whole request may be up to 512 KiB on the local relay only (a shared board's request stays at 8 KiB).",
        "inputSchema":{"type":"object","properties":{
            "ops":{"type":"array","maxItems":100,"items":{"type":"object"}}
        },"required":["ops"]}
    },{
        "name":"wb_export",
        "description":"Export the board you were let into as one SVG picture (text, no scripts, no links). On the local whiteboard it writes the file and returns its absolute path and size, not the picture; give inline: true to get the SVG text as well, and file: NAME (1 to 40 letters, digits, - or _) to write exports/NAME.svg and replace it each time instead of adding a new numbered file. On a shared board it returns the SVG document.",
        "inputSchema":{"type":"object","properties":{
            "inline":{"type":"boolean","description":"also return the SVG text (local whiteboard)"},
            "file":{"type":"string","description":"stable file name, replaced on each export (local whiteboard)"}
        }}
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
pub async fn answer(
    body: &[u8],
    secret: Option<&str>,
    addr: &str,
    rooms: &Rooms,
    db: &Db,
    conn: u64,
    budget: &mut Budget,
) -> Option<Value> {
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
                let read = match session(rooms, secret).await {
                    Some((r, s)) => r.agent_read(s),
                    None => None,
                };
                return Some(match read {
                    Some(v) => text(id, &v.to_string(), false),
                    None => text(id, NOPE, true),
                });
            }
            if name == Some("wb_diagram") || name == Some("wb_import") {
                // The session first: a caller without one learns nothing and costs nothing.
                let Some((room, secret)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                let args = p.and_then(|p| p.get("arguments")).unwrap_or(&Value::Null);
                let mut converted = None;
                if name == Some("wb_import") {
                    if let Some(src) = args.get("mermaid") {
                        let Some(src) = src.as_str() else {
                            return Some(text(id, "mermaid: give text", true));
                        };
                        match crate::import::mermaid_to_args(src) {
                            Ok(mut v) => {
                                if let Some(o) = args.get("origin") {
                                    v["origin"] = o.clone();
                                }
                                converted = Some(v);
                            }
                            Err(why) => return Some(text(id, &why, true)),
                        }
                    }
                }
                let args = converted.as_ref().unwrap_or(args);
                let mut nonce = [0u8; 6];
                if getrandom::fill(&mut nonce).is_err() {
                    return Some(text(id, NOPE, true));
                }
                let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
                let nonce = format!("d{nonce}");
                let laid = match crate::diagram::layout(args, &nonce, room.auto_contrast()) {
                    Ok(l) => l,
                    Err(why) => return Some(text(id, &why, true)),
                };
                if let Err(why) = crate::edit::check_bounds(&laid.frames) {
                    return Some(text(id, &why, true));
                }
                return Some(
                    match room.agent_draw(secret, conn, laid.frames, db, budget) {
                        Ok(ids) => text(
                            id,
                            &json!({"drawn":ids.len(),"nodes":laid.nodes,"quality":room.quality_board()})
                                .to_string(),
                            false,
                        ),
                        Err(why) => text(id, &why, true),
                    },
                );
            }
            if name == Some("wb_render_src") {
                // Not listed: the local bridge's source for wb_render (the SVG and a box).
                let Some((room, _)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                let ids: Vec<String> = p
                    .and_then(|p| p.get("arguments"))
                    .and_then(|a| a.get("ids"))
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|i| i.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                return Some(match room.agent_render_src(&ids) {
                    Ok((svg, view)) => text(id, &json!({"svg":svg,"view":view}).to_string(), false),
                    Err(why) => text(id, &why, true),
                });
            }
            if name == Some("wb_export") {
                let Some((room, _)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                return Some(text(id, &room.agent_export(), false));
            }
            if name == Some("wb_edit") {
                let args = p.and_then(|p| p.get("arguments")).unwrap_or(&Value::Null);
                let mut nonce = [0u8; 6];
                if getrandom::fill(&mut nonce).is_err() {
                    return Some(text(id, NOPE, true));
                }
                let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
                let nonce = format!("e{nonce}");
                let Some((room, secret)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                let ops = args.get("ops").unwrap_or(&Value::Null);
                return Some(
                    match room.agent_edit(secret, conn, ops, &nonce, db, budget) {
                        Ok(v) => text(id, &v.to_string(), false),
                        Err(why) => text(id, &why, true),
                    },
                );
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
            let (Some(secret), Some(room)) = (secret, rooms.by_handle(handle).await) else {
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

    /// `answer`, run to its end from a test (which has a thread of its own to wait on).
    fn ans(
        b: &[u8],
        s: Option<&str>,
        addr: &str,
        rooms: &Rooms,
        db: &Db,
        conn: u64,
    ) -> Option<Value> {
        use crate::limits::Bucket;
        use std::sync::{Arc, Mutex};
        let mut budget = Budget::new(
            Arc::new(Mutex::new(Bucket::new(1.0e9, 0.0))),
            Arc::new(Mutex::new(Bucket::new(1.0e9, 0.0))),
        );
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(answer(
                b,
                s,
                addr,
                rooms,
                db,
                conn,
                &mut budget,
            ))
        })
    }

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

    #[tokio::test(flavor = "multi_thread")]
    async fn answers_and_refusals() {
        let rooms = Rooms::new(
            std::time::Duration::from_secs(60),
            crate::memory::Memory::new(usize::MAX / 2, 100),
        );
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-ans-{}.db", std::process::id()));
        let db = Db::open(&path.to_string_lossy()).unwrap();
        let a = |b: &str, s: Option<&str>| ans(b.as_bytes(), s, "1.2.3.4", &rooms, &db, 9);
        let v = a(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#, None).unwrap();
        assert_eq!(v["result"]["serverInfo"]["name"], "plasma-whiteboard");
        let v = a(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, None).unwrap();
        assert_eq!(v["result"]["tools"][3]["name"], "wb_edit");
        assert_eq!(v["result"]["tools"][4]["name"], "wb_export");
        assert_eq!(v["result"]["tools"][5]["name"], "wb_join");
        assert_eq!(v["result"]["tools"][1]["name"], "wb_diagram");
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

    #[tokio::test(flavor = "multi_thread")]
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
            ans(b.to_string().as_bytes(), s, "192.0.2.9", &rooms, &db, 9).unwrap()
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_read_of_an_empty_board_is_still_the_first_read() {
        use crate::db::{Db, Role};
        use crate::limits::{Bucket, Budget};
        use std::sync::{Arc, Mutex};
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-empty-{}.db", std::process::id()));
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
        let rpc = |name: &str, args: Value| {
            let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":args}});
            ans(
                b.to_string().as_bytes(),
                Some(secret),
                "192.0.2.9",
                &rooms,
                &db,
                9,
            )
            .unwrap()
        };
        let v = rpc("wb_join", json!({"handle":handle,"label":"me"}));
        let t = v["result"]["content"][0]["text"].as_str().unwrap();
        let code = t.rsplit(' ').next().unwrap();
        assert!(room.test_approve_agent(code));
        let read = || {
            let v = rpc("wb_read", json!({}));
            assert_eq!(v["result"]["isError"], false, "{v}");
            let t = v["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string();
            serde_json::from_str::<Value>(&t).unwrap()
        };
        // An empty board: the first read is the first, and shows no items.
        let one = read();
        assert_eq!(one["first"], true);
        assert_eq!(one["items"], json!([]));
        // Someone draws; the second read is not a first read and lists the change.
        room.handle(
            j.peer,
            r##"{"t":"s","id":"b1","c":"#000000","w":0.004,"pts":[0.1,0.1,0,0.3,0.4,0],"sh":{"k":"rect","n":"cyl_db","f":false}}"##,
            &db,
            &mut budget,
        );
        let two = read();
        assert_eq!(two["first"], false, "{two}");
        assert_eq!(two["changes"]["added"], json!(["b1"]), "{two}");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test(flavor = "multi_thread")]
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
            ans(b.to_string().as_bytes(), s, "192.0.2.9", &rooms, &db, 9).unwrap()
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
        // The agent draws a diagram: it lands whole, on its own layer, and the next read shows it.
        let mut heard = room.tx.subscribe();
        let d = rpc(
            "wb_diagram",
            json!({"nodes":[{"name":"app"},{"name":"store","shape":"cylinder"}],
                "edges":[{"from":"app","to":"store","label":"sql"}]}),
            Some(secret),
        );
        assert_eq!(d["result"]["isError"], false, "{d}");
        // ... and its pointer is passed on once, to everyone, at what it drew last.
        let mut cursors = 0;
        while let Ok(o) = heard.try_recv() {
            if o.text.as_str().starts_with(r#"{"t":"cu","l":"#) {
                cursors += 1;
            }
        }
        assert_eq!(cursors, 1);
        let c = read(Some(secret));
        let added = c["changes"]["added"].as_array().unwrap().len();
        assert_eq!(
            added, 3,
            "two shapes and an arrow, labels bound to them: {c}"
        );
        let by = |n: &str| {
            c["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["node"] == n)
                .unwrap()
                .clone()
        };
        assert_eq!(by("store")["label"], "store");
        assert_eq!(by("store")["node"], "store", "no cyl_ prefix on the name");
        let arrow = c["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == "arrow")
            .unwrap();
        assert_eq!(arrow["label"], "sql");
        let kinds: Vec<&str> = c["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"cylinder") && kinds.contains(&"arrow"));
        // The same names again are refused, and nothing half-drawn is left.
        let again = rpc(
            "wb_diagram",
            json!({"nodes":[{"name":"app"}]}),
            Some(secret),
        );
        assert_eq!(again["result"]["isError"], true);
        assert_eq!(read(Some(secret))["changes"]["added"], json!([]));
        // A bad diagram says why, in plain words.
        let bad = rpc("wb_diagram", json!({"nodes":[]}), Some(secret));
        assert_eq!(bad["result"]["isError"], true);
        // Import: a Mermaid flowchart lands as ordinary shapes and arrows; JSON goes the same way;
        // what is not in the subset is refused in words and draws nothing.
        for (src, n) in [
            ("graph TD\nr1[R] --> r2[S]", 3),
            ("graph TD\ne1(E) --> e2([F])", 3),
            ("graph TD\nc1[(C)] --> c2{D}", 3),
            ("graph LR\nl1 -->|http| l2", 3),
            ("graph LR\nw1[Web] -->|http| a1(API)\na1 --> d1[(DB)]", 5),
        ] {
            let m = rpc("wb_import", json!({"mermaid":src}), Some(secret));
            assert_eq!(m["result"]["isError"], false, "{src}: {m}");
            let c = read(Some(secret));
            assert_eq!(
                c["changes"]["added"].as_array().unwrap().len(),
                n,
                "{src}: {c}"
            );
        }
        let j = rpc(
            "wb_import",
            json!({"nodes":[{"name":"p"},{"name":"q"}],"edges":[{"from":"p","to":"q"}]}),
            Some(secret),
        );
        assert_eq!(j["result"]["isError"], false, "{j}");
        let _ = read(Some(secret));
        let nope = rpc(
            "wb_import",
            json!({"mermaid":"sequenceDiagram\nA->>B: hi"}),
            Some(secret),
        );
        assert_eq!(nope["result"]["isError"], true);
        assert_eq!(read(Some(secret))["changes"]["added"], json!([]));
        let nope = rpc("wb_import", json!({"mermaid":7}), Some(secret));
        assert_eq!(nope["result"]["isError"], true);
        // Another secret reads nothing.
        let other = rpc(
            "wb_read",
            json!({}),
            Some("ffffffffffffffffffffffffffffffff"),
        );
        assert_eq!(other["result"]["isError"], true);
        let _ = std::fs::remove_file(path);
    }

    /// Step 10: one call per edit tool, each against the agent's own drawing; the board it
    /// leaves is read back after every one.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_edits_what_it_drew_and_nothing_else() {
        use crate::db::{Db, Role};
        use crate::limits::{Bucket, Budget};
        use std::sync::{Arc, Mutex};
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-edit-{}.db", std::process::id()));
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
            ans(b.to_string().as_bytes(), s, "192.0.2.9", &rooms, &db, 9).unwrap()
        };
        let v = rpc(
            "wb_join",
            json!({"handle":handle,"label":"me"}),
            Some(secret),
        );
        let t = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(room.test_approve_agent(t.rsplit(' ').next().unwrap()));
        // A person's shape: the agent can see it but never change it.
        room.handle(
            j.peer,
            r##"{"t":"s","id":"h1","c":"#000000","w":0.004,"pts":[0.5,0.5,0,0.7,0.7,0],"sh":{"k":"rect","n":"human","f":false}}"##,
            &db,
            &mut budget,
        );
        let edit = |ops: Value| rpc("wb_edit", json!({"ops":ops}), Some(secret));
        let items = || -> Vec<Value> {
            let r = rpc("wb_read", json!({}), Some(secret));
            let v: Value =
                serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            v["items"].as_array().unwrap().clone()
        };
        let by_node = |n: &str| items().into_iter().find(|i| i["node"] == n).unwrap();
        // Not an agent: nothing.
        assert_eq!(
            rpc("wb_edit", json!({"ops":[{"op":"undo"}]}), None)["result"]["isError"],
            true
        );
        // add_shape (with text) and add_line (with a label).
        let r = edit(json!([
            {"op":"add_shape","name":"a1","x":0.1,"y":0.1,"text":"A"},
            {"op":"add_shape","name":"b1","kind":"ellipse","x":0.4,"y":0.1,"w":0.2,"h":0.1},
            {"op":"add_shape","name":"c1","kind":"cylinder","x":0.4,"y":0.3},
            {"op":"add_line","from":"a1","to":"b1","label":"go"}
        ]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(
            items().len(),
            1 + 3 + 1,
            "human + 3 shapes + line; labels are bound"
        );
        assert_eq!(by_node("c1")["kind"], "cylinder", "the given name is kept");
        assert_eq!(by_node("a1")["label"], "A");
        let line = items().into_iter().find(|i| i["kind"] == "arrow").unwrap();
        assert_eq!(line["from"]["n"], "a1");
        // move: the shape goes; its arrow follows and stays joined.
        let a = by_node("a1");
        let before = a["x"].as_f64().unwrap();
        let r = edit(json!([{"op":"move","id":a["id"],"dx":0.05,"dy":0.0}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        let a2 = by_node("a1");
        assert!((a2["x"].as_f64().unwrap() - before - 0.05).abs() < 1e-3);
        assert_eq!(a2["id"], a["id"], "a move keeps the id the agent knows");
        let line2 = items().into_iter().find(|i| i["kind"] == "arrow").unwrap();
        assert_eq!(line2["from"]["n"], "a1");
        assert_eq!(
            line2["id"], line["id"],
            "the arrow keeps its id when redrawn with it"
        );
        // resize.
        let r = edit(json!([{"op":"resize","id":by_node("a1")["id"],"w":0.3,"h":0.12}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert!((by_node("a1")["w"].as_f64().unwrap() - 0.3).abs() < 1e-3);
        // repoint: the arrow now ends at the cylinder.
        let line = items().into_iter().find(|i| i["kind"] == "arrow").unwrap();
        let r = edit(json!([{"op":"repoint","id":line["id"],"to":"c1"}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        let line = items().into_iter().find(|i| i["kind"] == "arrow").unwrap();
        assert_eq!(line["to"]["n"], "c1");
        // copy: a shape needs a name of its own; a taken name is refused.
        let r = edit(json!([{"op":"copy","id":by_node("b1")["id"],"name":"b2","dx":0.0,"dy":0.2}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert!((by_node("b2")["y"].as_f64().unwrap() - 0.3).abs() < 1e-3);
        let r = edit(json!([{"op":"copy","id":by_node("b1")["id"],"name":"b2"}]));
        assert_eq!(r["result"]["isError"], true);
        // set_text sets the shape's own label.
        let r = edit(json!([{"op":"set_text","id":by_node("a1")["id"],"text":"Alpha"}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(by_node("a1")["label"], "Alpha");
        // set_style: colours by name, a dash, a size; read back; the id stays.
        let id = by_node("a1")["id"].clone();
        let r = edit(json!([{"op":"set_style","id":id,
            "style":{"fill":"light-blue","stroke":"blue","dash":"dashed","font_size":"L","bold":true},
            "radius":0.3}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        let a3 = by_node("a1");
        assert_eq!(a3["id"], id);
        assert_eq!(a3["style"]["fill"], "#dbeafe");
        assert_eq!(a3["style"]["stroke"], "#2563eb");
        assert_eq!(a3["style"]["dash"], "dashed");
        assert_eq!(a3["style"]["font_size"], "L");
        assert_eq!(a3["style"]["bold"], true);
        assert_eq!(a3["kind"], "rrect", "a radius makes it rounded");
        // a style that is wrong is refused whole
        for st in [
            json!({"fill":"mauve"}),
            json!({"dash":"wavy"}),
            json!({"colour":"red"}),
            json!({"font_size":9}),
        ] {
            let r = edit(json!([{"op":"set_style","id":id,"style":st}]));
            assert_eq!(r["result"]["isError"], true, "{st}: {r}");
        }
        // add_text, an elbow arrow, a new kind with a style, in one call
        let r = edit(json!([
            {"op":"add_text","x":0.1,"y":0.6,"text":"note","style":{"font_size":"S","text_color":"red"}},
            {"op":"add_shape","name":"d1","kind":"diamond","x":0.7,"y":0.1,"text":"ok?","fill":"light-amber"},
            {"op":"add_line","from":"a1","to":"d1","route":"elbow","style":{"dash":"dotted","stroke":"grey"}}
        ]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(by_node("d1")["kind"], "diamond");
        assert_eq!(by_node("d1")["style"]["fill"], "#fef3c7");
        let note = items().into_iter().find(|i| i["text"] == "note").unwrap();
        assert_eq!(note["style"]["text_color"], "#dc2626");
        let el = items().into_iter().find(|i| i["to"]["n"] == "d1").unwrap();
        assert_eq!(el["route"], "elbow");
        assert_eq!(el["style"]["dash"], "dotted");
        // set_text on a text item still works
        let r = edit(json!([{"op":"set_text","id":note["id"],"text":"note 2"}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert!(items().iter().any(|i| i["text"] == "note 2"));
        // delete: the shape goes, and an arrow that joined it is left free, not dangling.
        let n = items().len();
        let b2_id = by_node("b2")["id"].clone();
        let r = edit(json!([{"op":"delete","id":by_node("b2")["id"]}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(items().len(), n - 1);
        // undo takes the delete back (a new id, the same shape).
        let r = edit(json!([{"op":"undo"}]));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(items().len(), n);
        assert_eq!(by_node("b2")["kind"], "ellipse");
        assert_eq!(by_node("b2")["id"], b2_id, "undo of a delete keeps the id");
        // The person's shape cannot be named, moved or deleted, and a bad call changes nothing.
        let n = items().len();
        for ops in [
            json!([{"op":"move","id":"h1","dx":0.1}]),
            json!([{"op":"delete","id":"h1"}]),
            json!([{"op":"set_text","id":"h1","text":"x"}]),
            json!([{"op":"move","id":by_node("a1")["id"],"dx":0.1},{"op":"delete","id":"nope"}]),
            json!([{"op":"add_shape","name":"human","x":0.0,"y":0.0}]),
            json!([{"op":"jump"}]),
            json!([]),
        ] {
            let r = edit(ops.clone());
            assert_eq!(r["result"]["isError"], true, "{ops}: {r}");
        }
        assert_eq!(items().len(), n);
        assert_eq!(by_node("human")["x"].as_f64().unwrap(), 0.5);
    }

    /// `wb_export` gives one SVG of the live board: shapes and escaped text, nothing that runs
    /// or loads, and only to a session that was let in.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_exports_the_board_as_plain_svg() {
        use crate::db::{Db, Role};
        use crate::limits::{Bucket, Budget};
        use std::sync::{Arc, Mutex};
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-export-{}.db", std::process::id()));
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
            ans(b.to_string().as_bytes(), s, "192.0.2.9", &rooms, &db, 9).unwrap()
        };
        // Not let in: refused, and nothing of the board comes out.
        assert_eq!(
            rpc("wb_export", json!({}), Some(secret))["result"]["isError"],
            true
        );
        assert_eq!(rpc("wb_export", json!({}), None)["result"]["isError"], true);
        let v = rpc(
            "wb_join",
            json!({"handle":handle,"label":"me"}),
            Some(secret),
        );
        let t = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(room.test_approve_agent(t.rsplit(' ').next().unwrap()));
        room.handle(
            j.peer,
            r##"{"t":"s","id":"h1","c":"#000000","w":0.004,"pts":[0.5,0.5,0,0.7,0.7,0],"sh":{"k":"rect","n":"human","f":false}}"##,
            &db,
            &mut budget,
        );
        let r = rpc(
            "wb_diagram",
            json!({"nodes":[{"name":"a","text":"<script>x</script> & \"q\""},{"name":"b"}],
                   "edges":[{"from":"a","to":"b"}]}),
            Some(secret),
        );
        assert_ne!(r["result"]["isError"], true, "{r}");
        let r = rpc("wb_export", json!({}), Some(secret));
        assert_ne!(r["result"]["isError"], true, "{r}");
        let svg = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(svg.starts_with("<svg") || svg.starts_with("<?xml"), "{svg}");
        assert!(svg.contains("&lt;script&gt;"), "text is escaped");
        for bad in ["<script", "foreignObject", "href=", "javascript:", "onload"] {
            assert!(!svg.contains(bad), "{bad} in {svg}");
        }
        assert!(svg.matches("<rect").count() + svg.matches("<path").count() >= 3);
    }

    /// The log check (A-248 step 12): the agent code writes no log line at all, and no line the
    /// relay does write names a secret, handle, code or label.
    #[test]
    fn nothing_that_logs_can_carry_an_agent_secret() {
        for (name, src) in [
            ("mcp.rs", include_str!("mcp.rs")),
            ("agent.rs", include_str!("agent.rs")),
            ("edit.rs", include_str!("edit.rs")),
            ("diagram.rs", include_str!("diagram.rs")),
            ("import.rs", include_str!("import.rs")),
        ] {
            // The test module's own text is after the first `#[cfg(test)]`.
            let code = src.split("#[cfg(test)]").next().unwrap();
            for bad in [
                "eprintln!",
                "println!",
                "print!",
                "dbg!",
                "log::",
                "tracing::",
            ] {
                assert!(!code.contains(bad), "{name} uses {bad}");
            }
        }
        for (name, src) in [
            ("lib.rs", include_str!("lib.rs")),
            ("room.rs", include_str!("room.rs")),
            ("db.rs", include_str!("db.rs")),
        ] {
            let code = src.split("#[cfg(test)]").next().unwrap();
            let mut rest = code;
            while let Some(i) = rest.find("eprintln!(") {
                let call = &rest[i..];
                let end = call.find(");").unwrap_or(call.len());
                let line = call[..end].to_lowercase();
                for word in ["secret", "handle", "code", "label", "token"] {
                    assert!(
                        !line.contains(word),
                        "{name}: a log line names {word}: {line}"
                    );
                }
                rest = &call[end..];
            }
        }
    }

    /// A board with one owner on it and one approved agent; the rest of the tests' setup.
    async fn board_with_agent(
        tag: &str,
        secret: &str,
    ) -> (
        std::sync::Arc<Rooms>,
        Db,
        std::sync::Arc<Room>,
        String,
        std::path::PathBuf,
    ) {
        use crate::db::Role;
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-{tag}-{}.db", std::process::id()));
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
        let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"wb_join","arguments":{"handle":handle,"label":"me"}}});
        let v = ans(
            b.to_string().as_bytes(),
            Some(secret),
            "192.0.2.9",
            &rooms,
            &db,
            9,
        )
        .unwrap();
        let t = v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        let code = t.rsplit(' ').next().unwrap().to_string();
        assert!(room.test_approve_agent(&code));
        (rooms, db, room, code, path)
    }

    /// F5: plans are built from the board as it stands and applied as a batch; many calls at
    /// once never leave a half-applied batch or two live shapes with one name.
    #[tokio::test(flavor = "multi_thread")]
    async fn edits_in_parallel_leave_a_board_that_adds_up() {
        use crate::limits::Bucket;
        use std::sync::{Arc, Mutex};
        let secret = "0123456789abcdef0123456789abcdef";
        let (rooms, db, room, _code, path) = board_with_agent("par", secret).await;
        let done: Vec<Vec<String>> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..4u64)
                .map(|t| {
                    let (room, db) = (&room, &db);
                    sc.spawn(move || {
                        let mut got = Vec::new();
                        for k in 0..5 {
                            let mut b = Budget::new(
                                Arc::new(Mutex::new(Bucket::new(1.0e9, 0.0))),
                                Arc::new(Mutex::new(Bucket::new(1.0e9, 0.0))),
                            );
                            let ops = json!([{"op":"add_shape","name":format!("t{t}k{k}"),
                                "x":0.1,"y":0.1}]);
                            let nonce = format!("p{t}{k}x");
                            if let Ok(said) =
                                room.agent_edit(secret, 20 + t, &ops, &nonce, db, &mut b)
                            {
                                for i in said["added"].as_array().unwrap() {
                                    got.push(i.as_str().unwrap().to_string());
                                }
                            }
                        }
                        got
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let r = ans(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"wb_read","arguments":{}}})
            .to_string()
            .as_bytes(),
            Some(secret),
            "192.0.2.9",
            &rooms,
            &db,
            9,
        )
        .unwrap();
        let v: Value =
            serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let items = v["items"].as_array().unwrap();
        let live: Vec<&str> = items.iter().filter_map(|i| i["id"].as_str()).collect();
        let added: Vec<&String> = done.iter().flatten().collect();
        assert!(!added.is_empty(), "some edit must land");
        for id in &added {
            assert!(
                live.contains(&id.as_str()),
                "{id} was reported added but is not live"
            );
        }
        let mut names: Vec<&str> = items.iter().filter_map(|i| i["node"].as_str()).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(n, names.len(), "two live shapes share a name");
        let _ = std::fs::remove_file(path);
    }

    /// F7: every call joins and leaves, yet the agent keeps one layer across them.
    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_calls_keep_one_layer() {
        let secret = "0123456789abcdef0123456789abcdef";
        let (rooms, db, _room, _code, path) = board_with_agent("lay", secret).await;
        let rpc = |name: &str, args: Value| {
            let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":args}});
            ans(
                b.to_string().as_bytes(),
                Some(secret),
                "192.0.2.9",
                &rooms,
                &db,
                9,
            )
            .unwrap()
        };
        for n in ["one", "two", "three", "four"] {
            let d = rpc("wb_diagram", json!({"nodes":[{"name":n}]}));
            assert_eq!(d["result"]["isError"], false, "{d}");
        }
        let r = rpc("wb_read", json!({}));
        let v: Value =
            serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let mut layers: Vec<u64> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["layer"].as_u64())
            .collect();
        assert!(layers.len() >= 4);
        layers.sort_unstable();
        layers.dedup();
        assert_eq!(layers.len(), 1, "one agent, one layer: {layers:?}");
        let _ = std::fs::remove_file(path);
    }

    /// F6: everything a join, a draw, an edit and a refused call put out (their answers and
    /// what the room sends to every connection) is searched for the secret, its hash and the
    /// handle. The relay's stderr lines are checked by the source scan above.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_and_an_edit_put_no_secret_in_anything_sent() {
        use crate::db::Role;
        let secret = "0123456789abcdef0123456789abcdef";
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-log-{}.db", std::process::id()));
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
        let mut heard = room.tx.subscribe();
        let handle = room.test_enable_agents();
        let mut log = String::new();
        let mut rpc = |name: &str, args: Value, s: Option<&str>| {
            let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":args}});
            let v = ans(b.to_string().as_bytes(), s, "192.0.2.9", &rooms, &db, 9).unwrap();
            log.push_str(&v.to_string());
            v
        };
        let v = rpc(
            "wb_join",
            json!({"handle":handle,"label":"me"}),
            Some(secret),
        );
        let code = v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .rsplit(' ')
            .next()
            .unwrap()
            .to_string();
        assert!(room.test_approve_agent(&code));
        rpc(
            "wb_diagram",
            json!({"nodes":[{"name":"a"},{"name":"b"}]}),
            Some(secret),
        );
        rpc(
            "wb_edit",
            json!({"ops":[{"op":"delete","id":"nope"}]}),
            Some(secret),
        );
        rpc(
            "wb_edit",
            json!({"ops":[{"op":"add_shape","name":"z","x":0.1,"y":0.1}]}),
            Some(secret),
        );
        rpc("wb_read", json!({}), Some(secret));
        rpc(
            "wb_read",
            json!({}),
            Some("ffffffffffffffffffffffffffffffff"),
        );
        while let Ok(o) = heard.try_recv() {
            log.push_str(o.text.as_str());
        }
        let hash: String = crate::keys::hash(secret)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(log.len() > 200, "the log has something in it");
        for (what, needle) in [("secret", secret), ("hash", hash.as_str())] {
            assert!(!log.contains(needle), "the {what} is in what was sent");
        }
        assert!(!log.contains(&handle), "the handle is in what was sent");
        let _ = std::fs::remove_file(path);
    }
}
