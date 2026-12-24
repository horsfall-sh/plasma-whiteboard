# Mermaid on the board

Mermaid is the board's diagram language. A diagram goes in as Mermaid text and comes out as Mermaid
text, so a `.mmd` file kept in git makes the round trip: import, export, import gives the same shapes,
texts, lines, groups and places, and the second export is byte for byte the first.

- **In**: `wb_diagram {mermaid: "..."}` or `wb_import {mermaid: "..."}`. It becomes ordinary shapes and
  attached lines that anyone can edit.
- **Out**: `wb_export {format: "mermaid"}`, or **Save as Mermaid** in the page's Share panel (without the
  layers you have hidden).
- **Examples**: [services.mmd](examples/services.mmd), [key-flow.mmd](examples/key-flow.mmd),
  [sign-in.mmd](examples/sign-in.mmd).

What the board cannot draw is **refused by name, with its line**; nothing is guessed at and nothing is
half drawn. What is only about looks is passed over, and the answer says how much of it there was.

## Flowchart

| Construct | Import | Export | Note |
| --- | --- | --- | --- |
| `flowchart` / `graph`, `TD` `TB` `LR` | yes | `flowchart TD`, `flowchart LR` | `TB` comes back as `TD` |
| `BT`, `RL` | drawn as `TD`, `LR` | `BT`, `RL` | a note says so |
| `A[text]` `A(text)` `A([text])` | box, rounded box, ellipse | same | |
| `A((text))` | ellipse | `([ ])` | |
| `A[(text)]` `A{text}` `A{{text}}` `A[/text/]` | cylinder, diamond, hexagon, parallelogram | same | |
| `A@{ shape: tri, label: "text" }` | triangle; also `doc`, `rect`, `rounded`, `stadium`, `cyl`, `diam`, `hex`, `lean-r` | `tri` and `doc` this way, the others in brackets | on one line, `shape` and `label` only |
| `[[ ]]` `((( )))` `> ]` `[\ \]` `[/ \]` | refused | | the board has no such shape |
| Ids | letters, digits, `_`, single dashes inside; 40 characters | the shape's name | words of Mermaid's own (`end`, `style`, ...) are refused |
| Text in quotes, `<br/>`, `#quot;` `#35;` `&amp;` | yes | always quoted, escaped | an entity it does not know stays as text; `` "`markdown`" `` is refused |
| `-->` `---` `<-->`, longer ones | yes | same | the extra length is lost |
| `-.->` `-.-` `<-.->`, `==>` `===` `<==>` | dotted, thick | same | a dashed line exports as dotted |
| `-->\|text\|`, `-- text -->`, `-. text .->`, `== text ==>` | yes | `-->\|"text"\|` | one line: a break becomes a blank |
| `A --> B --> C`, `A & B --> C & D`, `;` | yes | one link a line | |
| `<--` alone, `--x`, `--o`, `~~~`, `e1@-->`, a link from a node to itself | refused | | |
| `subgraph id["Title"]`, `subgraph Title` | a frame around its nodes | same | a node belongs to the first subgraph that names it |
| A subgraph in a subgraph, a link to a subgraph, a `direction` of its own | refused | | |
| `style` `classDef` `class` `linkStyle` `click` `:::x` `%%{init}%%` | passed over, counted in a note | | the board has its own look |
| `%% comment` | passed over | | not kept on the board, so an export has none |

## Sequence diagram

| Construct | Import | Export | Note |
| --- | --- | --- | --- |
| `participant A as Name`, `actor A as Name` | a box, an ellipse, each over a lifeline | same | in the order they stand on the board; every participant is declared |
| `A->>B: text`, `-->>`, `->`, `-->`, `<<->>`, `<<-->>` | a line from lifeline to lifeline | same | to itself: a short line that ends free |
| `activate A`, `deactivate A`, `A->>+B`, `B-->>-A` | a narrow bar | `activate`, `deactivate` lines | a second one inside the first is refused |
| `Note right of A:`, `left of`, `over A`, `over A,B` | a box | same | |
| `alt`/`else`, `opt`, `loop`, `par`/`and` | labelled frames, one for each section, 8 deep | same | |
| `-x`, `-)` | refused | | |
| `autonumber` `title` `box` `rect` `critical` `break` `create` `destroy` `link` `links` `properties` `details` `accTitle` `accDescr` | refused | | |

Every other kind of diagram (class, state, gantt, C4, ...) is refused at its first line.

## An edited or hand-drawn board

- Ids, kind and direction are kept through edits. Moving a box changes its place, not the text (in a
  sequence diagram the height of a line is its place in the order). Colours, sizes and places have no
  Mermaid form: they are not in the text, and an import lays the diagram out anew.
- A board that did not come from Mermaid exports its boxes, the lines attached to two of them, and its
  frames. The direction is the way most lines run.
- What has no Mermaid form is counted in the second line: `%% Left out, no Mermaid form: 3 pen strokes,
  1 free text`. A nested frame is written as a plain subgraph with the shapes that are its own.

## Limits

| | |
| --- | --- |
| Source | 64000 bytes; a hosted relay takes a whole call of 8 KiB at most |
| Flowchart | 200 nodes, 400 links |
| Sequence diagram | 100 participants, 400 messages, notes and blocks; about 40 messages fit the page |
| A text | 200 characters, 20 lines |

A diagram that does not fit the page is refused with the size it needs. Text is data: it becomes labels,
is escaped on the way out, and is never run, and nothing in it is fetched.

## Before this

The importer took flowcharts only: ids without a dash, `[ ]` `( )` `([ ])` `(( ))` `[( )]` `{ }` `> ]`,
the links `-->` `---` `-.->` `==>` `<-->` `<--` with `|text|`, chains, and subgraphs. It dropped without a
word the style lines, a subgraph's title and its `direction`, the nesting of subgraphs, and the difference
between `BT` and `TD` or `RL` and `LR`; `( )` became an ellipse. It refused `-- text -->`, `&`, all other
shapes and every other kind of diagram. There was no export. Two things it took are refused
now, for they do not come back as they were: `A>text]` (it drew a plain box) and `<--` alone.
