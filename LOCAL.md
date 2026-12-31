# The local whiteboard

A Claude session on your own machine can open a whiteboard, draw on it and save it
with **no join code and no admission step**. Nothing leaves the machine.

## Set up (once)

```sh
make local        # builds relay/target/release/wb-relay and prints the next line
claude mcp add whiteboard -- "$(pwd)/relay/target/release/wb-relay" local-mcp
```

Optional flags after `local-mcp`: `--data DIR` (default `.whiteboard/` in the current
folder) and `--board NAME` (open that board at start). Then ask Claude to "make a
whiteboard".

## What happens

- `wb-relay local-mcp` is the bridge Claude talks to over stdio. On first use it starts a
  relay on `127.0.0.1` only, on a free port, and signs itself in with a key made for that
  run. Claude never asks you for a code or a key.
- The relay may stay up after Claude closes, for 30 minutes of quiet, then it exits.
- Several Claude sessions can use one board at once; each has its own name and layer.
- Open the link a tool returns in a browser on the same machine to watch or edit.

## Tools

`wb_create`, `wb_open`, `wb_boards`, `wb_save` and `wb_load`, plus the usual drawing and
export tools. Changes are saved a moment after you stop; `wb_save` saves at once.

## Facts for an agent that draws

- Page: x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625). A shape
  placed past it is refused with an error that names the shape and the bounds. `wb_read` gives `board.page`.
- Limits: names and groups 1 to 40 letters, digits, `-` or `_`; `wb_diagram` node text 80 characters and 4
  lines, edge label 80; `wb_edit` labels and `add_text` 200; every op that takes ids (`delete`, `move`, `set_style`, `reroute`, `order`) up to 50
  per op; up to 100 ops per `wb_edit` call (a request may be up to 512 KiB on this local relay only; a shared board's
  stays at 8 KiB); 200 nodes and 400 edges per `wb_diagram`. A group draws
  nothing: draw tier frames as `frame` shapes.
- A refused `wb_edit` changes nothing and says `op N (name): reason`. The result lists `added` (new),
  `changed` (edited) and `removed`.
- `move` is relative (`dx`, `dy`); `move_by` is the same op. `undo` is the first op of a call.
- `repoint {id, from, to}`: each end is a shape name or `{n, s, t}` (side 0 top, 1 right, 2 bottom, 3 left;
  `t` 0-1 along it). A shape added earlier in the same call can be named. An end given `s` or `t` is pinned
  and survives later moves and resizes; a plain name is free and re-picks its side when a shape moves.
  `add_line` takes the same per-end form. `reroute {id | ids | all, unpin?}` re-picks sides and re-routes; `id` and `ids` may name arrows or shapes (every
  arrow on a shape).
  Arrows sharing a side fan out in the order of their far ends; parallel elbow runs keep a gap.
- `layout {mode: "columns"|"rows"|"tiers" (tiers is rows), tiers: [[names]..] | by: "group" (+ tier_order) | "arrows" (the
  default; any other `by` is refused), ids | all (not with tiers; at most 500 shapes; frames are refused),
  order?, gap?, tier_gap?, align?, x?, y?}` puts shapes in tiers (columns run left to right, rows top to
  bottom), keeps sizes, stays inside the page, re-routes the arrows; one undo step. Do the layout first,
  then pin the arrows you care about.
- Arrow labels avoid shapes, frame borders, other lines, other labels and their own route; when nothing is
  clear the least-bad spot is kept and `label_overlap` says what is left. Place one by hand with style
  `label_dx` / `label_dy` (a share of the board width) and `label_t` (0-1 along the route); in the browser,
  drag the label of a selected arrow.
- Lints add `parallel_segments`, `shared_anchor` and `crossings` (a count, also returned by `wb_edit`).
- Style `label_max_width` (0.05-3, share of board width) lets an arrow label widen along a long level
  run before it wraps. `avoid` (default on) keeps elbow and curve routes off shapes. With auto-contrast
  on, an arrow label is its stroke colour darkened to 4.5:1.
- The saved `.wb.json` also lists each arrow's resolved `{id, from, to}` as `{n, s, t, pinned}`
  (`pinned` 0 free, 1 side, 2 side and position); it is derived and ignored on load.
- `wb_open` always returns the live board's link. `wb_load` of a board the relay still holds returns that
  live link and makes no copy.
- `wb_export` returns the file's absolute path and size; `inline: true` adds the text; `file: NAME`
  writes and replaces `exports/NAME.svg`, or with `format: "mermaid"` `exports/NAME.mmd`, which
  `wb_diagram {mermaid}` draws again ([docs/mermaid.md](docs/mermaid.md)).
- `wb_render {region?: {x,y,w,h} | ids?, scale?, max_px?, file?}` returns the board as a PNG image the session
  can look at (MCP image content) and a line with the pixel size and path; the file is `exports/NAME.png`.
  Use it after a big edit. `region` is in board units (page x -1..2, y -0.5625..1.125), `ids` zooms to
  those items, `max_px` (an integer 16 to 4000, default 1600) caps the long side; `ids` takes at most 200. Text uses the system fonts
  (Helvetica or Arial, else DejaVu or Liberation Sans); a machine with none uses a bundled DejaVu Sans. It needs the rebuilt binary: `make local`, then
  restart the MCP server (`/mcp` reconnect).
- The `crosses_page_line` lint is off; `set_board {lint_page_lines: true}` turns it on for a board.

- `wb_guide {use_case?}` returns the guidance for one use case whole, and without `use_case` the list of them.
  It needs no open board. With `fit: "content"` `wb_render` crops to what is drawn and writes `exports/NAME.png`;
  with that or `width_in` (inches) it also says how tall the picture is and how small its smallest text is on a
  page that wide.

### How to get a clean diagram

1. Start from the page bounds; leave the top free for frame titles.
2. Lay out columns by tier; put each outside party beside the tier it talks to, so an arrow crosses only
   the frames it connects.
3. Give a hub with many connections room: make it tall, stack its peers beside it, each level with a
   different `t` on the hub's facing side, then give each arrow both ends as `{n, s, t}` (pinned).
4. Move shapes freely; free ends follow, pinned ends stay. `reroute` re-picks all after a big rearrangement.
5. Prune before styling: remove lines or fold low-value flows into box text.
6. Draw an optional feature that touches many flows as an overlay: mark the affected labels with a symbol,
   show its parts as unconnected boxes with the symbol and one legend line, and put the detail on a second
   board.
7. Readable labels: size S, bold, a shade darker than the line, legend at the same size, short legend lines.
8. Look at what the person will see: export, and view the exact link you gave. Lint alone is not enough.
9. Before sharing a link, confirm it is the live board.

### Compute and pin (offline geometry, up to about 30 boxes)

Work the layout out on paper first, then place it in ONE `wb_edit` call instead of drawing and nudging:

1. List the boxes by tier. Pick a column x for each tier and a row y for each box; give every box the same
   width and height unless its text needs more, and leave a gap of at least 0.04 between neighbours (more
   where a heavy arrow passes).
2. In that one `wb_edit`: `add_shape` for every box at its computed `x, y, w, h`, then `add_line` for every
   arrow with both ends pinned as `{n, s, t}` (shape name, side, position along the side). Give arrows that
   share a side different `t` values, so no two ends meet.
3. Read the result's `quality` summary: if `crossings` or any lint count is not what you planned, change the
   numbers and redo that one call (the history keeps the old one; `wb_restore` brings it back).
4. Then `wb_render` once and look. Do not iterate by eye with many small calls.

Above about 30 boxes, split the board in tiers across two boards, or use `wb_diagram` and then pin the
ends that matter.

## Where things are kept

`.whiteboard/` in your project:

| Folder | Holds |
|---|---|
| `boards/<name>.wb.json` | the board, in this project's own format. Reload it with `wb_load`. |
| `exports/` | SVG exports (the tools print the absolute path) |
| `assets/` | reserved |
| `secrets/` | keys, mode 0700, never shared |

The folder ignores itself in git: its `.gitignore` is `*` then `!.gitignore`. A
`.gitignore` that is already there is never overwritten. To track your exports, edit that
file so it reads:

```
*
!.gitignore
!exports/
!exports/**
```

## Safety

The relay refuses a non-loopback bind, any request with a browser `Origin` on the local
routes, and any `Host` that is not `127.0.0.1`, `localhost` or `[::1]`. The public `/mcp`
endpoint is unchanged. `make local-e2e` checks the whole path end to end.
