//! Backend-neutral display list: what the engine ships out, and what the PDF writer,
//! the preview and the test renderer all consume.
//!
//! Coordinates are TeX scaled points (65536 sp = 1 pt) measured from the top-left
//! corner of the page, with y growing downwards.

use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;

use serde::Serialize;

pub mod annotation;
mod compose;
pub mod graphics;
pub mod mask;
mod object;
pub mod pattern;
pub mod runs;
pub mod shading;
pub mod spans;
pub mod state;

pub use graphics::{ClipIndex, GlyphPaintIndex, GroupIndex, ImageIndex, ShapeIndex, TransformIndex};
pub use state::StateIndex;

pub type Sp = i32;

pub const SP_PER_BP: f64 = 65536.0 * 72.27 / 72.0;
pub const SP_PER_INCH: f64 = 65536.0 * 72.27;

/// A font program: one outline file under one fixed transformation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct FaceId(pub u32);

/// A face at a particular size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct FontId(pub u32);

/// A glyph within a face. Never a Unicode code point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct GlyphId(pub u32);

/// Identifies the source location an item was produced from; resolved through a
/// [`spans::SpanTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct SpanId(pub NonZeroU32);

/// Index into [`Page::colors`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct ColorIndex(pub u16);

#[derive(Clone, Copy, Debug, Serialize)]
pub enum Color {
    Gray(f32),
    Rgb(f32, f32, f32),
    Cmyk(f32, f32, f32, f32),
}

impl Color {
    pub const BLACK: Color = Color::Gray(0.0);

    fn components(&self) -> (u8, [f32; 4]) {
        match *self {
            Color::Gray(g) => (0, [g, 0.0, 0.0, 0.0]),
            Color::Rgb(r, g, b) => (1, [r, g, b, 0.0]),
            Color::Cmyk(c, m, y, k) => (2, [c, m, y, k]),
        }
    }

    /// Device RGB in 0..=1; CMYK goes through the ink-mixing table of xpdf and
    /// poppler, so colours look as they do in common PDF viewers.
    pub fn to_rgb(&self) -> [f32; 3] {
        let clamp = |v: f32| v.clamp(0.0, 1.0);
        match *self {
            Color::Gray(g) => [clamp(g); 3],
            Color::Rgb(r, g, b) => [clamp(r), clamp(g), clamp(b)],
            Color::Cmyk(c, m, y, k) => cmyk_to_rgb([c, m, y, k].map(clamp)).map(clamp),
        }
    }
}

const CMYK_CORNERS: [[f32; 3]; 16] = [
    [1.0, 1.0, 1.0],
    [0.1373, 0.1216, 0.1255],
    [1.0, 0.9490, 0.0],
    [0.1098, 0.1020, 0.0],
    [0.9255, 0.0, 0.5490],
    [0.1412, 0.0, 0.0],
    [0.9294, 0.1098, 0.1412],
    [0.1333, 0.0, 0.0],
    [0.0, 0.6784, 0.9373],
    [0.0, 0.0588, 0.1412],
    [0.0, 0.6510, 0.3137],
    [0.0, 0.0745, 0.0],
    [0.1804, 0.1922, 0.5725],
    [0.0, 0.0, 0.0078],
    [0.2118, 0.2119, 0.2235],
    [0.0, 0.0, 0.0],
];

fn cmyk_to_rgb(inks: [f32; 4]) -> [f32; 3] {
    let mut rgb = [0.0f32; 3];
    for (corner, colour) in CMYK_CORNERS.iter().enumerate() {
        let weight: f32 = (0..4).map(|i| if corner >> (3 - i) & 1 == 1 { inks[i] } else { 1.0 - inks[i] }).product();
        for (out, component) in rgb.iter_mut().zip(colour) {
            *out += weight * component;
        }
    }
    rgb
}

impl PartialEq for Color {
    fn eq(&self, other: &Self) -> bool {
        let (ta, a) = self.components();
        let (tb, b) = other.components();
        ta == tb && a.map(f32::to_bits) == b.map(f32::to_bits)
    }
}

impl Eq for Color {}

impl Hash for Color {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let (tag, values) = self.components();
        tag.hash(state);
        values.map(f32::to_bits).hash(state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum ItemKind {
    /// `(x, y)` is the glyph origin on the baseline.
    Glyph { font: FontId, glyph: GlyphId, x: Sp, y: Sp },
    /// Filled rectangle; `(x, y)` is its top-left corner.
    Rule { x: Sp, y: Sp, width: Sp, height: Sp },
    /// Something we cannot draw (a glyph without outlines, an image); `(x, y)` is
    /// the top-left corner of its bounding box.
    Placeholder { x: Sp, y: Sp, width: Sp, height: Sp },
    /// A shape from [`Page::shapes`]; `(x, y)` is where its user origin lands.
    Path { shape: ShapeIndex, x: Sp, y: Sp },
    /// An image filling a rectangle whose top-left corner is `(x, y)`.
    Image { image: ImageIndex, x: Sp, y: Sp, width: Sp, height: Sp },
    /// A group from [`Page::groups`] whose top-left corner is at `(x, y)`.
    Group { group: GroupIndex, x: Sp, y: Sp },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Item {
    pub kind: ItemKind,
    pub color: ColorIndex,
    pub span: Option<SpanId>,
    /// How the item's local offsets map to the page about `(x, y)`.
    pub transform: TransformIndex,
    pub clip: ClipIndex,
    /// How a glyph is painted; other kinds of item leave it at the default.
    pub paint: GlyphPaintIndex,
    pub state: StateIndex,
}

impl Item {
    pub fn new(kind: ItemKind, color: ColorIndex) -> Item {
        Item {
            kind,
            color,
            span: None,
            transform: TransformIndex::IDENTITY,
            clip: ClipIndex::NONE,
            paint: GlyphPaintIndex::FILL,
            state: StateIndex::INITIAL,
        }
    }
}

/// Leaves out the span, which says where an item came from but not how it looks,
/// so that pages whose source only moved keep their [`Page::content_hash`].
impl Hash for Item {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
        self.color.hash(state);
        self.transform.hash(state);
        self.clip.hash(state);
        self.paint.hash(state);
        self.state.hash(state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Page {
    pub width: Sp,
    pub height: Sp,
    pub background: Option<Color>,
    /// Palette referenced by [`Item::color`]; entry 0 is always black.
    pub colors: Vec<Color>,
    /// Items in painting order.
    pub items: Vec<Item>,
    pub transforms: Vec<graphics::Linear>,
    pub shapes: Vec<graphics::Shape>,
    pub clips: Vec<graphics::Clip>,
    pub glyph_paints: Vec<graphics::GlyphPaint>,
    pub images: Vec<graphics::ImageRef>,
    pub groups: Vec<graphics::Group>,
    pub states: Vec<state::State>,
    pub masks: Vec<mask::Mask>,
    pub patterns: Vec<pattern::Pattern>,
    /// Whether a page that is a group is put together before it is drawn, so that its
    /// opacity holds for the whole and not for each part.
    pub transparency_group: bool,
    /// What the page asks for that is not drawn, apart from [`Page::states`] and
    /// [`Page::patterns`].
    pub unsupported: Vec<String>,
}

/// Leaves out what is not drawn.
impl Hash for Page {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.width, self.height, self.background, self.transparency_group).hash(state);
        (&self.colors, &self.items, &self.transforms, &self.shapes, &self.clips).hash(state);
        (&self.glyph_paints, &self.images, &self.groups, &self.states, &self.masks, &self.patterns).hash(state);
    }
}

/// Says that the font with this name has no outlines, for [`Page::unsupported`].
pub fn without_outlines(font: &str) -> String {
    format!("the letters of the font {font}, which has no outlines")
}

impl Page {
    pub fn new(width: Sp, height: Sp) -> Page {
        Page {
            width,
            height,
            background: None,
            colors: vec![Color::BLACK],
            items: Vec::new(),
            transforms: Vec::new(),
            shapes: Vec::new(),
            clips: Vec::new(),
            glyph_paints: Vec::new(),
            images: Vec::new(),
            groups: Vec::new(),
            states: Vec::new(),
            masks: Vec::new(),
            patterns: Vec::new(),
            transparency_group: false,
            unsupported: Vec::new(),
        }
    }

    pub fn intern_color(&mut self, color: Color) -> ColorIndex {
        if let Some(index) = self.colors.iter().position(|c| *c == color) {
            return ColorIndex(index as u16);
        }
        let index = u16::try_from(self.colors.len()).unwrap_or(u16::MAX);
        if index != u16::MAX {
            self.colors.push(color);
        }
        ColorIndex(index.min(u16::MAX - 1))
    }

    pub fn color(&self, index: ColorIndex) -> Color {
        self.colors.get(index.0 as usize).copied().unwrap_or(Color::BLACK)
    }

    /// Descriptions of what the page asks for that is not drawn.
    pub fn not_drawn(&self) -> impl Iterator<Item = &str> {
        let states = self.states.iter().flat_map(|state| &state.unsupported);
        let patterns = self.patterns.iter().flat_map(|pattern| &pattern.unsupported);
        self.unsupported.iter().chain(states).chain(patterns).map(String::as_str)
    }

    /// Stable hash of everything that affects how the page looks.
    pub fn content_hash(&self) -> u64 {
        let mut hasher = xxhash_rust::xxh3::Xxh3::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

/// How a font instance maps glyph-space coordinates (y up) to page offsets in sp
/// (y down) relative to the glyph origin: `dx = a*u + c*v`, `dy = b*u + d*v`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct FontInstance {
    pub face: FaceId,
    pub size: Sp,
    pub matrix: [f64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum PathCommand {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    CurveTo(f32, f32, f32, f32, f32, f32),
    Close,
}

/// A glyph outline in glyph-space units, y up, filled with the nonzero rule.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Outline {
    pub commands: Vec<PathCommand>,
    /// Horizontal advance in glyph-space units, as the font program declares it.
    pub advance: f32,
}

impl Outline {
    /// SVG path data in glyph space.
    pub fn to_svg_path(&self) -> String {
        self.svg_path(100.0)
    }

    /// SVG path data with five decimals, for shapes in big points.
    pub fn to_svg_path_precise(&self) -> String {
        self.svg_path(100_000.0)
    }

    fn svg_path(&self, scale: f32) -> String {
        use std::fmt::Write;
        let mut out = String::with_capacity(self.commands.len() * 16);
        let num = |out: &mut String, v: f32| {
            let rounded = (v * scale).round() / scale;
            if rounded == rounded.trunc() {
                let _ = write!(out, "{}", rounded as i64);
            } else {
                let _ = write!(out, "{rounded}");
            }
        };
        for command in &self.commands {
            match *command {
                PathCommand::MoveTo(x, y) => {
                    out.push('M');
                    num(&mut out, x);
                    out.push(' ');
                    num(&mut out, y);
                }
                PathCommand::LineTo(x, y) => {
                    out.push('L');
                    num(&mut out, x);
                    out.push(' ');
                    num(&mut out, y);
                }
                PathCommand::CurveTo(x1, y1, x2, y2, x, y) => {
                    out.push('C');
                    for (i, v) in [x1, y1, x2, y2, x, y].into_iter().enumerate() {
                        if i > 0 {
                            out.push(' ');
                        }
                        num(&mut out, v);
                    }
                }
                PathCommand::Close => out.push('Z'),
            }
        }
        out
    }
}

/// Resolves the font and glyph references in a display list.
pub trait GlyphSource {
    fn font(&self, id: FontId) -> Option<FontInstance>;
    fn outline(&self, face: FaceId, glyph: GlyphId) -> Option<&Outline>;
}

#[derive(Clone, Debug, Default)]
pub struct Document {
    pub pages: Vec<Page>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(x: Sp) -> Item {
        Item::new(ItemKind::Glyph { font: FontId(0), glyph: GlyphId(1), x, y: 0 }, ColorIndex(0))
    }

    #[test]
    fn hash_changes_with_content() {
        let mut a = Page::new(100, 100);
        a.items.push(glyph(5));
        let mut b = a.clone();
        assert_eq!(a.content_hash(), b.content_hash());
        b.items[0] = glyph(6);
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn hash_changes_with_how_an_item_is_placed_and_painted() {
        let mut a = Page::new(100, 100);
        a.items.push(glyph(5));
        let changes: [fn(&mut Item); 4] = [
            |item| item.transform = TransformIndex(1),
            |item| item.clip = ClipIndex(1),
            |item| item.paint = GlyphPaintIndex(1),
            |item| item.state = StateIndex(1),
        ];
        for change in changes {
            let mut b = a.clone();
            change(&mut b.items[0]);
            assert_ne!(a.content_hash(), b.content_hash());
        }
    }

    #[test]
    fn spans_leave_the_hash_alone() {
        let mut a = Page::new(100, 100);
        a.items.push(glyph(5));
        let mut b = a.clone();
        b.items[0].span = Some(SpanId(NonZeroU32::new(3).unwrap()));
        assert_eq!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn palette_interns() {
        let mut page = Page::new(1, 1);
        assert_eq!(page.intern_color(Color::BLACK), ColorIndex(0));
        let red = page.intern_color(Color::Rgb(1.0, 0.0, 0.0));
        assert_eq!(red, ColorIndex(1));
        assert_eq!(page.intern_color(Color::Rgb(1.0, 0.0, 0.0)), red);
    }

    #[test]
    fn svg_path() {
        let outline = Outline {
            commands: vec![
                PathCommand::MoveTo(0.0, 0.0),
                PathCommand::LineTo(10.5, 0.0),
                PathCommand::CurveTo(1.0, 2.0, 3.0, 4.0, 5.0, 6.0),
                PathCommand::Close,
            ],
            ..Outline::default()
        };
        assert_eq!(outline.to_svg_path(), "M0 0L10.5 0C1 2 3 4 5 6Z");
    }
}
