# Browser checks

Each script drives the page in a headless browser against a local relay and prints one
`PASS` or `FAIL` line per check. Run one with `tests/browser/run.sh <name>` after `make wasm`.

- `smoke`: the private board, a share, a second person, crumple and unfold, zoom and undo (Chromium).
- `panel`: the people panel typed into for real (Firefox).
- `h2`: a share cut short to a board that has since gone returns to `/` (Firefox).
- `share`: the share question: focus trapped, Esc and Cancel keep the board local with no relay request, Share connects (Chromium).
- `g6`: a panic shows the "something broke" card with a Reload link (Firefox and Chromium).
  Remove `std::panic::set_hook` from `start()` in `page/src/web.rs` and it fails.
- `eraser`: the eraser rubs out handwriting and nothing else, for the person erasing and for a second person; the grid always shows through; "Also erase into shapes" behind a hold (Chromium).
  Make `Surface::erase` in `page/src/render.rs` paint instead of erasing and it fails.
- `hold`: holding a tool shows its options after 0.4 s for a mouse, a finger and a pen, and a tap never does (except the colour button, which opens its picker on a tap within one frame, with no hold); the crossing ripple is off until asked for, small, and remembered (Chromium for the pixels, the finger and the pen; Firefox for the text, typed for real).
  Remove the `swallow` return from the toolbar's click listener in `page/src/web.rs` and it fails.
- `lag`: the pen lag readout is not there without `?lag=1`; with it, it times a mouse's strokes and then the pen's, lets the pen draw through it, stays as it is while a stroke is drawn, copies its numbers, and keeps the flag on a shared board's address and off the links to share (Chromium for the strokes and the pen; Firefox for the readout set in type, which Chromium has no font for: it fits the window, clear of the other controls).
  Remove the `lag::flag` check from `lag_start()` in `page/src/web.rs` and it fails.
- `select`: the select tool's Delete is on the toolbar with that tool only, and off until something is selected; a pen tap, which always rolls a little, picks one item and moves nothing; Delete and the Delete key take just that item, one arrow of several included; a pen drag still moves what it starts on by the whole distance; a finger does the same where no pen has been seen (Chromium).
  Remove the `"delBtn"` case from `bar` in `page/src/web.rs` and it fails.
- `shapes`: line style, thickness and arrowheads sit right after the shape picker, with no separator between, whatever the tool, and each opens its own menu under itself; Dotted, Large and green, then the Square tool, draw one green dotted square that thick, and it is saved so; Solid and Small draw a plain thin square beside it and leave the first as it was; a Dashed line has a head at both ends with Both and none with None (Chromium).
  Remove `a.page.style.d = d;` from the line style menu's listener in `page/src/web.rs` and it fails.
- `anchors`: a shape's corners are anchors for an arrow as well as its side middles; all eight show the moment the Line tool comes near a shape, dragging or not, and a corner lights the moment an end is within its reach; the drawn end then glides onto the anchor with no further move of the pointer; an end dropped by a corner, or started by one, is saved on it, follows its shape and is there again after a reload (Chromium).
  Remove the `queue_flush` call from `line_ghost` in `page/src/input.rs` and it fails.

They are not part of `make test`: they need node, playwright-core and the browsers.
- `instant`: a pen's ink shows within 100 ms of its first moves with the pen still down; the toolbar dims while it writes and does not move or change size, and comes back as it was; the board refuses browser touch gestures and selection; after a pen has been seen one finger writes and pans nothing and two fingers pan.
  Replace `opacity: .12;` in the `body.drawing #bar` rule of `web/app.css` with `display: none;` and it fails.
- `toolbar`: the bar is drawn before the board answers; an editor sees every tool live; a viewer sees the tools dimmed and out of reach with "view only" in the status; with no socket answer the bar is still drawn and says it is connecting. Remove the `#bar .tools` rules in `web/app.css` (or put back `body:not(.ready) #bar { visibility: hidden }`) and it fails.

- `move`: the board stays drawn while it is moved and zoomed: on a made-up board of about 50 items, a wheel pan and a Ctrl+wheel zoom of one step a frame show the canvases drawn at the view in every frame, with nothing missing where the board comes into view; each frame's work is timed (p95 under 16 ms); after the pan back the picture is pixel for pixel the one before; a dragged shape follows the pointer (Chromium).
  Remove the `ask_move_frame` call from `view_moved` in `page/src/web.rs` and it fails.
- `a297.mjs`: the text colour menu colours new and selected text; on a 375x667 and 390x844 touch phone every toolbar tool slides into reach; a sweep presses every control on desktop and phone.
- `a297b.mjs`: the colour picker header shows line, fill and gradient second colour as three labelled indicators that match the shape's real stroke and fill; no fill is a checkerboard; gradient off returns to a plain fill.
- `a297c.mjs`: redo (Ctrl/Cmd+Shift+Z, Ctrl+Y), Escape keeps typed text, every shape-menu item has a name, and the Arrow entry draws an arrow.
