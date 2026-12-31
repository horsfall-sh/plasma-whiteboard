# architecture: a diagram of parts and what passes between them

Start
- One question per picture: what talks to what, what crosses a boundary, or what happens in what order. Two questions, two pictures.
- Pick the form: parts that talk, boxes in levels; order between parties, a sequence; data and its readers, a data flow with trust frames; change, two layouts drawn the same way. Exact values go in a table.
- One name for each part, the same as in the code or the document. A line's label says what passes.

The call
- wb_diagram draws it in one call: nodes and edges, or a Mermaid flowchart. For order between parties give it a Mermaid sequenceDiagram (participant; ->> a message, -->> a reply; Note, alt, loop); it lays out the lifelines. Change the result with wb_edit.

Facts to know before you lay anything out
- The page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625). Anything placed past it is refused with an error naming the item. wb_read gives board.page.
- move is RELATIVE (dx, dy). undo must be the first op of a call.
- repoint and add_line take a shape name or a pinned end {n, s, t}: the shape, its side (top, right, bottom, left) and how far along that side, 0 to 1; wb_edit says which way t runs. reroute {id | ids | all, unpin?} re-picks and re-routes on demand (ids may be arrows or shapes). layout puts shapes into tiers in one step (sizes kept, inside the page, arrows re-routed). Labels place themselves off other lines, labels and shapes; nudge one with the label_dx, label_dy and label_t styles. The label_max_width style lets a label widen along a long level run.
- A failed call says `op N (name): reason` and changes nothing. The edit result lists `added`, `changed`, `removed` and the full `lint` list. An arrow can be named by id, name or `from>to`.

How to get a clean diagram
1. Start from the page bounds above and leave the top free for frame titles.
2. Lay out columns by tier. Put each outside party in the column next to the tier it talks to, so an arrow crosses only the frames it connects.
3. Give a hub with many connections room: make it tall and stack its peers beside it, each level with a different t on its facing side. A `lint` entry that carries an op is a ready fix: send it with wb_edit. It pins the ends it names, and a later fix may move them.
4. Use layout for whole tiers, then move shapes freely: free arrow ends follow on their own, and an end you pinned with {n, s, t} stays. Use reroute to re-pick everything after a big rearrangement.
5. Prune before styling: remove lines or fold low-value flows into box text.
6. Labels: one style, a shade darker than their line. Wrap long text with \n. Size S is 0.014 of a page unit; for a picture in a document, the document guide says when that is too small.

Before you hand it over
- Read the returned `lint` and `quality` (the faults counted by kind). `quality.clean` true means lint found none left, which does not replace looking at the picture, if your tools can render one.
- For the words on the picture, read the writing guide; for a picture in a document, the document guide.
