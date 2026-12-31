# Whiteboard wire protocol (v1)

The contract between the page (`web/`) and the relay (`relay/`). Change both sides together.

## Links and keys

- A board has two keys. Each is 24 characters of base64url (144 bits).
  - **Edit key:** random, made when the board is created.
  - **View key:** `base64url(HMAC-SHA256(key = edit key, msg = "wb-view-v1"))`, first 24 characters.
    An edit key gives the view key; a view key gives nothing else.
- The database stores only SHA-256 hashes of both keys.
- Link form: `https://host/b/<key>`. The same page serves both; the relay decides the role from the key.
- `POST /api/boards` (no body) returns `201 {"edit":"<key>","view":"<key>"}`. `429` when one address makes
  boards too fast, `503` when storage is near its quota.
- `GET /` serves the page, which calls `POST /api/boards` and moves to `/b/<edit key>` with
  `history.replaceState` (no reload).

## Text annotations

A text annotation is stored in the same log as strokes and belongs to its author's layer, so hide, delete,
restore, undo and ordering work the same way. It is never edited in place: the page edits one by undoing it
and sending a new one. The page draws it in a sans-serif font, line height 1.25, anchored at its top left.

Zoom and pan are local to each browser and never go on the wire.

## Crumple and the shelf

A board has one sheet in use and a shelf of up to five crumpled sheets. Crumpling renumbers the sheet's
strokes from sheet 0 to a new sheet number; nothing is copied or rewritten. A sixth crumple deletes the
oldest shelved sheet for good. Undo and layer delete or restore act on the sheet in use only. The limit of
10,000 strokes counts the sheet in use and the shelf together.

## Coordinates

Points are flat arrays of `x, y, pressure` triples. The unit is the width of one page. The centre page is `x` 0 to 1, `y` 0 to 0.5625; the surface is a 3 by 3 grid of pages around it, so `x` runs from -1 to 2 and `y` from -0.5625 to 1.125. Pressure is 0 to 1. The relay clamps points to these ranges.
The relay clamps values to those ranges and writes them back out rounded to 5 decimals.

## WebSocket

`GET /ws`, text frames, one JSON object per frame, the field `t` names the message. Frames over 1 MiB close
the connection. The key is sent in the first message, never in the URL.

### Client to relay

| `t` | Fields | Meaning |
| --- | --- | --- |
| `join` | `key`, `who` | Must be the first message, within 10 s. `who` is the browser's contributor secret for this board (16 to 64 characters of `[A-Za-z0-9_-]`), kept in `localStorage`. Viewers send `who: null`. |
| `b` | `id`, `c`, `w` | Begin a live stroke. `id`: 1 to 40 characters of `[A-Za-z0-9_-]`, unique in the board. `c`: `#rrggbb`. `w`: width in board units, over 0 and at most 0.2. |
| `p` | `id`, `pts` | More points for my live stroke. |
| `e` | `id`, `c`, `w`, `pts` | End my live stroke. `pts` is the final simplified point list. If it is missing or empty the relay keeps the points it collected from `p`. `c` and `w` repeat the values from `b`, so that when the relay has no live stroke with this `id` (the stroke began while offline) it stores the stroke as if it were an `s`. |
| `s` | `id`, `c`, `w`, `pts`, `txt`?, `sh`? | A whole finished stroke in one message. With `txt` it is a **text annotation**: `pts` is then exactly one point (the top left of the text), `w` is the font size in board units, and `txt` is 1 to 500 characters on at most 20 lines, with no control characters other than newline. Used to resend strokes that were not confirmed before a disconnect. Sending an `id` the relay already holds is not stored twice: if it is still that layer's stroke on the sheet in use it is confirmed again with `ok`; otherwise (crumpled, deleted with its layer, undone, or another layer's) the sender gets `u` for it. With `sh` it is a **shape** or an **arrow** (see Shapes below), never text as well. |
| `u` | `id` | Undo one of my own strokes. |
| `ld` | `l` | Delete layer `l` for everyone (any editor). |
| `lr` | `l` | Restore the deleted strokes of layer `l` (any editor). |
| `cr` | | Crumple: move everything on the sheet in use to the shelf and start blank (any editor). Ignored on a blank sheet. |
| `un` | `k` | Bring crumpled sheet `k` back (any editor). The sheet in use, if it has anything on it, is crumpled in its place. |
| `sv` | `k` | Ask for the strokes of crumpled sheet `k`, to draw a preview. |
| `nm` | `n`, `c` | My label: a display name (1 to 24 characters) and my colour `#rrggbb`. Kept in memory only while the board is open; the browser sends it after every `hello`. |
| `pg` | `pts` | An attention ping: a shape (2 to 300 points) shown to everyone for a few seconds. Never stored. At most one every 150 ms per contributor; one that is refused is answered with `no` and an empty `id`. |
| `x` | `a` | One change made of several parts: `a` is 1 to 256 `s` and `u` messages of my own layer (a move, restyle, fill, group or ungroup of a selection), applied together or not at all. If any part is refused, none is applied: I get `no` for each new item and an `e` with my own copy of each item I meant to remove, so my board matches the relay again. |

Messages from a viewer other than `join` are ignored.

#### Shapes and arrows (`sh`)

A shape or an arrow is an `s` item whose `pts` is exactly two points (6 numbers: x, y, pressure
twice). Like every item it is immutable: moving or restyling one is an undo `u` plus a new `s`
under a new `id`, sent together in one `x`.

- **Shape:** `{"k":<kind>,"n":<node>,"f":<bool>,"fc"?,"d"?,"g"?}` plus the label and look keys
  below. `<kind>` is `rect`, `ellipse`, `tri`, `cyl` (cylinder), `diamond`, `hex`, `para`
  (parallelogram), `doc` (document) or `frame` (a titled container, always drawn behind what is
  not a frame). A `rect` whose node name starts `cyl_` is read as a cylinder too (old boards);
  new cylinders are `cyl` and keep the name they are given. `pts` holds two
  opposite corners of its box. `n` names the shape (the same characters as an `id`) and is kept when
  it is moved, so arrows attached to it follow. Only one layer may hold a node name: an item whose
  `n` is held by a live shape of another layer is refused. `f`: filled in `c`, else outlined at
  width `w`. `fc` (`#rrggbb`, from the paint bucket) fills the inside in that colour while the
  outline stays `c`.
- **Arrow (a straight line):** `{"k":"line","h":"none"|"end"|"start"|"both","a":<end>?,"b":<end>?,"d"?,"g"?}`.
  `pts` holds where its start and end were drawn. Bend nodes `w` (`[[x,y],..]`) make it
  a bent or elbow route. `h` says which ends carry an arrowhead. An end
  that is absent is free, at its drawn point; an attached end is `{"n":<node>,"s":<side>,"t":<t>}`:
  side `s` 0 to 3 of shape `n`, and `t` 0 to 1 along that side, so it stays on the same spot of the
  shape however the shape moves or resizes. The two ends never name the same shape. An end whose
  shape is gone, or on a hidden layer, falls back to its drawn point.
  An attached end may carry `"p"`: 1 pins its side, 2 pins side and `t`; absent means free, and a
  free end's side is re-picked when a shape moves. A line may carry `"lw"` (0.05 to 3): the widest
  its label may grow, as a share of the board width. A line may also carry `"lx"` and `"ly"` (each
  -1.5 to 1.5, a share of the board width): a hand nudge of its label from where the line would put it,
  which keeps the label to that spot (the placer does not move it again), and `"lt"` (0 to 1): where
  along the route the label starts. All of these are optional and only on arrows. The board file adds a derived
  top-level `"arrows"` list, `{id, from, to}` with `{n, s, t, pinned}` per end, ignored on load.
- **Label and look (shapes and arrows):** the text of a shape or an arrow is part of it, so it
  moves, resizes and restyles with it. A shape's label is centred in the area inside its outline
  (an ellipse about 0.7 of its width, a cylinder below its top cap, a triangle its lower part), a
  frame's is its title at the top left, an arrow's sits at the middle of its route beside the line
  on a white halo. It wraps to the width and shrinks to a floor, then is cut with an ellipsis. The
  keys, all optional and written in this order after `fc` (shapes) or after the bends (arrows):
  `l` the label (1 to 200 characters), `tc` its colour (`#rrggbb`; absent: the outline colour),
  `fs` its size in board units (0.006 to 0.1; absent: the default for the kind), `tb` and `ti`
  bold and italic (`true`, else left out), `ta` alignment (`"l"`, `"c"`, `"r"`), `rr` a box's
  corner radius as a share of its shorter side (0 to 0.5), `rt` an arrow's routing style
  (`"elbow"` square corners, `"curve"` rounded corners, `"lazy"` a smooth spline; absent: its own
  nodes) with `av` `false` when it need not keep off the other shapes (arrows only; `av` needs
  `rt`), `o` opacity of the whole item (0.05 to 1; absent: opaque), then `rf`. A routed arrow
  leaves and enters each shape square to the side it is attached to; its nodes `w` are the
  router's (shared by the page and the relay, `route.rs`) and are written again whenever a
  shape moves. Moving one of its nodes by hand drops `rt`. The outline colour is the item's `c`, its width `w`, its dash `d`
  and its fill `fc`.
- **Stable reference (`rf`):** a shape, arrow, text annotation or freehand group may carry `rf`,
  a name (the characters of an `id`) that an edit keeps. An item is immutable, so an edit is an
  undo plus a new `s` under a new `id`, but the new one carries the old `rf`; an agent tool reports
  and accepts `rf` as the item's id, so ids stay put across moves, resizes and restyles. A copy
  gets a new `rf`.
- **Text style:** a text annotation may carry `{"k":"text","b"?:true,"i"?:true,"rf"?,"g"?}`: bold and
  italic. It has `txt` and one point, as without `sh`.
- **Freehand groups:** a freehand stroke carries `{"k":"ink","g":[..]}` only to say which groups
  it is in (and an `rf`, after the groups).
- `d` is the line style of a shape's outline or an arrow: `"dash"` or `"dot"`; absent is solid.
- `g` is the groups an item is in, outermost first: 1 to 8 distinct ids. Selecting one item of a
  group selects the whole outermost group. Grouping and ungrouping rewrite `g` on every member, in
  one `x`.
- The relay refuses any other key or value, and stores and sends `sh` in one canonical form
  (`t` to 4 decimals, `fc` in lower case, `false` flags left out of text).
- Where one arrow crosses an earlier one (in `q` order), a viewer may have the later one drawn
  with a small ripple at the crossing, to show that the two do not join. It is off unless that
  viewer turns it on. It is drawing only; nothing about it is sent.

#### Eraser strokes

An eraser pass is a freehand stroke (no `txt`, and no `sh` other than its groups) in one of two
reserved colours, compared without regard to case. Its `w` is the width it erases. It takes away
what was drawn before it in `q` order and nothing drawn after it.

- `#fffffe` erases **handwriting only**: freehand strokes. Shapes, arrows and text stay whole
  under it. This is what the eraser sends from v0.3.2 on.
- `#ffffff` erases **everything drawn**: handwriting, shapes, arrows and text. The eraser sends
  it when its "Also erase into shapes" switch is on, and every eraser stroke made before v0.3.2
  carries it.

An eraser stroke removes what was drawn and never paints, and the paper and its grid are not
items, so no eraser stroke hides them. Only freehand strokes are read this way: a white shape
or white text is drawn. The page never offers either colour for drawing. To the relay an eraser
stroke is a stroke like any other, so the relay did not change for this.

A page older than v0.3.2 knows neither rule: it paints every eraser stroke in its colour over
everything under it, the grid included. A freehand stroke that such a page drew in exactly
`#fffffe` reads as an eraser pass from v0.3.2 on.

### Relay to client

| `t` | Fields | Meaning |
| --- | --- | --- |
| `hello` | `role`, `me`, `view`, `layers`, `shelf` | Sent after a good `join`. Each layer is `{l, c, del, n}` (`n`: name or null). `role` is `edit` or `view`. `me` is my layer number (null for viewers). `view` is the view key: sent to every edit-key holder, including one joined as a viewer because the board had no room for another contributor; null for view-key holders. `layers` is `[{l, c, del}]`: layer number, assigned colour, and whether it holds deleted strokes that can be restored. `shelf` is `[{k, n}]`: the crumpled sheets, oldest first, with their sheet number and item count. **The client drops all board state when it receives this**; the snapshot follows. |
| `ss` | `a` | Snapshot chunk: an array of finished items `{id, l, q, c, w, pts}` in `q` order. A text annotation also has `txt`; a shape or an arrow also has `sh`. |
| `ready` | | Snapshot complete. The client now resends unconfirmed strokes with `s`. |
| `b` | `id`, `l`, `c`, `w` | Someone began a live stroke. |
| `p` | `id`, `pts` | Points for a live stroke. |
| `e` | `id`, `l`, `q`, `c`, `w`, `pts`, `txt`?, `sh`? | A stroke, text annotation, shape or arrow was committed. If a live stroke with this `id` exists it is replaced. Not sent to the author. |
| `x` | `a` | Someone's `x` was applied: `a` holds its parts in order, `u` for each item taken away and then `e` for each new one. Apply them as one change. Not sent to the author, who gets `ok` for each new item. |
| `ok` | `id`, `q` | To the author: the stroke is committed to storage, with sequence number `q`. It is sent only after the commit, so the page may forget its own copy. A stroke that fails to store gets no `ok`: the board ends every connection with `busy`, and the page resends it on reconnect. |
| `no` | `id`, `m` | To the author: the stroke was refused (board full, server out of memory, storage full, bad data). The client removes it. With an empty `id` and no `op` it was a ping (`pg`) that was refused; nothing was on the board. With `op` (`cr`, `un`, `sv`, `lr`) that whole-board request was not done, and `m` says why in words for the user. |
| `u` | `id` | A stroke was removed (undone, or a live stroke abandoned). Not sent to the author of an undo. |
| `l` | `l`, `c` | A new layer (a new contributor joined). Sent to everyone. |
| `ld` | `l` | Layer `l` was deleted: drop its finished strokes and mark it restorable. Sent to everyone, including the sender. |
| `lr` | `l`, `a` | Layer `l` was restored: `a` holds its strokes; insert them by `q`. Sent to everyone. |
| `cr` | `k`, `by`, `drop`, `shelf` | The sheet was crumpled into shelf entry `k` by layer `by`: drop every stored item (keep your own unconfirmed ones; they land on the new sheet) and clear every layer's `del`. `drop` is the sheet number thrown away to keep the shelf at five, or null. Sent to everyone. |
| `un` | `k`, `by`, `shelf`, `layers`, `a` | Sheet `k` was brought back: `a` holds its items, `layers` the layer list as in `hello`. Replace the board with them. Sent to everyone. |
| `sv` | `k`, `a` | To the one who asked: the items of crumpled sheet `k`. |
| `n` | `n`, `on` | Number of connections on the board now, and the layers that have one open. |
| `nm` | `l`, `n`, `c` | Layer `l` now has this name and colour. Sent to everyone. Also sent (`n` null, the layer's first colour) when an empty layer no one is on is handed to a new contributor. |
| `pg` | `l`, `k`, `pts` | A ping from layer `l` with letter `k` (A to Z, then round again). Sent to everyone, including the sender. |
| `err` | `code`, `m` | Fatal; the relay closes after it. `gone`: no such board (do not reconnect). `busy`: too many connections, the server at capacity, or the board could not be read or written (retry later). `rate`: sending too fast. `slow`: the connection fell too far behind the board's broadcasts to keep up (wait the longest before reconnecting). `bad`: malformed join. Not fatal: `full`, sent right after `hello` when an edit link joins as a viewer because the board has no room for another contributor (or the address was given too many new layers lately); the page says so and stays connected. |

`q` is a per-board sequence number. Strokes are drawn in `q` order. A stroke is never changed after it is
stored; undo, layer delete and restore only flip its state.

### Ordering

The relay handles one board's messages one at a time and broadcasts in that order, so every client sees the
same sequence. What is broadcast while a joining client's snapshot is still being sent is held for it (up to 8 MB) and sent right after, so a slow link is not dropped just for joining a big, busy board. A client that falls too far behind is disconnected with `slow` and gets a fresh snapshot when it reconnects; the page waits from the shortest delay again only after a connection has stayed ready for 30 s.

## Agents and `/mcp` (A-248)

An AI agent works on one board through `POST /mcp` (JSON-RPC 2.0, https only, no cross-origin
page). It is let in by a person: the board's owner turns agents on (`ag`, the relay answers
`{"t":"ag","on":true,"h":"<handle>"}`), the agent calls `wb_join` with the handle and a label of at
most 40 characters and gets an 8-character code, and an owner or admin types the code (`adm` tells
a page it may). The agent's own secret (32 to 128 characters, sent as the one `Mcp-Session-Id` header)
is the session; it is never stored in the clear and never logged.

| Limit | Value |
| --- | --- |
| Pending requests per board / per address | 8 (the oldest is evicted) / 2 |
| A code can be approved for | 10 minutes after it was asked for |
| Wrong codes the admin may type | 10 a minute, then approvals are refused for that minute |
| Live agent sessions per board | 4 |
| A session ends | 10 minutes after its last call, or 2 hours after approval, used or not |
| `/mcp` calls per address | burst 20, then 2 a second |

Tools: `wb_read` (items of **all layers**, the people's and other agents' as well as its own, and what changed since the last read, at most 500 items; an agent reads everything on the board but edits only what it drew), `wb_diagram`
(Mermaid text, or nodes and edges, laid out in one atomic batch, 200 nodes and 400 edges at most;
what is read of Mermaid is in [docs/mermaid.md](docs/mermaid.md)), `wb_import` (the same), `wb_edit`
(up to 100 ops on the agent's own items only, all or nothing, with `undo` of the last edit),
`wb_export` (the board as one SVG, no script, no link, or as Mermaid text), `wb_join`, `wb_guide`
(the guidance for one use case; it needs no board and no session). An agent
draws on its own layer through the same checks as a person (the `x` batch and its limits) and shows
as a named, coloured cursor (`cu`). Every refusal of a caller who is not let in is the same text,
`not available`.

What bounds an agent: its writes draw on its address's reply and storage budgets (the ones the
address's connections use), shared across all its calls, so an approved agent cannot write more than
the address could by hand. A call's body is read for at most 5 seconds. The session is checked
before a body is parsed. A board that stays busy for half a second answers `not available`. An
agent that joins again gets the same layer, by its secret's hash; it holds one layer however often
it calls, and the board's contributor limit and the 4-session cap bound the rest.


### Layout lint

`wb_read` returns `lint`, a list of `{lint, id, ...}` (at most 50) from the page's own label layout run over the stored items: `text_overflow`, `label_overlap` (`with`: what it meets, as `shape <name>`, `frame border <name>`, `line <id>`), `arrow_crosses_shape` (`shape`), `parallel_segments` (`with`, `run`, `gap`: two arrows within a lane gap for a good stretch), `shared_anchor` (`with`, `shape`, `side`: two arrows on one attachment point), `crossings` (one entry with no `id`: `count` of crossing segment pairs, `pairs` of arrow ids), `pair_lints_capped` (more than 500 arrows: the pair lints looked at the first 500), `crosses_page_line`. `label_overlap` also names `label <id>` (another arrow's label); labels are placed in line order, each off the ones before it, and off its own route as well as the other lines. `wb_edit` also returns `crossings` (a count) when arrows cross. `wb_edit` returns the faults of the items that call added or changed. An arrow label starts at the middle of its line, off to its upper side, and slides along the line and to the other side to clear shapes, frame borders and other lines. A frame title has a fixed size (`fs`, default M) at the frame's top left, and does not shrink with the frame. An elbow route leaves and enters square to the sides the arrow is attached to; between shapes whose heights overlap the sides face across, otherwise they face each other up and down.

### Auto-contrast text

A board setting, on by default. When it is on, a fill or opacity set or changed on a box (page style menu, `set_style`, `add_shape`, `wb_diagram`) also stores `sh.tc`: `#1f2937` or `#ffffff`, whichever has the higher WCAG contrast over the fill blended onto white at `sh.o` (black only if neither reaches 4.5:1). It is computed once at that change and stored like any text colour: a `tc` set afterwards stays until the next fill or opacity change, and an explicit `text_color` in the same call wins. Clearing the fill clears `tc`. Nothing is evaluated at render time. The setting belongs to the board: it is kept in the relay database (table `settings`) and in the board file (`"settings":{"auto_contrast":"0"}`), so it survives restarts. Client to relay, from any editor: `{"t":"set","k":"auto_contrast","v":true}`. Relay to every connection when it changes, and to a new connection right after `hello`: `{"t":"set","k":"auto_contrast","v":true}`. Agents read and set it with `wb_read` (`board.auto_contrast`) and the `wb_edit` op `{"op":"set_board","auto_contrast":false}`.

## Limits

| Limit | Value |
| --- | --- |
| Message size | 1 MiB |
| Points per stroke | 20,000 |
| Parts in one change (`x`) | 256 |
| Item ids a board has used, undone ones included | 50,000; only a sheet falling off the shelf gives back the ids of the items on it |
| Text annotation | 500 characters, 20 lines |
| Strokes kept per board (sheet in use plus shelf, visible plus restorable) | 10,000 |
| Crumpled sheets on the shelf | 5 |
| Stroke data kept per board (sheet in use plus shelf) | 16 MB |
| Bytes per connection | burst of 2 MB, then 256 KB a second |
| Whole-sheet operations per connection (`cr`, `un`, `sv`, `lr`) | burst of 12, then one every 2 s; over the limit they are answered with `no` |
| Whole sheets sent to everyone (`un`, `lr`), in bytes | per board: burst 48 MB, then 1 MB a second; also drawn from the address's reply budget; over either, the request is answered with `no` |
| Reply budget per address (sheet previews, and the whole sheets above), in bytes | burst 32 MB, then 1 MB a second, shared by all its connections |
| Live strokes per board / per connection | 64 / 4 |
| Contributors per board | 200; when all are taken, an empty layer no one is on is handed to the next one, else it joins as a viewer and is told (`full`) |
| New contributor layers per address | burst 60, then one per 30 s (over it, the browser joins as a viewer) |
| Connections per board / per address | 100 / 40; viewers may hold at most 80 of a board's 100 |
| Messages per connection | 300 per second sustained, burst 600 |
| New boards per address | burst 10, then one per 10 s |

Every move, restyle, fill, group or ungroup spends one new id per item it touches, because the
item is replaced. A board where the same few shapes are moved thousands of times reaches the id
limit long before the stroke limit; it is then full until a crumple pushes a sheet off the shelf.

An "address" is one IPv4 address, or one IPv6 /56 (all of a home's networks share it).

## Z-order

`wb_edit` op `order {id|ids, to: front|back|forward|backward}` changes the stack among the caller's own items. Items are drawn in stored order, so the tail of the stack from the first change is stored again in the new order (new stroke ids, stable ids kept). Frames stay behind everything. An order that changes nothing is refused as `nothing changed`. The page's right-click menu does the same for the selection.

## Open editing (local mode)

In local mode (`local-serve`) any editor, human or agent, may undo, restyle, move or reorder any item. The edited item is stored again under the editor's layer, so the layer is the last author, not a lock. The relay tells each joiner with `{"t":"set","k":"open_edit","v":true}` in the hello. Shared boards (non-local) keep one owner per layer.
