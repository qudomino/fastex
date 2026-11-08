//! Rasterises and serialises display-list pages, for tests and the `render` command.

use std::collections::HashMap;
use std::fmt::Write;

use fastex_display::{
    Color, FaceId, GlyphId, GlyphSource, ItemKind, Outline, Page, PathCommand, SP_PER_BP,
    SP_PER_INCH,
};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};

#[derive(Clone, Copy, Debug)]
pub struct RasterOptions {
    pub dpi: f64,
    /// Snap rule edges to the pixel grid with a minimum of one pixel, as PDF viewers
    /// with stroke adjustment do; keeps thin rules crisp.
    pub snap_rules: bool,
    pub glyph_placement: GlyphPlacement,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlyphPlacement {
    /// Glyph origins at their exact sub-pixel positions.
    #[default]
    Exact,
    /// Origins rounded down to quarter pixels horizontally and whole pixels
    /// vertically, as poppler's Splash glyph cache does; used to compare with pdftoppm.
    SplashCompatible,
}

impl Default for RasterOptions {
    fn default() -> Self {
        RasterOptions {
            dpi: 150.0,
            snap_rules: true,
            glyph_placement: GlyphPlacement::Exact,
        }
    }
}

/// Pixel size of a page at `dpi`, rounded as pdftoppm does.
pub fn page_pixels(page: &Page, dpi: f64) -> (u32, u32) {
    let px = |sp: i32| ((sp as f64 / SP_PER_INCH * dpi).ceil().max(1.0)) as u32;
    (px(page.width), px(page.height))
}

#[derive(Default)]
pub struct Rasterizer {
    paths: HashMap<(FaceId, GlyphId), Option<Path>>,
}

fn outline_path(outline: &Outline) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for command in &outline.commands {
        match *command {
            PathCommand::MoveTo(x, y) => pb.move_to(x, y),
            PathCommand::LineTo(x, y) => pb.line_to(x, y),
            PathCommand::CurveTo(a, b, c, d, e, f) => pb.cubic_to(a, b, c, d, e, f),
            PathCommand::Close => pb.close(),
        }
    }
    pb.finish()
}

fn paint_for(color: Color) -> Paint<'static> {
    let [r, g, b] = color.to_rgb();
    let mut paint = Paint::default();
    paint.set_color_rgba8(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
        255,
    );
    paint.anti_alias = true;
    paint
}

impl Rasterizer {
    pub fn new() -> Self {
        Rasterizer::default()
    }

    pub fn render(
        &mut self,
        page: &Page,
        glyphs: &dyn GlyphSource,
        options: RasterOptions,
    ) -> Pixmap {
        let (w, h) = page_pixels(page, options.dpi);
        self.render_into(page, glyphs, options, w, h)
    }

    pub fn render_into(
        &mut self,
        page: &Page,
        glyphs: &dyn GlyphSource,
        options: RasterOptions,
        width: u32,
        height: u32,
    ) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).expect("page has a non-zero pixel size");
        let background = page.background.unwrap_or(Color::Gray(1.0)).to_rgb();
        pixmap.fill(
            tiny_skia::Color::from_rgba(background[0], background[1], background[2], 1.0).unwrap(),
        );
        let scale = (options.dpi / SP_PER_INCH) as f32;
        for item in &page.items {
            let paint = paint_for(page.color(item.color));
            match item.kind {
                ItemKind::Glyph { font, glyph, x, y } => {
                    let Some(instance) = glyphs.font(font) else {
                        continue;
                    };
                    let path = self.paths.entry((instance.face, glyph)).or_insert_with(|| {
                        glyphs.outline(instance.face, glyph).and_then(outline_path)
                    });
                    let Some(path) = path else { continue };
                    let [a, b, c, d] = instance.matrix.map(|m| m as f32 * scale);
                    let (mut tx, mut ty) = (x as f32 * scale, y as f32 * scale);
                    if options.glyph_placement == GlyphPlacement::SplashCompatible {
                        tx = (tx * 4.0).floor() / 4.0;
                        ty = ty.floor();
                    }
                    let transform = Transform::from_row(a, b, c, d, tx, ty);
                    pixmap.fill_path(path, &paint, FillRule::Winding, transform, None);
                }
                ItemKind::Rule {
                    x,
                    y,
                    width,
                    height,
                } => {
                    let (mut x0, mut y0) = (x as f32 * scale, y as f32 * scale);
                    let (mut x1, mut y1) =
                        ((x + width) as f32 * scale, (y + height) as f32 * scale);
                    if options.snap_rules {
                        (x0, x1) = snap(x0, x1);
                        (y0, y1) = snap(y0, y1);
                    }
                    if let Some(rect) = Rect::from_ltrb(x0, y0, x1, y1) {
                        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                    }
                }
                ItemKind::Placeholder {
                    x,
                    y,
                    width,
                    height,
                } => {
                    let rect = Rect::from_xywh(
                        x as f32 * scale,
                        y as f32 * scale,
                        (width as f32 * scale).max(1.0),
                        (height as f32 * scale).max(1.0),
                    );
                    if let Some(rect) = rect {
                        let path = PathBuilder::from_rect(rect);
                        let stroke = Stroke {
                            width: 0.5,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                }
            }
        }
        pixmap
    }
}

fn snap(a: f32, b: f32) -> (f32, f32) {
    let lo = a.round();
    let hi = b.round().max(lo + 1.0);
    (lo, hi)
}

/// Luminance in 0..=255 with the weights poppler uses for `pdftoppm -gray`.
pub fn to_gray(pixmap: &Pixmap) -> Vec<u8> {
    pixmap
        .pixels()
        .iter()
        .map(|p| {
            let c = p.demultiply();
            (0.3 * c.red() as f32 + 0.59 * c.green() as f32 + 0.11 * c.blue() as f32)
                .round()
                .clamp(0.0, 255.0) as u8
        })
        .collect()
}

fn css(color: Color) -> String {
    let [r, g, b] = color.to_rgb().map(|v| (v * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Standalone SVG of a page, in big points, with each glyph outline defined once.
pub fn render_svg(page: &Page, glyphs: &dyn GlyphSource) -> String {
    let bp = |sp: i32| sp as f64 / SP_PER_BP;
    let mut defs = String::new();
    let mut body = String::new();
    let mut defined = std::collections::HashSet::new();
    if let Some(bg) = page.background {
        let _ = writeln!(
            body,
            r#"<rect width="100%" height="100%" fill="{}"/>"#,
            css(bg)
        );
    }
    for item in &page.items {
        let fill = css(page.color(item.color));
        match item.kind {
            ItemKind::Glyph { font, glyph, x, y } => {
                let Some(instance) = glyphs.font(font) else {
                    continue;
                };
                let Some(outline) = glyphs.outline(instance.face, glyph) else {
                    continue;
                };
                let id = format!("g{}-{}", instance.face.0, glyph.0);
                if defined.insert(id.clone()) {
                    let _ = writeln!(defs, r#"<path id="{id}" d="{}"/>"#, outline.to_svg_path());
                }
                let [a, b, c, d] = instance.matrix.map(|m| m / SP_PER_BP);
                let _ = writeln!(
                    body,
                    r##"<use href="#{id}" fill="{fill}" transform="matrix({a:.6} {b:.6} {c:.6} {d:.6} {:.4} {:.4})"/>"##,
                    bp(x),
                    bp(y)
                );
            }
            ItemKind::Rule {
                x,
                y,
                width,
                height,
            } => {
                let _ = writeln!(
                    body,
                    r#"<rect x="{:.4}" y="{:.4}" width="{:.4}" height="{:.4}" fill="{fill}"/>"#,
                    bp(x),
                    bp(y),
                    bp(width),
                    bp(height)
                );
            }
            ItemKind::Placeholder {
                x,
                y,
                width,
                height,
            } => {
                let _ = writeln!(
                    body,
                    r#"<rect x="{:.4}" y="{:.4}" width="{:.4}" height="{:.4}" fill="none" stroke="{fill}" stroke-width="0.2"/>"#,
                    bp(x),
                    bp(y),
                    bp(width),
                    bp(height)
                );
            }
        }
    }
    let (w, h) = (bp(page.width), bp(page.height));
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}pt\" height=\"{h:.3}pt\" viewBox=\"0 0 {w:.3} {h:.3}\">\n<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\n<defs>\n{defs}</defs>\n{body}</svg>\n"
    )
}
