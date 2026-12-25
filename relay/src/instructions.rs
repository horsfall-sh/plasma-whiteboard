//! The text `initialize` hands a client: how to work here. One source for the local bridge
//! and the hosted `/mcp`; only the part about getting in and keeping work differs.

/// How to make a readable diagram with these tools. Both kinds of board send it.
macro_rules! guide {
    () => {
        "First: the title is the question the picture answers (one each); then the form: parts that talk: boxes in levels | order between parties: sequence | who does which step: swimlane | states: state | data and readers: data flow, trust frames | amounts: wb_ribbon | when: timeline | change: two same layouts | a screen: the picture with notes | each X has Y, or exact values: a table, no picture.\n\
\n\
Readable diagrams, ranked by effect; [lint], else by eye. Guidance, not limits: large diagrams are fine; lints advise, never block.\n\
1. No edge crossings; if one is forced, cross near 90 degrees. [crossings, crossing_angle, arrow_crosses_shape]\n\
2. Short, near-straight edges, at most 1 bend each: put linked boxes side by side. [jog, bends, detour]\n\
3. Every label touches what it names; no legend lookups, but a small colour key is fine. [label_detached, label_ambiguous]\n\
4. Chunk: frames of 4-7 related boxes, levels or more boards. [frame_size, arrow_through_frame]\n\
5. One flow direction: sources left or top. [flow]\n\
6. Colour says one thing per board (kind, state, risk or owner) and the board says which (wb_diagram colours draws the key): 2-5 kinds, plus a word, shape or dash; ranks: one hue light to dark, plus the number. Fill light-safe-*; lines and text dark-safe-*. [colour]\n\
7. Contrast 4.5:1 for text, 3:1 for lines. [contrast, text_invisible]\n\
8. One label style; emphasis (blue: name it in the key) on the main path only. (by eye)\n\
9. No shadow, gradient or empty decoration. (by eye)\n10. Dense: a frame per subsystem, main path emphasised, rest muted, layout to cut crossings. [crossings]\n\
\n\
Facts to know before you lay anything out:\n\
- The page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625). Anything placed past it is refused with an error naming the item. wb_read gives board.page.\n\
- move is RELATIVE (dx, dy); `move_by` is the same op. undo must be the first op of a call.\n\
- repoint and add_line take a shape name or a pinned end {n, s, t}; how s and t run is in wb_edit. reroute {id | ids | all, unpin?} re-picks and re-routes on demand (ids may be arrows or shapes). layout puts shapes into tiers in one step (sizes kept, inside the page, arrows re-routed). Labels place themselves off other lines, labels and shapes; nudge one with the label_dx, label_dy and label_t styles. The label_max_width style lets a label widen along a long level run.\n\
- A failed call says `op N (name): reason` and changes nothing. The edit result lists `added`, `changed`, `removed` and the full `lint` list. An arrow can be named by id, name or `from>to`. The crosses_page_line lint is off unless set_board {lint_page_lines: true}.\n\
\n\
How to get a clean diagram with these tools:\n\
1. Start from the page bounds above and leave the top free for frame titles.\n\
2. Lay out columns by tier. Put each outside party in the column next to the tier it talks to, so an arrow crosses only the frames it connects.\n\
3. Give a hub with many connections room: make it tall and stack its peers beside it, each level with a different t on its facing side. Printed fixes pin ends for you; later fixes may move them.\n\
4. Use layout for whole tiers, then move shapes freely: free arrow ends follow on their own, and an end you pinned with {n, s, t} stays. Use reroute to re-pick everything after a big rearrangement.\n\
5. Prune before styling: remove lines or fold low-value flows into box text.\n\
6. Labels: one style (item 8), size S, a shade darker than their line. Wrap long text with \\n. clean = no fault left.\n"
    };
}

/// What `wb-relay local-mcp` sends.
pub const LOCAL: &str = concat!(
    "This is the local whiteboard of this project. You are already signed in: there is no join code, no key and no approval step. Never ask the user for a code or a key.\n\
1. Call wb_boards to see the boards, then wb_create {name} for a new one or wb_open {name} for an old one. Both return a link the user can open in a browser. wb_open always returns the link of the LIVE board; wb_load of a board that is already live does not copy it, it returns the same live link.\n\
2. Draw with wb_diagram, wb_import or wb_edit. Read the board and what changed with wb_read.\n\
3. Changes are written to <data folder>/boards/<name>.wb.json (the data folder is .whiteboard unless --data says otherwise) a moment after each one (tool output gives the absolute path). Call wb_save before you end a task. Every wb_diagram, wb_edit and wb_import call is snapshotted first (and every overwrite of the file): wb_snapshot {name} keeps a named version, wb_history lists versions and diffs two ('current' = the saved file, 'live' = the board on the relay now), wb_restore {id} brings one back. wb_snapshot, wb_history, wb_restore and wb_render take board: NAME without opening it; wb_snapshot {all: true, name} keeps every board. Only one bridge writes a board's file; a second one reads and edits the live board but its wb_save says who writes.\n\
4. wb_export writes an SVG picture or Mermaid text into <data folder>/exports/ and returns its absolute path and size (inline: true also returns the text; file: NAME replaces one stable file). wb_render returns the board as a PNG image you can look at (and saves exports/NAME.png). wb_load puts a saved board file back on a relay that lost it.\n\
\n",
    guide!(),
    "7. Check what the person will see: after a big edit, wb_render and look (a PNG; region or ids zoom in, max_px caps size), or view the link you gave. Lint can pass layouts people find unreadable.\n\
8. Before you share a link, make sure it is the live board (wb_open returns it)."
);

/// What the hosted `/mcp` sends. It names no local folder and no tool only the bridge has.
pub const HOSTED: &str = concat!(
    "This is a shared whiteboard on a server. Ask to be let in with wb_join {handle, label}: show the code it returns to the person at the board, and they type it.\n\
Draw with wb_diagram, wb_ribbon, wb_import or wb_edit. Read the board and what changed with wb_read. On a shared board you can change only the items you drew.\n\
\n",
    guide!()
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_send_the_same_guide() {
        let guide: &str = guide!();
        assert!(guide.len() > 1000);
        assert!(LOCAL.contains(guide));
        assert!(HOSTED.ends_with(guide));
    }

    #[test]
    fn the_hosted_text_names_nothing_local() {
        for word in [
            "local",
            "data folder",
            ".whiteboard",
            "wb_boards",
            "wb_create",
            "wb_open",
            "wb_load",
            "wb_save",
            "wb_snapshot",
            "wb_history",
            "wb_restore",
            "wb_render",
        ] {
            assert!(!HOSTED.contains(word), "{word}");
        }
    }
}
