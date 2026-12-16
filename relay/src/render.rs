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
/// machine has.
fn fonts() -> &'static usvg::FontdbResolver {
    static R: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    R.get_or_init(|| {
        usvg::FontdbResolver::new(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            let have = |f: &str| db.faces().any(|x| x.families.iter().any(|(n, _)| n == f));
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
            .find(|f| have(f))
            .map(String::from);
            if let Some(f) = pick {
                db.set_sans_serif_family(f.clone());
                db.set_serif_family(f);
            }
            db
        })
    })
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
    let svg = match view {
        Some(v) => {
            if !v.iter().all(|x| x.is_finite()) || v[2] <= 0.0 || v[3] <= 0.0 {
                return Err("the region needs a positive w and h".into());
            }
            with_view(svg, v)?
        }
        None => svg.to_string(),
    };
    let mut opt = usvg::Options::default();
    opt.font_family = "sans-serif".into();
    let res = usvg::Resolvers {
        font: fonts(),
        ..Default::default()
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
}
