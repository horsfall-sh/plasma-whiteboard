//! `wb_render`: the board's SVG (the same one `wb_export` writes) rasterised to a PNG, so a
//! Claude session can look at what it drew. Pure Rust (resvg); no browser, no network.

use resvg::{tiny_skia, usvg};
use std::sync::OnceLock;

/// Biggest long side a caller may ask for.
pub const MAX_PX_LIMIT: u32 = 4000;
/// The long side when `max_px` is not given.
pub const MAX_PX_DEFAULT: u32 = 1600;

/// System fonts, loaded once (on first text). The SVG names `-apple-system, "Segoe UI", Roboto,
/// Helvetica, Arial, sans-serif`; the generic sans-serif is pointed at the first of these the
/// machine has, else the bundled DejaVu Sans, so text never silently vanishes.
fn fonts() -> &'static usvg::FontdbResolver {
    static R: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    R.get_or_init(|| usvg::FontdbResolver::new(|| font_db(true)))
}

/// The font database: the system fonts when `system`, then the bundled DejaVu Sans if no
/// preferred sans is there. A machine with no usable sans (a bare container) would otherwise
/// draw no text at all (fonts/DEJAVU-LICENSE.txt: Bitstream Vera licence).
fn font_db(system: bool) -> usvg::fontdb::Database {
    let mut db = usvg::fontdb::Database::new();
    if system {
        db.load_system_fonts();
    }
    let have = |db: &usvg::fontdb::Database, f: &str| {
        db.faces().any(|x| x.families.iter().any(|(n, _)| n == f))
    };
    let pick = [
        "Helvetica",
        "Arial",
        "Helvetica Neue",
        "Roboto",
        "Liberation Sans",
        "DejaVu Sans",
        "Noto Sans",
    ]
    .into_iter()
    .find(|f| have(&db, f))
    .map(String::from);
    let f = match pick {
        Some(f) => f,
        None => {
            db.load_font_data(include_bytes!("../fonts/DejaVuSans.ttf").to_vec());
            db.load_font_data(include_bytes!("../fonts/DejaVuSans-Bold.ttf").to_vec());
            "DejaVu Sans".to_string()
        }
    };
    db.set_sans_serif_family(f.clone());
    db.set_serif_family(f);
    db
}

/// Point the document at `view` (x, y, w, h in the SVG's own px): the header's `viewBox`, `width`
/// and `height` are replaced. The header is the one `wb_page::svg::export` writes.
fn with_view(svg: &str, v: [f64; 4]) -> Result<String, String> {
    let a = svg.find("viewBox=\"").ok_or("the SVG has no viewBox")?;
    let end = svg[a..].find('>').ok_or("the SVG header is cut off")? + a;
    Ok(format!(
        "{}viewBox=\"{} {} {} {}\" width=\"{}\" height=\"{}\"{}",
        &svg[..a],
        v[0],
        v[1],
        v[2],
        v[3],
        v[2],
        v[3],
        &svg[end..]
    ))
}

/// A PNG of `svg` (optionally of the `view` box only), white behind it. `scale` is output px per
/// SVG px (default 1); the long side never passes `max_px`. Gives the PNG and its size.
pub fn png(
    svg: &str,
    view: Option<[f64; 4]>,
    scale: Option<f64>,
    max_px: Option<u32>,
) -> Result<(Vec<u8>, u32, u32), String> {
    png_with(svg, view, scale, max_px, fonts())
}

fn png_with(
    svg: &str,
    view: Option<[f64; 4]>,
    scale: Option<f64>,
    max_px: Option<u32>,
    font: &dyn usvg::FontResolver,
) -> Result<(Vec<u8>, u32, u32), String> {
    let svg = match view {
        Some(v) => {
            if !v.iter().all(|x| x.is_finite()) || v[2] <= 0.0 || v[3] <= 0.0 {
                return Err("the region needs a positive w and h".into());
            }
            with_view(svg, v)?
        }
        None => svg.to_string(),
    };
    let opt = usvg::Options {
        font_family: "sans-serif".into(),
        ..Default::default()
    };
    // A board's SVG never needs a file or a URL: an <image> whose href is not an inline data URL
    // is dropped, so a crafted href cannot make the relay read a local file.
    let res = usvg::Resolvers {
        font,
        image_href: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _, _| None),
            ..Default::default()
        },
    };
    let tree =
        usvg::Tree::from_str(&svg, &opt, &res).map_err(|e| format!("cannot read the SVG: {e}"))?;
    let (w, h) = (tree.size().width() as f64, tree.size().height() as f64);
    let cap = max_px.unwrap_or(MAX_PX_DEFAULT).clamp(16, MAX_PX_LIMIT) as f64;
    let mut s = scale.filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
    if w.max(h) * s > cap {
        s = cap / w.max(h);
    }
    let (pw, ph) = (
        ((w * s).round() as u32).max(1),
        ((h * s).round() as u32).max(1),
    );
    let mut pm = tiny_skia::Pixmap::new(pw, ph).ok_or("the picture would be empty")?;
    pm.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(pw as f32 / w as f32, ph as f32 / h as f32),
        &mut pm.as_mut(),
    );
    let bytes = pm
        .encode_png()
        .map_err(|e| format!("cannot encode the PNG: {e}"))?;
    Ok((bytes, pw, ph))
}

/// A page holds a picture this tall with little room left for words.
const PAGE_TALL_IN: f64 = 9.0;

/// What the picture of `svg` (the `view` box of it, else all of it) is like on paper at
/// `width_in` inches wide: its height, its smallest text, and a warning for each that is off.
pub fn page_note(svg: &str, view: Option<[f64; 4]>, width_in: f64) -> String {
    let attr = |tag: &str, name: &str| -> Option<String> {
        let a = tag.find(name)? + name.len();
        tag[a..].split('"').next().map(String::from)
    };
    let own = || -> Option<[f64; 4]> {
        let v: Vec<f64> = attr(svg, "viewBox=\"")?
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        v.try_into().ok()
    };
    let Some([x, y, w, h]) = view.or_else(own).filter(|v| v[2] > 0.0 && v[3] > 0.0) else {
        return "its size on a page could not be measured".into();
    };
    let smallest = svg
        .split("<text ")
        .skip(1)
        .filter_map(|t| {
            let (tag, rest) = t.split_once('>')?;
            if rest.split("</text>").next()?.trim().is_empty() {
                return None;
            }
            let at = |name: &str| attr(tag, name)?.parse::<f64>().ok();
            let (tx, ty) = (at("x=\"")?, at("y=\"")?);
            if tx < x || tx > x + w || ty < y || ty > y + h {
                return None;
            }
            attr(tag, "style=\"font:")?
                .split_whitespace()
                .find_map(|s| s.strip_suffix("px")?.parse::<f64>().ok())
        })
        .fold(None, |a: Option<f64>, s| Some(a.map_or(s, |a| a.min(s))));
    let tall = width_in * h / w;
    let pt = smallest.map(|s| crate::ribbon::print_pt(s, w, width_in * 72.0));
    let mut said = format!("on a page {width_in} in wide it is {tall:.1} in tall");
    match pt {
        Some(pt) => said.push_str(&format!(", its smallest text {pt:.1} pt")),
        None => said.push_str(", with no text"),
    }
    if tall > PAGE_TALL_IN {
        said.push_str(&format!(
            ". WARNING: taller than {PAGE_TALL_IN} in; lay it out wider or split it"
        ));
    }
    if pt.is_some_and(|p| p < crate::ribbon::PRINT_PT) {
        said.push_str(&format!(
            ". WARNING: text under {} pt is hard to read on paper: use larger text or a narrower picture",
            crate::ribbon::PRINT_PT
        ));
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(extra: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 200\" width=\"400\" height=\"200\">\n\
             <rect x=\"0\" y=\"0\" width=\"400\" height=\"200\" fill=\"#ffffff\"/>\n\
             <rect x=\"20\" y=\"20\" width=\"100\" height=\"60\" fill=\"#3366cc\"/>\n{extra}</svg>\n"
        )
    }

    fn decode(b: &[u8]) -> (u32, u32, Vec<u8>) {
        assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
        let p = tiny_skia::Pixmap::decode_png(b).unwrap();
        (p.width(), p.height(), p.data().to_vec())
    }

    #[test]
    fn the_size_on_a_page_and_its_warnings() {
        let text = |x: u32, px: u32, t: &str| {
            format!("<text x=\"{x}\" y=\"50\" style=\"font:bold {px}px Roboto\">{t}</text>\n")
        };
        // 400 px wide at 6.5 in: 12 px is 14.0 pt, and 200 px tall is 3.25 in
        let s = svg(&text(50, 12, "a"));
        assert_eq!(
            page_note(&s, None, 6.5),
            "on a page 6.5 in wide it is 3.2 in tall, its smallest text 14.0 pt"
        );
        // the smallest text counts; an empty line and text outside the view do not
        let s = svg(&[
            text(50, 12, "a"),
            text(60, 6, "b"),
            text(70, 1, " "),
            text(900, 2, "c"),
        ]
        .concat());
        let said = page_note(&s, None, 6.5);
        assert!(
            said.contains("7.0 pt") && said.contains("WARNING: text under 8 pt"),
            "{said}"
        );
        assert!(!said.contains("taller"), "{said}");
        let said = page_note(&s, Some([0.0, 0.0, 100.0, 200.0]), 6.5);
        assert!(
            said.contains("13.0 in tall") && said.contains("WARNING: taller than 9 in"),
            "{said}"
        );
        assert!(page_note(&svg(""), None, 6.5).ends_with("with no text"));
    }

    #[test]
    fn a_png_with_the_right_size_and_a_shape_colour() {
        let (b, w, h) = png(&svg(""), None, None, None).unwrap();
        assert_eq!((w, h), (400, 200));
        let (dw, dh, px) = decode(&b);
        assert_eq!((dw, dh), (400, 200));
        let i = ((50 * 400 + 60) * 4) as usize;
        assert_eq!(&px[i..i + 3], &[0x33, 0x66, 0xcc]);
    }

    #[test]
    fn a_region_is_smaller_and_max_px_caps_the_long_side() {
        let (_, fw, _) = png(&svg(""), None, None, None).unwrap();
        let (_, rw, rh) = png(&svg(""), Some([0.0, 0.0, 150.0, 100.0]), None, None).unwrap();
        assert!(rw < fw && (rw, rh) == (150, 100));
        let (_, cw, ch) = png(&svg(""), None, Some(10.0), Some(800)).unwrap();
        assert_eq!((cw, ch), (800, 400));
        assert!(png(&svg(""), Some([0.0, 0.0, 0.0, 5.0]), None, None).is_err());
    }

    #[test]
    fn text_draws_pixels_where_the_label_sits() {
        let t = "<text x=\"150\" y=\"100\" fill=\"#000000\" style=\"font:700 40px -apple-system, &quot;Segoe UI&quot;, Roboto, Helvetica, Arial, sans-serif\" dominant-baseline=\"middle\">Hello</text>\n";
        let (b, _, _) = png(&svg(t), None, None, None).unwrap();
        let (b0, _, _) = png(&svg(""), None, None, None).unwrap();
        let (w, _, px) = decode(&b);
        let (_, _, px0) = decode(&b0);
        let mut dark = 0;
        for y in 75..125u32 {
            for x in 150..260u32 {
                let i = ((y * w + x) * 4) as usize;
                if px[i] < 100 && px[i + 1] < 100 && px[i + 2] < 100 {
                    dark += 1;
                }
            }
        }
        assert!(dark > 50, "only {dark} dark pixels: no font found?");
        assert_ne!(px, px0);
    }

    #[test]
    fn an_image_href_that_names_a_file_is_not_loaded() {
        // a real SVG on disk (this build draws no raster images): if the resolver followed the
        // href, the red square would show
        let dir = std::env::temp_dir().join(format!("wb-render-href-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("red.svg");
        std::fs::write(&f, "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\"><rect width=\"20\" height=\"20\" fill=\"#ff0000\"/></svg>").unwrap();
        for href in [
            f.to_string_lossy().to_string(),
            format!("file://{}", f.display()),
        ] {
            let img = format!(
                "<image x=\"200\" y=\"100\" width=\"60\" height=\"60\" xlink:href=\"{href}\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"/>\n"
            );
            let (b, _, _) = png(&svg(&img), None, None, None).unwrap();
            let (w, _, px) = decode(&b);
            let i = ((130 * w + 230) * 4) as usize;
            assert_eq!(
                &px[i..i + 3],
                &[255, 255, 255],
                "the file was loaded: {href}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn text_draws_even_when_the_machine_has_no_font() {
        // no system fonts at all: the bundled DejaVu Sans still draws the label
        let r = usvg::FontdbResolver::new(|| font_db(false));
        let t = "<text x=\"150\" y=\"100\" fill=\"#000000\" style=\"font:700 40px Helvetica, Arial, sans-serif\" dominant-baseline=\"middle\">Hello</text>\n";
        let (b, _, _) = png_with(&svg(t), None, None, None, &r).unwrap();
        let (b0, _, _) = png_with(&svg(""), None, None, None, &r).unwrap();
        assert_ne!(decode(&b).2, decode(&b0).2, "no text was drawn");
    }
}
