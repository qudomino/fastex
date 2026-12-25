//! Rasterises and serialises display-list pages, for tests and the `render` command.

use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;

use fastex_display::graphics::{self, Affine, DrawnClip, DrawnKind, ImageFormat, ImageRef, PdfPart, Shape};
use fastex_display::mask::DrawnMask;
use fastex_display::pattern::DrawnPattern;
use fastex_display::shading::{Gradient, GradientKind};
use fastex_display::state::Opacity;
use fastex_display::{Color, FaceId, GlyphId, GlyphSource, Outline, Page, PathCommand, SP_PER_BP, SP_PER_INCH};
use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, MaskType, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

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
        RasterOptions { dpi: 150.0, snap_rules: true, glyph_placement: GlyphPlacement::Exact }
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
    images: HashMap<(ImageRef, u32, u32), Option<Rc<Pixmap>>>,
}

fn commands_path(commands: &[PathCommand]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for command in commands {
        match *command {
            PathCommand::MoveTo(x, y) => pb.move_to(x, y),
            PathCommand::LineTo(x, y) => pb.line_to(x, y),
            PathCommand::CurveTo(a, b, c, d, e, f) => pb.cubic_to(a, b, c, d, e, f),
            PathCommand::Close => pb.close(),
        }
    }
    pb.finish()
}

fn outline_path(outline: &Outline) -> Option<Path> {
    commands_path(&outline.commands)
}

fn shape_path(shape: &Shape) -> Option<Path> {
    commands_path(&shape.commands)
}

fn paint_for(color: Color, opacity: Opacity) -> Paint<'static> {
    let [r, g, b] = color.to_rgb().map(|v| (v * 255.0).round() / 255.0);
    let color = tiny_skia::Color::from_rgba(r, g, b, opacity.get()).expect("components are between 0 and 1");
    Paint { shader: Shader::SolidColor(color), anti_alias: true, ..Paint::default() }
}

fn gradient_paint(gradient: &Gradient, opacity: Opacity) -> Option<Paint<'static>> {
    let stops: Vec<GradientStop> = gradient
        .focal_stops()
        .into_iter()
        .map(|(offset, color)| {
            let [r, g, b] = color.to_rgb();
            GradientStop::new(
                offset,
                tiny_skia::Color::from_rgba(r, g, b, opacity.get()).unwrap_or(tiny_skia::Color::BLACK),
            )
        })
        .collect();
    let (x0, y0) = gradient.start();
    let (x1, y1) = gradient.end();
    let (start, end) = (Point::from_xy(x0, y0), Point::from_xy(x1, y1));
    let shader = match gradient.kind {
        GradientKind::Axial => LinearGradient::new(start, end, stops, SpreadMode::Pad, Transform::identity()),
        GradientKind::Radial => {
            RadialGradient::new(start, end, gradient.coords[5], stops, SpreadMode::Pad, Transform::identity())
        }
    }?;
    Some(Paint { shader, anti_alias: true, ..Paint::default() })
}

fn skia(m: &Affine) -> Transform {
    let [a, b, c, d, e, f] = m.0.map(|v| v as f32);
    Transform::from_row(a, b, c, d, e, f)
}

fn mean_scale(m: &Affine) -> f64 {
    let [a, b, c, d, _, _] = m.0;
    (a * d - b * c).abs().sqrt().max(1e-12)
}

fn fill_rule(rule: graphics::FillRule) -> FillRule {
    match rule {
        graphics::FillRule::NonZero => FillRule::Winding,
        graphics::FillRule::EvenOdd => FillRule::EvenOdd,
    }
}

fn stroke_for(style: &graphics::StrokeStyle, m: &Affine) -> Stroke {
    let mut stroke = Stroke {
        width: style.width,
        miter_limit: style.miter_limit.max(1.0),
        line_cap: match style.cap {
            1 => LineCap::Round,
            2 => LineCap::Square,
            _ => LineCap::Butt,
        },
        line_join: match style.join {
            1 => LineJoin::Round,
            2 => LineJoin::Bevel,
            _ => LineJoin::Miter,
        },
        dash: None,
    };
    if !style.dash.is_empty() {
        let mut pattern = style.dash.clone();
        if pattern.len() % 2 == 1 {
            pattern.extend_from_within(..);
        }
        stroke.dash = StrokeDash::new(pattern, style.dash_phase);
    }
    if stroke.width == 0.0 {
        stroke.width = (1.0 / mean_scale(m)) as f32;
    }
    stroke
}

impl Rasterizer {
    pub fn new() -> Self {
        Rasterizer::default()
    }

    pub fn render(&mut self, page: &Page, glyphs: &dyn GlyphSource, options: RasterOptions) -> Pixmap {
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
        pixmap.fill(tiny_skia::Color::from_rgba(background[0], background[1], background[2], 1.0).unwrap());
        let scale = options.dpi / SP_PER_INCH;
        self.draw(page, glyphs, options, &Affine::scale(scale, scale), &mut pixmap);
        pixmap
    }

    /// Draws `page`, whose points `device` maps to pixels, onto `pixmap`.
    fn draw(
        &mut self,
        page: &Page,
        glyphs: &dyn GlyphSource,
        options: RasterOptions,
        device: &Affine,
        pixmap: &mut Pixmap,
    ) {
        let (width, height) = (pixmap.width(), pixmap.height());
        let mut outside_groups: Vec<(Pixmap, Opacity, Option<Mask>)> = Vec::new();
        for drawn in page.drawn() {
            let mask = self.clip_mask(&drawn.clips, device, width, height);
            if !drawn.clips.is_empty() && mask.is_none() {
                continue;
            }
            let mask = mask.as_ref();
            let paint = paint_for(drawn.color, drawn.fill_opacity);
            let m = device.then(&drawn.matrix);
            let axis_aligned = m.0[1].abs() < 1e-9 && m.0[2].abs() < 1e-9;
            let outline = |pixmap: &mut Pixmap, w: i32, h: i32| {
                if let Some(rect) = Rect::from_xywh(0.0, 0.0, (w as f32).max(1.0), (h as f32).max(1.0)) {
                    let stroke = Stroke { width: (0.5 / mean_scale(&m)) as f32, ..Stroke::default() };
                    pixmap.stroke_path(&PathBuilder::from_rect(rect), &paint, &stroke, skia(&m), mask);
                }
            };
            match drawn.kind {
                DrawnKind::GroupStart(mask) => {
                    let inside = Pixmap::new(width, height).expect("the page has this size");
                    let mask = mask.map(|mask| self.soft_mask(&mask, glyphs, options, device, inside.clone()));
                    outside_groups.push((std::mem::replace(pixmap, inside), drawn.fill_opacity, mask));
                }
                DrawnKind::GroupEnd => {
                    let (outside, opacity, mask) = outside_groups.pop().expect("every group that ends has begun");
                    let mut inside = std::mem::replace(pixmap, outside);
                    if let Some(mask) = mask {
                        inside.apply_mask(&mask);
                    }
                    let paint = PixmapPaint { opacity: opacity.get(), ..PixmapPaint::default() };
                    pixmap.draw_pixmap(0, 0, inside.as_ref(), &paint, Transform::identity(), None);
                }
                DrawnKind::Glyph { font, glyph, paint: glyph_paint } => {
                    let Some(instance) = glyphs.font(font) else {
                        continue;
                    };
                    let path = self
                        .paths
                        .entry((instance.face, glyph))
                        .or_insert_with(|| glyphs.outline(instance.face, glyph).and_then(outline_path));
                    let Some(path) = path else { continue };
                    let [fa, fb, fc, fd] = instance.matrix;
                    let mut t = m.then(&Affine([fa, fb, fc, fd, 0.0, 0.0]));
                    if let Some(glyph_paint) = glyph_paint {
                        if glyph_paint.fill {
                            pixmap.fill_path(path, &paint, FillRule::Winding, skia(&t), mask);
                        }
                        if let Some(style) = glyph_paint.stroke_in(&instance) {
                            let paint = paint_for(style.color, drawn.stroke_opacity);
                            pixmap.stroke_path(path, &paint, &stroke_for(&style, &t), skia(&t), mask);
                        }
                        continue;
                    }
                    if axis_aligned && options.glyph_placement == GlyphPlacement::SplashCompatible {
                        t.0[4] = (t.0[4] * 4.0).floor() / 4.0;
                        t.0[5] = t.0[5].floor();
                    }
                    pixmap.fill_path(path, &paint, FillRule::Winding, skia(&t), mask);
                }
                DrawnKind::Rule { width: w, height: h } => {
                    if axis_aligned {
                        let (ax, ay) = m.apply(0.0, 0.0);
                        let (bx, by) = m.apply(w as f64, h as f64);
                        let (mut x0, mut x1) = (ax.min(bx) as f32, ax.max(bx) as f32);
                        let (mut y0, mut y1) = (ay.min(by) as f32, ay.max(by) as f32);
                        if options.snap_rules {
                            (x0, x1) = snap(x0, x1);
                            (y0, y1) = snap(y0, y1);
                        }
                        if let Some(rect) = Rect::from_ltrb(x0, y0, x1, y1) {
                            pixmap.fill_rect(rect, &paint, Transform::identity(), mask);
                        }
                    } else if let Some(rect) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                        pixmap.fill_path(&PathBuilder::from_rect(rect), &paint, FillRule::Winding, skia(&m), mask);
                    }
                }
                DrawnKind::Placeholder { width: w, height: h } => outline(pixmap, w, h),
                DrawnKind::Shape(shape, pattern) => {
                    let Some(path) = shape_path(shape) else { continue };
                    let rule = shape.fill.map(fill_rule);
                    if let (Some(rule), Some(_)) = (rule, shape.pattern) {
                        let tile = pattern.and_then(|pattern| self.tile(&pattern, glyphs, options, &m));
                        if let Some((tile, place)) = tile {
                            let quality = tiny_skia::FilterQuality::Bilinear;
                            let opacity = drawn.fill_opacity.get();
                            let shader =
                                tiny_skia::Pattern::new(tile.as_ref(), SpreadMode::Repeat, quality, opacity, place);
                            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                            pixmap.fill_path(&path, &paint, rule, skia(&m), mask);
                        }
                    } else if let Some(rule) = rule {
                        let shaded = shape.gradient.as_ref().and_then(|g| gradient_paint(g, drawn.fill_opacity));
                        pixmap.fill_path(&path, shaded.as_ref().unwrap_or(&paint), rule, skia(&m), mask);
                    }
                    if let Some(style) = &shape.stroke {
                        let stroke_paint = paint_for(style.color, drawn.stroke_opacity);
                        let snapped = options.snap_rules
                            && axis_aligned
                            && drawn.stroke_opacity == Opacity::OPAQUE
                            && straight_stroke_rects(shape, style, &m).is_some_and(|rects| {
                                for rect in rects {
                                    pixmap.fill_rect(rect, &stroke_paint, Transform::identity(), mask);
                                }
                                true
                            });
                        if !snapped {
                            let stroke = stroke_for(style, &m);
                            pixmap.stroke_path(&path, &stroke_paint, &stroke, skia(&m), mask);
                        }
                    }
                }
                DrawnKind::Image { image, width: w, height: h } => {
                    let pixels = (
                        (w as f64 * mean_scale(&m)).round().max(1.0) as u32,
                        (h as f64 * mean_scale(&m)).round().max(1.0) as u32,
                    );
                    let Some(bitmap) = self.image(image, pixels) else {
                        outline(pixmap, w, h);
                        continue;
                    };
                    let mut place =
                        m.then(&Affine::scale(w as f64 / bitmap.width() as f64, h as f64 / bitmap.height() as f64));
                    if axis_aligned && options.snap_rules {
                        let (ax, ay) = m.apply(0.0, 0.0);
                        let (bx, by) = m.apply(w as f64, h as f64);
                        let (x0, x1) = snap(ax.min(bx) as f32, ax.max(bx) as f32);
                        let (y0, y1) = snap(ay.min(by) as f32, ay.max(by) as f32);
                        let sx = (x1 - x0) as f64 / bitmap.width() as f64;
                        let sy = (y1 - y0) as f64 / bitmap.height() as f64;
                        let (fx, fy) = (place.0[0].signum(), place.0[3].signum());
                        place = Affine([
                            fx * sx,
                            0.0,
                            0.0,
                            fy * sy,
                            if fx < 0.0 { x1 as f64 } else { x0 as f64 },
                            if fy < 0.0 { y1 as f64 } else { y0 as f64 },
                        ]);
                    }
                    let paint = PixmapPaint {
                        quality: tiny_skia::FilterQuality::Bilinear,
                        opacity: drawn.fill_opacity.get(),
                        ..PixmapPaint::default()
                    };
                    pixmap.draw_pixmap(0, 0, bitmap.as_ref().as_ref(), &paint, skia(&place), mask);
                }
            }
        }
    }

    /// The opacities that `mask` gives to a group, drawn on `pixmap`, which is empty.
    fn soft_mask(
        &mut self,
        mask: &DrawnMask,
        glyphs: &dyn GlyphSource,
        options: RasterOptions,
        device: &Affine,
        mut pixmap: Pixmap,
    ) -> Mask {
        let options = RasterOptions { snap_rules: false, ..options };
        if mask.of_brightness {
            pixmap.fill(tiny_skia::Color::BLACK);
        }
        self.draw(mask.page, glyphs, options, &device.then(&mask.matrix), &mut pixmap);
        Mask::from_pixmap(pixmap.as_ref(), if mask.of_brightness { MaskType::Luminance } else { MaskType::Alpha })
    }

    /// The tile of a pattern for a shape that `device` maps to pixels, and how the tile's
    /// pixels map to the units of the shape.
    fn tile(
        &mut self,
        pattern: &DrawnPattern,
        glyphs: &dyn GlyphSource,
        options: RasterOptions,
        device: &Affine,
    ) -> Option<(Pixmap, Transform)> {
        const LARGEST: f64 = 4096.0;
        let page = pattern.tile;
        let [a, b, c, d, _, _] = device.then(&pattern.matrix).0;
        let pixels = |length: i32, scale: f64| (length as f64 * scale).round().clamp(1.0, LARGEST);
        let (width, height) = (pixels(page.width, a.hypot(b)), pixels(page.height, c.hypot(d)));
        let mut pixmap = Pixmap::new(width as u32, height as u32)?;
        let device = Affine::scale(width / page.width as f64, height / page.height as f64);
        self.draw(page, glyphs, RasterOptions { snap_rules: false, ..options }, &device, &mut pixmap);
        Some((pixmap, skia(&pattern.matrix.then(&device.inverse()?))))
    }

    fn clip_mask(&mut self, clips: &[DrawnClip], device: &Affine, width: u32, height: u32) -> Option<Mask> {
        let mut mask: Option<Mask> = None;
        for clip in clips {
            let path = shape_path(clip.shape)?;
            let t = skia(&device.then(&clip.matrix));
            match &mut mask {
                None => {
                    let mut m = Mask::new(width, height)?;
                    m.fill_path(&path, fill_rule(clip.rule), true, t);
                    mask = Some(m);
                }
                Some(m) => m.intersect_path(&path, fill_rule(clip.rule), true, t),
            }
        }
        mask
    }

    fn image(&mut self, image: &ImageRef, (width, height): (u32, u32)) -> Option<Rc<Pixmap>> {
        let size = if image.format == ImageFormat::Pdf { (width, height) } else { (0, 0) };
        let key = (image.clone(), size.0, size.1);
        self.images.entry(key).or_insert_with(|| decode_image(image, width, height).map(Rc::new)).clone()
    }
}

/// The device rectangles covering a stroke whose segments are all horizontal or
/// vertical, dashes included, snapped to whole pixels as poppler's stroke adjustment
/// does. Strokes of two pixels or more qualify only without round or bevelled corners.
fn straight_stroke_rects(shape: &Shape, style: &graphics::StrokeStyle, m: &Affine) -> Option<Vec<Rect>> {
    let scale = mean_scale(m);
    let width = style.width as f64 * scale;
    let square = style.join == 0 && style.cap != 1;
    if width > 2.0 && !square || shape.commands.is_empty() {
        return None;
    }
    let half = width / 2.0;
    let cap = if style.cap == 0 { 0.0 } else { half };
    let dash: Vec<f64> = style.dash.iter().map(|&d| d.max(0.0) as f64 * scale).collect();
    let dashed = !dash.is_empty() && dash.iter().sum::<f64>() > 0.0;
    let mut subpaths: Vec<(Vec<(f64, f64)>, bool)> = Vec::new();
    for command in &shape.commands {
        match *command {
            PathCommand::MoveTo(x, y) => subpaths.push((vec![m.apply(x as f64, y as f64)], false)),
            PathCommand::LineTo(x, y) => subpaths.last_mut()?.0.push(m.apply(x as f64, y as f64)),
            PathCommand::Close => {
                let (points, closed) = subpaths.last_mut()?;
                if points.first() != points.last() {
                    let first = points[0];
                    points.push(first);
                }
                *closed = true;
            }
            PathCommand::CurveTo(..) => return None,
        }
    }
    let mut rects = Vec::new();
    for (points, closed) in subpaths {
        let (mut index, mut left, mut on) = (0usize, 0.0f64, true);
        if dashed {
            let mut phase = style.dash_phase.max(0.0) as f64 * scale % dash.iter().sum::<f64>();
            while phase >= dash[index] && dash[index] > 0.0 || dash[index] == 0.0 && phase > 0.0 {
                phase -= dash[index];
                index = (index + 1) % dash.len();
                on = !on;
            }
            left = dash[index] - phase;
        }
        let segments = points.len().saturating_sub(1);
        for i in 0..segments {
            let ((ax, ay), (bx, by)) = (points[i], points[i + 1]);
            let length = ((bx - ax).powi(2) + (by - ay).powi(2)).sqrt();
            if (ax - bx).abs() > 1e-6 && (ay - by).abs() > 1e-6 {
                return None;
            }
            let joined_start = i > 0 || closed;
            let joined_end = i + 1 < segments || closed;
            let mut pieces = Vec::new();
            if !dashed {
                pieces.push((0.0, length));
            } else {
                let mut at = 0.0;
                loop {
                    let step = left.min(length - at);
                    if on {
                        pieces.push((at, at + step));
                    }
                    at += step;
                    left -= step;
                    if left <= 1e-9 {
                        index = (index + 1) % dash.len();
                        left = dash[index];
                        on = !on;
                        if left == 0.0 && on {
                            pieces.push((at, at));
                        }
                    }
                    if at >= length - 1e-9 {
                        break;
                    }
                }
            }
            let (ux, uy) = if length > 0.0 { ((bx - ax) / length, (by - ay) / length) } else { (1.0, 0.0) };
            for (from, to) in pieces {
                let before = if from <= 1e-9 && joined_start { half } else { cap };
                let after = if to >= length - 1e-9 && joined_end { half } else { cap };
                let (sx, sy) = (ax + ux * (from - before), ay + uy * (from - before));
                let (ex, ey) = (ax + ux * (to + after), ay + uy * (to + after));
                let (l, r) = if uy.abs() > ux.abs() { (sx - half, sx + half) } else { (sx.min(ex), sx.max(ex)) };
                let (t, b) = if uy.abs() > ux.abs() { (sy.min(ey), sy.max(ey)) } else { (sy - half, sy + half) };
                if r - l <= 0.0 || b - t <= 0.0 {
                    continue;
                }
                let (l, r) = snap(l as f32, r as f32);
                let (t, b) = snap(t as f32, b as f32);
                rects.push(Rect::from_ltrb(l, t, r, b)?);
            }
        }
    }
    Some(rects)
}

fn snap(a: f32, b: f32) -> (f32, f32) {
    let lo = a.round();
    let hi = b.round().max(lo + 1.0);
    (lo, hi)
}

fn decode_image(image: &ImageRef, width: u32, height: u32) -> Option<Pixmap> {
    match image.format {
        ImageFormat::Png => decode_png(&std::fs::read(&image.path).ok()?),
        ImageFormat::Jpeg => decode_jpeg(&std::fs::read(&image.path).ok()?),
        ImageFormat::Pdf => rasterise_pdf(&image.path, image.part.as_ref()?, width, height).ok(),
        ImageFormat::Jbig2 => None,
    }
}

fn pixmap_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    for (dst, src) in pixmap.pixels_mut().iter_mut().zip(rgba.as_chunks::<4>().0) {
        *dst = tiny_skia::ColorU8::from_rgba(src[0], src[1], src[2], src[3]).premultiply();
    }
    Some(pixmap)
}

/// Decodes a PNG of any colour type into premultiplied RGBA.
pub fn decode_png(data: &[u8]) -> Option<Pixmap> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let n = (w * h) as usize;
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf.as_chunks::<3>().0.iter().take(n).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => {
            buf.as_chunks::<2>().0.iter().take(n).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        png::ColorType::Grayscale => buf.iter().take(n).flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    pixmap_from_rgba(w, h, &rgba)
}

/// Decodes a JPEG into RGBA.
pub fn decode_jpeg(data: &[u8]) -> Option<Pixmap> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(data), options);
    let pixels = decoder.decode().ok()?;
    let (w, h) = decoder.dimensions()?;
    pixmap_from_rgba(w as u32, h as u32, &pixels)
}

/// A part of a PDF file at `width` × `height` pixels, transparent where the page draws
/// nothing, or why there is none. Poppler's `pdftocairo` draws it.
pub fn rasterise_pdf(path: &str, part: &PdfPart, width: u32, height: u32) -> Result<Pixmap, String> {
    let per_sp = [width as f64 / part.width as f64, height as f64 / part.height as f64];
    let [x_resolution, y_resolution] = per_sp.map(|scale| (scale * SP_PER_INCH).to_string());
    let [left, top] = [part.left as f64 * per_sp[0], part.top as f64 * per_sp[1]].map(|at| at.round().to_string());
    let page = part.page.to_string();
    let output = std::process::Command::new("pdftocairo")
        .args(["-png", "-transp", "-singlefile", "-f", &page, "-l", &page])
        .args(["-rx", &x_resolution, "-ry", &y_resolution, "-x", &left, "-y", &top])
        .args(["-W", &width.to_string(), "-H", &height.to_string(), path, "-"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => "included PDF files need the program pdftocairo, which is not installed. \
                It is part of Poppler"
                .to_string(),
            _ => format!("pdftocairo does not start: {error}"),
        })?;
    decode_png(&output.stdout).filter(|_| output.status.success()).ok_or_else(|| {
        let messages = String::from_utf8_lossy(&output.stderr);
        format!("pdftocairo cannot draw {path}: {}", messages.lines().next().unwrap_or("it gives no reason"))
    })
}

/// Luminance in 0..=255 with the weights poppler uses for `pdftoppm -gray`.
pub fn to_gray(pixmap: &Pixmap) -> Vec<u8> {
    pixmap
        .pixels()
        .iter()
        .map(|p| {
            let c = p.demultiply();
            (0.3 * c.red() as f32 + 0.59 * c.green() as f32 + 0.11 * c.blue() as f32).round().clamp(0.0, 255.0) as u8
        })
        .collect()
}

fn css(color: Color) -> String {
    let [r, g, b] = color.to_rgb().map(|v| (v * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn svg_matrix(m: &Affine) -> String {
    let [a, b, c, d, e, f] = m.0;
    format!("matrix({a:.6} {b:.6} {c:.6} {d:.6} {e:.4} {f:.4})")
}

/// SVG attributes painting `shape` with `fill`, a colour or paint server reference.
fn shape_attributes(shape: &Shape, fill: &str) -> String {
    let mut attrs = match shape.fill {
        None => r#" fill="none""#.to_string(),
        Some(graphics::FillRule::NonZero) => format!(r#" fill="{fill}""#),
        Some(graphics::FillRule::EvenOdd) => format!(r#" fill="{fill}" fill-rule="evenodd""#),
    };
    if let Some(stroke) = &shape.stroke {
        attrs.push_str(&stroke_attributes(stroke));
    }
    attrs
}

fn stroke_attributes(s: &graphics::StrokeStyle) -> String {
    let mut attrs = format!(
        r#" stroke="{}" stroke-width="{}" stroke-linecap="{}" stroke-linejoin="{}" stroke-miterlimit="{}""#,
        css(s.color),
        if s.width == 0.0 { 1.0 } else { s.width },
        ["butt", "round", "square"][s.cap as usize % 3],
        ["miter", "round", "bevel"][s.join as usize % 3],
        s.miter_limit.max(1.0)
    );
    if s.width == 0.0 {
        attrs.push_str(r#" vector-effect="non-scaling-stroke""#);
    }
    if !s.dash.is_empty() {
        let dash: Vec<String> = s.dash.iter().map(|v| v.to_string()).collect();
        let _ = write!(attrs, r#" stroke-dasharray="{}" stroke-dashoffset="{}""#, dash.join(" "), s.dash_phase);
    }
    attrs
}

fn opacity_attribute(name: &str, opacity: Opacity) -> String {
    if opacity == Opacity::OPAQUE { String::new() } else { format!(r#" {name}="{:.4}""#, opacity.get()) }
}

/// An SVG paint server for `gradient`, in the user space of the element it fills.
pub fn svg_gradient(id: &str, gradient: &Gradient) -> String {
    let stops: String = gradient
        .focal_stops()
        .iter()
        .map(|(offset, color)| format!(r#"<stop offset="{offset}" stop-color="{}"/>"#, css(*color)))
        .collect();
    let (x0, y0) = gradient.start();
    let (x1, y1) = gradient.end();
    match gradient.kind {
        GradientKind::Axial => format!(
            r#"<linearGradient id="{id}" gradientUnits="userSpaceOnUse" x1="{x0}" y1="{y0}" x2="{x1}" y2="{y1}">{stops}</linearGradient>"#
        ),
        GradientKind::Radial => format!(
            r#"<radialGradient id="{id}" gradientUnits="userSpaceOnUse" cx="{x1}" cy="{y1}" r="{}" fx="{x0}" fy="{y0}">{stops}</radialGradient>"#,
            gradient.coords[5]
        ),
    }
}

/// The mask with this `id`, where `to_page` maps the page to the units of the group.
fn svg_mask(id: &str, mask: &DrawnMask, to_page: &Affine, glyphs: &dyn GlyphSource) -> String {
    let matrix = to_page.then(&mask.matrix);
    let [left, top, right, bottom] = matrix.bounds(mask.page.width as f64, mask.page.height as f64);
    let (width, height) = (right - left, bottom - top);
    let transform = svg_matrix(&matrix.then(&Affine::scale(SP_PER_BP, SP_PER_BP)));
    let kind = if mask.of_brightness { "luminance" } else { "alpha" };
    let content = svg_content(mask.page, glyphs, &format!("{id}-"));
    format!(
        r#"<mask id="{id}" maskUnits="userSpaceOnUse" x="{left}" y="{top}" width="{width}" height="{height}" style="mask-type:{kind}"><g transform="{transform}">{content}</g></mask>"#
    )
}

fn svg_pattern(id: &str, pattern: &DrawnPattern, glyphs: &dyn GlyphSource) -> String {
    let tile = pattern.tile;
    let [width, height] = [tile.width, tile.height].map(|length| length as f64 / SP_PER_BP);
    let transform = svg_matrix(&pattern.matrix.then(&Affine::scale(SP_PER_BP, SP_PER_BP)));
    let content = svg_content(tile, glyphs, &format!("{id}-"));
    format!(
        r#"<pattern id="{id}" patternUnits="userSpaceOnUse" width="{width}" height="{height}" patternTransform="{transform}">{content}</pattern>"#
    )
}

/// Standalone SVG of a page, in big points, with each glyph outline and clip defined once.
pub fn render_svg(page: &Page, glyphs: &dyn GlyphSource) -> String {
    let (w, h) = (page.width as f64 / SP_PER_BP, page.height as f64 / SP_PER_BP);
    let content = svg_content(page, glyphs, "");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}pt\" height=\"{h:.3}pt\" viewBox=\"0 0 {w:.3} {h:.3}\">\n<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\n{content}</svg>\n"
    )
}

/// What `page` draws, with `prefix` before every id.
fn svg_content(page: &Page, glyphs: &dyn GlyphSource, prefix: &str) -> String {
    let to_bp = Affine::scale(1.0 / SP_PER_BP, 1.0 / SP_PER_BP);
    let mut defs = String::new();
    let mut body = String::new();
    let mut defined = std::collections::HashSet::new();
    let mut clip_ids: HashMap<String, String> = HashMap::new();
    let (mut gradients, mut masks) = (0usize, 0usize);
    if let Some(bg) = page.background {
        let _ = writeln!(body, r#"<rect width="100%" height="100%" fill="{}"/>"#, css(bg));
    }
    for drawn in page.drawn() {
        let mut parent: Option<String> = None;
        for clip in &drawn.clips {
            let geometry = format!(
                r#"<path d="{}" transform="{}"{}/>"#,
                clip.shape.to_svg_path(),
                svg_matrix(&to_bp.then(&clip.matrix)),
                if clip.rule == graphics::FillRule::EvenOdd { r#" clip-rule="evenodd""# } else { "" }
            );
            let key = format!("{geometry}|{parent:?}");
            let next = clip_ids.len();
            let id = clip_ids
                .entry(key)
                .or_insert_with(|| {
                    let id = format!("{prefix}c{next}");
                    let inherit = parent.as_ref().map_or(String::new(), |p| format!(r#" clip-path="url(#{p})""#));
                    let _ = writeln!(
                        defs,
                        r#"<clipPath id="{id}" clipPathUnits="userSpaceOnUse"{inherit}>{geometry}</clipPath>"#
                    );
                    id
                })
                .clone();
            parent = Some(id);
        }
        let fill = css(drawn.color);
        let m = to_bp.then(&drawn.matrix);
        let element = match drawn.kind {
            DrawnKind::GroupStart(mask) => {
                let mask = mask.map_or(String::new(), |mask| {
                    let id = format!("{prefix}m{masks}");
                    masks += 1;
                    let _ = writeln!(defs, "{}", svg_mask(&id, &mask, &to_bp, glyphs));
                    format!(r#" mask="url(#{id})""#)
                });
                let _ = writeln!(body, "<g{}{mask}>", opacity_attribute("opacity", drawn.fill_opacity));
                continue;
            }
            DrawnKind::GroupEnd => {
                body.push_str("</g>\n");
                continue;
            }
            DrawnKind::Glyph { font, glyph, paint } => {
                let Some(instance) = glyphs.font(font) else { continue };
                let Some(outline) = glyphs.outline(instance.face, glyph) else { continue };
                let id = format!("{prefix}g{}-{}", instance.face.0, glyph.0);
                if defined.insert(id.clone()) {
                    let _ = writeln!(defs, r#"<path id="{id}" d="{}"/>"#, outline.to_svg_path());
                }
                let [fa, fb, fc, fd] = instance.matrix;
                let t = m.then(&Affine([fa, fb, fc, fd, 0.0, 0.0]));
                let fill = if paint.is_none_or(|p| p.fill) { &fill } else { "none" };
                let stroke = paint.and_then(|p| p.stroke_in(&instance)).map(|s| stroke_attributes(&s));
                format!(
                    r##"<use href="#{id}" fill="{fill}"{} transform="{}"/>"##,
                    stroke.unwrap_or_default(),
                    svg_matrix(&t)
                )
            }
            DrawnKind::Rule { width, height } => {
                format!(r#"<rect width="{width}" height="{height}" fill="{fill}" transform="{}"/>"#, svg_matrix(&m))
            }
            DrawnKind::Placeholder { width, height } => format!(
                r#"<rect width="{width}" height="{height}" fill="none" stroke="{fill}" stroke-width="{:.0}" transform="{}"/>"#,
                0.2 * SP_PER_BP,
                svg_matrix(&m)
            ),
            DrawnKind::Shape(shape, pattern) => {
                let paint = match (&shape.gradient, pattern) {
                    (None, None) if shape.pattern.is_some() => "none".to_string(),
                    (None, None) => fill.clone(),
                    (None, Some(pattern)) => {
                        let id = format!("{prefix}s{gradients}");
                        gradients += 1;
                        let _ = writeln!(defs, "{}", svg_pattern(&id, &pattern, glyphs));
                        format!("url(#{id})")
                    }
                    (Some(gradient), _) => {
                        let id = format!("{prefix}s{gradients}");
                        gradients += 1;
                        let _ = writeln!(defs, "{}", svg_gradient(&id, gradient));
                        format!("url(#{id})")
                    }
                };
                format!(
                    r#"<path d="{}"{} transform="{}"/>"#,
                    shape.to_svg_path(),
                    shape_attributes(shape, &paint),
                    svg_matrix(&m)
                )
            }
            DrawnKind::Image { image, width, height } => format!(
                r#"<image href="file://{}" width="{width}" height="{height}" preserveAspectRatio="none" transform="{}"/>"#,
                image.path,
                svg_matrix(&m)
            ),
        };
        let clip = parent.map(|id| format!(r#" clip-path="url(#{id})""#)).unwrap_or_default();
        let opacity = match drawn.kind {
            DrawnKind::Image { .. } => opacity_attribute("opacity", drawn.fill_opacity),
            _ => {
                opacity_attribute("fill-opacity", drawn.fill_opacity)
                    + &opacity_attribute("stroke-opacity", drawn.stroke_opacity)
            }
        };
        let _ = match clip.is_empty() && opacity.is_empty() {
            true => writeln!(body, "{element}"),
            false => writeln!(body, "<g{clip}{opacity}>{element}</g>"),
        };
    }
    format!("<defs>\n{defs}</defs>\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastex_display::graphics::{Canvas, user_to_device};
    use fastex_display::{FontId, FontInstance};

    struct NoGlyphs;

    impl GlyphSource for NoGlyphs {
        fn font(&self, _: FontId) -> Option<FontInstance> {
            None
        }
        fn outline(&self, _: FaceId, _: GlyphId) -> Option<&Outline> {
            None
        }
    }

    #[test]
    fn filled_shapes_and_clips_rasterise() {
        let mut page = Page::new((72.0 * SP_PER_BP) as i32, (72.0 * SP_PER_BP) as i32);
        let mut canvas = Canvas::new(page.height, user_to_device());
        canvas.run(&mut page, b"0 0 36 72 re W n 1 0 0 rg 0 0 72 72 re f");
        let pixmap =
            Rasterizer::new().render(&page, &NoGlyphs, RasterOptions { dpi: 72.0, ..RasterOptions::default() });
        let at = |x: u32, y: u32| pixmap.pixel(x, y).unwrap().demultiply();
        assert_eq!((at(10, 10).red(), at(10, 10).green()), (255, 0), "inside the clip is red");
        assert_eq!(at(60, 10).green(), 255, "outside the clip stays white");
        assert!(render_svg(&page, &NoGlyphs).contains("clipPath"));
    }
}
