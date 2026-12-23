//! The borders that PDF viewers draw around link annotations.

use crate::object::{Object, Parser};
use crate::{Color, Page, Sp};

/// The border of a link, as its annotation dictionary describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Border {
    /// Line width in big points.
    pub width: f32,
    pub color: Color,
    /// Lengths of dashes and gaps in big points; empty for a solid line.
    pub dash: Vec<f32>,
    /// Only the bottom edge is drawn.
    pub underline: bool,
}

/// The border of the link whose dictionary has the entries `entries`, or `None` when
/// it has none to draw. `/BS` takes precedence over `/Border`; without either the
/// border is solid and one big point wide, and without `/C` it is black. As in poppler,
/// rounded corners are drawn square and bevelled and inset borders solid.
pub fn link_border(entries: &[u8]) -> Option<Border> {
    let dictionary = dictionary(entries);
    let color = match dictionary.get(b"C").and_then(Object::numbers).as_deref() {
        None => Color::BLACK,
        Some(&[gray]) => Color::Gray(gray),
        Some(&[r, g, b]) => Color::Rgb(r, g, b),
        Some(&[c, m, y, k]) => Color::Cmyk(c, m, y, k),
        Some(_) => return None,
    };
    let mut border = Border { width: 1.0, color, dash: Vec::new(), underline: false };
    if let Some(style) = dictionary.get(b"BS").filter(|style| matches!(style, Object::Dict(_))) {
        border.width = style.get(b"W").and_then(Object::number).unwrap_or(1.0);
        match style.get(b"S") {
            Some(Object::Name(name)) if name == b"D" => {
                border.dash = style.get(b"D").and_then(Object::numbers).unwrap_or_else(|| vec![3.0]);
            }
            Some(Object::Name(name)) if name == b"U" => border.underline = true,
            _ => {}
        }
    } else if let Some(Object::Array(parts)) = dictionary.get(b"Border") {
        border.width = parts.get(2).and_then(Object::number).unwrap_or(1.0);
        border.dash = parts.get(3).and_then(Object::numbers).unwrap_or_default();
    }
    (border.width > 0.0).then_some(border)
}

/// Whether the annotation whose dictionary has the entries `entries` is a link.
pub fn is_link(entries: &[u8]) -> bool {
    matches!(dictionary(entries).get(b"Subtype"), Some(Object::Name(name)) if name == b"Link")
}

fn dictionary(entries: &[u8]) -> Object {
    let mut parser = Parser::new(entries);
    let mut found = Vec::new();
    while let Some(object) = parser.object() {
        if let Object::Name(key) = object
            && let Some(value) = parser.object()
        {
            found.push((key, value));
        }
    }
    Object::Dict(found)
}

/// Draws `border` along the edges of a rectangle in sp from the page's top-left corner.
pub fn draw_border(page: &mut Page, border: &Border, left: Sp, top: Sp, right: Sp, bottom: Sp) {
    let bp = |v: Sp| v as f64 / crate::SP_PER_BP;
    let (x0, x1) = (bp(left), bp(right));
    let (y0, y1) = (bp(page.height - bottom), bp(page.height - top));
    let color = match border.color {
        Color::Gray(g) => format!("{g} G"),
        Color::Rgb(r, g, b) => format!("{r} {g} {b} RG"),
        Color::Cmyk(c, m, y, k) => format!("{c} {m} {y} {k} K"),
    };
    let dash: Vec<String> = border.dash.iter().map(f32::to_string).collect();
    let path = match border.underline {
        true => format!("{x0:.4} {y0:.4} m {x1:.4} {y0:.4} l"),
        false => format!("{x0:.4} {y0:.4} {:.4} {:.4} re", x1 - x0, y1 - y0),
    };
    let content = format!("{color} {} w [{}] 0 d {path} S", border.width, dash.join(" "));
    let mut canvas = crate::graphics::Canvas::new(page.height, crate::graphics::user_to_device());
    canvas.run(page, content.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: f32, color: Color) -> Option<Border> {
        Some(Border { width, color, dash: Vec::new(), underline: false })
    }

    #[test]
    fn borders_follow_the_annotation_s_own_entries() {
        let cyan = Color::Rgb(0.0, 1.0, 1.0);
        assert_eq!(link_border(b"/Border[0 0 1]/H/I/C[0 1 1]"), solid(1.0, cyan));
        assert_eq!(link_border(b"/Subtype/Link/A<</S/URI/URI(http://x/Border[0 0 0])>>"), solid(1.0, Color::BLACK));
        assert_eq!(link_border(b"/Border[0 0 0]/C[0 1 1]"), None);
        assert_eq!(link_border(b"/Border[0 0 1]/C[]"), None);
        assert_eq!(link_border(b"/Border [5 5 2] /C [0.5]"), solid(2.0, Color::Gray(0.5)));
        assert_eq!(link_border(b"/Border[0 0 0]/BS<</W 3>>/C[0 1 1]"), solid(3.0, cyan));
    }

    #[test]
    fn borders_can_be_dashed_or_only_underline() {
        assert_eq!(link_border(b"/Border[0 0 1 [3 2]]").unwrap().dash, [3.0, 2.0]);
        assert_eq!(link_border(b"/BS<</S/D/D[4 1]>>").unwrap().dash, [4.0, 1.0]);
        assert_eq!(link_border(b"/BS<</S/D>>").unwrap().dash, [3.0]);
        assert!(link_border(b"/BS<</S/U/W 1>>").unwrap().underline);
    }

    #[test]
    fn a_border_is_stroked_along_the_rectangle() {
        let bp = |v: f64| (v * crate::SP_PER_BP).round() as Sp;
        let mut page = Page::new(bp(100.0), bp(100.0));
        let border = link_border(b"/Border[0 0 1]/C[1 0 0]").unwrap();
        draw_border(&mut page, &border, bp(10.0), bp(20.0), bp(30.0), bp(35.0));
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.shapes[0].to_svg_path(), "M10 65L30 65L30 80L10 80Z");
        assert_eq!(page.shapes[0].stroke.as_ref().unwrap().color, Color::Rgb(1.0, 0.0, 0.0));
    }
}
