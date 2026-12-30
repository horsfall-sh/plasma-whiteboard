//! "Save as SVG" (ADR 0004, A-250): the board as one standalone `.svg`, built from the model.
//!
//! It draws through [`Surface`] like the canvas does, so a shape, a bent line, a stroke and a
//! text come out as the page draws them. Ripples (hops) are off, selection, grid, cursors and
//! pings are not in the model at all, and erasers are skipped. Nothing here touches the network.
//! Every colour and every piece of text is escaped or checked: the file has no script, no
//! `foreignObject` and no external `href`.

use crate::geom::Op;
use crate::model::by_q;
use crate::proto::Item;
use crate::render::{draw_full, Bounds, Surface};
use crate::shape::{is_colour, Align, Scene};
use crate::view::View;
use std::fmt::Write;

/// The board width in px the export is drawn at (board units times this).
pub const BW: f64 = 1000.0;
/// Padding around the drawing, as a share of its longer side.
const PAD: f64 = 0.02;

/// Escape text for an XML text node or a double-quoted attribute.
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            // characters XML 1.0 cannot carry at all
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => o.push(c),
        }
    }
    o
}

/// A colour that is safe to put in an attribute: `#rgb`/`#rrggbb` as the page accepts, else black.
fn colour(c: &str) -> String {
    if is_colour(c) {
        c.to_string()
    } else {
        "#000000".to_string()
    }
}

fn n(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let s = format!("{:.2}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

/// A [`Surface`] that writes SVG elements and tracks the box of what it drew.
pub struct SvgSurface {
    out: String,
    stroke: String,
    lw: f64,
    dash: Option<(f64, f64)>,
    fill_over: Option<String>,
    d: String,
    skip: bool,
    /// The opacity of what is drawn now (`globalAlpha`).
    alpha: f64,
    /// A drop shadow is on for what is drawn now, and has been used.
    shadow: bool,
    shadow_used: bool,
    grads: u32,
    /// x0, y0, x1, y1 of everything drawn; `None` until something is.
    bb: Option<[f64; 4]>,
}

impl Default for SvgSurface {
    fn default() -> Self {
        SvgSurface {
            out: String::new(),
            stroke: "#000000".into(),
            lw: 1.0,
            dash: None,
            fill_over: None,
            d: String::new(),
            skip: false,
            alpha: 1.0,
            shadow: false,
            shadow_used: false,
            grads: 0,
            bb: None,
        }
    }
}

impl SvgSurface {
    fn grow(&mut self, x: f64, y: f64, r: f64) {
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        let b = self.bb.get_or_insert([x, y, x, y]);
        b[0] = b[0].min(x - r);
        b[1] = b[1].min(y - r);
        b[2] = b[2].max(x + r);
        b[3] = b[3].max(y + r);
    }

    fn pt(&mut self, x: f64, y: f64) -> String {
        self.grow(x, y, self.lw / 2.0);
        format!("{} {}", n(x), n(y))
    }

    /// ` opacity="..."` when drawing is not opaque.
    fn alpha_attr(&self) -> String {
        if self.alpha < 1.0 {
            format!(" opacity=\"{}\"", n(self.alpha))
        } else {
            String::new()
        }
    }

    fn shadow_attr(&mut self) -> &'static str {
        if self.shadow {
            self.shadow_used = true;
            " filter=\"url(#wbsh)\""
        } else {
            ""
        }
    }

    fn dash_attr(&self) -> String {
        match self.dash {
            Some((a, g)) if a > 0.0 || g > 0.0 => {
                format!(" stroke-dasharray=\"{} {}\"", n(a), n(g))
            }
            _ => String::new(),
        }
    }

    /// The finished document: `bg` fills behind it when given (`#rrggbb`), else it is transparent.
    pub fn finish(self, bg: Option<&str>) -> String {
        let [x0, y0, x1, y1] = self.bb.unwrap_or([0.0, 0.0, BW, BW * 0.5625]);
        let (w, h) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
        let pad = w.max(h) * PAD;
        let (vx, vy, vw, vh) = (x0 - pad, y0 - pad, w + 2.0 * pad, h + 2.0 * pad);
        let mut s = String::new();
        let _ = write!(
            s,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" \
             viewBox=\"{} {} {} {}\" width=\"{}\" height=\"{}\">\n",
            n(vx),
            n(vy),
            n(vw),
            n(vh),
            n(vw),
            n(vh)
        );
        if let Some(bg) = bg {
            let _ = writeln!(
                s,
                "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/>",
                n(vx),
                n(vy),
                n(vw),
                n(vh),
                colour(bg)
            );
        }
        if self.shadow_used {
            s.push_str(
                "<defs><filter id=\"wbsh\" x=\"-20%\" y=\"-20%\" width=\"150%\" height=\"150%\">\
                 <feDropShadow dx=\"0\" dy=\"3\" stdDeviation=\"5\" flood-color=\"#000\" flood-opacity=\"0.28\"/>\
                 </filter></defs>\n",
            );
        }
        s.push_str(&self.out);
        s.push_str("</svg>\n");
        s
    }
}

impl Surface for SvgSurface {
    fn set_matrix(&mut self, _m: [f64; 6]) {}
    fn wipe(&mut self) {}

    fn prep(&mut self, c: &str) {
        self.stroke = colour(c);
        self.fill_over = None;
        self.dash = None;
    }

    fn op(&mut self, op: &Op) {
        if self.skip {
            return;
        }
        match *op {
            Op::LineWidth(w) => self.lw = w,
            Op::Begin => self.d.clear(),
            Op::MoveTo(x, y) => {
                let p = self.pt(x, y);
                let _ = write!(self.d, "M{p} ");
            }
            Op::LineTo(x, y) => {
                let p = self.pt(x, y);
                let _ = write!(self.d, "L{p} ");
            }
            Op::Quad(cx, cy, x, y) => {
                let (c, p) = (self.pt(cx, cy), self.pt(x, y));
                let _ = write!(self.d, "Q{c} {p} ");
            }
            Op::Bezier(ax, ay, bx, by, x, y) => {
                let (a, b, p) = (self.pt(ax, ay), self.pt(bx, by), self.pt(x, y));
                let _ = write!(self.d, "C{a} {b} {p} ");
            }
            Op::Close => self.d.push_str("Z "),
            Op::Ellipse(cx, cy, rx, ry) => {
                self.grow(cx - rx, cy - ry, self.lw / 2.0);
                self.grow(cx + rx, cy + ry, self.lw / 2.0);
                let _ = write!(
                    self.d,
                    "M{} {} A{} {} 0 1 0 {} {} A{} {} 0 1 0 {} {} Z ",
                    n(cx - rx),
                    n(cy),
                    n(rx),
                    n(ry),
                    n(cx + rx),
                    n(cy),
                    n(rx),
                    n(ry),
                    n(cx - rx),
                    n(cy)
                );
            }
            Op::Stroke => {
                let sh = self.shadow_attr();
                if !self.d.is_empty() {
                    let _ = writeln!(
                        self.out,
                        "<path d=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" \
                         stroke-linecap=\"round\" stroke-linejoin=\"round\"{}{}{}/>",
                        self.d.trim_end(),
                        self.stroke,
                        n(self.lw),
                        self.dash_attr(),
                        self.alpha_attr(),
                        sh
                    );
                }
            }
            Op::Fill => {
                let sh = self.shadow_attr();
                if !self.d.is_empty() {
                    let f = self
                        .fill_over
                        .clone()
                        .unwrap_or_else(|| self.stroke.clone());
                    let _ = writeln!(
                        self.out,
                        "<path d=\"{}\" fill=\"{}\" stroke=\"none\"{}{}/>",
                        self.d.trim_end(),
                        f,
                        self.alpha_attr(),
                        sh
                    );
                }
            }
            Op::Disc(x, y, r) => {
                self.grow(x, y, r);
                let _ = writeln!(
                    self.out,
                    "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{}\"{}/>",
                    n(x),
                    n(y),
                    n(r),
                    self.stroke,
                    self.alpha_attr()
                );
            }
            Op::Shadow(on) => self.shadow = on,
            Op::Gradient {
                from,
                to,
                angle,
                hard,
                bb,
            } => {
                let ((x0, y0), (x1, y1)) = crate::geom::gradient_line(angle, bb);
                let (p, q) = crate::geom::gradient_stops(hard);
                self.grads += 1;
                let id = format!("wbg{}", self.grads);
                let _ = writeln!(
                    self.out,
                    "<defs><linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" \
                     x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\">\
                     <stop offset=\"0\" stop-color=\"#{from:06x}\"/>\
                     <stop offset=\"{}\" stop-color=\"#{from:06x}\"/>\
                     <stop offset=\"{}\" stop-color=\"#{to:06x}\"/>\
                     <stop offset=\"1\" stop-color=\"#{to:06x}\"/></linearGradient></defs>",
                    n(x0),
                    n(y0),
                    n(x1),
                    n(y1),
                    n(p),
                    n(q)
                );
                self.fill_over = Some(format!("url(#{id})"));
                self.op(&Op::Fill);
            }
            Op::Alpha(a) => {
                self.alpha = if a.is_finite() {
                    a.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            }
            Op::FillColor(rgb) => {
                // The canvas sets the fill style and fills at once (`render.rs`), so this draws.
                self.fill_over = Some(format!("#{:06x}", rgb & 0xff_ffff));
                self.op(&Op::Fill);
            }
            Op::Dash(a, g) => {
                self.dash = if a == 0.0 && g == 0.0 {
                    None
                } else {
                    Some((a, g))
                }
            }
        }
    }

    fn text(&mut self, font: &str, c: &str, lines: &[(String, f64, f64)]) {
        if self.skip {
            return;
        }
        let size = font_px(font);
        for (line, x, y) in lines {
            let w = self.measure(font, line);
            self.grow(*x, *y - size / 2.0, 0.0);
            self.grow(*x + w, *y + size / 2.0, 0.0);
            let _ = writeln!(
                self.out,
                "<text x=\"{}\" y=\"{}\" fill=\"{}\" style=\"font:{}\" dominant-baseline=\"middle\" \
                 xml:space=\"preserve\">{}</text>",
                n(*x),
                n(*y),
                colour(c),
                esc(font),
                esc(line)
            );
        }
    }

    fn label(&mut self, font: &str, c: &str, align: Align, lines: &[(String, f64, f64)]) {
        if self.skip {
            return;
        }
        let size = font_px(font);
        let anchor = match align {
            Align::Left => "start",
            Align::Center => "middle",
            Align::Right => "end",
        };
        for (line, x, y) in lines {
            let w = self.measure(font, line);
            let (l, r) = match align {
                Align::Left => (*x, *x + w),
                Align::Center => (*x - w / 2.0, *x + w / 2.0),
                Align::Right => (*x - w, *x),
            };
            self.grow(l, *y - size / 2.0, 0.0);
            self.grow(r, *y + size / 2.0, 0.0);
            let _ = writeln!(
                self.out,
                "<text x=\"{}\" y=\"{}\" fill=\"{}\" style=\"font:{}\" text-anchor=\"{}\" \
                 dominant-baseline=\"middle\" xml:space=\"preserve\"{}>{}</text>",
                n(*x),
                n(*y),
                colour(c),
                esc(font),
                anchor,
                self.alpha_attr(),
                esc(line)
            );
        }
    }

    /// No font metrics outside a browser: an average advance of 0.55 em per character.
    fn measure(&mut self, font: &str, line: &str) -> f64 {
        line.chars().count() as f64 * 0.55 * font_px(font)
    }

    fn erase(&mut self, on: bool) {
        // an eraser draws nothing into an export
        self.skip = on;
    }
}

/// The size in px a font string asks for (`"italic 24px Roboto"` is 24), 16 if it names none.
fn font_px(font: &str) -> f64 {
    font.split_whitespace()
        .find_map(|t| t.strip_suffix("px").and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(16.0)
}

/// The whole board as an SVG document: `items` in board order, `bg` behind it when given.
/// Erasers are not applied; ink under one is exported as drawn.
pub fn export(items: &[Item], bg: Option<&str>) -> String {
    write(items, bg, Scene::build(items.iter(), |_| false))
}

/// [`export`] for a server: every item is drawn, and the layout costs little more than that of
/// the first `full` of them ([`Scene::build_bounded`]).
pub fn export_bounded(items: &[Item], bg: Option<&str>, full: usize) -> String {
    write(
        items,
        bg,
        Scene::build_bounded(items.iter(), |_| false, full),
    )
}

fn write(items: &[Item], bg: Option<&str>, scene: Scene) -> String {
    let mut view = View::default();
    view.bw = BW;
    let mut ctx = SvgSurface::default();
    let mut bounds = Bounds::default();
    // the stack as the page shows it: board order (an edited item at its `z`, frames behind what
    // they hold), and handwriting on its own canvas above the shapes and text
    let mut stack: Vec<&Item> = items.iter().filter(|i| i.eraser().is_none()).collect();
    stack.sort_by(|a, b| a.is_ink().cmp(&b.is_ink()).then_with(|| by_q(a, b)));
    for it in stack {
        draw_full(&mut ctx, it, &view, None, &mut bounds, &scene);
    }
    ctx.finish(bg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn items(v: Vec<Value>) -> Vec<Item> {
        v.iter()
            .map(|m| Item::from_value(m).expect("item"))
            .collect()
    }

    fn bx(id: &str, name: &str, k: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> Value {
        json!({"id": id, "c": "#336699", "w": 0.004, "pts": [x0, y0, 0.5, x1, y1, 0.5],
               "sh": {"k": k, "n": name, "f": true}})
    }

    fn line(id: &str, a: &str, b: &str, w: Option<Value>) -> Value {
        let mut sh = json!({"k": "line", "h": "end",
            "a": {"n": a, "s": 1, "t": 0.5}, "b": {"n": b, "s": 3, "t": 0.5}});
        if let Some(w) = w {
            sh["w"] = w;
        }
        json!({"id": id, "c": "#222222", "w": 0.004, "pts": [0.0, 0.0, 0.5, 0.1, 0.1, 0.5], "sh": sh})
    }

    fn sample() -> Vec<Item> {
        items(vec![
            bx("1", "n1", "rect", 0.1, 0.1, 0.25, 0.2),
            bx("2", "n2", "ellipse", 0.5, 0.1, 0.65, 0.2),
            bx("3", "cyl_n3", "rect", 0.1, 0.4, 0.25, 0.5),
            line("4", "n1", "n2", None),
            line("5", "n1", "cyl_n3", Some(json!([[0.05, 0.3]]))),
            json!({"id": "6", "c": "#000000", "w": 0.03, "pts": [0.4, 0.4, 0.5], "txt": "a < b & \"c\""}),
        ])
    }

    /// A tiny well-formedness check: tags balance and no attribute holds a raw `<`.
    fn well_formed(s: &str) -> bool {
        let mut stack: Vec<String> = vec![];
        let mut rest = s;
        while let Some(i) = rest.find('<') {
            rest = &rest[i + 1..];
            let Some(j) = rest.find('>') else {
                return false;
            };
            let tag = &rest[..j];
            rest = &rest[j + 1..];
            if tag.starts_with('?') {
                continue;
            }
            if let Some(name) = tag.strip_prefix('/') {
                if stack.pop().as_deref() != Some(name.trim()) {
                    return false;
                }
            } else if !tag.ends_with('/') {
                stack.push(tag.split_whitespace().next().unwrap().to_string());
            }
            if !tag.matches('"').count().is_multiple_of(2) {
                return false;
            }
        }
        stack.is_empty()
    }

    /// A server's bounded export is the page's own up to the bound; an arrow after it is
    /// drawn, but goes round nothing.
    #[test]
    fn the_export_stacks_items_as_the_board_does() {
        let item = |id: &str, colour: &str, q: f64| {
            let mut v = bx(id, id, "rect", 0.1, 0.1, 0.3, 0.3);
            v["c"] = json!(colour);
            v["q"] = json!(q);
            v
        };
        // stored order is not stack order: the edited copy `low` keeps its old place (`z`), and
        // handwriting lies above the shapes
        let mut pen = item("pen", "#aa0000", 1.0);
        pen.as_object_mut().expect("an object").remove("sh");
        let mut low = item("low", "#0000cc", 4.0);
        low["sh"]["z"] = json!(2.0);
        let svg = export(&items(vec![pen, item("top", "#00bb00", 3.0), low]), None);
        let at = |c: &str| svg.find(c).unwrap_or_else(|| panic!("{c}: {svg}"));
        assert!(at("#0000cc") < at("#00bb00"), "{svg}");
        assert!(at("#00bb00") < at("#aa0000"), "{svg}");
    }

    #[test]
    fn a_bounded_export_is_the_same_up_to_the_bound() {
        let mut arrow = line("4", "a", "b", None);
        arrow["sh"]["rt"] = json!("elbow");
        arrow["sh"]["l"] = json!("calls");
        let v = items(vec![
            bx("1", "a", "rect", 0.1, 0.1, 0.2, 0.2),
            bx("2", "m", "rect", 0.3, 0.1, 0.4, 0.2),
            bx("3", "b", "rect", 0.5, 0.1, 0.6, 0.2),
            arrow,
        ]);
        let whole = export(&v, None);
        assert_eq!(export_bounded(&v, None, v.len()), whole);
        let cut = export_bounded(&v, None, 3);
        assert_ne!(cut, whole, "the late arrow goes through the middle shape");
        assert!(cut.contains("calls") && well_formed(&cut), "{cut}");
    }

    #[test]
    fn export_is_standalone_well_formed_xml_with_a_viewbox() {
        let s = export(&sample(), Some("#ffffff"));
        assert!(s.starts_with("<?xml"));
        assert!(s.contains("xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(s.contains("viewBox=\""));
        assert!(well_formed(&s), "{s}");
        assert!(s.trim_end().ends_with("</svg>"));
    }

    #[test]
    fn a_bucket_filled_shape_exports_with_its_fill_colour() {
        let v = json!({"id": "f1", "c": "#336699", "w": 0.004,
            "pts": [0.1, 0.1, 0.5, 0.3, 0.3, 0.5],
            "sh": {"k": "rect", "n": "f", "f": false, "fc": "#e53935"}});
        let s = export(&items(vec![v]), None);
        assert!(s.contains("fill=\"#e53935\" stroke=\"none\""), "{s}");
    }

    #[test]
    fn export_has_an_element_per_box_and_per_line_and_the_bend_node() {
        let s = export(&sample(), None);
        // three boxes drawn filled and outlined, two lines with a head each, one text
        assert!(s.matches("<text").count() == 1);
        assert!(s.matches("<path").count() >= 3 + 2, "{s}");
        assert!(
            s.contains("<path") && s.contains(" A"),
            "an ellipse arc is in it"
        );
        // the bent line passes through its node: 0.05 * 1000 = 50, 0.3 * 1000 = 300
        assert!(s.contains("50 300"), "{s}");
    }

    #[test]
    fn export_escapes_text_and_carries_no_script_or_external_reference() {
        let s = export(&sample(), None);
        assert!(s.contains("a &lt; b &amp; &quot;c&quot;"), "{s}");
        assert!(!s.contains("a < b"));
        for bad in ["<script", "foreignObject", "href", "javascript:"] {
            assert!(!s.contains(bad), "{bad}");
        }
    }

    #[test]
    fn a_hostile_colour_cannot_leave_its_attribute() {
        let it = items(vec![
            json!({"id": "x", "c": "\"/><script>alert(1)</script>", "w": 0.02,
            "pts": [0.1, 0.1, 0.5, 0.2, 0.2, 0.5]}),
        ]);
        let s = export(&it, Some("red\"><script>"));
        assert!(!s.contains("<script"), "{s}");
        assert!(well_formed(&s));
    }

    #[test]
    fn an_empty_board_is_still_a_valid_svg() {
        let s = export(&[], None);
        assert!(s.contains("viewBox=") && well_formed(&s));
    }

    #[test]
    fn erasers_are_not_drawn() {
        let before = export(&sample(), None);
        let mut v = sample();
        v.extend(items(vec![
            json!({"id": "e", "c": crate::geom::ERASER_COLOR, "w": 0.05,
            "pts": [0.1, 0.1, 0.5, 0.3, 0.3, 0.5]}),
        ]));
        assert_eq!(export(&v, None), before);
    }

    #[test]
    fn numbers_are_short_and_never_nan() {
        assert_eq!(n(1.0), "1");
        assert_eq!(n(0.126), "0.13");
        assert_eq!(n(-0.001), "0");
        assert_eq!(n(f64::NAN), "0");
    }

    #[test]
    fn a_label_is_drawn_inside_its_shape_and_a_frame_is_behind_what_it_holds() {
        let it = items(vec![
            // the member comes first on the board, the frame after it
            json!({"id":"m","c":"#336699","w":0.004,"pts":[0.2,0.2,0.5,0.4,0.3,0.5],
                   "sh":{"k":"rect","n":"m","f":false,"l":"Hello","tc":"#dc2626","tb":true,"o":0.5}}),
            json!({"id":"f","c":"#336699","w":0.004,"pts":[0.1,0.1,0.5,0.9,0.6,0.5],
                   "sh":{"k":"frame","n":"f","f":false,"l":"Group"}}),
        ]);
        let svg = export(&it, Some("#ffffff"));
        let frame_at = svg.find("Group").expect("the frame's title");
        let member_at = svg.find("Hello").expect("the member's label");
        assert!(frame_at < member_at, "the frame is drawn first");
        assert!(svg.contains("text-anchor=\"middle\""), "{svg}");
        assert!(svg.contains("fill=\"#dc2626\""), "label colour");
        assert!(svg.contains("opacity=\"0.5\""), "opacity");
    }
}
