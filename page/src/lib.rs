//! The Plasma Whiteboard page, ported from `web/app.js`. Every module here is tested on the
//! host by `cargo test` (and so by `make test`): `json`, `proto`, `model`, `view`, `geom`,
//! `local`, `input` and `net` know nothing of the browser, and `render` draws through a
//! [`render::Surface`] trait that the browser's 2D context implements and the tests record.
//! `tests/parity.rs` checks `geom` and `view` against app.js itself. `names` holds the people
//! labels' pure helpers, `hold` the timing of a press and hold on the toolbar, and `lag` the pen
//! lag meter's bookkeeping. `web` (wasm only) is the glue that wires these to the DOM, the socket
//! and storage; `fx` is the crumple animation's WebGL.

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
pub mod model;
pub mod names;
pub mod net;
pub mod proto;
pub mod render;
pub mod route;
pub mod shape;
pub mod svg;
pub mod view;
#[cfg(target_arch = "wasm32")]
pub mod web;

#[cfg(test)]
mod markup_tests {
    const HTML: &str = include_str!("../../web/index.html");
    const CSS: &str = include_str!("../../web/app.css");

    /// The toolbar never clips on a phone: past a width the core tools stay, the rest sit
    /// behind "More", and the bar wraps instead of scrolling.
    #[test]
    fn the_toolbar_keeps_core_tools_and_folds_the_rest_behind_more_on_narrow_screens() {
        let a = HTML.find(r#"<div id="bar""#).expect("bar");
        let bar = &HTML[a..a + HTML[a..].find("</div>").unwrap()];
        let mut core = Vec::new();
        let mut folded = 0;
        for line in bar.lines().filter(|l| l.contains("<button")) {
            let id = line
                .split(r#"id=""#)
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap();
            if id == "moreBtn" {
                continue;
            }
            let more = line
                .split("class=\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .is_some_and(|c| c.split(' ').any(|w| w == "more"));
            if more {
                folded += 1;
            } else {
                core.push(id);
            }
        }
        for want in [
            "colorBtn",
            "penBtn",
            "textBtn",
            "shapeBtn",
            "selectBtn",
            "undo",
        ] {
            assert!(core.contains(&want), "{want} stays on the bar: {core:?}");
        }
        assert!(
            core.len() <= 10,
            "a phone-width row holds the core only: {core:?}"
        );
        assert!(folded >= 10);
        assert!(bar.contains(r#"id="moreBtn""#) && !bar.contains(r#"id="moreBtn" class="tools""#));
        let media = &CSS[CSS
            .find("@media (max-width: 760px) {\n  #bar")
            .expect("narrow rule")..];
        assert!(media.contains("flex-wrap: wrap") && media.contains("#bar .more { display: none"));
        assert!(media.contains("#bar.open .more"));
        assert!(
            !media.split('}').next().unwrap().contains("overflow-x"),
            "no sideways scroll"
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
}
