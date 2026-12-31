//! The text `initialize` hands a client: how to work here. One source for the local bridge
//! and the hosted `/mcp`; only the part about getting in and keeping work differs.

/// How to make a readable diagram with these tools. Both kinds of board send it.
macro_rules! guide {
    () => {
        "First: each picture answers one question. On a board, that question can be the title; in a document, the title is the heading of the section the picture sits in, then what it shows.\n\
Then the form: parts that talk: boxes in levels | order between parties: sequence | who does which step: swimlane | states: state | data and readers: data flow, trust frames | amounts: wb_ribbon | when: timeline | change: two same layouts | a screen: the picture with notes | each X has Y, or exact values: a table, no picture.\n\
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
9. No shadow, gradient or empty decoration. (by eye)\n10. Dense: a frame per subsystem, main path emphasised, rest muted, layout to cut crossings. [crossings]\n"
    };
}

/// Where both texts point for more. It sits in their first three lines: a client may cut
/// long instructions off.
macro_rules! pointer {
    () => {
        "Before you draw, call wb_guide: it lists the use cases (a picture for a document, a ribbon chart, an architecture diagram, the words) and gives the whole guide for one.\n"
    };
}

/// What `wb-relay local-mcp` sends.
pub const LOCAL: &str = concat!(
    "This is the local whiteboard of this project. You are already signed in: there is no join code, no key and no approval step. Never ask the user for a code or a key.\n",
    pointer!(),
    "1. Call wb_boards to see the boards, then wb_create {name} for a new one or wb_open {name} for an old one. Both return a link the user can open in a browser. wb_open always returns the link of the LIVE board; wb_load of a board that is already live does not copy it, it returns the same live link.\n\
2. Draw with wb_diagram, wb_import or wb_edit. Read the board and what changed with wb_read.\n\
3. Changes are written to <data folder>/boards/<name>.wb.json (the data folder is .whiteboard unless --data says otherwise) a moment after each one (tool output gives the absolute path). Call wb_save before you end a task. Every wb_diagram, wb_edit and wb_import call is snapshotted first (and every overwrite of the file): wb_snapshot {name} keeps a named version, wb_history lists versions and diffs two ('current' = the saved file, 'live' = the board on the relay now), wb_restore {id} brings one back. wb_snapshot, wb_history, wb_restore and wb_render take board: NAME without opening it; wb_snapshot {all: true, name} keeps every board. Only one bridge writes a board's file; a second one reads and edits the live board but its wb_save says who writes.\n\
4. wb_export writes an SVG picture or Mermaid text into <data folder>/exports/ and returns its absolute path and size (inline: true also returns the text; file: NAME replaces one stable file). wb_render returns the board as a PNG image you can look at (and saves it under exports/). wb_load puts a saved board file back on a relay that lost it.\n\
\n",
    guide!(),
    "5. Check what the person will see: after a big edit, wb_render and look (a PNG; region or ids zoom in, max_px caps size), or view the link you gave. Lint can pass layouts people find unreadable.\n\
6. Before you share a link, make sure it is the live board (wb_open returns it)."
);

/// What the hosted `/mcp` sends. It names no local folder and no tool only the bridge has.
pub const HOSTED: &str = concat!(
    "This is a shared whiteboard on a server. Ask to be let in with wb_join {handle, label}: show the code it returns to the person at the board, and they type it.\n",
    pointer!(),
    "Draw with wb_diagram, wb_ribbon, wb_import or wb_edit. Read the board and what changed with wb_read. On a shared board you can change only the items you drew.\n\
\n",
    guide!()
);

/// What a text the hosted server sends must not hold: it has no local folder and not these
/// tools.
#[cfg(test)]
pub(crate) const LOCAL_WORDS: [&str; 12] = [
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
];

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
        for word in LOCAL_WORDS {
            assert!(!HOSTED.contains(word), "{word}");
        }
    }

    /// A client has been seen to pass on only the first 4096 characters.
    #[test]
    fn the_instructions_arrive_whole() {
        for text in [LOCAL, HOSTED] {
            let n = text.chars().count();
            assert!(n < 4096, "{n} characters");
            let first: Vec<&str> = text.lines().take(3).collect();
            assert!(first.join("\n").contains("wb_guide"), "{first:?}");
        }
    }
}
