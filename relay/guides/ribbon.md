# ribbon: rows flowing through stages, to show counts and shares

Use it when one set of items passes through 2 to 6 ordered stages (source, goal, component) and the reader should see how many go where. For parts that talk, draw an architecture diagram; for exact values, a table.

The call
- wb_ribbon {name, stages: [{key, label, note, order}], rows, title, footer, color_by, colors, mark, weight, direction: down|right}; it owns the geometry. Read the numbers from the data: one row per item.
- A call with the same `name` draws the chart again in place, so a change in the data is one more call.
- mark: lines (one per row) reads best up to about 150 rows; above that, bands, sized by the weight field.
- order: give a stage its order when the values have one (on time, late, lost); else auto cuts crossings.

Design
1. Three or four hues at most (color_by names the stage that colours the lines, colors gives each of its values a hue), each with one meaning through every stage, such as where an item came from. Always print the name beside the colour.
2. On a board, the title can be the question the picture answers or its finding; in a document it is the section's heading, then what the picture shows, as a statement. Not the topic alone: "4.1 Shipping: most orders ship from two sites".
3. Say what one line and one colour mean just under the title. wb_ribbon draws no key: add it with wb_edit add_text.
4. Dark neutral boxes for the final stage: wb_edit set_style {fill: "ink"} on those boxes, found with wb_read. A redraw of the chart resets them.
5. Short box names: each box holds a name and its count. Spell out a short form in the key or the lead-in line.
6. footer: the source of the data; in a document, the closing line (what is your judgment, what is the source).

For a page
- Read the document guide: it has the size limits, the closing line and the lead-in line. For the words, read the writing guide.

Before you render
- Compare the returned totals with your data: every stage adds up to the same number.
- Act on every entry in `checks`:
  - ribbon_total: the stages differ; some rows miss a value.
  - ribbon_merge: neighbouring lines touch over a long run; fewer rows, or bands.
  - ribbon_order: swapping the two boxes it names removes crossings; give that stage an order and call again with the same name.
  - row_text_size: boxes of one stage differ in text size; shorten the longest name.
  - print_text: text falls under 8 pt on a page 6.5 in wide; fewer boxes in a stage, or shorter names.
