# Changelog

## v0.5.27 (guides for agents)

- `wb_guide`: an agent can ask for the guidance for its use case and get all of it (a picture for a document,
  a ribbon chart, an architecture diagram, the words on and around a picture).
- The server instructions are shorter, so that a client that cuts long instructions passes them on whole.
- `wb_render {fit: "content", width_in}`: a picture cropped to what is drawn, with its height and smallest text
  on a page of that width, and a warning when it is too tall or too small to read.

## v0.5.26 (licence notices)

- The program now carries the notices its fonts and crates ask for: `/NOTICE`, `/DEJAVU-LICENSE.txt` and
  `/THIRD-PARTY-NOTICES.txt`, linked from the About panel, and `wb-relay --licenses` prints them with the licence.
- The notice names both font copyright holders, and the lab image holds the texts under `/licenses/`.

## v0.5.25 (A-301: nothing drawn is lost without a word)

- Strokes and imports that have not reached the server yet are kept in the browser, and sent again after you
  close the tab or reload.
- A stroke you undid stays undone, even if the browser sends it again.
- If a board cannot be saved to its file, the agent is told. A save no longer writes over a file that could
  not be read, or one it could not first keep a copy of.
- If a clear, undo, save or layer restore is refused, the person who asked is told.
- Agent edits: two `order` steps in one call both take effect, an arrow pointed somewhere new on a crowded board
  no longer keeps its old route, and when a call asks for a route twice the last one is drawn.
- The SVG export stacks items as the board does, with handwriting above shapes.
- `wb_ribbon`: a `weight` given without a `mark` now sizes the bands, and a tall left-to-right chart keeps its
  title clear.
- Mermaid export: one activation bar squashed flat no longer drops the ones after it.

## v0.5.24 (A-278: moving and zooming)

- The board stays drawn while you move or zoom it: what comes into view appears as you go, not only after you
  stop. The finished picture is the same as before.
- For contributors: `scripts/scrub-check.sh` takes a commit range (`scrub-check.sh origin/main..HEAD`), and fails
  when it read no line or finds no private patterns. A commit through the hook now needs the patterns file.

## v0.5.23 (A-304: large boards whole)

- A board with more than 500 items now exports, renders and reads in full. Before, all of those stopped at
  500 items without saying so, although loading the board file had kept everything.
- An agent reading a large board gets it in parts of at most 500 items, with the total and where the next
  part starts (`items_total`, `items_next`, then `items_from`).
- One limit stays: the layout check still looks at the first 500 items only. It now says how many it did not
  check (`lint_unchecked`, `quality.unchecked`), and such a board is not called clean.
- In the exports and pictures the server draws of a board with more than 500 items, arrows go round, and
  labels keep off, only the first 500 items. Later arrows are drawn more simply, and agents get no label box
  for them. The work of placing them all grows far faster than the board. The board in your browser is as
  before.
- The hosted and local MCP servers now give the release version at `initialize`.

## v0.5.22 (A-290 small fixes)

- The hosted `/mcp` now sends instructions at `initialize`: the same advice on readable diagrams as the local
  bridge, from one source (`relay/src/instructions.rs`), with its own first lines on how to get in.
- `wb-relay --version` prints the version and leaves. An argument it does not know is refused (exit 2); before,
  it started the server.
- The local end-to-end script no longer leaves a `local-serve` running where there is no `pgrep`.

## v0.5.21 (A-290 Mermaid as the diagram language)

- `wb_diagram` and `wb_import` take a diagram as `mermaid` text: a flowchart (seven bracket shapes, both forms
  of link text, dotted and thick links, `A & B`, chains, subgraphs as titled frames) or a sequence diagram
  (participants, actors, six arrows, notes, activations, `alt` / `opt` / `loop` / `par` as labelled frames).
  It is drawn as ordinary shapes and attached lines. What is not read is refused by name with its line; style
  lines are passed over and counted. The list is `docs/mermaid.md`.
- `wb_export {format: "mermaid"}` and **Save as Mermaid** in the Share panel write the board as Mermaid text.
  Import, export, import gives the same board, and the same board gives the same bytes. Ids, direction and kind
  stay with an edited board; ink, free text and loose lines are counted in one comment line. The local relay
  writes `exports/NAME.mmd`.
- Changed for Mermaid that was taken before: `A(text)` is a rounded box (it was an ellipse), a subgraph is a
  frame with its title, and `A>text]`, `<--` alone and a subgraph in a subgraph are refused.
- Arrow lints leave out the lifelines and messages of a sequence diagram, which cross by design.
- A highlighter line that runs past both sides of the screen has its glow drawn again when the view moves along it.
- No protocol change: the kind and the direction are in the ref of the items (ADR 0006).

## v0.5.20 (A-281 colour and form advice)

- The diagram tool's instructions say how to use colour (one thing per board, said on the board, two to five kinds)
  and how to pick a form from the question.
- `wb_diagram` and `wb_import` take `colours: {meaning: colour}` and draw a small key.
- New advice when two or more fill colours have no key and no words; the limit on fill colours is now five.
- Each hue has a darker step (`dark-blue`, `dark-safe-orange`, ...), which a contrast fault now offers.
- A layout of all shapes leaves a colour key where it is.
- The highlighter's glow is drawn with plain wide strokes instead of canvas shadows, on layers of its own that the
  browser fades and pulses, so that it stays smooth in Safari's engine with many strokes on the board. Two
  differences to see: the light's width no longer beats (its strength does), and a stroke being drawn shows over
  a glow.
- `scripts/local-e2e.sh` is written for the awk of macOS as well as GNU awk.
- `scripts/scrub-check.sh` reads private patterns from a file outside the repository, says so when that file is
  missing, and has a test (`make local-e2e` runs it).

## v0.5.19.3 (A-323 the ping button stays on)

- The ping tool (the glowing stroke) stays chosen after a stroke. Before, every stroke put the pen back in
  hand, and the next one marked the board. Another tool, an ink colour or a second tap on the button ends it.
- Relay: pings from one person may follow each other after 150 ms. Before, any ping within 2 seconds of the
  last one was dropped without a word, so the second of two quick strokes never showed. When the relay
  does refuse a ping, the page now says so and why.
- Up to 24 glowing strokes show at once, not 8, so a run of quick strokes no longer wipes its own start.

## v0.5.19.2 (A-297 text colour, redo, phone bar)

- Text takes any colour from the text menu, new or already placed; Escape while typing keeps the text.
- Redo (Ctrl+Shift+Z, Ctrl+Y). The Arrow tool draws an arrowhead. Shape-menu items carry labels.
- The header shows line, fill and gradient second colour as three labelled indicators; no fill shows as a
  checkerboard and gradient off returns to a solid fill.
- On a phone held upright the toolbar is one row that slides sideways so every tool can be reached.

## v0.5.19.1 (A-291 ribbons, A-142 toolbar, A-270 round 7; marker)

- Routes keep out of frames they have no end in and, on dense boards, off other lines. A written route is
  drawn and linted as long as it still fits its ends. New lint `arrow_through_frame`.
- New lints for a label cut or out of its box, a label on a frame border, a 2 px elbow step and an arrow
  through a frame's title (`frame_title_covered`); `fit_frame` grows clear of the title.
- Every printed fix op is tried on the board first: an arrow gets at most one, a `jog` also tries a reroute,
  `crossings` carries an op that lowers the count or says none does, `frame_size` gives a list of ops.
- `wb_read` takes `lint_only`, `kinds` and `ids`; headline faults are counted even at 0. Frames made from
  groups get readable titles; edge labels are drawn in ink.
- `wb_import` (mermaid) passes `align`, `group_frames` and `groups` to the layout.
- Page: no refused inline styles on load, the module is preloaded, page files are served under `/v/<version>/`
  and cached, and a cold load logs where its time went.

## Unreleased (A-270, batch 3: layout and checks)

- Arrow labels are placed one after the other, each off the labels before it, off the other lines and
  off its own route, trying more places along the line and both sides (a little further out too). The
  least-bad spot is kept when none is clear, and `label_overlap` says what is left.
- Hand placement of a label: style `label_dx` / `label_dy` (a nudge from where the line puts it, a share
  of the board width, -1.5 to 1.5) and `label_t` (0-1, where along the route it starts); null clears. In
  the browser, drag the label of a selected arrow (one undo step). A nudged label is not moved again.
- New op `layout {mode: columns | rows | tiers, tiers | by: "group" | ids | all, order?, tier_order?, gap?,
  tier_gap?, align?, x?, y?}`: puts shapes into columns or rows by an explicit list, by group, or by the
  arrows between them (layered, ordered to cut crossings). Sizes kept, inside the page (gaps shrink; refused
  with the page bounds if the shapes cannot fit), arrows re-routed, one undo step.
- New lints: `parallel_segments`, `shared_anchor`, `crossings` (a count; `wb_edit` returns `crossings` too),
  and `label_overlap` against other arrows' labels.
- Wire: optional `lx`, `ly`, `lt` on a line. Old boards load unchanged.

## Unreleased (A-270, review fixes)

- `wb_render` draws text on a machine with no system sans: a bundled DejaVu Sans (Bitstream Vera licence,
  `relay/fonts/`, see NOTICE) is the fallback. An `<image>` href that is not inline data is never loaded.
- The local relay's `relay.json` is written through the private writer, which refuses symbolic links.
- Arrow labels are placed and nudged with one text measure (the canvas's in the page), so a dragged label's
  ghost is where it lands. A label dropped back on its home spot clears its nudge. `lw` read off the wire is
  held to 0.05..3.
- Lints: the list is at most 50 including the arrow-pair lints; `shared_anchor` is reported once per pair and
  place; the pair lints compare at most 500 arrows (`pair_lints_capped` says so).
- `layout`: `by` must be `group` or `arrows`; `all` with `tiers` is refused; at most 500 shapes; a frame is
  refused.

## Unreleased (A-270, wb_render)

- New local tool `wb_render {board?, region?: {x,y,w,h} | ids?: [..], scale?, max_px?, file?}`: the board's
  `wb_export` SVG rasterised to a PNG (resvg, system fonts) and returned as MCP image content, so a session
  can look at what it drew, plus a text line with the pixel size and the saved path. `region` is in board
  units; `ids` renders the box around those items with a small margin; the long side is capped by `max_px`
  (default 1600, at most 4000). The PNG is saved to `exports/NAME.png` (`file: NAME` replaces one file).
- Adds the `resvg` crate to the relay only (text, system-fonts); the wasm page is unchanged. The playbook in
  the server instructions says: after a big edit, `wb_render` and look.

## Unreleased (A-270, batch 2: line quality)

- Arrow ends re-pick their sides when a shape moves or resizes, unless pinned (a side or `t` given on
  `repoint`/`add_line`, or an end dragged in the page). New `reroute {ids | all, unpin?}` op.
- Arrows sharing a side fan out in the order of their far ends; parallel elbow runs keep a gap.
- `avoid` is a hard constraint for elbow and curve routes.
- Style `label_max_width`; arrow label colour darkened from the stroke under auto-contrast.
- Wire: optional `p` on a line end (1 side pinned, 2 side and `t`), optional `lw` on a line. The saved
  board file adds a derived `arrows` list. Old boards load unchanged.

## v0.5.18 (A-269, secret length)
- An agent secret may be 32 to 128 URL-safe characters, as the docs say; the 40-character id cap no longer refuses a 41 to 128 character secret. `RELEASE` and the About panel are 0.5.18.

## v0.5.17 (A-269, scrub only)
- Docs and test fixtures only, no behaviour change: LAB.md uses a placeholder host and generic CIDR wording; relay CIDR tests use documentation and private example ranges. `RELEASE` and the About panel are 0.5.17.

## v0.5.16 (A-269, lab relay)

- New `WB_TRUSTED_PROXIES` (comma-separated CIDRs). With `WB_TRUST_PROXY=1`, `X-Forwarded-Proto` and `X-Forwarded-For` are believed only from a peer inside those networks; any other peer's headers are ignored. Unset keeps the old behaviour (any peer), which is right only when the proxy is on the loopback.
- The relay refuses to start with `WB_TRUST_PROXY=1` on a non-loopback `WB_ADDR` and no `WB_TRUSTED_PROXIES`, and with an unparseable list.
- `deploy/lab/Dockerfile` (a `scratch` image around the `make linux` binary, uid 10001, data in `/data`) and `deploy/lab/LAB.md` (settings, boards on demand, no admission code, the cluster shape).
- A `/0` network and a trailing-slash entry (`10.0.0.1/`) in `WB_TRUSTED_PROXIES` are refused at startup; `WB_TRUSTED_PROXIES_ALLOW_ANY=1` is the explicit opt-in for /0.
- Tests: an out-of-network peer cannot claim https on `/mcp`; `scripts/local-e2e.sh` runs the real binary through the startup refusals. LAB.md says never to use a /0 network.
- `RELEASE` and the About panel are 0.5.16.

## v0.5.15 (A-265 r4, test helper)

- Test helper only: the raw-HTTP helpers in `relay/tests/relay.rs` now tolerate a broken pipe or reset on write (and a reset after data on read), because the relay answers an oversize body early and closes, which macOS reports as an error on the write where Linux does not. The response is still read and every assertion (status, key never echoed) is unchanged. No relay behaviour change.
- `RELEASE` and the About panel are 0.5.15.

## v0.5.14 (A-265, local mode)

- Local mode: a board for one person on one machine, kept in a data folder (`.whiteboard` unless `--data` says otherwise). `wb-relay local-mcp` is the agent bridge and `local-serve` the loopback relay it starts. The relay binds loopback only and answers its `/local/*` routes only to a loopback peer with a loopback Host, no Origin and the run key. The public relay is unchanged: without the key every `/local/*` route is 404.
- Boards are saved as `boards/<name>.wb.json` (names: 1 to 40 letters, digits, `-` or `_`); an import has size and field caps and is all or nothing. SVG exports go to `exports/`. Everything private is written 0600 under a 0700 `secrets/` folder, and the folder's `.gitignore` ignores everything.
- The save and export messages now name the real file, so they are right with `--data` too (before, they always said `.whiteboard/...`).
- Dropped the unused command-line parser (`parse_args`, `Options`, `USAGE`, `DEFAULT_PORT`): there is no `--local` flag, and the commands above read their own few options.
- Merged v0.5.13 (the narrow-toolbar fold) unchanged.
- `RELEASE` and the About panel are 0.5.14.

## v0.5.13 (A-249, the toolbar on a narrow phone)

- At about 500 px wide the toolbar clipped after the fill button, so the eraser, undo, crumple, shelf, zoom, grid, layers and share were out of reach and a sideways swipe panned the canvas. Now the bar wraps and never scrolls sideways: the core tools (colour, pen, text, shapes, line style, line route, select, undo, zoom reset) stay in view and the rest fold behind a `...` button ("More tools", `aria-expanded`), which viewers get too.
- Zoom-home on a narrow window leaves a 56 px inset above the page so the toolbar does not cover its top. The first view after load is unchanged.
- A markup/CSS test checks the core list, the folding and the media rule. It reads text, not a rendered page: the look at 390 and 500 px is not verified here.
- `RELEASE` and the About panel are 0.5.13.

## v0.5.12 (A-249, the grey tab beside a dropdown)

- With a dropdown open on a phone, the page-turn buttons (`.pg`: 34x64 dark tabs at the edges and top centre) showed beside or behind it as a stray grey tab. Opening any menu now sets `menu-open` on the body, and `body.menu-open .pg` is hidden and takes no touch. Closing the menu brings them back.
- A page test checks the CSS rule, that `open_menu` sets and clears the class, and that the buttons are `.pg`. It reads markup, CSS and source text, not a rendered page, so the look on a phone still needs a live view.
- `RELEASE` and the About panel are 0.5.12.

## v0.5.11 (A-249, menu divider)

- The divider between a menu's choices and its modifiers (Shapes | Filled, Line style | Ripple, Grid | Select what I draw) was only a 4 px margin, so it showed as empty space. Each is now a real 1 px grey rule (`hr.msep`). A page-level test fails if the element or its visible styling is missing.
- The About panel said v0.5.10 on the live v0.5.10.1 board: `RELEASE` (relay/src/lib.rs) and the panel are now 0.5.11, and a relay test fails when `RELEASE` differs from the newest CHANGELOG heading.
- Cause: the gap came from `margin-top` rules (78f2dd0, 5c3964e, cef200a); the toolbar divider added in 1ef19ac and its tests covered only the bar.

## v0.5.10.1 (A-268, build fix)

- `make linux` failed to compile: the relay embeds `LICENSE` but the Docker context did not carry it.
  `LICENSE` and `NOTICE` are now in the context (one `TAR_PATHS` list in the Makefile).
- New guard `scripts/check-tar-includes.sh` (`make check-tar`, also run by `make test`, `make linux` and a relay unit test, so the `wasm` build row runs it)
  fails when a shipped include path lands outside that list.
- A source comment no longer names a reviewer. No change to behaviour, boards or protocol.

## v0.5.10 (A-268, licence change)

- **Licence: AGPL-3.0-only.** From this release the whiteboard is under the GNU Affero General Public
  License v3.0 only (was Apache-2.0 up to and including v0.5.9). `LICENSE` is the verbatim AGPL text,
  every `Cargo.toml` says `AGPL-3.0-only`, `NOTICE` and the README licence section are updated, and
  commercial licences are available from the copyright holder.
- **About panel.** A small info icon at the left edge of the page (outside the board, never drawn or
  exported) opens a plain-text panel: author, copyright, contact, version, the licence line linking to
  `/LICENSE`, and a Source link (AGPL section 13). No script, no tracking.
- `GET /LICENSE` serves the licence text.
- `CONTRIBUTING.md` and `CLA.md` (a template, pending legal review).
- No change to boards, protocol or the agent interface.

## Unreleased (A-248, first MCP slice)

- **Agents on a board.** `POST /mcp` lets an AI agent work on one board once a person approves
  it with a code: `wb_join`, `wb_read` (with a change feed), `wb_diagram`, `wb_import` (Mermaid
  subset), `wb_edit` (own items only, atomic, undo) and `wb_export` (SVG). The owner has an Agent
  access menu; an agent shows as a named, coloured cursor. Sessions end after 10 idle minutes or
  2 hours. Wire details in PROTOCOL.md; no secret is ever logged (a test reads the source for it).
- **SVG export:** a shape filled with the bucket tool is now exported with its fill (it was
  exported unfilled).

## v0.5.7

- **Review fixes (page side, six findings).**
  - A bucket-filled shape now exports to SVG with its fill (it used to export empty).
  - An import is sent in bites the relay's rate limit allows, not in one burst that dropped the
    connection past about 600 items.
  - A bend node can be placed and dragged anywhere on the board (x -1 to 2), not only on the middle page.
  - A board file with an id, width or point count the relay would refuse, an empty `items` list, or a
    connector from a shape to itself is refused whole, before anything is drawn.
  - Delete right after dragging a bend node takes that node, not the whole line.
  - A diagram waiting in storage is kept until it is drawn, so a reload in between does not lose it.

## v0.5.6

- **Relay hardening (A-256).** A failed write now stops that room's later writes; a shelf move or drop
  is one write; a refused batch takes one ring slot instead of one per refusal (old pages unaffected);
  a repeated or non-text `Origin` header is treated as foreign.
- **Left as they are, by design (two LOW findings):**
  - A `LayerDelete` followed by a `LayerRestore` can be used to annoy other editors. This is the cost of
    letting any editor delete a layer while the S1 protection keeps the data recoverable; closing it would
    mean taking either of those away.
  - After a drop of an empty sheet the `MAX_IDS` count can drift by a little. It is minor and clears when
    the room reloads.

## v0.5.5

- **Import a diagram.** The Share panel of a private board has "Import a diagram": choose a JSON file
  (the page's own items, or the simple `wb-diagram` format of shapes and connectors) and it makes a new
  board from it, with boxes, attached connectors and text. Checked as a whole before anything is made:
  a file over 512 KB, over 200 shapes or 400 connectors, text over 200 characters, an unknown kind or
  a position or size outside plus or minus 10,000,000 pixels is refused with a message and no board
  (see `docs/adr/0004-svg-export-and-diagram-import.yaml`). No relay change.
- **SVG export** (A-250) and **drag-to-bend handles** (A-251), as in the ADRs.

## v0.5.4.1

- **Test-only: a relay test frame that does not parse now says why.** On one Mac run of `make test` the
  relay integration test that cycles a 10 MB shelved sheet (relay/tests/relay.rs, `raw()`) failed with
  serde_json "invalid number" at line 1, column 10273515 (a number cut after its decimal point). The
  test client now panics with the frame length, the bytes around the failure and the last 40 bytes,
  so a recurrence shows what arrived. No relay or page code changed since v0.5.4.
- **Known issue, OPEN and unexplained:** that failure has been seen once (in `make ship`'s `make test`,
  about 73 s in). It did not recur in 28 later runs: 15 on the Mac (10 x `make test`, 5 x
  `cargo test --test relay` under 8-core load), 10 on the build service and 3 earlier. Cause not found.

## v0.5.2

- **Bent lines.** A new Line route menu in the toolbar (after Arrowheads): Straight or Bent. A bent
  line leaves each end straight and turns twice, with rounded corners, and is routed again when a
  shape it is joined to moves. On the wire a bent line carries an optional list of nodes `w` (1 to 16
  points); old lines have none and are unchanged, and an older page shows the straight line between the
  ends. A bent line draws no ripple where it crosses another. Drag-to-bend handles come in v0.5.3
  (see `docs/adr/0003-line-waypoints.yaml`).

## v0.5.1

- **Cylinder.** A new shape in the shape menu. It draws as a can (flat top ring, curved base) and has
  the same connection points as a box. On the wire it is a box named `cyl_...`, so the relay is
  unchanged and an older page shows it as a plain box (see `docs/adr/0002-cylinder-as-named-rect.yaml`).
- **Double-click on a box's outline** (not inside it) makes a connection point there. Press on that
  point to start a line from it. It is kept only if a line starts there; otherwise nothing is saved.
  Double-click inside a box still opens its text.
- **A thin rule above the fill (bucket) button** in the toolbar, to set it apart from the shapes.
- **Paste no longer works in a view-only board** (it was refused by the relay anyway).

## v0.5.0

- **Select what you drew, resize, copy, align.** A selected box shows corner handles and can be
  resized (its text stays centred). A double-click on a box, or on its text, opens the box's own text,
  which is bound to the box and moves, resizes and copies with it. Drag either end of a selected line
  to resize it freely or re-point it to another connection point. Ctrl/Cmd+C and V copy and paste,
  offset down and right, with bound text renamed to the new box. Alignment guides show (edges,
  centres, equal sizes and gaps) while a box is drawn, moved or resized. A grid-menu setting, "Select
  what I draw" (off by default, this browser only), selects a finished box or line.

## v0.4.1

- **The colour button is a dropdown.** A tap opens it at once, with no hold. Row 1 is "New colour",
  which opens the shade and hue picker; the colour picked there becomes current, goes to the top of
  the list and closes the menus. Below it are the colours used before, latest first, with no
  duplicates (eight at most, this session). Tapping one makes it current and moves it to the top.
  A tap outside, or a second tap on the button, closes it with no change. With the eraser or another
  tool in hand, choosing a colour switches back to the pen. Other buttons keep hold-to-discover.

## v0.4.0 (in progress)

- The eraser shows its size: a thin circle follows the Pencil (or mouse) while the eraser is the tool, on hover where the iPad reports it, and under a finger only while it touches. Hidden otherwise.

- **One colour button.** The row of swatches is gone. The button shows the colour in use; a tap
  takes up the pen in that colour; a hold (0.4 s) opens the shade and hue picker with the eight
  colours picked last under it, newest first. Picking one of them uses it and shuts the menu.
  The eight named swatches no longer sit on the bar; they are reached through the picker.

- **The toolbar is shorter.** With the swatches gone it is about 330 px narrower (measured in Firefox:
  856 px with the pen tool and 936 px with Select, from 1186 and 1266), so it stays one row from a
  window about 950 px wide.
  Unverified: these widths were measured in Firefox by the author. QA ran Chromium only, so the
  Firefox toolbar widths have not been checked by anyone else.
- **Instant ink is checked, not changed.** The Pencil already writes from its first move, fingers
  already pan and zoom (one finger is ignored once a pen has been seen), the toolbar already dims
  where it stands, and the board already refuses the browser's scroll, zoom, selection and callout.
  A new check (`instant`) holds all of that. Nothing was tuned: that waits for the `?lag=1` readings.

## v0.3.4

Pencil-first fixes, the next part: delete what is selected, the line's style beside the shape
picker, and corners as anchors. Page only. The relay and the wire format are unchanged.

- **Delete is a button.** With the Select tool the toolbar shows Delete beside Group, dimmed
  until something is selected. A tap takes the current selection off the board as one step, as the
  Delete key does: one item, a group or several items, and a stroke is one item. Undo
  brings it back. A tablet has no Delete key, so until now a picked item could not be deleted
  there.
- **A pen tap picks without moving, with the Select tool.** A pen or a finger rolls a few pixels as it taps, and the
  Select tool took that for a drag: the tap moved what it picked. Now a pen or a finger has to
  travel 6 px before a drag begins, and from then on the item moves by all of the pointer's
  travel. A mouse drags from the first pixel, as before, and so does the Shape tool's own move
  of a shape.
- **Line style, thickness and arrowheads come right after the shape button**, in that order, and
  Select and its buttons follow them. The buttons and their menus are the same ones. Pick Dotted,
  a thickness and green, then the Square: you draw a green dotted square.
- **Corners are anchors.** An arrow's end snaps to a shape's corners as well as to the middles of
  its sides, from the same distance. A circle has no corners: the four points on its outline
  halfway between the side middles stand in for them. Older pages already draw an arrow on a
  corner, because a corner is the start of a side, which the wire format has always allowed.
- **The corners show at once**, with the side middles, the moment the Arrow tool comes near a
  shape: nothing waits for a rest. Resting on the middle of a side still opens that side's finer
  anchors. An end dropped inside a shape takes the nearest anchor, which can now be a corner.
- **The end glides onto an anchor.** Within reach of an anchor, the end of the arrow being drawn
  moves onto it in a tenth of a second instead of jumping there. Let go at any moment and the
  arrow is on the anchor.

## v0.3.3

A way to measure the pen's lag on a real tablet. It changes nothing about how the board draws.
Page only. The relay and the wire format are unchanged.

- **Pen lag readout, hidden unless asked for.** Open a board with `?lag=1` added to its address
  and a small box at the bottom left times each stroke of the pen tool, in milliseconds from the
  moment the browser stamped the touch: when the page got the pen-down, drew the first ink, got
  the first move and began to follow the line; then how old the moves were when they arrived,
  and how far apart the frames came. Once a pen has drawn, it sums up the pen's strokes alone.
- **Copy** puts the readout on the clipboard, with a line of numbers for each of the last 40
  strokes.
- **It only measures.** The pen draws straight through the box. The box is written between
  strokes, never during one, and it does not fade with the toolbar. What it cannot see: any wait
  before the browser stamps the touch, and the time a drawn frame takes to reach the glass.
- **Without `?lag=1` nothing is shown and nothing is measured.** The flag stays on the address
  when the board is shared from that page, and it is never part of a link to share.

## v0.3.2

Pencil-first fixes, the first part: the eraser, press and hold, and the line ripple. Page only.
The relay is unchanged, and the wire format gains one thing, a second eraser colour (see
"Eraser strokes" in PROTOCOL.md).

- **The eraser rubs out handwriting only.** Shapes, arrows and text stay whole under it, and it
  can no longer erase the grid (it could: it painted white over everything). Handwriting is now a
  layer of its own, drawn over the diagram, so a shape no longer covers handwriting that was
  there first, and an eraser takes away what was drawn instead of painting over it.
- **Also erase into shapes:** hold the eraser for this switch. It is off by default, it is yours
  alone, and it lasts until the page is reloaded. On, the eraser also takes the shapes, arrows
  and text under it, and still never the grid. The eraser button is tinted while it is on.
- **Eraser marks from before v0.3.2** go on erasing what they erased, shapes included, and now let
  the grid show through.
- **The eraser sits beside Undo.**
- **Hold a tool for its options.** A press that rests on a tool for 0.4 s opens that tool's
  options: the eraser's switch, bold and italic on Text, and the line style menu. A tap picks the
  tool as before. A right click opens the same options.
- **Bold and italic** have left the main toolbar: hold the Text button. Ctrl/Cmd+B and
  Ctrl/Cmd+I work as before.
- **Crossing lines are drawn plain.** The hop is now a switch in the line style menu, "Ripple
  where lines cross", off by default and remembered in that browser. On, the later line gets a
  small ripple at the crossing in place of the semicircle. It is drawing only, and only you see
  it.
- **Handwriting takes no part in the diagram.** The paint bucket fills shapes only. Handwriting
  never snaps to the grid: moved alone it goes where it is dragged, and moved with shapes it
  keeps its place beside them while they land on the grid.

## v0.3.1 (unreleased)

The line section of the toolbar is three buttons, each with its own menu. Page only: the wire
protocol and the relay are unchanged.

- **Thickness** is one button (three lines, thin to thick) that opens Small, Medium and Large,
  each drawn at its width; the current one is marked. It replaces the three S/M/L buttons.
- **Arrowheads** shows the current choice and opens None, End, Start and Both. New arrows start
  with a head at the end.
- **Line style** is one button (a solid, a dashed and a dotted line) that opens Solid, Dashed and
  Dotted; the current one is marked.

## v0.3.0

Shapes and arrows, selection and groups, and richer styling. The wire protocol gains one
optional field on items, `sh`, and one new message, `x` (see PROTOCOL.md). Run the new relay with
the new page: the relay checks `sh`, stores it, and adds its column to an existing database by
itself. A v0.2.0 page does not know `x`, so upgrade the relay and the page together.

- **Shapes:** one toolbar menu holds Square, Circle, Triangle and Arrow. Drag to place a shape,
  filled or outlined (Filled, in the same menu) in the current colour and thickness. Drag one of
  your own shapes with the shape tool to move it. Shapes sync like strokes and undo the same way.
- **Arrows** are straight lines. Drag an end near a shape to see its anchors, one per side; let go
  on one to attach. Rest on a side for about a second and a half, then move, and it opens into
  finer anchors along that side. An attached end stays on its spot when either shape moves.
- **Arrowheads:** None, End, Start or Both, from their own toolbar menu.
- **Line jumps:** where an arrow crosses an earlier one, it hops over it with a small semicircle
  that scales with its thickness. Freehand strokes do not hop.
- **Thickness** is three icons instead of S, M and L. The widths are the same.
- **Select:** the Select tool picks items by dragging a box around them or by Shift-click. A
  selection moves or deletes as one change, synced in one `x` message and undone in one step.
  Arrows attached to a moved shape follow it.
- **Groups:** Ctrl/Cmd+G groups the selection, Shift+Ctrl/Cmd+G ungroups it. Groups nest up to
  eight deep. A click selects the whole group; a double-click goes inside it.
- **Paint bucket:** click one of your shapes to fill its inside with the current colour; the same
  colour again clears it. The outline keeps its own colour.
- **Line style:** Solid, Dashed or Dotted for shapes and arrows, from a menu beside the arrowheads.
  The gaps look the same at every thickness.
- **Bold and italic text:** B and I beside Text, or Ctrl/Cmd+B and Ctrl/Cmd+I. They style the text
  being typed, your selected text (one change, one undo), or else the next text you place.
- **More colours:** eight swatches (black, grey, red, orange, green, blue, purple, white) after
  your own colour. Click a swatch, or rest the mouse on it, and a shade area and hue strip open
  under it, seeded with its colour; drag in them to pick any colour ("More colours" opens the same
  picker for the current colour). The last three
  colours picked there stay in the toolbar as swatches. White is drawn as `#fdfdfd`, so it is never
  mistaken for the eraser.
- **Grid:** one button for Whiteboard, Show grid or Snap to grid, just for you and never synced.
  Snap applies to placing and moving shapes and selections and to free arrow ends; an anchor wins
  over the grid. The grid scales with zoom.
- **Hand:** the Move tool is now the Hand, with a grab cursor (also while Space is held).
- **Undo after a move** puts the shape back where it was with its arrows still attached (it used to
  delete it).
- **Shape names belong to one layer.** The relay refuses a shape whose name another layer's shape
  already holds, so nobody can capture someone else's arrows.
- **Share asks first.** "Share this board" opens a question saying that sharing connects the board
  to the relay server outside this browser and that anyone with the link can see and edit it.
  Cancel or Esc keeps the board local, and nothing is sent until Share is pressed.

## v0.2.0 (unreleased)

The page is now Rust, built to WebAssembly (`page/`). `web/app.js` is gone: `web/boot.js`
loads `page.js` and `page_bg.wasm`, and a browser without WebAssembly is told so. The wire
protocol is unchanged, so the relay serves old and new pages alike.

### The port

- The board model, the wire protocol, the view (zoom and pan), the shapes, the private board,
  the canvases and the time-sliced redraw, pointer input and text boxes, the relay connection,
  the crumple and unfold effect in WebGL, and the browser glue. Each part is tested on the host
  by `make test`; the geometry and the view are checked against the JavaScript page itself.
- `make wasm` checks that wasm-bindgen-cli is 0.2.100, the version the page pins.

### Fixes from the review council

- F1: a private board that cannot be read is kept, said so at once, offered as a download, and
  replaced only on "Start over".
- F2: the geometry functions are total on short point lists.
- F3: the relay fails closed when a board cannot be loaded.
- F4: a stroke is acknowledged only once it is committed.
- F5: a share finishes on every last answer, keeps the shelf, and resumes after a reload.
- F6: a second tab never writes over the private board; it is read-only until the first closes.
- F8: the sv path is bounded.
- F9: per-board load cells, an unload grace period and a join rate.
- F10a: empty layers are reclaimed, new ones are limited, and a full board says so.
- F10b: the view link is never the edit key.
- F11: a resend is confirmed only while it is on the sheet in use.
- F12: a slow link no longer loops on a busy board.
- F14: `make test` runs the page tests.
- F15: the text-annotation test waits for the undo.
- F20: seats are kept for contributors.
- F21: whole-sheet broadcasts are charged to the board and the address.
- F22: IPv6 rate limits are keyed by /56, not /64.
- F23: a storage quota; new strokes and boards are refused near it.
- F25: the build image is pinned and a dirty tree does not ship.
- F26: a deploy rolls back to the previous relay when the new one is unhealthy.
- F27e: numbers just above a power of two read back exactly.
- F27g: bidi controls and invisible characters are taken out of names and text.
- F28: a reconnect snapshot leaves my strokes alone (test).
- F29: crumpling a blank private board does nothing.

From the council's pass 2:

- H1: a share keeps the strokes the relay refused on the private board, including a live
  stroke drawn during the upload and refused then.
- H2: a share cut short to a board that has since gone returns to the private board at `/`.
- H3: only the tab that writes the private board can share it, and a share's last write keeps
  the guards for a damaged or newer board.
- H4: every join's copy of the board is charged to the memory budget until it is sent: each
  build of the sheet's snapshot a slow join keeps alive, and each join's copy of the live
  strokes. A join that cannot be charged is told the relay is busy.
- H5: one address may hold only a sixteenth of storage, refilled over the board lifetime.
- G5: a share keeps the private board's lock until its last write, so a waiting tab takes
  over only after it.
- G6: a text item with fewer than two numbers no longer stops the page, and any panic shows a
  "something broke" card with a Reload link instead of a page that has stopped silently.
- The relay unit restarts on any exit (`Restart=always`).

From the council's pass 3:

- P3-A: a share the relay opens view-only no longer empties the private board. The share
  stops, the private board stays whole, and the page says why.
- P3-B: one address may hold only an eighth of the relay's memory budget in copies of a board
  being sent to its joins (its first join may always try), so another address still joins;
  a join refused for memory spends none of the address's new-layer allowance; and a join
  must send its whole snapshot within 30 seconds plus its size at 256 kB a second, or it is
  dropped and its charge given back.

### Waived

- F7 (relay memory under load): waived by operator, 2026-11-22. The relay unit restarts
  without limit; the memory budget already committed stays.
- F24 (any editor can wipe a board's history by crumpling six times fast): waived by
  operator, 2026-11-22.
  This is by design.

### Known limitations / deferred

From the council's passes 1 to 3. Each is minor or a nit and stays open in this release.

- F27a-c: rated negligible by the council; left as they are.
- F27f: PROTOCOL.md has drifted from the code in places; a documentation pass is deferred.
- F27h: a layer id can be taken by someone else after its holder leaves; minor, deferred.
- F27i: sheet numbers can be reused after a relay restart; minor, deferred.
- F27j: `issue-cert.sh` names the `eth0` interface; works on the current host, deferred.
- F27k: a malformed `WB_TRUST_PROXY` or `WB_TTL_DAYS` falls back to the default without
  saying so; deferred.
- F27l: the deploy has no SELinux step (partly refuted by the council); deferred.
- F27m: rated plausible but generic by the council; no change made.
- F27n: edit keys of boards a browser has opened build up in its localStorage; deferred.
- H5: the per-address storage share is kept in memory, so a relay restart refills it.
- H5: one network with many addresses (an IPv6 /48, or 16 IPv4 addresses) can still fill
  storage.
- P3-B: a sender with several addresses can still make joins busy; the per-address share only
  stops a single address. Each address's first join may hold a copy of any size, and an IPv6
  /48 holds 256 addresses as the relay counts them.
- P3-B: behind a shared address (a classroom), while one join is still catching up on a board
  with large live strokes, or a large board being edited, other joins from that address are
  told the relay is busy until it finishes. A sheet that changes while an older build of it is
  still being sent charges the address for one more build, up to 16 MB. A quiet board with no
  live strokes costs a join almost nothing, so this is rare.
- P3-B: an address is charged for every extra build of a sheet its joins are sent, even one it
  only shares with another address's join. This errs safe, but makes the busy answer above a
  little more likely.
- H5: the per-address storage share refills over the board lifetime, so one heavy user behind a
  shared address (a mobile carrier, a school) can stop everyone there from storing strokes for
  weeks. Undo and crumple give nothing back.
- Behind a shared address everyone also shares the join allowance (60, refilled at 2 a second)
  and the new-layer allowance (60, refilled at one every 30 seconds).
- P3-B: a link slower than about 2 Mbit/s cannot open a very large board: its join is
  dropped as too slow and reconnects. The deadline counts only the snapshot, not the strokes
  sent to the join while it catches up (up to 8 MB), so on a large busy board a somewhat faster
  link can be dropped too.
- G4: reloading `/b/<edit>` mid-upload resumes the share only on the next visit to `/`.
  Nothing is lost.
- G7: behind a shared address, one person can empty the new-layer allowance by joining and
  leaving boards, and keep it empty with about 2 joins a minute; a new board's creator there
  then joins view-only. A share made then stops with a message, and the private board is kept
  whole (P3-A).
  Dissent: the security reviewer on the council's pass-3 panel rates G7 major, not a known
  limitation. One person behind a shared address (NAT, an office, family Wi-Fi) can drain the
  new-layer allowance for everyone there, and a creator seated view-only sees their drawing
  vanish from the board, though it is still kept locally.
- A transient database error while a board is looked up reads as "gone", so a share resumed
  then is abandoned. The private board is kept, but the edit link to the half-filled board is
  forgotten.
- A share resumed when the page loads runs without the private board's writer lock. The other
  guards hold, so the worst case is a stroke kept twice on the private board.
- Every page, a shared board included, takes the private board's writer lock, so while one is
  open another tab on `/` is read-only.
- H1: in edge cases the share's toast can count strokes as not shared that were; they are
  kept on the private board as well.
- F17: a share's upload is quadratic in the number of strokes, since each confirm shifts the
  pending list (about 0.4 s for 10,000); no user cost was found.
- serde_json's `preserve_order` pulls in `indexmap`: a size and dependency cost only.
- The private board's save reads the whole of `wb.local` before its signature check, every 1.5
  seconds.
- Writing a number to the wire costs two formats and a parse.
- If a guard stops a share's last write to the private board, the write is dropped without a
  message and the share is forgotten, so a later share can upload the same strokes again.
- G10: until the relay's hello arrives, the share panel's view-only link shows the edit link.
- G11: if you cancel an edit of your own text before its ack, it draws on top locally until
  reload.
- G12: a name the relay rejects (C1 controls) or that is over the rate limit is dropped with no
  message.
- G13: a layer you hid stays hidden for you if its number is reclaimed by a new person.
- G14: if the browser's crypto fails, the contributor secret is a constant (theoretical).
- G16: undo, layer delete and crumple are broadcast before commit, so a crash within the write
  batch can bring them back.
- G17: the parity test passes silently when git history or node is missing.
- G18: the deploy auto-rollback checks only `/healthz`, which does not load the page;
  `rollback.sh` is manual.
- The people panel can cover the people button on a narrow screen, as in v0.1.0; the panel's
  Close button shuts it.
- F30: a null in a number list on the wire reads as 0, as the JavaScript page did; this is
  documented in the code and kept.

Resolved by the port itself: F27o (the name and colour are kept in `wb.name` and `wb.hue`)
and F27p (`wb-crumple` is linked into the page).

## v0.1.0

The JavaScript page and the Rust relay.
