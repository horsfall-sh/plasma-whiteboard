//! The Plasma Whiteboard page, ported from `web/app.js`. Every module here is tested on the
//! host by `cargo test` (and so by `make test`): `json`, `proto`, `model`, `view`, `geom`,
//! `local`, `input` and `net` know nothing of the browser, and `render` draws through a
//! [`render::Surface`] trait that the browser's 2D context implements and the tests record.
//! `tests/parity.rs` checks `geom` and `view` against app.js itself. `names` holds the people
//! labels' pure helpers, `hold` the timing of a press and hold on the toolbar, and `lag` the pen
//! lag meter's bookkeeping. `svg` and `mermaid` write the board as a file to keep. `web` (wasm
//! only) is the glue that wires these to the DOM, the socket and storage; `fx` is the crumple
//! animation's WebGL.

pub mod ask;
pub mod colour;
#[cfg(target_arch = "wasm32")]
pub mod fx;
pub mod geom;
pub mod guides;
pub mod history_view;
pub mod hold;
pub mod import;
pub mod input;
pub mod json;
pub mod label;
pub mod lag;
pub mod lanes;
pub mod local;
pub mod mermaid;
pub mod model;
pub mod names;
pub mod net;
pub mod proto;
pub mod render;
pub mod route;
pub mod shape;
pub mod svg;
pub mod unsent;
pub mod view;
#[cfg(target_arch = "wasm32")]
pub mod web;

#[cfg(test)]
mod markup_tests {
    const HTML: &str = include_str!("../../web/index.html");
    const CSS: &str = include_str!("../../web/app.css");

    /// The toolbar never clips on a phone: every tool stays on one row that slides sideways and
    /// snaps a tool to the centre, so none is out of reach (A-297). "More" is not needed there.
    #[test]
    fn the_toolbar_slides_every_tool_into_reach_on_narrow_screens() {
        let a = HTML.find(r#"<div id="bar""#).expect("bar");
        let bar = &HTML[a..a + HTML[a..].find("</div>").unwrap()];
        for want in [
            "colorBtn",
            "penBtn",
            "textBtn",
            "shapeBtn",
            "selectBtn",
            "undo",
            "moreBtn",
        ] {
            assert!(
                bar.contains(&format!(r#"id="{want}""#)),
                "{want} is on the bar"
            );
        }
        let media = &CSS[CSS
            .find("@media (max-width: 760px) {\n  /* A-297")
            .expect("narrow rule")..];
        let rule = media.split("#bar::-webkit-scrollbar").next().unwrap();
        assert!(rule.contains("overflow-x: auto") && rule.contains("flex-wrap: nowrap"));
        assert!(media.contains("scroll-snap-align: center"));
        assert!(media.contains("#moreBtn { display: none"));
        assert!(
            !media.contains("#bar .more { display: none"),
            "no tool is hidden on a phone"
        );
    }

    #[test]
    fn the_route_menu_offers_four_styles_and_an_avoid_checkbox() {
        let a = HTML.find(r#"<div id="routeMenu""#).expect("route menu");
        let menu = &HTML[a..a + HTML[a..].find("</div>").unwrap()];
        for k in ["straight", "elbow", "curve", "lazy"] {
            assert!(
                menu.contains(&format!(r#"role="menuitemradio" data-route="{k}""#)),
                "{k}"
            );
        }
        assert!(menu.contains(r#"role="menuitemcheckbox" id="avoidBtn""#));
        let css = include_str!("../../web/app.css");
        assert!(css.contains(r#".menu button[role="menuitemcheckbox"]"#));
    }

    #[test]
    fn the_share_panel_offers_the_board_as_mermaid() {
        let a = HTML.find(r#"<section id="sharePanel""#).expect("panel");
        let panel = &HTML[a..a + HTML[a..].find("</section>").unwrap()];
        assert!(panel.contains(r#"<button type="button" id="saveMmdBtn">"#));
    }
}
