//! The colour picker (A-166 item 15): eight fixed swatches, a shade area and hue strip seeded
//! from the current colour, and a few recent picks. All of it is this viewer's; only the
//! chosen `#rrggbb` goes on the wire, as every colour always has.

use crate::geom;

/// The fixed swatches, in toolbar order, with their names.
pub const SWATCHES: [(&str, &str); 8] = [
    ("#111111", "Black"),
    ("#868e96", "Grey"),
    ("#d63031", "Red"),
    ("#e67e22", "Orange"),
    ("#1e9e4a", "Green"),
    ("#0a66d8", "Blue"),
    ("#8e44ad", "Purple"),
    ("#fdfdfd", "White"),
];

/// How many recent picks the toolbar keeps.
pub const RECENT: usize = 8;

/// A swatch's name, if it is one.
pub fn name(c: &str) -> Option<&'static str> {
    SWATCHES
        .iter()
        .find(|(h, _)| h.eq_ignore_ascii_case(c))
        .map(|(_, n)| *n)
}

/// `#rrggbb` as 0..=255 channels.
pub fn rgb(c: &str) -> Option<(u8, u8, u8)> {
    if !crate::shape::is_colour(c) {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&c[i..i + 2], 16).ok();
    Some((p(1)?, p(3)?, p(5)?))
}

/// Hue in degrees [0, 360), saturation and value in [0, 1].
pub fn to_hsv(c: &str) -> Option<(f64, f64, f64)> {
    let (r, g, b) = rgb(c)?;
    let [r, g, b] = [r, g, b].map(|v| v as f64 / 255.0);
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    Some((h, if max == 0.0 { 0.0 } else { d / max }, max))
}

/// The colour at hue `h` (degrees), saturation `s`, value `v`, as lower-case `#rrggbb`. Pure
/// white and the palest yellow come out a hair off: `#ffffff` and `#fffffe` are the two
/// eraser colours ([`geom::eraser`]), and a freehand stroke in either would erase, not draw.
pub fn from_hsv(h: f64, s: f64, v: f64) -> String {
    let (h, s, v) = (h.rem_euclid(360.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let q = |t: f64| ((t + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    let out = format!("#{:02x}{:02x}{:02x}", q(r), q(g), q(b));
    if geom::eraser(&out).is_some() {
        SWATCHES[7].0.to_string()
    } else {
        out
    }
}

/// The picker's state: the hue strip and the shade area. Opening it seeds them from the
/// current colour; a grey keeps the hue the strip was last at, so it stays anchored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picker {
    pub h: f64,
    pub s: f64,
    pub v: f64,
}

impl Default for Picker {
    fn default() -> Self {
        Picker {
            h: 0.0,
            s: 1.0,
            v: 1.0,
        }
    }
}

impl Picker {
    pub fn seed(&mut self, c: &str) {
        if let Some((h, s, v)) = to_hsv(c) {
            if s > 0.0 && v > 0.0 {
                self.h = h;
            }
            self.s = s;
            self.v = v;
        }
    }

    /// A point on the shade area, as fractions of its width and height (top is bright).
    pub fn shade_at(&mut self, fx: f64, fy: f64) -> String {
        self.s = fx.clamp(0.0, 1.0);
        self.v = 1.0 - fy.clamp(0.0, 1.0);
        self.hex()
    }

    /// A point on the hue strip, as a fraction of its width.
    pub fn hue_at(&mut self, fx: f64) -> String {
        self.h = fx.clamp(0.0, 1.0) * 359.999;
        self.hex()
    }

    pub fn hex(&self) -> String {
        from_hsv(self.h, self.s, self.v)
    }
}

/// Put `c` first in `recent`: my own colour is not recorded (it leads the row anyway), a repeat moves up,
/// and only [`RECENT`] are kept.
pub fn remember(recent: &mut Vec<String>, c: &str, mine: Option<&str>) {
    if mine.is_some_and(|m| m.eq_ignore_ascii_case(c)) || rgb(c).is_none() {
        return;
    }
    let c = c.to_ascii_lowercase();
    recent.retain(|r| *r != c);
    recent.insert(0, c);
    recent.truncate(RECENT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_round_trips_every_swatch() {
        for (c, _) in SWATCHES {
            let (h, s, v) = to_hsv(c).unwrap();
            assert_eq!(from_hsv(h, s, v), c);
        }
        assert_eq!(from_hsv(0.0, 1.0, 1.0), "#ff0000");
        assert_eq!(from_hsv(120.0, 1.0, 0.5), "#008000");
        assert_eq!(from_hsv(240.0, 1.0, 1.0), "#0000ff");
        assert_eq!(to_hsv("#zzzzzz"), None);
    }

    #[test]
    fn pure_white_is_never_the_eraser() {
        assert_eq!(from_hsv(10.0, 0.0, 1.0), "#fdfdfd");
        let mut p = Picker::default();
        assert_eq!(p.shade_at(0.0, 0.0), "#fdfdfd");
        assert!(SWATCHES.iter().all(|(c, _)| geom::eraser(c).is_none()));
    }

    /// A-185: the handwriting-only eraser has a colour of its own, one step from white. The
    /// picker reaches it at the palest yellow, so that comes out a hair off as well, and no
    /// corner of the picker gives either eraser colour.
    #[test]
    fn no_pick_is_an_eraser_colour() {
        assert_eq!(from_hsv(60.0, 0.004, 1.0), "#fdfdfd", "would be #fffffe");
        for h in 0..=360 {
            for s in 0..=40 {
                for v in 0..=8 {
                    let c = from_hsv(
                        f64::from(h),
                        f64::from(s) / 2000.0,
                        1.0 - f64::from(v) / 1000.0,
                    );
                    assert!(geom::eraser(&c).is_none(), "{h} {s} {v} gives {c}");
                }
            }
        }
        // one step away on each side is an ordinary colour
        assert_eq!(from_hsv(60.0, 0.008, 1.0), "#fffffd");
        assert_eq!(from_hsv(0.0, 0.0, 0.996), "#fefefe");
    }

    #[test]
    fn the_picker_is_seeded_from_the_swatch_and_keeps_its_hue_on_grey() {
        let mut p = Picker::default();
        p.seed("#0a66d8");
        assert!((p.h - 213.6).abs() < 0.5, "{}", p.h);
        assert_eq!(p.hex(), "#0a66d8");
        // a grey has no hue: the strip stays where blue left it
        p.seed("#868e96");
        assert!(
            (p.h - 213.6).abs() < 0.5 || (p.h - 210.0).abs() < 0.5,
            "{}",
            p.h
        );
        let h = p.h;
        p.seed("#111111");
        assert_eq!(p.h, h);
        // the shade area's top right is the strip's pure hue; its bottom is black
        p.hue_at(0.0);
        assert_eq!(p.shade_at(1.0, 0.0), "#ff0000");
        assert_eq!(p.shade_at(0.3, 1.0), "#000000");
        assert_eq!(p.shade_at(2.0, -1.0), "#ff0000");
    }

    #[test]
    fn recent_keeps_eight_picks_newest_first_and_a_named_colour_counts() {
        let mut r = vec![];
        for c in [
            "#123456", "#D63031", "#abcdef", "#123456", "#000001", "#000002", "#000003", "#000004",
            "#000005", "#000006", "#000007", "#5e5e5e",
        ] {
            remember(&mut r, c, Some("#5e5e5e"));
        }
        assert_eq!(
            r,
            [
                "#000007", "#000006", "#000005", "#000004", "#000003", "#000002", "#000001",
                "#123456"
            ]
        );
        assert_eq!(r.len(), RECENT);
        // the toolbar no longer shows the named colours, so one picked is a recent one too
        remember(&mut r, "#D63031", Some("#5e5e5e"));
        assert_eq!(r[0], "#d63031");
        remember(&mut r, "nope", None);
        assert_eq!(r.len(), RECENT);
    }
}

/// The relative luminance of `#rrggbb` (WCAG 2), or `None` for anything else.
fn luminance(hex: &str) -> Option<f64> {
    let h = hex.strip_prefix('#').filter(|h| h.len() == 6)?;
    let ch = |i: usize| -> Option<f64> {
        let c = f64::from(u8::from_str_radix(&h[i..i + 2], 16).ok()?) / 255.0;
        Some(if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        })
    };
    Some(0.2126 * ch(0)? + 0.7152 * ch(2)? + 0.0722 * ch(4)?)
}

/// The WCAG contrast ratio between two luminances.
fn ratio(a: f64, b: f64) -> f64 {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

/// The colour a fill shows as on the board: `fill` blended over white at `opacity`.
fn blended(fill: &str, opacity: f64) -> Option<String> {
    let h = fill.strip_prefix('#').filter(|h| h.len() == 6)?;
    let mut out = String::from("#");
    for i in [0, 2, 4] {
        let c = f64::from(u8::from_str_radix(&h[i..i + 2], 16).ok()?);
        let v = (c * opacity + 255.0 * (1.0 - opacity)).round() as u8;
        out.push_str(&format!("{v:02x}"));
    }
    Some(out)
}

/// The label colour for text on `fill` at `opacity`, and its contrast ratio there (S2-10): the
/// grey-scale inverse of the fill. A fill that is lighter than the contrast midpoint gets
/// near-black text, one that is darker gets near-white, and the nearer the fill is to an end
/// the nearer the text is to the other one, so a mid fill is pushed to whichever end reads
/// better (never a mid grey). Pure black or white when the grey would not reach 4.5.
pub fn label_colour(fill: &str, opacity: f64) -> Option<(String, f64)> {
    let bg = luminance(&blended(fill, opacity)?)?;
    let score = |c: &str| luminance(c).map(|l| (c.to_string(), ratio(l, bg)));
    let (black, white) = (score("#000000")?, score("#ffffff")?);
    // the sRGB lightness of the fill, 0 (black) to 1 (white)
    let ys = if bg <= 0.003_130_8 {
        bg * 12.92
    } else {
        1.055 * bg.powf(1.0 / 2.4) - 0.055
    };
    let inverse = (255.0 * (1.0 - ys)).round();
    let (end, g) = if white.1 > black.1 {
        (white, inverse.clamp(232.0, 255.0))
    } else {
        (black, inverse.clamp(0.0, 24.0))
    };
    let hex = format!("#{0:02x}{0:02x}{0:02x}", g as u8);
    let grey = score(&hex)?;
    Some(if grey.1 >= 4.5 || grey.1 >= end.1 {
        grey
    } else {
        end
    })
}

/// The colour an arrow's label is written in, given the arrow's `stroke`: the stroke itself
/// when it reads on the board's white (WCAG 4.5:1), otherwise the same hue darkened, a step at a
/// time, until it does. `None` for anything that is not `#rrggbb`.
pub fn arrow_label_colour(stroke: &str) -> Option<String> {
    let (r, g, b) = rgb(stroke)?;
    let white = 1.0;
    let mut f = 1.0f64;
    loop {
        let c = |v: u8| (f64::from(v) * f).round() as u8;
        let hex = format!("#{:02x}{:02x}{:02x}", c(r), c(g), c(b));
        if ratio(luminance(&hex)?, white) >= 4.5 || f <= 0.0 {
            return Some(hex);
        }
        f = (f - 0.02).max(0.0);
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;

    #[test]
    fn dark_text_on_light_and_light_on_dark_and_opacity_counts() {
        let grey = |fill: &str, o: f64| {
            let c = label_colour(fill, o).unwrap().0;
            let (r, g, b) = (&c[1..3], &c[3..5], &c[5..7]);
            assert!(r == g && g == b, "a grey: {c}");
            u8::from_str_radix(r, 16).unwrap()
        };
        assert!(grey("#dbeafe", 1.0) <= 24, "near-black on a light fill");
        assert!(grey("#1f2937", 1.0) >= 232, "near-white on a dark fill");
        assert!(grey("#1f2937", 0.1) <= 24);
        // a mid fill is pushed to an end, never left mid grey
        for mid in ["#808080", "#2563eb", "#16a34a", "#f59e0b", "#dc2626"] {
            let g = grey(mid, 1.0);
            assert!(g <= 24 || g >= 232, "{mid}: {g}");
        }
        // the inverse moves with the fill: lighter fills get darker text
        assert!(grey("#ffffff", 1.0) <= grey("#dbeafe", 1.0));
        assert!(label_colour("nope", 1.0).is_none());
    }

    #[test]
    fn an_arrow_label_keeps_a_stroke_that_reads_and_darkens_one_that_does_not() {
        let ratio_on_white = |c: &str| ratio(luminance(c).unwrap(), 1.0);
        // already dark enough: the label keeps the stroke's own colour
        assert_eq!(arrow_label_colour("#1f2937").as_deref(), Some("#1f2937"));
        // a pale or bright stroke is darkened, same hue, until it reaches 4.5:1
        for c in ["#f59e0b", "#fbbf24", "#22c55e", "#60a5fa", "#cccccc"] {
            let d = arrow_label_colour(c).unwrap();
            assert!(ratio_on_white(c) < 4.5, "{c} is a poor test colour");
            assert!(
                ratio_on_white(&d) >= 4.5,
                "{c} -> {d}: {}",
                ratio_on_white(&d)
            );
            // it is the same hue, only darker: no channel got lighter
            let (a, b) = (rgb(c).unwrap(), rgb(&d).unwrap());
            assert!(b.0 <= a.0 && b.1 <= a.1 && b.2 <= a.2, "{c} -> {d}");
            // and not darkened further than it had to be
            assert!(
                ratio_on_white(&d) < 4.9,
                "{c} -> {d}: {}",
                ratio_on_white(&d)
            );
        }
        assert_eq!(arrow_label_colour("red"), None);
    }
}
