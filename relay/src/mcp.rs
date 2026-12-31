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

/// What `wb_read` was asked to leave out (A-270 r7 130). The read underneath is the same, so
/// `lint` and `changes` still cover the whole board.
struct Narrow<'a> {
    lint_only: bool,
    /// which of the chosen items to start the answer at (A-304)
    items_from: usize,
    kinds: Option<Vec<&'a str>>,
    ids: Option<Vec<&'a str>>,
    /// where in the fault list to start, and how many to give (A-270 r8 131)
    lint_from: usize,
    lint_max: usize,
}

impl<'a> Narrow<'a> {
    fn from_args(args: &'a Value) -> Result<Self, &'static str> {
        let list = |key: &str| match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_array()
                .and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
                .map(Some)
                .ok_or("kinds and ids: lists of names"),
        };
        let lint_only = match args.get("lint_only") {
            None | Some(Value::Null) => false,
            Some(v) => v.as_bool().ok_or("lint_only: true or false")?,
        };
        let num = |key: &str, default: usize| match args.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => v
                .as_u64()
                .map(|n| n as usize)
                .ok_or("items_from, lint_from and lint_max: whole numbers"),
        };
        Ok(Narrow {
            lint_only,
            items_from: num("items_from", 0)?,
            kinds: list("kinds")?,
            ids: list("ids")?,
            lint_from: num("lint_from", 0)?,
            lint_max: num("lint_max", 50)?.clamp(1, 500),
        })
    }

    /// The fault list the read carries: with `kinds` or `ids` it is the faults of those kinds or
    /// items only, and `lint_from` pages through it.
    fn lint(&self, room: &crate::room::Room) -> Value {
        room.lint_paged(
            self.kinds.as_deref(),
            self.ids.as_deref(),
            self.lint_from,
            self.lint_max,
        )
    }

    /// Whether `item` is one the read was asked for.
    fn keeps(&self, item: &Value) -> bool {
        let has = |list: &Option<Vec<&str>>, v: &Value| {
            list.as_ref()
                .is_none_or(|l| v.as_str().is_some_and(|s| l.contains(&s)))
        };
        // A shape is known to the agent by its name (`node`), an arrow by its id.
        has(&self.kinds, &item["kind"])
            && (has(&self.ids, &item["id"]) || has(&self.ids, &item["node"]))
    }

    fn apply(&self, mut read: Value) -> Value {
        if self.lint_only {
            if let Some(o) = read.as_object_mut() {
                for k in ["items", "items_total", "items_next", "truncated"] {
                    o.remove(k);
                }
            }
        }
        read
    }
}

fn tools() -> Value {
    json!({"tools":[{
        "name":"wb_read",
        "description":"Read the board you were let into: every item with id, kind, place, size, label, style and what arrows join (500 items a call: items_total counts them all, and when items_next is given, call again with items_from set to it; the layout checks look at the first 500 items and lint_unchecked counts the others), and what changed since your last read. A shape's or an arrow's text is its `label`; `style` lists only what is not the default (stroke, stroke_width, fill, dash, text_color, font_size, bold, italic, align, radius, opacity); an arrow has route straight|elbow|curve|lazy (all keep off other shapes unless avoid is false) and avoid. An item's id stays the same when it is moved, resized or restyled. `lint` lists layout faults on the board: text_overflow, label_overflow (shorten the text or widen the shape), label_overlap, label_clip, label_detached, label_ambiguous, arrow_crosses_shape, arrow_through_frame, contrast (text under 4.5:1, a line under 3:1), text_invisible, collinear_overlap, jog, facing_heads, junction, parallel_segments, short_final_run, end_at_corner, border_hug, shallow_entry, near_level (line the ends up), frame_title_covered, shared_anchor, crossings (a count, with `pairs` and `fix`), crosses_page_line (off unless set_board lint_page_lines true) and pair_lints_capped (only 500 arrows checked in pairs); fix them with wb_edit. `quality.readability` from wb_diagram/wb_edit is advice only (bends, detour, frame_size, flow, crossing_angle, colour). `board.page` gives the page bounds (x and y, min and max); `changes` lists added, changed and removed ids since your last read. Args: lint_only true (no items), kinds or ids (ids or names; only those items and faults). `lint` holds 50 faults, those with an op first; lint_total counts them, lint_truncated is true when some are left out, lint_from (lint_max, 1 to 500) pages on from lint_next. LIMITS: the page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625); an item placed past it is refused with an error naming the item and the bounds. Names: 1 to 40 letters, digits, - or _ (groups also spaces, (); a group is only a tag: wb_diagram group_frames draws its frame). Text: in wb_diagram a node's text is up to 80 characters and 4 lines and an edge label up to 80 characters; in wb_edit a label or add_text is up to 200 characters; every op that takes ids (delete, move, set_style, reroute, order) takes up to 50 per op; a call carries up to 100 ops (wb_edit) or 200 nodes and 400 edges (wb_diagram), and the whole request may be up to 512 KiB on the local relay only (a shared board's request stays at 8 KiB).",
        "inputSchema":{"type":"object","properties":{
            "items_from":{"type":"integer"},"lint_only":{"type":"boolean"},"lint_from":{"type":"integer"},"lint_max":{"type":"integer"},
            "kinds":{"type":"array","items":{"type":"string"}},
            "ids":{"type":"array","items":{"type":"string"}}
        }}
    },{
        "name":"wb_diagram",
        "description":"Draw a whole diagram in one call. For a clean layout, read wb_guide {use_case: \"architecture\"} first. Use Mermaid for a diagram: give mermaid, a flowchart (TD|LR|BT|RL; A[t] A(t) A([t]) A[(t)] A{t} A{{t}} A[/t/]; --> --- -.-> ==> <--> with |t|; A & B; subgraph) or sequenceDiagram (participant, actor, ->> -->> -> -->, Note, activate, alt, opt, loop, par); other lines are refused. Or place boxes yourself: nodes: [{name, text?, shape?: rect|rrect|ellipse|tri|cylinder|diamond|hexagon|parallelogram|document|frame|text (free text: no outline, takes no arrow), x?, y?, w?, h?, group?, level_with?, emphasis?, style?}]; edges: [{from, to, name?, label?, dir?: forward|back|both|none, from_side?, to_side?, label_side?, label_at?: start|end, emphasis?, style?}] (from and to are node names of this call; name is the arrow's id from then on, unique on the board; from_side and to_side: top|right|bottom|left, pinned; label_side: above|below|left|right of the line; emphasis: true marks the main path in safe-blue); direction?: right|down; origin?: {x,y} (start corner); align?: partners|none (default none; partners lines each arrow's ends up where its two shapes overlap); group_frames?: true (a frame per group; ignores align, level_with); groups?: {group: frame title} (else the group, _ as space, capitalised); colours?: {meaning: colour} (draws a small key). Without x and y the nodes are laid out for you. With x and y on a node (its top-left, page units; w and h its size) you place it yourself: give every node its box and the arrows route themselves, so a planned board is one call (when every node has x and y the fit check is skipped; w up to 3, h up to 1.6875; a node past the page is refused by name). level_with names another node of the call to line up with. Long box text: style wrap true (the shape grows taller). style keys are those of wb_edit and may also be written directly on the node or edge. Returns the node names drawn, `edges` ([{from, to, id, name, label_box}]), `quality` (whole board: fault counts and ids, `clean`, `readability`; see wb_read) and `notes` when something asked for could not be done. LIMITS (page, names, text, counts): see wb_read.",
        "inputSchema":{"type":"object","properties":{
            "mermaid":{"type":"string","maxLength":64000},
            "align":{"type":"string"},
            "nodes":{"type":"array","maxItems":200,"items":{"type":"object"}},
            "edges":{"type":"array","maxItems":400,"items":{"type":"object"}},
            "direction":{"type":"string"},
            "origin":{"type":"object"},
            "group_frames":{"type":"boolean"},
            "groups":{"type":"object"},
            "colours":{"type":"object"}
        }}
    },{
        "name":"wb_import",
        "description":"Import a diagram as editable shapes: mermaid text, or nodes and edges, as in wb_diagram (a sequence diagram takes origin only). Max 200 nodes, 400 edges; no pictures. Returns node names.",
        "inputSchema":{"type":"object","properties":{
            "mermaid":{"type":"string","maxLength":64000},
            "nodes":{"type":"array","maxItems":200,"items":{"type":"object"}},
            "edges":{"type":"array","maxItems":400,"items":{"type":"object"}},
            "direction":{"type":"string"},
            "origin":{"type":"object"},
            "align":{"type":"string"},
            "group_frames":{"type":"boolean"},
            "groups":{"type":"object"},
            "colours":{"type":"object"}
        }}
    },{
        "name":"wb_edit",
        "description":"Change items on the board in one call (all or nothing; on a shared board only items YOU drew, in local mode any item). ops: [{op, ...}], a shape is named by name or id, an arrow by its id, its name, or `from>to` (the shape names it joins), and a key an op does not take is refused with the valid list:\nadd_shape {name, kind?: rect|rrect|ellipse|tri|cylinder|diamond|hexagon|parallelogram|document|frame, x, y or level_with (a shape name: take that shape's y), w?, h?, text? (its bound label; a frame's is its title), group?, style?} | add_line {from, to, heads?: end|start|both|none, label?, style?} (from and to both {x, y}: a free line; else shape names, or {n, s, t | at}: n the shape, s the side 0 top|1 right|2 bottom|3 left or top|right|bottom|left, t 0-1 along that side, clockwise round the shape, so t 0 to 1 runs: top left to right, right top to bottom, bottom RIGHT TO LEFT, left BOTTOM TO TOP; at is t read left to right and top to bottom; an end given s or t is PINNED and keeps it through moves and resizes, a plain name is free and is re-picked when a shape moves) | add_text {x, y, text, style?} | set_text {id, text} (null clears a label) | set_style {id|ids, style?, heads?} | set_group {id|ids, group} (null clears) | move {id|ids, dx, dy} (RELATIVE, from where the item is now; move_by is the same) | resize {id, w, h} | repoint {id, from?, to?: a name or {n,s,t}; or from_side?, from_t?, to_side?, to_t?; soft?: true marks a printed fix} | reroute {id?|ids?|all?: true, unpin?: true} (re-pick the free ends and re-route; ids may name arrows or shapes) | layout {mode?: columns|rows|tiers, tiers?: [[names or ids]..] | by?: group|arrows (default arrows: tiers from the arrows, ordered to cut crossings; group takes tier_order?: [groups]), ids?|all?: true (not frames; up to 500 shapes), order?, gap?, tier_gap?, align?: start|center|end|partners (partners levels each shape with the mean centre of its line partners in earlier tiers), x?, y?} (puts shapes in tiers, keeps sizes, re-routes; one undo step; refused with the bounds if it cannot fit; several layout ops may share one call) | fit_frame {id (a frame), members: [ids], pad? (default 0.02), title_pad? (default 0.04)} (sizes the frame to its members; added with it, the frame needs no x,y) | add_stroke {points: [[x,y]..2-60000], style?} (one pen curve) | copy {id, name?, dx?, dy?} | delete {id|ids} | order {id|ids, to: front|back|forward|backward} | set_board {auto_contrast?, lint_page_lines?} | undo (the FIRST op of a call only).\nBy hand: wb_read sizes, compute every x, y, w, h, add_shape all, then add_line; pin an end ({n,s,t}) only where the picked side is wrong. Arrows that share a side fan out in the order of their far ends and parallel elbow runs keep a gap.\nLabels: an arrow label stays bound to its arrow and should be ONE line. label_dx and label_dy (-1.5..1.5, page units) nudge it; label_x and label_y put its centre exactly (x -1..2, y -0.5625..1.125; they win over dx/dy and the label is then never moved); label_t (0-1) is where along the route it starts; a label that does not fit its shape is drawn smaller, so a bigger box shows bigger text, up to font_size; label_max_width (0.05-3, a share of the board width, null clears) is how wide it grows before it wraps, which widens a label on a long run and also narrows one. Auto-contrast (default on): a fill or opacity also sets a text colour that reads on it (WCAG 4.5:1); a later text_color wins until the next fill change.\nstyle = {fill, stroke, stroke_width, dash, text_color, font_size, bold, italic, align, radius, opacity, route, avoid}: colours blue|green|amber|red|purple|teal|grey|ink|black|white, light-<colour> and light-safe-<colour> for fills, dark-<hue> for faint lines or text, safe-black|orange|sky|green|yellow|blue|vermillion|purple (Okabe-Ito, colour-blind safe: prefer these), or #rrggbb (fill none clears); stroke_width thin|normal|thick|heavy or a number; dash solid|dashed|dotted; font_size XS|S|M|L|XL or a number 0.006-0.1; align left|center|right; radius 0-0.5; opacity 0.05-1; wrap true (text keeps its size, wraps; the shape grows taller); route (arrows) straight|elbow|curve|lazy|smooth (default elbow; smooth is one S-curve); avoid true|false (default true: keep arrows off other shapes). Style keys may also be written directly on the node, edge or op.\nReturns `added`, `changed` and `removed` ids; `lint`, the FULL list of faults on the board after this call (see wb_read lint; no wb_read needed to fix); `label_box` ({arrow id: [x0,y0,x1,y1]} in page units for each labelled arrow you added or changed that is among the board's first 500 items (a later arrow gets none, here or in wb_read), so a label can be placed in one edit); and `quality` ({total, counts per lint kind, ids per lint kind, crossings, clean, readability} for the whole board, as wb_diagram and wb_import return it). A refused call changes nothing and says `op N (name): reason`. LIMITS (page, names, text, counts): see wb_read.",
        "inputSchema":{"type":"object","properties":{
            "ops":{"type":"array","maxItems":100,"items":{"type":"object"}}
        },"required":["ops"]}
    },{
        "name":"wb_export",
        "description":"Export the board you were let into, format svg (default: one picture, no scripts, no links) or mermaid (text to keep in git; importing it gives the same diagram). Both hold every item; in the svg of a board of more than 500 items, arrows after the first 500 are drawn more simply (they go round nothing and their labels are placed alone). On the local whiteboard it writes the file and returns its absolute path and size, not the content; inline: true returns the text too, file: NAME (1 to 40 letters, digits, - or _) writes exports/NAME.svg or .mmd and replaces it each time. On a shared board it returns the text.",
        "inputSchema":{"type":"object","properties":{
            "format":{"type":"string","enum":["svg","mermaid"]},
            "inline":{"type":"boolean","description":"also return the text (local whiteboard)"},
            "file":{"type":"string","description":"stable file name, replaced on each export (local whiteboard)"}
        }}
    },{
        "name":"wb_join",
        "description":"Ask to join a whiteboard. Needs the board's agent handle and a label. Returns a code to show the person at the board; they type it to let you in.",
        "inputSchema":{"type":"object","properties":{
            "handle":{"type":"string"},
            "label":{"type":"string"}
        },"required":["handle","label"]}
    },{
        "name":"wb_ribbon",
        "description":"Draw a ribbon chart (rows flowing through 2-6 ordered stages) in one call, as one undo step. name (1-24 letters, digits, - or _) is the chart: a repeat call with the same name redraws it in place. Read wb_guide {use_case: \"ribbon\"} before the first chart. stages: [{key, label?, note?, order?: auto|[values]}]; rows: [{<stage key>: value, ..}] up to 600; mark: lines (one per row, up to 230, default to 150 rows) | bands (flows merged, sized by the weight field; default above 150 rows or when weight is given); color_by: a stage key with colors {value: #rrggbb}; weight: row field for bands; direction: down|right; title?, footer?. Boxes sort by weight and are ordered to cut crossings unless the stage gives order; one text size per stage; labels hold a value and its count. Returns boxes, totals, crossings, items_added, quality and `checks` (ribbon_total, ribbon_merge, ribbon_order, row_text_size, print_text) found at draw time.",
        "inputSchema":{"type":"object","properties":{
            "name":{"type":"string"},"title":{"type":"string"},"footer":{"type":"string"},
            "color_by":{"type":"string"},"colors":{"type":"object"},"weight":{"type":"string"},
            "mark":{"type":"string"},"direction":{"type":"string"},
            "stages":{"type":"array","minItems":2,"maxItems":6,"items":{"type":"object"}},
            "rows":{"type":"array","maxItems":600,"items":{"type":"object"}}
        },"required":["name","stages","rows"]}
    },{
        "name":"wb_guide",
        "description":"Guidance for what you are about to make. With no argument: the use cases, one line each on when to take it. With use_case: that guide, whole. Read the one that fits before you draw, and the writing guide before you word titles and labels.",
        "inputSchema":{"type":"object","properties":{
            "use_case":{"type":"string"}
        }}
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
                "serverInfo":{"name":"plasma-whiteboard","version":crate::RELEASE},
                "instructions":crate::instructions::HOSTED
            }),
        )),
        "ping" => Some(ok(id, json!({}))),
        "tools/list" => Some(ok(id, tools())),
        "tools/call" => {
            let p = req.get("params");
            let name = p.and_then(|p| p.get("name")).and_then(Value::as_str);
            if name == Some("wb_guide") {
                // Fixed text, like the instructions: no session is needed for it.
                let use_case = p
                    .and_then(|p| p.get("arguments"))
                    .and_then(|a| a.get("use_case"));
                return Some(match crate::guides::answer(use_case) {
                    Ok(said) => text(id, &said, false),
                    Err(why) => text(id, &why, true),
                });
            }
            if name == Some("wb_read") {
                let Some((room, secret)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                // Checked before the read, which moves the "changed since" mark.
                let args = p.and_then(|p| p.get("arguments")).unwrap_or(&Value::Null);
                let narrow = match Narrow::from_args(args) {
                    Ok(n) => n,
                    Err(why) => return Some(text(id, why, true)),
                };
                let read = room.agent_read(secret, narrow.items_from, |i| narrow.keeps(i));
                return Some(match read {
                    Some(v) => {
                        let mut v = narrow.apply(v);
                        // the fault list is its own filter when it is the whole read
                        let wide = narrow.lint_only
                            || narrow.kinds.is_some()
                            || narrow.ids.is_some()
                            || narrow.lint_from > 0;
                        if wide {
                            if let (Some(o), Some(l)) =
                                (v.as_object_mut(), narrow.lint(&room).as_object())
                            {
                                o.extend(l.clone());
                            }
                        }
                        text(id, &v.to_string(), false)
                    }
                    None => text(id, NOPE, true),
                });
            }
            if name == Some("wb_diagram") || name == Some("wb_import") {
                // The session first: a caller without one learns nothing and costs nothing.
                let Some((room, secret)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                let args = p.and_then(|p| p.get("arguments")).unwrap_or(&Value::Null);
                let mut nonce = [0u8; 6];
                if getrandom::fill(&mut nonce).is_err() {
                    return Some(text(id, NOPE, true));
                }
                let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
                let auto = room.auto_contrast();
                let laid = match args.get("mermaid").filter(|m| !m.is_null()) {
                    Some(Value::String(src)) => crate::import::draw(src, args, &nonce, auto),
                    Some(_) => Err("mermaid: give text".to_string()),
                    None => crate::diagram::layout(args, &format!("d{nonce}"), auto),
                };
                let laid = match laid {
                    Ok(l) => l,
                    Err(why) => return Some(text(id, &why, true)),
                };
                if let Err(why) = crate::edit::check_bounds(&laid.frames) {
                    return Some(text(id, &why, true));
                }
                let texts: Vec<&str> = laid
                    .frames
                    .iter()
                    .filter(|f| f["sh"]["k"] == "text")
                    .filter_map(|f| f["sh"]["rf"].as_str())
                    .collect();
                if let Some(why) = room.name_clash(&laid.nodes, &laid.edges, &texts) {
                    return Some(text(id, &why, true));
                }
                return Some(
                    match room.agent_draw(secret, conn, laid.frames, db, budget) {
                        Ok(ids) => {
                            let mut said = json!({"drawn":ids.len(),"nodes":laid.nodes,
                                "edges":laid.edges,"quality":room.quality_board()});
                            if !laid.notes.is_empty() {
                                said["notes"] = json!(laid.notes);
                            }
                            text(id, &said.to_string(), false)
                        }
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
                let format = p
                    .and_then(|p| p.get("arguments"))
                    .and_then(|a| a.get("format"));
                return Some(match format {
                    None | Some(Value::Null) => text(id, &room.agent_export(), false),
                    Some(f) if f == "svg" => text(id, &room.agent_export(), false),
                    Some(f) if f == "mermaid" => text(id, &room.agent_export_mermaid(), false),
                    _ => text(id, "format: svg or mermaid", true),
                });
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
            if name == Some("wb_ribbon") {
                let args = p.and_then(|p| p.get("arguments")).unwrap_or(&Value::Null);
                let mut nonce = [0u8; 6];
                if getrandom::fill(&mut nonce).is_err() {
                    return Some(text(id, NOPE, true));
                }
                let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
                let nonce = format!("r{nonce}");
                let Some((room, secret)) = session(rooms, secret).await else {
                    return Some(text(id, NOPE, true));
                };
                return Some(
                    match room.agent_ribbon(secret, conn, args, &nonce, db, budget) {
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

    /// A made-up session value, put together here so that no scanner reads it as a real one.
    fn dummy() -> String {
        "0123456789abcdef".repeat(2)
    }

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
        assert_eq!(v["result"]["instructions"], crate::instructions::HOSTED);
        // every tool the hosted text names is one the hosted server has
        let listed = tools();
        let listed: Vec<&str> = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for rest in crate::instructions::HOSTED.split("wb_").skip(1) {
            let end = rest.find(|c: char| !c.is_ascii_lowercase() && c != '_');
            let name = format!("wb_{}", &rest[..end.unwrap_or(rest.len())]);
            assert!(listed.contains(&name.as_str()), "{name}");
        }
        // and so is every tool a guide names
        for (guide, text) in crate::guides::GUIDES {
            for rest in text.split("wb_").skip(1) {
                let end = rest.find(|c: char| !c.is_ascii_lowercase() && c != '_');
                let name = format!("wb_{}", &rest[..end.unwrap_or(rest.len())]);
                assert!(listed.contains(&name.as_str()), "{guide}: {name}");
            }
        }
        // a guide needs no session
        let v = a(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"wb_guide","arguments":{"use_case":"writing"}}}"#,
            None,
        )
        .unwrap();
        assert_eq!(v["result"]["isError"], false);
        assert_eq!(
            v["result"]["content"][0]["text"],
            crate::guides::answer(Some(&serde_json::json!("writing"))).unwrap()
        );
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
        let one = a(call, Some(&dummy())).unwrap();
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
        let secret: &str = &dummy();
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
        let secret: &str = &dummy();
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
        let secret: &str = &dummy();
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
            json!({"mermaid":"classDiagram\nA <|-- B"}),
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lint_only_read_of_a_dense_board_is_a_tenth_of_the_full_one() {
        use crate::db::{Db, Role};
        let path = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-mcp-narrow-{}.db", std::process::id()));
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
        let secret: &str = &dummy();
        let call = |name: &str, args: Value| {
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
        let v = call("wb_join", json!({"handle":handle,"label":"me"}));
        let t = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(room.test_approve_agent(t.rsplit(' ').next().unwrap()));
        let rpc = |name: &str, args: Value| {
            let answer = call(name, args);
            (
                answer["result"]["isError"] == true,
                answer["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            )
        };
        let nodes: Vec<Value> = (0..80)
            .map(|i| {
                json!({"name":format!("n{i}"),"text":format!("n{i}"),
                    "x":f64::from(i % 10) * 0.095,"y":f64::from(i / 10) * 0.065,"w":0.06,"h":0.04})
            })
            .collect();
        let (bad, drawn) = rpc("wb_diagram", json!({ "nodes": nodes }));
        assert!(!bad, "{drawn}");
        let drawn: Value = serde_json::from_str(&drawn).unwrap();
        assert_eq!(
            drawn["quality"]["counts"]["arrow_crosses_shape"], 0,
            "{drawn}"
        );
        let (_, full) = rpc("wb_read", json!({}));
        let (_, short) = rpc("wb_read", json!({"lint_only":true}));
        assert!(
            short.len() * 10 < full.len(),
            "{} {}",
            short.len(),
            full.len()
        );
        let (_, two) = rpc("wb_read", json!({"ids":["n3","n4"]}));
        let two: Value = serde_json::from_str(&two).unwrap();
        assert_eq!(two["items"].as_array().unwrap().len(), 2, "{two}");
        let (_, none) = rpc("wb_read", json!({"kinds":["arrow"]}));
        let none: Value = serde_json::from_str(&none).unwrap();
        assert_eq!(none["items"], json!([]), "{none}");
        assert!(rpc("wb_read", json!({"ids":"n3"})).0);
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
        let secret: &str = &dummy();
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
        let secret: &str = &dummy();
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

    /// ADR 0006: the example files through a real board, by either tool: drawn, exported, drawn
    /// again on an empty board, and the second export is the first byte for byte. A board that
    /// was changed since keeps its direction, its ids and its frames.
    #[tokio::test(flavor = "multi_thread")]
    async fn mermaid_text_comes_back_from_a_real_board() {
        let secret: &str = &dummy();
        for (k, src) in [
            include_str!("../../docs/examples/services.mmd"),
            include_str!("../../docs/examples/key-flow.mmd"),
            include_str!("../../docs/examples/sign-in.mmd"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut out: Vec<String> = vec![src.to_string()];
            for tool in ["wb_diagram", "wb_import"] {
                let tag = format!("mmd-{k}-{tool}");
                let (rooms, db, _room, _code, path) = board_with_agent(&tag, secret).await;
                let rpc = |name: &str, args: Value| {
                    let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":name,"arguments":args}});
                    let s = Some(secret);
                    let v = ans(b.to_string().as_bytes(), s, "127.0.0.1", &rooms, &db, 9).unwrap();
                    let said = v["result"]["content"][0]["text"].as_str().unwrap();
                    (said.to_string(), v["result"]["isError"] == true)
                };
                let (said, bad) = rpc(tool, json!({"mermaid": out.last()}));
                assert!(!bad, "{tag}: {said}");
                let (text, bad) = rpc("wb_export", json!({"format":"mermaid"}));
                assert!(!bad && !text.contains("Left out"), "{tag}: {text}");
                if k == 0 {
                    let (said, bad) = rpc(
                        "wb_edit",
                        json!({"ops":[{"op":"move","id":"cart","dx":0.0,"dy":0.01},
                            {"op":"add_shape","name":"extra","text":"New","x":-0.9,"y":-0.5}]}),
                    );
                    assert!(!bad, "{said}");
                    let (after, _) = rpc("wb_export", json!({"format":"mermaid"}));
                    assert!(after.starts_with("flowchart LR\n"), "{after}");
                    let lines = |t: &str| {
                        // the new shape may land inside a frame: then it is only further in
                        let mut v: Vec<String> = t.lines().map(|l| l.trim().into()).collect();
                        v.sort_unstable();
                        v
                    };
                    assert_eq!(lines(&after), lines(&format!("{text}  extra[\"New\"]\n")));
                }
                out.push(text);
                for (tool, args) in [
                    ("wb_export", json!({"format":"png"})),
                    ("wb_diagram", json!({"mermaid":7})),
                    (
                        "wb_diagram",
                        json!({"mermaid":"flowchart TD\nA","nodes":[]}),
                    ),
                    ("wb_diagram", json!({"mermaid":"gantt\ntitle x"})),
                ] {
                    assert!(rpc(tool, args.clone()).1, "{tool} {args}");
                }
                let _ = std::fs::remove_file(path);
            }
            assert_eq!(out[1], out[2]);
        }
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
            ("seq.rs", include_str!("seq.rs")),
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

    /// One `wb_diagram` call on a board of its own: what it answered.
    async fn drawn(tag: &str, args: Value) -> Value {
        called(tag, "wb_diagram", args).await
    }

    async fn called(tag: &str, tool: &str, args: Value) -> Value {
        let secret: &str = &dummy();
        let (rooms, db, _room, _code, path) = board_with_agent(tag, secret).await;
        let b = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":tool,"arguments":args}});
        let d = ans(
            b.to_string().as_bytes(),
            Some(secret),
            "192.0.2.9",
            &rooms,
            &db,
            9,
        )
        .unwrap();
        let _ = std::fs::remove_file(path);
        assert_eq!(d["result"]["isError"], false, "{d}");
        serde_json::from_str(d["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn advised(said: &Value) -> std::collections::BTreeSet<String> {
        said["quality"]["readability"]["faults"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                assert!(f["fix"].as_str().is_some_and(|s| !s.is_empty()), "{f}");
                f["lint"].as_str().unwrap().to_string()
            })
            .collect()
    }

    fn at(name: &str, x: f64, y: f64) -> Value {
        json!({"name":name,"x":x,"y":y,"w":0.16,"h":0.08})
    }

    fn with(mut v: Value, k: &str, val: Value) -> Value {
        v[k] = val;
        v
    }

    fn link(from: &str, to: &str, route: &str) -> Value {
        json!({"from":from,"to":to,"route":route})
    }

    /// A-270 95: two boxes, an arrow each way on the facing sides, heads across a small gap.
    #[tokio::test(flavor = "multi_thread")]
    async fn arrows_both_ways_across_a_small_gap_are_facing_heads() {
        let end = |n: &str, s: &str| json!({"n":n,"s":s,"t":0.5});
        let said = called(
            "facing",
            "wb_edit",
            json!({"ops":[
                {"op":"add_shape","name":"a","x":0.1,"y":0.2,"w":0.2,"h":0.1},
                {"op":"add_shape","name":"b","x":0.32,"y":0.2,"w":0.2,"h":0.1},
                {"op":"add_line","from":end("a","right"),"to":end("b","left")},
                {"op":"add_line","from":end("b","left"),"to":end("a","right")}]}),
        )
        .await;
        let found = said["lint"]
            .as_array()
            .is_some_and(|l| l.iter().any(|f| f["lint"] == "facing_heads"));
        assert!(found, "{said}");
    }

    /// A-281: each readability lint, entered through the tool.
    #[tokio::test(flavor = "multi_thread")]
    async fn readability_lints_say_what_to_change() {
        let frame = |name: &str, x: f64, y: f64, w: f64, h: f64| json!({"name":name,"shape":"frame","x":x,"y":y,"w":w,"h":h});
        let mut crowd = vec![frame("f", -0.05, -0.1, 1.0, 0.6)];
        crowd.extend((0..8).map(|i| {
            at(
                &format!("n{i}"),
                f64::from(i % 4) * 0.22,
                f64::from(i / 4) * 0.2,
            )
        }));
        let fills = [
            "blue",
            "green",
            "amber",
            "red",
            "purple",
            "teal",
            "grey",
            "light-blue",
        ];
        let many: Vec<Value> = fills
            .iter()
            .enumerate()
            .map(|(i, f)| with(at(&format!("c{i}"), i as f64 * 0.22, 0.0), "fill", json!(f)))
            .collect();
        let row = |n: &[&str]| -> Vec<Value> {
            n.iter()
                .enumerate()
                .map(|(i, n)| at(n, i as f64 * 0.3, 0.0))
                .collect()
        };
        let cases = [
            ("frame_size", json!({"nodes":crowd})),
            ("colour", json!({"nodes":many})),
            (
                "decoration",
                json!({"nodes":[with(at("a",0.0,0.0),"shadow",json!(true))]}),
            ),
            (
                "label_style",
                json!({"nodes":[at("a",0.0,0.0),at("b",0.3,0.0),
                    with(at("c",0.6,0.0),"font_size",json!("L"))]}),
            ),
            (
                "bends",
                json!({"nodes":[at("a",0.0,0.0),at("b",0.5,0.3)],
                    "edges":[{"from":"a","to":"b","from_side":"right","to_side":"left","route":"elbow"}]}),
            ),
            (
                "peer_alignment",
                json!({"nodes":[at("a",0.0,0.0),at("b",0.006,0.2)]}),
            ),
            (
                "crossing_angle",
                json!({"nodes":[at("a",0.0,0.0),at("b",1.0,0.2),at("c",0.0,0.2),at("d",1.0,0.0)],
                    "edges":[link("a","b","straight"),link("c","d","straight")]}),
            ),
            (
                "detour",
                json!({"nodes":[with(at("a",0.0,0.0),"h",json!(0.3)),
                        with(at("b",0.34,0.0),"h",json!(0.3))],
                    "edges":[{"from":"a","to":"b","from_side":"left","to_side":"right","route":"elbow"}]}),
            ),
            (
                "flow",
                json!({"nodes":row(&["a","b","c","d","e"]),
                    "edges":[link("a","b","elbow"),link("b","c","elbow"),link("c","d","elbow"),
                        link("e","d","elbow")]}),
            ),
            (
                "mixed_edge_style",
                json!({"nodes":row(&["a","b","c"]),
                    "edges":[link("a","b","elbow"),link("b","c","curve")]}),
            ),
            (
                "group_gap",
                json!({"nodes":[frame("f",-0.02,-0.05,0.4,0.45),frame("g",0.39,-0.05,0.4,0.45),
                    at("a",0.0,0.0),at("b",0.0,0.2),at("c",0.41,0.0),at("d",0.41,0.2)]}),
            ),
        ];
        for (lint, args) in cases {
            let said = drawn(&format!("read-{lint}"), args).await;
            for f in said["quality"]["readability"]["faults"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let fix = f["fix"].as_str().unwrap_or("");
                let names_op = fix.contains("\"op\"")
                    || fix.contains("see the op for")
                    || fix.ends_with("move the shapes")
                    || fix.ends_with("then lint again")
                    || f["lint"] == "label_style";
                assert!(names_op, "{lint}: {f}");
            }
            assert!(advised(&said).contains(lint), "{lint}: {}", said["quality"]);
        }
        // contrast is a fault, so it shows in the one verdict
        let said = drawn(
            "read-contrast",
            json!({"nodes":[with(at("a",0.0,0.0),"text_color",json!("amber"))]}),
        )
        .await;
        assert_eq!(
            said["quality"]["counts"]["contrast"], 1,
            "{}",
            said["quality"]
        );
        assert_eq!(said["quality"]["clean"], false, "{}", said["quality"]);
        let plain = drawn(
            "read-plain",
            json!({"nodes":row(&["a","b"]),"edges":[link("a","b","elbow")]}),
        )
        .await;
        assert_eq!(plain["quality"]["readability"], Value::Null, "{plain}");
    }

    /// A-281: the auto layout draws no crossing where an order without one exists.
    #[tokio::test(flavor = "multi_thread")]
    async fn auto_layout_draws_without_crossings() {
        let said = drawn(
            "uncross",
            json!({"nodes":[{"name":"a"},{"name":"b"},{"name":"c"},{"name":"d"}],
                "edges":[{"from":"a","to":"d"},{"from":"b","to":"c"}]}),
        )
        .await;
        assert_eq!(said["quality"]["crossings"], 0, "{said}");
    }

    /// Writes past the test harness's capture, so a passing run's log carries the time.
    fn timing(what: &str, took: std::time::Duration) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "TIMING {what}: {took:?}");
    }

    /// A-281: a dense board is built in one call; advice is listed and nothing is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dense_diagram_is_built_in_one_call() {
        let mut nodes = Vec::new();
        for (side, x0) in [("l", -0.95), ("r", 0.55)] {
            nodes.push(json!({"name":side,"shape":"frame","x":x0,"y":-0.52,"w":1.42,"h":1.6}));
            for (half, y0) in [("t", -0.45), ("b", 0.31)] {
                let inner = format!("{side}{half}");
                nodes.push(json!({"name":inner,"shape":"frame","x":x0 + 0.04,"y":y0,
                    "w":1.34,"h":0.72}));
                for i in 0..20 {
                    nodes.push(json!({"name":format!("{inner}{i}"),
                        "x":x0 + 0.09 + f64::from(i % 4) * 0.32,
                        "y":y0 + 0.07 + f64::from(i / 4) * 0.125,"w":0.16,"h":0.07}));
                }
            }
        }
        let names: Vec<String> = nodes
            .iter()
            .filter(|n| n["shape"] != "frame")
            .map(|n| n["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!((names.len(), nodes.len()), (80, 86));
        let edges: Vec<Value> = (0..150)
            .map(|i| {
                let (from, step) = if i < 80 { (i, 1) } else { (i - 80, 4) };
                json!({"from":names[from],"to":names[(from + step) % 80]})
            })
            .collect();
        let t = std::time::Instant::now();
        let said = drawn("dense", json!({"nodes":nodes,"edges":edges})).await;
        timing("dense planned 80 nodes/150 edges/6 frames", t.elapsed());
        assert_eq!(said["drawn"], 236, "{}", said["quality"]);
        assert!(!advised(&said).is_empty(), "{}", said["quality"]);

        let nodes: Vec<Value> = (0..100).map(|i| json!({"name":format!("n{i}")})).collect();
        let edges: Vec<Value> = (0..200)
            .map(|i| {
                let (from, step) = if i < 100 { (i, 1) } else { (i - 100, 7) };
                json!({"from":format!("n{from}"),"to":format!("n{}", (from + step) % 100)})
            })
            .collect();
        let t = std::time::Instant::now();
        let said = drawn("dense-auto", json!({"nodes":nodes,"edges":edges})).await;
        timing("dense auto 100 nodes/200 edges", t.elapsed());
        assert_eq!(said["drawn"], 300, "{}", said["quality"]);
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
        let secret: &str = &dummy();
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
        let secret: &str = &dummy();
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
        let secret: &str = &dummy();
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
