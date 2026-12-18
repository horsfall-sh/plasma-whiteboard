//! The toolbar, read straight from `web/index.html`. Its line section: line style, thickness and
//! arrowheads are three buttons side by side, right after the shape picker, each opening its own
//! menu, and new arrows start with a head at the end. And what v0.3.2 moved: the eraser sits beside Undo, a tool's options are
//! behind a hold on its button (`hold`), and handwriting has a canvas of its own over the diagram.
//! And the pen lag meter's readout (`lag`): on the page, hidden, and off the toolbar.
//! And the select tool's Delete: beside Group, and like it shown with the select tool only.

use wb_page::hold::{menu_of, HOLDS, MENUS};
use wb_page::shape::{Dash, Heads};

const HTML: &str = include_str!("../../web/index.html");
const CSS: &str = include_str!("../../web/app.css");

/// The text of the element that opens with `open` (up to its matching `close`).
fn block<'a>(open: &str, close: &str) -> &'a str {
    let i = HTML
        .find(open)
        .unwrap_or_else(|| panic!("{open} is missing"));
    let j = HTML[i..]
        .find(close)
        .unwrap_or_else(|| panic!("{open} has no {close}"));
    &HTML[i..i + j + close.len()]
}

fn menu(id: &str) -> &'static str {
    block(&format!("<div id=\"{id}\""), "</div>")
}

/// The opening tag of the menu with this id.
fn menu_tag(id: &str) -> &'static str {
    block(&format!("<div id=\"{id}\""), ">")
}

/// The toolbar. Nothing in it is a `div`, so it ends at the first one that closes.
fn bar() -> &'static str {
    block("<div id=\"bar\"", "</div>")
}

/// The ids of the toolbar's buttons, in the order they are shown.
fn bar_ids() -> Vec<&'static str> {
    buttons(bar())
        .into_iter()
        .filter_map(|b| attr(b, "id"))
        .collect()
}

/// The toolbar button with this id.
fn bar_button(id: &str) -> &'static str {
    buttons(bar())
        .into_iter()
        .find(|b| attr(b, "id") == Some(id))
        .unwrap_or_else(|| panic!("{id} is not on the bar"))
}

/// The body of the CSS rule that opens with exactly this selector at the start of a line.
fn rule(selector: &str) -> &'static str {
    let open = format!("\n{selector} {{");
    let i = CSS
        .find(&open)
        .unwrap_or_else(|| panic!("no rule for {selector}"))
        + open.len();
    &CSS[i..i + CSS[i..].find('}').unwrap()]
}

/// Each `<button ...>...</button>` in `s`.
fn buttons(s: &str) -> Vec<&str> {
    s.match_indices("<button")
        .map(|(i, _)| &s[i..i + s[i..].find("</button>").unwrap() + 9])
        .collect()
}

/// The button's class without the `more` fold marker (A-249 v0.5.13).
fn base_class(b: &str) -> Option<&str> {
    attr(b, "class").map(|c| c.strip_suffix(" more").unwrap_or(c))
}

fn attr<'a>(b: &'a str, name: &str) -> Option<&'a str> {
    let k = format!(" {name}=\"");
    let i = b.find(&k)? + k.len();
    Some(&b[i..i + b[i..].find('"')?])
}

fn label(b: &str) -> &str {
    let i = b.find("<span>").unwrap() + 6;
    &b[i..i + b[i..].find("</span>").unwrap()]
}

fn svg(b: &str) -> &str {
    let i = b.find("<svg").unwrap();
    &b[i..i + b[i..].find("</svg>").unwrap() + 6]
}

#[test]
fn line_section_is_three_menu_buttons_side_by_side() {
    let bar = block("<div id=\"bar\"", "</div>");
    let ids: Vec<_> = buttons(bar).iter().filter_map(|b| attr(b, "id")).collect();
    let at = ids
        .iter()
        .position(|&i| i == "dashBtn")
        .expect("dashBtn in the bar");
    assert_eq!(&ids[at..at + 3], ["dashBtn", "headBtn", "routeBtn"]);
    for (btn, m) in [
        ("routeBtn", "routeMenu"),
        ("headBtn", "headMenu"),
        ("dashBtn", "dashMenu"),
    ] {
        let b = buttons(bar)
            .into_iter()
            .find(|b| attr(b, "id") == Some(btn))
            .unwrap();
        assert_eq!(attr(b, "aria-haspopup"), Some("menu"), "{btn}");
        assert_eq!(attr(b, "aria-controls"), Some(m), "{btn}");
        assert_eq!(
            base_class(b),
            Some("tools"),
            "{btn} keeps the toolbar style"
        );
    }
    // the old S/M/L buttons are gone: thickness lives only in its menu
    assert!(
        !bar.contains("data-w="),
        "no thickness buttons left in the bar"
    );
}

/// A-185: line style and thickness were a separator and four buttons away from the shape
/// picker. They sit right after it now, line style first, with nothing between them: a shape
/// is picked and styled in one place. They stay buttons of their own, because the thickness
/// is the pen's and the text's as well.
#[test]
fn line_style_and_thickness_sit_right_after_the_shape_picker() {
    let ids = bar_ids();
    let at = ids
        .iter()
        .position(|&i| i == "shapeBtn")
        .expect("the shape picker is on the bar");
    assert_eq!(
        &ids[at..at + 6],
        [
            "shapeBtn",
            "styleBtn",
            "dashBtn",
            "headBtn",
            "routeBtn",
            "selectBtn"
        ],
        "{ids:?}"
    );
    // not even a separator comes between the picker and its options
    let bar = bar();
    let (from, to) = (
        bar.find(" id=\"shapeBtn\"").unwrap(),
        bar.find(" id=\"selectBtn\"").unwrap(),
    );
    assert!(
        !bar[from..to].contains("class=\"sep"),
        "a separator sits between the shape picker and the line options"
    );
    // the tools that act on what is drawn come next, and one separator closes the run before the eraser
    assert_eq!(
        &ids[at + 5..at + 10],
        ["selectBtn", "bucketBtn", "groupBtn", "delBtn", "eraser"],
        "{ids:?}"
    );
    let (from, to) = (
        bar.find(" id=\"selectBtn\"").unwrap(),
        bar.find(" id=\"eraser\"").unwrap(),
    );
    // A-249: a divider sits above Fill (between Select and Fill), and one closes the run
    assert_eq!(
        bar[from..to].matches("class=\"sep").count(),
        2,
        "a divider above Fill and one before the eraser"
    );
    let fill = bar.find(" id=\"bucketBtn\"").unwrap();
    assert!(
        bar[from..fill].contains("class=\"sep"),
        "the first is above Fill"
    );
    assert!(
        bar[bar.find(" id=\"delBtn\"").unwrap()..to].contains("class=\"sep"),
        "and the last is after Delete"
    );
}

#[test]
fn thickness_is_four_radio_items_in_the_line_style_menu_each_drawn_at_its_width() {
    let items: Vec<_> = buttons(menu("dashMenu"))
        .into_iter()
        .filter(|b| attr(b, "data-lw").is_some())
        .collect();
    let got: Vec<_> = items
        .iter()
        .map(|b| (attr(b, "data-lw").unwrap(), label(b)))
        .collect();
    assert_eq!(
        got,
        [
            ("0.002", "Thin"),
            ("0.004", "Medium"),
            ("0.006", "Thick"),
            ("0.009", "Heavy")
        ]
    );
    let sw: Vec<f64> = items
        .iter()
        .map(|b| {
            attr(svg(b), "stroke-width").map_or_else(
                || {
                    attr(&svg(b)[svg(b).find("<path").unwrap()..], "stroke-width")
                        .unwrap()
                        .parse()
                        .unwrap()
                },
                |v| v.parse().unwrap(),
            )
        })
        .collect();
    assert!(
        sw.windows(2).all(|w| w[0] < w[1]),
        "items get thicker: {sw:?}"
    );
    assert!(items
        .iter()
        .all(|b| attr(b, "role") == Some("menuitemradio")));
    // there is no separate thickness button or menu any more
    assert!(!HTML.contains("id=\"widthBtn\"") && !HTML.contains("id=\"widthMenu\""));
}

#[test]
fn arrowheads_default_to_end_and_the_icon_starts_on_it() {
    assert_eq!(Heads::default(), Heads::End);
    let items = buttons(menu("headMenu"));
    let keys: Vec<_> = items
        .iter()
        .map(|b| (attr(b, "data-head").unwrap(), label(b)))
        .collect();
    assert_eq!(
        keys,
        [
            ("none", "None"),
            ("end", "End"),
            ("start", "Start"),
            ("both", "Both")
        ]
    );
    assert!(keys.iter().all(|(k, _)| Heads::from_key(k).is_some()));
    let end = items
        .iter()
        .find(|b| attr(b, "data-head") == Some(Heads::default().key()))
        .unwrap();
    let btn = block("<button type=\"button\" id=\"headBtn\"", "</button>");
    assert_eq!(
        svg(btn),
        svg(end),
        "before the page script runs, the button shows End (a chevron)"
    );
}

#[test]
fn line_style_menu_and_its_icon_show_solid_dashed_dotted() {
    // the styles are the menu's radio items; the switch that follows them is not a style
    let items: Vec<_> = buttons(menu("dashMenu"))
        .into_iter()
        .filter(|b| attr(b, "role") == Some("menuitemradio") && attr(b, "data-lw").is_none())
        .collect();
    let got: Vec<_> = items.iter().map(|b| label(b)).collect();
    assert_eq!(got, ["Solid", "Dashed", "Dotted"]);
    for b in &items {
        let k = attr(b, "data-dash").unwrap();
        assert_eq!(
            Dash::from_menu_key(k).map(|d| d.menu_key()),
            Some(k),
            "{k} round-trips"
        );
    }
    let btn = svg(block("<button type=\"button\" id=\"dashBtn\"", "</button>"));
    let dashes: Vec<_> = btn
        .match_indices("<path")
        .map(|(i, _)| {
            attr(
                &btn[i..i + btn[i..].find("/>").unwrap()],
                "stroke-dasharray",
            )
        })
        .collect();
    assert_eq!(dashes, [None, Some("4 4"), Some("0 4")]);
}

#[test]
fn the_eraser_sits_right_beside_undo() {
    let ids = bar_ids();
    let at = ids
        .iter()
        .position(|&i| i == "eraser")
        .expect("the eraser is on the bar");
    assert_eq!(
        ids.get(at + 1),
        Some(&"undo"),
        "Undo comes straight after the eraser: {ids:?}"
    );
    // and nothing is between the two, not even a separator
    let bar = bar();
    let end = bar.find(" id=\"eraser\"").unwrap();
    let end = end + bar[end..].find("</button>").unwrap() + 9;
    assert!(
        bar[end..]
            .trim_start()
            .starts_with("<button type=\"button\" id=\"undo\""),
        "something sits between the eraser and Undo"
    );
}

#[test]
fn the_eraser_has_one_option_behind_a_hold_and_it_starts_off() {
    assert_eq!(
        menu_of("eraser"),
        Some("eraserMenu"),
        "holding the eraser opens its options"
    );
    let items = buttons(menu("eraserMenu"));
    let got: Vec<_> = items
        .iter()
        .map(|b| (attr(b, "id").unwrap(), label(b)))
        .collect();
    assert_eq!(got, [("eraseAllBtn", "Also erase into shapes")]);
    assert_eq!(attr(items[0], "role"), Some("menuitemcheckbox"), "a switch");
    assert_eq!(
        attr(items[0], "aria-checked"),
        Some("false"),
        "off, so the eraser rubs out handwriting only"
    );
    assert!(
        !bar_ids().contains(&"eraseAllBtn"),
        "the switch is not on the bar"
    );
}

#[test]
fn text_styles_are_behind_a_hold_on_the_text_button_and_off_the_bar() {
    let ids = bar_ids();
    assert!(ids.contains(&"textBtn"));
    assert!(
        !ids.contains(&"boldBtn") && !ids.contains(&"italicBtn"),
        "no style button is left on the bar: {ids:?}"
    );
    assert_eq!(
        menu_of("textBtn"),
        Some("textMenu"),
        "holding the text button opens the styles"
    );
    let items = buttons(menu("textMenu"));
    let got: Vec<_> = items
        .iter()
        .filter(|b| attr(b, "id").is_some())
        .map(|b| (attr(b, "id").unwrap(), label(b)))
        .collect();
    assert_eq!(got, [("boldBtn", "Bold"), ("italicBtn", "Italic")]);
    for b in items.iter().filter(|b| attr(b, "id").is_some()) {
        assert_eq!(
            attr(b, "role"),
            Some("menuitemcheckbox"),
            "a style is a switch"
        );
        assert_eq!(
            attr(b, "aria-checked"),
            Some("false"),
            "new text starts plain"
        );
    }
    // the buttons moved; they were not copied
    for id in ["boldBtn", "italicBtn"] {
        assert_eq!(HTML.matches(&format!(" id=\"{id}\"")).count(), 1, "{id}");
    }
}

#[test]
fn the_ripple_where_lines_cross_is_a_switch_in_the_line_options_and_starts_off() {
    assert_eq!(
        menu_of("dashBtn"),
        Some("dashMenu"),
        "holding the line style button opens the line options"
    );
    let items = buttons(menu("dashMenu"));
    assert_eq!(items.len(), 8, "three styles, four weights and the switch");
    let hop = items[7];
    assert_eq!(attr(hop, "id"), Some("hopBtn"), "after the styles");
    assert_eq!(label(hop), "Ripple where lines cross");
    assert_eq!(attr(hop, "role"), Some("menuitemcheckbox"));
    assert_eq!(
        attr(hop, "aria-checked"),
        Some("false"),
        "lines cross plainly until the viewer asks"
    );
    assert_eq!(attr(hop, "data-dash"), None, "it is not a line style");
    assert!(
        !bar_ids().contains(&"hopBtn"),
        "the switch is not on the bar"
    );
}

#[test]
fn a_button_that_shows_options_when_held_is_a_tool_on_the_bar_and_names_its_menu() {
    for (btn, m) in HOLDS.iter().copied().chain([("colorBtn", "colorMenu")]) {
        let b = bar_button(btn);
        assert_eq!(attr(b, "aria-haspopup"), Some("menu"), "{btn}");
        assert_eq!(attr(b, "aria-controls"), Some(m), "{btn}");
        assert_eq!(
            attr(b, "aria-expanded"),
            Some("false"),
            "{btn} starts with its options closed"
        );
        // the drawing tools are hidden from a viewer, who therefore has nothing to hold
        assert_eq!(base_class(b), Some("tools"), "{btn}");
        // the colour menu holds a picker and a row of buttons, so it is a dialog
        let role = if m == "colorMenu" { "dialog" } else { "menu" };
        assert_eq!(attr(menu_tag(m), "role"), Some(role), "{m}");
    }
    // a tap on these is the tool itself, so the tooltip is what says there is more
    for btn in ["eraser", "textBtn"] {
        assert!(
            attr(bar_button(btn), "title").unwrap().contains("Hold for"),
            "{btn}"
        );
    }
    // the colour button opens on a tap: no hold in its words, none in its code
    assert!(
        !attr(bar_button("colorBtn"), "title")
            .unwrap()
            .contains("Hold"),
        "colorBtn opens on a tap"
    );
    let web = include_str!("../src/web.rs");
    let arm = &web[web.find("\"colorBtn\" => {").unwrap()..];
    let arm = &arm[..arm.find("_ => {}").unwrap()];
    let code: String = arm
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    assert!(
        code.contains("toggle_menu(\"colorMenu\")")
            && !code.contains("timeout")
            && !code.contains("hold"),
        "{code}"
    );
}

#[test]
fn every_menu_of_the_page_is_in_the_one_list_that_closes_them() {
    for (btn, m) in MENUS {
        let b = bar_button(btn);
        assert_eq!(attr(b, "aria-controls"), Some(m), "{btn}");
        assert_eq!(attr(b, "aria-expanded"), Some("false"), "{btn}");
        let tag = menu_tag(m);
        assert_eq!(attr(tag, "class"), Some("menu"), "{m}");
        assert!(tag.ends_with(" hidden>"), "{m} starts closed");
    }
    // and none is missing from the list: a menu left out would stay open under the pen
    let mut found: Vec<_> = HTML
        .match_indices("<div")
        .map(|(i, _)| &HTML[i..i + HTML[i..].find('>').unwrap()])
        .filter(|t| attr(t, "class") == Some("menu"))
        .map(|t| attr(t, "id").expect("a menu has an id"))
        .collect();
    let mut listed: Vec<_> = MENUS.iter().map(|(_, m)| *m).collect();
    found.sort_unstable();
    listed.sort_unstable();
    assert_eq!(found, listed);
}

#[test]
fn handwriting_has_a_canvas_of_its_own_between_the_diagram_and_the_live_strokes() {
    let ids: Vec<_> = HTML
        .match_indices("<canvas")
        .map(|(i, _)| attr(&HTML[i..i + HTML[i..].find('>').unwrap()], "id").unwrap())
        .collect();
    assert_eq!(
        ids,
        ["base", "ink", "live", "fx"],
        "a later canvas lies over an earlier one"
    );
}

#[test]
fn the_grid_is_the_papers_own_background_under_canvases_that_have_none() {
    // what the eraser can reach is a canvas; the grid is not on one, so no stroke can rub it out
    let paper = HTML.find("<div id=\"paper\"").expect("the paper");
    assert!(
        paper < HTML.find("<canvas").unwrap(),
        "the paper lies under every canvas"
    );
    let grid = rule("body.grid #paper");
    assert!(
        grid.contains("var(--gs") && grid.trim_end().ends_with("#fff;"),
        "the grid lines are drawn by the paper, on white: {grid}"
    );
    assert!(
        !rule("canvas").contains("background"),
        "a canvas is clear where nothing is drawn"
    );
    assert!(
        !CSS.contains("#base {") && !CSS.contains("#ink {"),
        "neither layer is styled on its own"
    );
}

#[test]
fn the_pen_lag_readout_is_served_hidden_off_the_toolbar_and_lets_the_pen_through() {
    // only the page's `?lag=1` shows it (`lag::flag`): as served, it is not there to see
    let tag = block("<div id=\"lag\"", ">");
    assert!(
        tag.ends_with(" hidden>"),
        "the readout starts hidden: {tag}"
    );
    let all = block("<div id=\"lag\"", "</div>");
    assert!(
        all.contains("<pre id=\"lagText\"></pre>"),
        "its text is written by the page, as text: {all}"
    );
    assert_eq!(
        buttons(all)
            .iter()
            .filter_map(|b| attr(b, "id"))
            .collect::<Vec<_>>(),
        ["lagCopy"]
    );
    assert!(!bar().contains("lag"), "the toolbar gains nothing from it");
    // the pen draws through it, and only its one button takes a tap
    let lag = rule("#lag");
    assert!(lag.contains("pointer-events: none"), "{lag}");
    assert!(rule("#lag button").contains("pointer-events: auto"));
    // showing it must not change what it times: it does not fade or move while a stroke is drawn
    assert!(
        !lag.contains("transition") && !lag.contains("filter"),
        "{lag}"
    );
    assert!(
        CSS.lines()
            .filter(|l| l.contains("body.drawing"))
            .all(|l| !l.contains("#lag")),
        "it is no part of the fade"
    );
}

/// A-185: a tablet has no Delete key, so the select tool has a Delete button. It sits with
/// Group, the page shows both with the select tool only, and both start disabled: nothing is
/// selected when the page opens.
#[test]
fn delete_sits_with_group_and_is_served_hidden_and_disabled() {
    let ids = bar_ids();
    let at = ids
        .iter()
        .position(|&i| i == "groupBtn")
        .expect("Group is on the bar");
    assert_eq!(
        ids.get(at + 1),
        Some(&"delBtn"),
        "Delete comes straight after Group: {ids:?}"
    );
    let (group, del) = (bar_button("groupBtn"), bar_button("delBtn"));
    for b in [group, del] {
        let tag = &b[..b.find('>').unwrap() + 1];
        assert!(
            tag.ends_with(" hidden>"),
            "the page shows it with the select tool: {tag}"
        );
        assert_eq!(
            attr(b, "aria-disabled"),
            Some("true"),
            "nothing is selected yet: {tag}"
        );
        assert_eq!(
            base_class(b),
            Some("tools"),
            "it fades with the other tools while drawing"
        );
        // the page rewrites the title as the selection changes, and this is one of its own
        let title = attr(b, "title").unwrap();
        assert_eq!(attr(b, "aria-label"), Some(title));
        assert!(
            include_str!("../src/web.rs").contains(&format!("\"{title}\"")),
            "the page never writes {title:?}"
        );
    }
    assert_eq!(attr(del, "title"), Some("Delete: select something first"));
    assert!(
        rule("#groupBtn[aria-disabled=\"true\"], #delBtn[aria-disabled=\"true\"]")
            .contains("opacity: .4"),
        "a disabled one is dimmed"
    );
    // Crumple's bin throws the whole board away: Delete must not look like it, or like anything else
    let same = buttons(bar())
        .into_iter()
        .filter(|b| b.contains("<svg") && svg(b) == svg(del))
        .count();
    assert_eq!(same, 1, "Delete's icon is its own");
    assert!(
        !svg(del).contains("M4 7h16"),
        "and it is not the bin: {}",
        svg(del)
    );
    assert!(
        svg(bar_button("crumpleBtn")).contains("M4 7h16"),
        "which is Crumple's"
    );
}

/// A-185 2c: one colour button, not a row of swatches. It shows the colour in use; the recent
/// colours live inside the menu a hold on it opens.
#[test]
fn the_toolbar_has_one_colour_button_and_the_recent_colours_are_in_its_menu() {
    assert!(
        !bar().contains("id=\"swatches\""),
        "no swatch row on the bar"
    );
    assert!(
        block("<div id=\"colorMenu\"", "<div id=\"shareAsk\"").contains("id=\"swatches\""),
        "the recents are in the colour menu"
    );
    let menu = block("<div id=\"colorMenu\"", "<div id=\"shareAsk\"");
    assert!(
        menu.find("id=\"newColour\"").unwrap() < menu.find("id=\"colorPicker\"").unwrap(),
        "New colour opens the picker"
    );
    assert!(
        menu.find("id=\"newColour\"").unwrap() < menu.find("id=\"swatches\"").unwrap(),
        "the recents come below it"
    );
    assert!(
        menu.contains("id=\"colorPicker\" hidden"),
        "the picker waits behind New colour"
    );
    let b = bar_button("colorBtn");
    assert!(
        b.contains("id=\"colorDot\""),
        "the button shows the colour in use: {b}"
    );
    assert_eq!(
        base_class(b),
        Some("tools"),
        "it fades with the other tools while drawing"
    );
    let ids = bar_ids();
    assert_eq!(
        ids.first(),
        Some(&"colorBtn"),
        "it is still the first button: {ids:?}"
    );
}

#[test]
fn the_eraser_outline_is_hidden_by_default_and_never_takes_a_pointer() {
    let html =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../web/index.html")).unwrap();
    let css =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../web/app.css")).unwrap();
    assert!(
        html.contains("<div id=\"eraserRing\" hidden"),
        "starts hidden"
    );
    let rule = &css[css.find("#eraserRing {").expect("a rule")..];
    let rule = &rule[..rule.find('}').unwrap()];
    for want in [
        "pointer-events: none",
        "border-radius: 50%",
        "position: fixed",
    ] {
        assert!(rule.contains(want), "{want}");
    }
}

/// A-249 (reopened): the divider between a menu's choices and its modifiers was only a
/// `margin-top`, so James saw empty space and no line. Each such menu now holds a real
/// separator element between the last choice and the modifier, and the CSS draws it: a
/// non-zero height, a visible colour, and nothing that hides it. (HTML/CSS level: there is no
/// headless browser in the build.)
#[test]
fn the_menu_divider_is_a_drawn_line_not_a_gap() {
    for (id, before_sep, after_sep) in [
        ("shapeMenu", "data-shape=\"line\"", "id=\"fillBtn\""),
        ("dashMenu", "data-dash=\"dot\"", "id=\"hopBtn\""),
        ("gridMenu", "id=\"saveSvgBtn\"", "id=\"autoSelBtn\""),
    ] {
        let m = menu(id);
        let (a, s, b) = (
            m.find(before_sep)
                .unwrap_or_else(|| panic!("{id}: {before_sep}")),
            m.find("class=\"msep\"")
                .unwrap_or_else(|| panic!("{id} has no divider element")),
            m.find(after_sep)
                .unwrap_or_else(|| panic!("{id}: {after_sep}")),
        );
        assert!(
            a < s && s < b,
            "{id}: the divider sits between choices and modifier"
        );
        assert!(
            m.contains("role=\"separator\""),
            "{id}: marked as a separator"
        );
    }
    let start = CSS.find(".menu .msep {").expect("a rule for the divider");
    let rule = &CSS[start..start + CSS[start..].find('}').unwrap()];
    let px = |prop: &str| -> f32 {
        let v = rule
            .split(';')
            .find_map(|d| {
                d.trim()
                    .strip_prefix(prop)
                    .and_then(|r| r.trim().strip_prefix(':'))
            })
            .unwrap_or_else(|| panic!("{prop} is not set"));
        v.trim().trim_end_matches("px").parse().unwrap()
    };
    assert!(
        px("height") >= 1.0,
        "a divider with no height draws nothing"
    );
    let bg = rule
        .split(';')
        .find_map(|d| {
            d.trim()
                .strip_prefix("background")
                .and_then(|r| r.trim().strip_prefix(':'))
        })
        .expect("a visible background")
        .trim();
    assert!(
        bg.starts_with('#') && bg != "#000" && !bg.eq_ignore_ascii_case("transparent"),
        "background {bg}"
    );
    assert!(
        !rule.contains("display: none") && !rule.contains("opacity: 0"),
        "hidden"
    );
    assert!(
        !CSS.contains("#fillBtn, #hopBtn, #autoSelBtn { margin-top"),
        "the gap-only rule is gone"
    );
}

/// A-249: an open dropdown hides the page-turn buttons, so no grey tab shows beside it.
/// Text-level: the markup, the CSS rule and the source that sets the class. Not a rendered page.
#[test]
fn an_open_menu_hides_the_page_turn_buttons() {
    const SRC: &str = include_str!("../src/web.rs");
    for id in ["pgL", "pgR", "pgU", "pgD"] {
        let tag = block(
            &format!("<button type=\"button\" class=\"pg\" id=\"{id}\""),
            ">",
        );
        assert!(tag.contains("class=\"pg\""), "{id} is not a .pg button");
    }
    let rule = CSS
        .lines()
        .find(|l| l.trim_start().starts_with("body.menu-open .pg"))
        .expect("no `body.menu-open .pg` rule");
    assert!(
        rule.contains("visibility: hidden"),
        "the rule does not hide: {rule}"
    );
    assert!(
        rule.contains("pointer-events: none"),
        "the rule still takes touches: {rule}"
    );
    // the class follows the menu: set when one opens, cleared when none is open
    let f = SRC.find("fn open_menu").expect("open_menu is missing");
    let body = &SRC[f..SRC[f..].find("\n    }\n").map_or(SRC.len(), |j| f + j)];
    assert!(
        body.contains("\"menu-open\", m.is_some()"),
        "open_menu does not tie menu-open to whether a menu is open"
    );
    // set_hidden on the edge buttons must not be the only thing hiding them: the hidden attribute is
    // the page-edge logic, so the rule uses a class, not [hidden]
    assert!(!rule.contains("[hidden]"));
}

/// A-297 (was A-249 v0.5.13): on a narrow screen the bar is one row that slides sideways and every
/// tool is in reach; no tool folds away. Reads markup and CSS text, not a rendered page.
#[test]
fn a_narrow_bar_keeps_every_tool_on_one_sliding_row() {
    let core = [
        "colorBtn",
        "penBtn",
        "textBtn",
        "shapeBtn",
        "styleBtn",
        "routeBtn",
        "selectBtn",
        "undo",
        "zoomReset",
    ];
    for b in buttons(bar()) {
        let id = attr(b, "id").unwrap();
        let more = attr(b, "class").is_some_and(|c| c.split(' ').any(|w| w == "more"));
        if id == "moreBtn" || core.contains(&id) {
            assert!(!more, "{id} must stay in view");
        } else {
            assert!(more, "{id} must fold behind the ... button");
        }
    }
    for id in core {
        assert!(bar_ids().contains(&id), "{id} is not on the bar");
    }
    let more = bar_button("moreBtn");
    assert!(
        !attr(more, "class").unwrap_or("").contains("tools"),
        "viewers get the button too"
    );
    assert_eq!(attr(more, "aria-label"), Some("More tools"));
    assert_eq!(attr(more, "aria-expanded"), Some("false"));
    // A-297: on a phone held upright the bar is one row that slides sideways, every tool in reach
    let media = CSS
        .find("@media (max-width: 760px) {\n  /* A-297")
        .expect("the narrow rule");
    let rule = &CSS[media..];
    assert!(rule.contains("overflow-x: auto"));
    assert!(rule.contains("flex-wrap: nowrap"));
    assert!(rule.contains("scroll-snap-align: center"));
    assert!(rule.contains("#moreBtn { display: none"));
    assert!(
        !rule.contains("#bar .more { display: none"),
        "no tool may be folded away on a narrow screen"
    );
}
