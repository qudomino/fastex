//! Vector graphics in display lists: shapes, linear transforms, clip regions, images
//! and reusable groups, all referenced from items by index into tables on the page.
//!
//! Shape coordinates are PDF user units (big points, y up). An item's `(x, y)` is
//! where its local origin lands on the page and its transform maps local offsets,
//! measured in sp with y down, to page offsets.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use serde::Serialize;

use crate::mask::DrawnMask;
use crate::object::Object;
use crate::pattern::{DrawnPattern, PatternIndex};
use crate::state::{Opacity, Parameters, Place, StateIndex};
use crate::{Color, Item, ItemKind, Page, PathCommand, SP_PER_BP, Sp};

/// Index into [`Page::transforms`], offset by one; 0 is the identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct TransformIndex(pub u16);

impl TransformIndex {
    pub const IDENTITY: TransformIndex = TransformIndex(0);
}

/// Index into [`Page::clips`], offset by one; 0 is no clipping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct ClipIndex(pub u16);

impl ClipIndex {
    pub const NONE: ClipIndex = ClipIndex(0);
}

/// Index into [`Page::glyph_paints`], offset by one; 0 fills the glyph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct GlyphPaintIndex(pub u16);

impl GlyphPaintIndex {
    pub const FILL: GlyphPaintIndex = GlyphPaintIndex(0);
}

/// Index into [`Page::shapes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ShapeIndex(pub u32);

/// Index into [`Page::images`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ImageIndex(pub u32);

/// Index into [`Page::groups`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct GroupIndex(pub u32);

/// A linear map `x' = a x + c y`, `y' = b x + d y` in page orientation (y down).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Linear(pub [f64; 4]);

impl Linear {
    pub const IDENTITY: Linear = Linear([1.0, 0.0, 0.0, 1.0]);

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d] = self.0;
        (a * x + c * y, b * x + d * y)
    }

    pub fn is_identity(&self) -> bool {
        let [a, b, c, d] = self.0;
        (a - 1.0).abs() < 1e-9 && b.abs() < 1e-9 && c.abs() < 1e-9 && (d - 1.0).abs() < 1e-9
    }
}

impl PartialEq for Linear {
    fn eq(&self, other: &Self) -> bool {
        self.0.map(f64::to_bits) == other.0.map(f64::to_bits)
    }
}

impl Eq for Linear {}

impl Hash for Linear {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.map(f64::to_bits).hash(state);
    }
}

/// An affine map in page orientation: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Affine(pub [f64; 6]);

impl Default for Affine {
    fn default() -> Affine {
        Affine::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn translate(x: f64, y: f64) -> Affine {
        Affine([1.0, 0.0, 0.0, 1.0, x, y])
    }

    pub fn scale(x: f64, y: f64) -> Affine {
        Affine([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    pub fn linear(l: Linear) -> Affine {
        let [a, b, c, d] = l.0;
        Affine([a, b, c, d, 0.0, 0.0])
    }

    /// `self` after `inner`: applies `inner` first.
    pub fn then(&self, inner: &Affine) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = inner.0;
        Affine([
            a * a2 + c * b2,
            b * a2 + d * b2,
            a * c2 + c * d2,
            b * c2 + d * d2,
            a * e2 + c * f2 + e,
            b * e2 + d * f2 + f,
        ])
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// The left, top, right and bottom edges of what a rectangle of this size at the origin
    /// is mapped to.
    pub fn bounds(&self, width: f64, height: f64) -> [f64; 4] {
        let corners = [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)].map(|(x, y)| self.apply(x, y));
        let start = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        corners.into_iter().fold(start, |[l, t, r, b], (x, y)| [l.min(x), t.min(y), r.max(x), b.max(y)])
    }

    /// Nothing if it maps to a line or a point.
    pub fn inverse(&self) -> Option<Affine> {
        let [a, b, c, d, e, f] = self.0;
        let determinant = a * d - b * c;
        let linear = Affine([d, -b, -c, a, 0.0, 0.0].map(|v| v / determinant));
        determinant.is_normal().then(|| linear.then(&Affine::translate(-e, -f)))
    }

    /// Maps shape coordinates (bp, y up) at an item's origin into page sp.
    pub fn from_user(&self) -> Affine {
        self.then(&Affine::scale(SP_PER_BP, -SP_PER_BP))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Debug, Serialize)]
pub struct StrokeStyle {
    /// Line width in user units.
    pub width: f32,
    /// PDF line cap: 0 butt, 1 round, 2 projecting square.
    pub cap: u8,
    /// PDF line join: 0 miter, 1 round, 2 bevel.
    pub join: u8,
    pub miter_limit: f32,
    pub dash: Vec<f32>,
    pub dash_phase: f32,
    pub color: Color,
}

impl StrokeStyle {
    /// The same stroke in coordinates `factor` times as large.
    fn scaled(&self, factor: f64) -> StrokeStyle {
        let scale = |v: f32| (v as f64 * factor) as f32;
        StrokeStyle {
            width: scale(self.width),
            dash: self.dash.iter().copied().map(scale).collect(),
            dash_phase: scale(self.dash_phase),
            ..self.clone()
        }
    }
}

/// How glyphs are painted under a PDF text rendering mode other than plain filling. A
/// glyph with neither fill nor stroke is invisible but still carries its text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct GlyphPaint {
    pub fill: bool,
    pub stroke: Option<StrokeStyle>,
}

impl GlyphPaint {
    /// The stroke in the glyph-space units of `font`. A font matrix that is not a
    /// uniform scale distorts the pen slightly, as the stroke has one width.
    pub fn stroke_in(&self, font: &crate::FontInstance) -> Option<StrokeStyle> {
        let [a, b, c, d] = font.matrix;
        let scale = (a * d - b * c).abs().sqrt();
        self.stroke.as_ref().map(|stroke| stroke.scaled(SP_PER_BP / scale.max(1e-12)))
    }
}

impl PartialEq for StrokeStyle {
    fn eq(&self, other: &Self) -> bool {
        self.width.to_bits() == other.width.to_bits()
            && self.cap == other.cap
            && self.join == other.join
            && self.miter_limit.to_bits() == other.miter_limit.to_bits()
            && self.dash.iter().map(|v| v.to_bits()).eq(other.dash.iter().map(|v| v.to_bits()))
            && self.dash_phase.to_bits() == other.dash_phase.to_bits()
            && self.color == other.color
    }
}

impl Eq for StrokeStyle {}

impl Hash for StrokeStyle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.width.to_bits().hash(state);
        (self.cap, self.join).hash(state);
        self.miter_limit.to_bits().hash(state);
        for v in &self.dash {
            v.to_bits().hash(state);
        }
        self.dash_phase.to_bits().hash(state);
        self.color.hash(state);
    }
}

/// A path in user units with how it is painted. A shape with neither fill nor stroke
/// only serves as a clip outline.
#[derive(Clone, Debug, Serialize)]
pub struct Shape {
    pub commands: Vec<PathCommand>,
    pub fill: Option<FillRule>,
    pub stroke: Option<StrokeStyle>,
    /// Paints the fill with a shading instead of the item's colour.
    pub gradient: Option<crate::shading::Gradient>,
    /// The same for a pattern.
    pub pattern: Option<PatternIndex>,
}

fn command_bits(c: &PathCommand) -> (u8, [u32; 6]) {
    match *c {
        PathCommand::MoveTo(x, y) => (0, [x.to_bits(), y.to_bits(), 0, 0, 0, 0]),
        PathCommand::LineTo(x, y) => (1, [x.to_bits(), y.to_bits(), 0, 0, 0, 0]),
        PathCommand::CurveTo(a, b, c, d, e, f) => (2, [a, b, c, d, e, f].map(f32::to_bits)),
        PathCommand::Close => (3, [0; 6]),
    }
}

impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        self.fill == other.fill
            && self.stroke == other.stroke
            && self.gradient == other.gradient
            && self.pattern == other.pattern
            && self.commands.iter().map(command_bits).eq(other.commands.iter().map(command_bits))
    }
}

impl Eq for Shape {}

impl Hash for Shape {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.fill.hash(state);
        self.stroke.hash(state);
        self.gradient.hash(state);
        self.pattern.hash(state);
        self.commands.len().hash(state);
        for c in &self.commands {
            command_bits(c).hash(state);
        }
    }
}

impl Shape {
    /// SVG path data in user units, y up as stored.
    pub fn to_svg_path(&self) -> String {
        crate::Outline { commands: self.commands.clone(), advance: 0.0 }.to_svg_path_precise()
    }
}

/// A clip outline, positioned like a path item, intersected with its parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Clip {
    pub parent: ClipIndex,
    pub shape: ShapeIndex,
    pub rule: FillRule,
    pub x: Sp,
    pub y: Sp,
    pub transform: TransformIndex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Pdf,
    Jbig2,
}

/// An external image, drawn into an item's local rectangle.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ImageRef {
    /// Absolute path of the file.
    pub path: String,
    pub format: ImageFormat,
    /// Which part of a PDF file this is.
    pub part: Option<PdfPart>,
}

/// A rectangle of a page of a PDF file as a viewer shows it, turned by the page's
/// `/Rotate`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct PdfPart {
    /// Counted from 1.
    pub page: u32,
    /// The distances from the left and top edges of the page's `/MediaBox`.
    pub left: Sp,
    pub top: Sp,
    pub width: Sp,
    pub height: Sp,
}

/// A reusable group of items, such as a pdfTeX form XObject, whose local origin is
/// its top-left corner. Its items index the same page tables as the page's own.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Group {
    pub width: Sp,
    pub height: Sp,
    pub items: Vec<Item>,
    /// As in [`Page::transparency_group`].
    pub transparency_group: bool,
}

impl Group {
    fn of(form: &Page, items: Vec<Item>) -> Group {
        Group { width: form.width, height: form.height, items, transparency_group: form.transparency_group }
    }
}

/// Whether the entries of a form's dictionary make it a transparency group.
pub fn is_transparency_group(entries: &[u8]) -> bool {
    let kind = Object::dictionary(entries).get(b"Group").and_then(|group| group.get(b"S")).cloned();
    matches!(kind, Some(Object::Name(name)) if name == b"Transparency")
}

impl Page {
    pub fn transform(&self, index: TransformIndex) -> Linear {
        match index.0 {
            0 => Linear::IDENTITY,
            i => self.transforms.get(i as usize - 1).copied().unwrap_or(Linear::IDENTITY),
        }
    }

    pub fn intern_transform(&mut self, l: Linear) -> TransformIndex {
        if l.is_identity() {
            return TransformIndex::IDENTITY;
        }
        if let Some(i) = self.transforms.iter().position(|t| *t == l) {
            return TransformIndex(i as u16 + 1);
        }
        if self.transforms.len() >= u16::MAX as usize - 1 {
            return TransformIndex::IDENTITY;
        }
        self.transforms.push(l);
        TransformIndex(self.transforms.len() as u16)
    }

    pub fn clip(&self, index: ClipIndex) -> Option<&Clip> {
        index.0.checked_sub(1).and_then(|i| self.clips.get(i as usize))
    }

    pub fn push_clip(&mut self, clip: Clip) -> ClipIndex {
        if self.clips.len() >= u16::MAX as usize - 1 {
            return clip.parent;
        }
        self.clips.push(clip);
        ClipIndex(self.clips.len() as u16)
    }

    /// How a glyph with this index is painted; `None` fills it.
    pub fn glyph_paint(&self, index: GlyphPaintIndex) -> Option<&GlyphPaint> {
        index.0.checked_sub(1).and_then(|i| self.glyph_paints.get(i as usize))
    }

    pub fn intern_glyph_paint(&mut self, paint: GlyphPaint) -> GlyphPaintIndex {
        if let Some(i) = self.glyph_paints.iter().position(|p| *p == paint) {
            return GlyphPaintIndex(i as u16 + 1);
        }
        if self.glyph_paints.len() >= u16::MAX as usize - 1 {
            return GlyphPaintIndex::FILL;
        }
        self.glyph_paints.push(paint);
        GlyphPaintIndex(self.glyph_paints.len() as u16)
    }

    pub fn push_shape(&mut self, shape: Shape) -> ShapeIndex {
        self.shapes.push(shape);
        ShapeIndex(self.shapes.len() as u32 - 1)
    }

    pub fn intern_image(&mut self, image: ImageRef) -> ImageIndex {
        if let Some(i) = self.images.iter().position(|m| *m == image) {
            return ImageIndex(i as u32);
        }
        self.images.push(image);
        ImageIndex(self.images.len() as u32 - 1)
    }

    /// Copies `form`'s items, with everything they reference, into this page as a group.
    pub fn import_group(&mut self, form: &Page) -> GroupIndex {
        let patterns = self.patterns.len() as u32;
        self.patterns.extend_from_slice(&form.patterns);
        let mut map = ImportMap { states: self.import_states(form), patterns, ..ImportMap::default() };
        let items = form.items.iter().map(|item| self.import_item(form, item, &mut map)).collect();
        self.groups.push(Group::of(form, items));
        self.unsupported.extend_from_slice(&form.unsupported);
        GroupIndex(self.groups.len() as u32 - 1)
    }

    fn import_item(&mut self, from: &Page, item: &Item, map: &mut ImportMap) -> Item {
        let mut out = *item;
        out.color = self.intern_color(from.color(item.color));
        out.transform = self.intern_transform(from.transform(item.transform));
        out.clip = self.import_clip(from, item.clip, map);
        out.paint = match from.glyph_paint(item.paint) {
            Some(paint) => self.intern_glyph_paint(paint.clone()),
            None => GlyphPaintIndex::FILL,
        };
        out.state = item.state.moved(map.states);
        out.kind = match item.kind {
            ItemKind::Path { shape, x, y } => ItemKind::Path { shape: self.import_shape(from, shape, map), x, y },
            ItemKind::Image { image, x, y, width, height } => {
                ItemKind::Image { image: self.intern_image(from.images[image.0 as usize].clone()), x, y, width, height }
            }
            ItemKind::Group { group, x, y } => {
                let g = &from.groups[group.0 as usize];
                let items = g.items.iter().map(|i| self.import_item(from, i, map)).collect();
                self.groups.push(Group { items, ..*g });
                ItemKind::Group { group: GroupIndex(self.groups.len() as u32 - 1), x, y }
            }
            other => other,
        };
        out
    }

    fn import_shape(&mut self, from: &Page, shape: ShapeIndex, map: &mut ImportMap) -> ShapeIndex {
        if let Some(&s) = map.shapes.get(&shape.0) {
            return s;
        }
        let mut imported = from.shapes[shape.0 as usize].clone();
        if let Some(pattern) = &mut imported.pattern {
            pattern.0 += map.patterns;
        }
        let s = self.push_shape(imported);
        map.shapes.insert(shape.0, s);
        s
    }

    fn import_clip(&mut self, from: &Page, clip: ClipIndex, map: &mut ImportMap) -> ClipIndex {
        if clip == ClipIndex::NONE {
            return clip;
        }
        if let Some(&c) = map.clips.get(&clip.0) {
            return c;
        }
        let Some(&c) = from.clip(clip) else { return ClipIndex::NONE };
        let imported = Clip {
            parent: self.import_clip(from, c.parent, map),
            shape: self.import_shape(from, c.shape, map),
            transform: self.intern_transform(from.transform(c.transform)),
            ..c
        };
        let index = self.push_clip(imported);
        map.clips.insert(clip.0, index);
        index
    }
}

#[derive(Default)]
struct ImportMap {
    shapes: HashMap<u32, ShapeIndex>,
    clips: HashMap<u16, ClipIndex>,
    /// By how much the indices of states and patterns are higher.
    states: u32,
    patterns: u32,
}

/// One clip outline that applies to a drawn item, in page coordinates.
#[derive(Clone, Copy, Debug)]
pub struct DrawnClip<'p> {
    pub matrix: Affine,
    pub shape: &'p Shape,
    pub rule: FillRule,
}

#[derive(Clone, Copy, Debug)]
pub enum DrawnKind<'p> {
    Glyph {
        font: crate::FontId,
        glyph: crate::GlyphId,
        /// `None` fills the glyph.
        paint: Option<&'p GlyphPaint>,
    },
    /// A filled `width` × `height` rectangle at the local origin.
    Rule {
        width: Sp,
        height: Sp,
    },
    Placeholder {
        width: Sp,
        height: Sp,
    },
    /// A shape in user units, which the matrix maps into page sp, and the pattern that
    /// fills it.
    Shape(&'p Shape, Option<DrawnPattern<'p>>),
    Image {
        image: &'p ImageRef,
        width: Sp,
        height: Sp,
    },
    /// What follows up to the matching [`DrawnKind::GroupEnd`] is put together on its own
    /// and then drawn with the fill opacity.
    GroupStart(Option<DrawnMask<'p>>),
    GroupEnd,
}

/// An item with everything resolved: how its local coordinates map to page sp, its
/// fill colour and the clips that apply, outermost first.
#[derive(Clone, Debug)]
pub struct Drawn<'p> {
    pub kind: DrawnKind<'p>,
    pub matrix: Affine,
    pub color: Color,
    pub fill_opacity: Opacity,
    pub stroke_opacity: Opacity,
    pub clips: Vec<DrawnClip<'p>>,
}

impl Page {
    /// Maps this page to where it is drawn if `matrix` maps its user space to that of a page
    /// or group of this `height`, which `outer` maps there.
    pub(crate) fn placed(&self, matrix: &Matrix, outer: &Affine, height: Sp) -> Affine {
        let units = 1.0 / SP_PER_BP;
        let to_user = Affine([units, 0.0, 0.0, -units, 0.0, self.height as f64 * units]);
        let from_user = outer.then(&Affine::translate(0.0, height as f64)).from_user();
        from_user.then(&Affine(matrix.0)).then(&to_user)
    }

    /// Every item of the page in painting order, with groups expanded.
    pub fn drawn(&self) -> Vec<Drawn<'_>> {
        let mut out = Vec::with_capacity(self.items.len());
        self.draw_items(&self.items, &Outside::page(self), &mut out, 0);
        out
    }

    /// Calls `visit` with all that the page draws, with groups expanded, and all that its
    /// patterns and masks draw.
    pub fn visit_drawn(&self, visit: &mut dyn FnMut(&Drawn)) {
        for drawn in self.drawn() {
            match drawn.kind {
                DrawnKind::Shape(_, Some(pattern)) => pattern.tile.visit_drawn(visit),
                DrawnKind::GroupStart(Some(mask)) => mask.page.visit_drawn(visit),
                _ => {}
            }
            visit(&drawn);
        }
    }

    /// What one item of the page draws, with groups expanded.
    pub fn drawn_item<'p>(&'p self, item: &'p Item) -> Vec<Drawn<'p>> {
        let mut out = Vec::new();
        self.draw_items(std::slice::from_ref(item), &Outside::page(self), &mut out, 0);
        out
    }

    fn clip_chain<'p>(&'p self, outer: &Affine, mut clip: ClipIndex, into: &mut Vec<DrawnClip<'p>>) {
        let start = into.len();
        while let Some(c) = self.clip(clip) {
            let place = Affine::translate(c.x as f64, c.y as f64).then(&Affine::linear(self.transform(c.transform)));
            into.push(DrawnClip {
                matrix: outer.then(&place).from_user(),
                shape: &self.shapes[c.shape.0 as usize],
                rule: c.rule,
            });
            clip = c.parent;
        }
        into[start..].reverse();
    }

    fn draw_items<'p>(&'p self, items: &'p [Item], outside: &Outside<'p>, out: &mut Vec<Drawn<'p>>, depth: usize) {
        let outer = &outside.matrix;
        for item in items {
            let mut clips = outside.clips.clone();
            self.clip_chain(outer, item.clip, &mut clips);
            let parameters = self.parameters(item.state).after(outside.parameters);
            if parameters.hidden {
                continue;
            }
            let (x, y) = crate::runs::item_origin(&item.kind);
            let mut place = outer
                .then(&Affine::translate(x as f64, y as f64))
                .then(&Affine::linear(self.transform(item.transform)));
            let drawn = |kind, matrix, clips| Drawn {
                kind,
                matrix,
                color: self.color(item.color),
                fill_opacity: parameters.fill_opacity.unwrap_or(Opacity::OPAQUE),
                stroke_opacity: parameters.stroke_opacity.unwrap_or(Opacity::OPAQUE),
                clips,
            };
            let mask = match self.parameters(item.state).mask {
                Some(index) => self.mask(index).map(|mask| mask.drawn(outer, outside.height)),
                None => outside.mask,
            };
            let start = |fill_opacity| Drawn {
                fill_opacity,
                ..drawn(DrawnKind::GroupStart(mask), Affine::IDENTITY, Vec::new())
            };
            let end = drawn(DrawnKind::GroupEnd, Affine::IDENTITY, Vec::new());
            let kind = match item.kind {
                ItemKind::Glyph { font, glyph, .. } => {
                    DrawnKind::Glyph { font, glyph, paint: self.glyph_paint(item.paint) }
                }
                ItemKind::Rule { width, height, .. } => DrawnKind::Rule { width, height },
                ItemKind::Placeholder { width, height, .. } => DrawnKind::Placeholder { width, height },
                ItemKind::Path { shape, .. } => {
                    let shape = &self.shapes[shape.0 as usize];
                    place = place.from_user();
                    DrawnKind::Shape(shape, self.drawn_pattern(shape, &place, outer, outside.height))
                }
                ItemKind::Image { image, width, height, .. } => {
                    DrawnKind::Image { image: &self.images[image.0 as usize], width, height }
                }
                ItemKind::Group { group, .. } => {
                    if depth < 32
                        && let Some(g) = self.groups.get(group.0 as usize)
                    {
                        let opacity = parameters.fill_opacity.unwrap_or(Opacity::OPAQUE);
                        let mut inside = Outside { matrix: place, height: g.height, clips, parameters, mask };
                        let put_together = g.transparency_group && (opacity != Opacity::OPAQUE || mask.is_some());
                        if put_together {
                            out.push(start(opacity));
                            (inside.parameters, inside.mask) = (Parameters::default(), None);
                        }
                        self.draw_items(&g.items, &inside, out, depth + 1);
                        if put_together {
                            out.push(end);
                        }
                    }
                    continue;
                }
            };
            let item = drawn(kind, place, clips);
            match mask {
                Some(_) => out.extend([start(Opacity::OPAQUE), item, end]),
                None => out.push(item),
            }
        }
    }
}

/// What holds around the items of a page or group.
struct Outside<'p> {
    matrix: Affine,
    /// The height of the page or group.
    height: Sp,
    clips: Vec<DrawnClip<'p>>,
    parameters: Parameters,
    mask: Option<DrawnMask<'p>>,
}

impl Outside<'_> {
    fn page(page: &Page) -> Outside<'static> {
        let (matrix, parameters) = (Affine::IDENTITY, Parameters::default());
        Outside { matrix, height: page.height, clips: Vec::new(), parameters, mask: None }
    }
}

/// Hashes what an item looks like, with positions relative to `origin` and every
/// table reference resolved, so equal content hashes equal on any page.
pub fn hash_item<H: Hasher>(page: &Page, item: &Item, origin: (Sp, Sp), state: &mut H) {
    let (ox, oy) = origin;
    page.color(item.color).hash(state);
    page.transform(item.transform).hash(state);
    let parameters = page.parameters(item.state);
    Parameters { mask: None, ..parameters }.hash(state);
    if let Some(index) = parameters.mask {
        page.mask(index).map(|mask| (mask, origin, page.height)).hash(state);
    }
    hash_clip(page, item.clip, origin, state);
    match item.kind {
        ItemKind::Glyph { font, glyph, x, y } => {
            (0u8, font, glyph, x - ox, y - oy, page.glyph_paint(item.paint)).hash(state)
        }
        ItemKind::Rule { x, y, width, height } => (1u8, x - ox, y - oy, width, height).hash(state),
        ItemKind::Placeholder { x, y, width, height } => (2u8, x - ox, y - oy, width, height).hash(state),
        ItemKind::Path { shape, x, y } => {
            (3u8, x - ox, y - oy).hash(state);
            page.shapes[shape.0 as usize].hash(state);
            page.hash_pattern(&page.shapes[shape.0 as usize], origin, state);
        }
        ItemKind::Image { image, x, y, width, height } => {
            (4u8, x - ox, y - oy, width, height).hash(state);
            page.images[image.0 as usize].hash(state);
        }
        ItemKind::Group { group, x, y } => {
            (5u8, x - ox, y - oy).hash(state);
            let g = &page.groups[group.0 as usize];
            (g.width, g.height, g.items.len(), g.transparency_group).hash(state);
            for inner in &g.items {
                hash_item(page, inner, (0, 0), state);
            }
        }
    }
}

fn hash_clip<H: Hasher>(page: &Page, mut clip: ClipIndex, (ox, oy): (Sp, Sp), state: &mut H) {
    while let Some(c) = page.clip(clip) {
        (c.x - ox, c.y - oy, c.rule).hash(state);
        page.transform(c.transform).hash(state);
        page.shapes[c.shape.0 as usize].hash(state);
        clip = c.parent;
    }
    0xC1u8.hash(state);
}

/// A PDF transformation matrix `[a b c d e f]`: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Matrix(pub [f64; 6]);

impl PartialEq for Matrix {
    fn eq(&self, other: &Self) -> bool {
        self.0.map(f64::to_bits) == other.0.map(f64::to_bits)
    }
}

impl Eq for Matrix {}

impl Hash for Matrix {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.map(f64::to_bits).hash(state);
    }
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn translate(x: f64, y: f64) -> Matrix {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y])
    }

    /// `m` applied first, then `self`, as the PDF `cm` operator composes.
    pub fn pre(&self, m: &Matrix) -> Matrix {
        let [a, b, c, d, e, f] = m.0;
        let [a2, b2, c2, d2, e2, f2] = self.0;
        Matrix([
            a * a2 + b * c2,
            a * b2 + b * d2,
            c * a2 + d * c2,
            c * b2 + d * d2,
            e * a2 + f * c2 + e2,
            e * b2 + f * d2 + f2,
        ])
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    Other,
}

#[derive(Clone, Debug)]
struct GState {
    ctm: Matrix,
    fill: Color,
    stroke: Color,
    /// Fills areas instead of the colour.
    fill_pattern: Option<PatternIndex>,
    fill_space: ColorSpace,
    stroke_space: ColorSpace,
    line_width: f32,
    cap: u8,
    join: u8,
    miter_limit: f32,
    dash: Vec<f32>,
    dash_phase: f32,
    /// The operand of `Tr`, from 0 to 7.
    text_mode: u8,
    clip: ClipIndex,
    /// What `gs` has set.
    parameters: StateIndex,
}

#[derive(Clone, Debug, PartialEq)]
enum Operand {
    Number(f64),
    Name(Vec<u8>),
    String,
    ArrayStart,
    ArrayEnd,
    Dict,
}

/// Paints PDF content into a page. Device space is the page in sp with y up from its
/// bottom edge; the matrix given to [`Canvas::new`] maps user units into it.
pub struct Canvas {
    height: Sp,
    state: GState,
    stack: Vec<GState>,
    path: Vec<PathCommand>,
    current: Option<(f32, f32)>,
    subpath_start: (f32, f32),
    pending_clip: Option<FillRule>,
    in_text: bool,
    text_matrix: Matrix,
    text_line: Matrix,
    text_size: f64,
    leading: f64,
    resources: Object,
    /// The marked content around what is drawn now, with the layer that it belongs to.
    marked: Vec<Option<Place>>,
    /// The states that `gs` led to, by the state before, the name and the matrix in force.
    states: HashMap<(StateIndex, Vec<u8>, Matrix), StateIndex>,
    unsupported: std::collections::BTreeMap<String, usize>,
}

/// A user unit is a big point; this maps big points to device sp.
pub fn user_to_device() -> Matrix {
    Matrix([SP_PER_BP, 0.0, 0.0, SP_PER_BP, 0.0, 0.0])
}

impl Canvas {
    pub fn new(height: Sp, ctm: Matrix) -> Canvas {
        Canvas {
            height,
            state: GState {
                ctm,
                fill: Color::BLACK,
                stroke: Color::BLACK,
                fill_pattern: None,
                fill_space: ColorSpace::Gray,
                stroke_space: ColorSpace::Gray,
                line_width: 1.0,
                cap: 0,
                join: 0,
                miter_limit: 10.0,
                dash: Vec::new(),
                dash_phase: 0.0,
                text_mode: 0,
                clip: ClipIndex::NONE,
                parameters: StateIndex::INITIAL,
            },
            stack: Vec::new(),
            path: Vec::new(),
            current: None,
            subpath_start: (0.0, 0.0),
            pending_clip: None,
            in_text: false,
            text_matrix: Matrix::IDENTITY,
            text_line: Matrix::IDENTITY,
            text_size: 0.0,
            leading: 0.0,
            resources: Object::Other,
            marked: Vec::new(),
            states: HashMap::new(),
            unsupported: Default::default(),
        }
    }

    /// Operators the canvas met but cannot draw, with how often.
    pub fn unsupported(&self) -> &std::collections::BTreeMap<String, usize> {
        &self.unsupported
    }

    /// Makes the entries of a PDF resource dictionary available to its operators.
    pub fn set_resources(&mut self, entries: &[u8]) {
        self.resources = Object::dictionary(entries);
        self.states.clear();
    }

    /// Begins what belongs to a form or an image with these entries in its dictionary, which
    /// may put it on a layer.
    pub fn begin_xobject(&mut self, entries: &[u8]) {
        self.marked.push(Place::of(&Object::dictionary(entries), b"OC"));
    }

    pub fn end_xobject(&mut self) {
        self.marked.pop();
    }

    /// Prepares for the content of a pattern's tile.
    pub(crate) fn begin_tile(&mut self, color: Color, resources: Option<&Object>) {
        (self.state.fill, self.state.stroke) = (color, color);
        self.resources = resources.cloned().unwrap_or(Object::Other);
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn ctm(&self) -> Matrix {
        self.state.ctm
    }

    pub fn save(&mut self) {
        self.stack.push(self.state.clone());
    }

    pub fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
        } else {
            self.note("Q without a matching q");
        }
    }

    /// Applies `m` as the `cm` operator does.
    pub fn concat(&mut self, m: Matrix) {
        self.state.ctm = self.state.ctm.pre(&m);
    }

    /// Moves the user origin by an amount in sp.
    pub fn translate_sp(&mut self, x: Sp, y: Sp) {
        self.concat(Matrix::translate(x as f64 / SP_PER_BP, y as f64 / SP_PER_BP));
    }

    /// Notes that something is not drawn.
    pub fn note(&mut self, what: &str) {
        *self.unsupported.entry(what.to_string()).or_default() += 1;
    }

    fn page_point(&self, ux: f64, uy: f64) -> (Sp, Sp) {
        let (x, y) = self.state.ctm.apply(ux, uy);
        (x.round() as Sp, self.height - y.round() as Sp)
    }

    fn page_linear(&self) -> Linear {
        let [a, b, c, d, _, _] = self.state.ctm.0;
        let s = SP_PER_BP;
        Linear([a / s, -b / s, -c / s, d / s])
    }

    fn sp_to_user(v: Sp) -> f64 {
        v as f64 / SP_PER_BP
    }

    /// The state of an item that is drawn now.
    fn item_state(&self, page: &mut Page) -> StateIndex {
        self.marked.iter().flatten().fold(self.state.parameters, |state, layer| page.on_layer(state, layer))
    }

    fn push(&mut self, page: &mut Page, kind: ItemKind, color: Color) {
        if self.state.fill_pattern.is_some() && matches!(kind, ItemKind::Glyph { .. } | ItemKind::Rule { .. }) {
            self.note("pattern as the colour of text and rules");
        }
        let item = Item {
            kind,
            color: page.intern_color(color),
            span: None,
            transform: page.intern_transform(self.page_linear()),
            clip: self.state.clip,
            paint: GlyphPaintIndex::FILL,
            state: self.item_state(page),
        };
        page.items.push(item);
    }

    fn stroke_style(&self) -> StrokeStyle {
        StrokeStyle {
            width: self.state.line_width,
            cap: self.state.cap,
            join: self.state.join,
            miter_limit: self.state.miter_limit,
            dash: self.state.dash.clone(),
            dash_phase: self.state.dash_phase,
            color: self.state.stroke,
        }
    }

    /// A glyph whose origin is at `(x, y)` sp in user space (y up).
    pub fn glyph(&mut self, page: &mut Page, font: crate::FontId, glyph: crate::GlyphId, x: Sp, y: Sp) {
        let (px, py) = self.page_point(Self::sp_to_user(x), Self::sp_to_user(y));
        self.push(page, ItemKind::Glyph { font, glyph, x: px, y: py }, self.state.fill);
        let mode = self.state.text_mode & 3;
        if mode != 0 {
            let stroke = matches!(mode, 1 | 2).then(|| self.stroke_style());
            let paint = page.intern_glyph_paint(GlyphPaint { fill: mode == 2, stroke });
            page.items.last_mut().expect("the glyph just pushed").paint = paint;
        }
    }

    /// Items placed relative to a glyph origin at `(x, y)` sp in user space, such as
    /// the expansion of a virtual font character.
    pub fn place(&mut self, page: &mut Page, items: &[Item], x: Sp, y: Sp) {
        for item in items {
            let (dx, dy) = crate::runs::item_origin(&item.kind);
            let (ux, uy) = (x + dx, y - dy);
            match item.kind {
                ItemKind::Glyph { font, glyph, .. } => self.glyph(page, font, glyph, ux, uy),
                ItemKind::Rule { width, height, .. } => self.rule(page, ux, uy - height, width, height, false),
                ItemKind::Placeholder { width, height, .. } => self.placeholder(page, ux, uy - height, width, height),
                _ => {}
            }
        }
    }

    /// A filled rectangle with its bottom-left corner at `(x, y)` sp in user space.
    /// pdfTeX strokes rules thinner than a big point, so they take the stroke colour.
    pub fn rule(&mut self, page: &mut Page, x: Sp, y: Sp, width: Sp, height: Sp, stroked: bool) {
        let (px, py) = self.page_point(Self::sp_to_user(x), Self::sp_to_user(y + height));
        let color = if stroked { self.state.stroke } else { self.state.fill };
        self.push(page, ItemKind::Rule { x: px, y: py, width, height }, color);
        if stroked {
            let last = page.items.len() - 1;
            page.items[last].state = page.stroke_for_fill(page.items[last].state);
        }
    }

    pub fn placeholder(&mut self, page: &mut Page, x: Sp, y: Sp, width: Sp, height: Sp) {
        let (px, py) = self.page_point(Self::sp_to_user(x), Self::sp_to_user(y + height));
        self.push(page, ItemKind::Placeholder { x: px, y: py, width, height }, self.state.fill);
    }

    /// An image filling the rectangle with bottom-left corner `(x, y)` sp in user space.
    pub fn image(&mut self, page: &mut Page, image: ImageRef, x: Sp, y: Sp, width: Sp, height: Sp) {
        let (px, py) = self.page_point(Self::sp_to_user(x), Self::sp_to_user(y + height));
        let image = page.intern_image(image);
        self.push(page, ItemKind::Image { image, x: px, y: py, width, height }, Color::BLACK);
    }

    /// A group whose bottom-left corner is at `(x, y)` sp in user space.
    pub fn group(&mut self, page: &mut Page, group: GroupIndex, x: Sp, y: Sp) {
        let height = page.groups[group.0 as usize].height;
        let (px, py) = self.page_point(Self::sp_to_user(x), Self::sp_to_user(y + height));
        self.push(page, ItemKind::Group { group, x: px, y: py }, Color::BLACK);
    }

    /// Leaves out what is drawn from here on outside the rectangle with bottom-left corner
    /// `(x, y)` sp in user space.
    pub fn clip_to(&mut self, page: &mut Page, x: Sp, y: Sp, width: Sp, height: Sp) {
        self.clip(page, [x, y, width, height].map(|v| Self::sp_to_user(v) as f32));
    }

    /// The same for a rectangle in user units.
    pub(crate) fn clip(&mut self, page: &mut Page, [x, y, width, height]: [f32; 4]) {
        self.rectangle(x, y, width, height);
        self.pending_clip = Some(FillRule::NonZero);
        self.paint(page, None, false);
    }

    /// Runs a PDF content stream fragment, such as the text of a `\pdfliteral`.
    pub fn run(&mut self, page: &mut Page, content: &[u8]) {
        let mut operands: Vec<Operand> = Vec::new();
        let mut lexer = Lexer { data: content, pos: 0 };
        while let Some(token) = lexer.next() {
            match token {
                Token::Operand(o) => operands.push(o),
                Token::Operator(op) => {
                    if op == b"BI" {
                        lexer.skip_inline_image();
                        self.note("inline image (BI)");
                    } else {
                        self.operator(page, op, &operands);
                    }
                    operands.clear();
                }
            }
        }
    }

    fn numbers(operands: &[Operand]) -> Vec<f64> {
        operands
            .iter()
            .filter_map(|o| match o {
                Operand::Number(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    fn color_from(space: ColorSpace, n: &[f64]) -> Option<Color> {
        let f = |i: usize| n.get(i).copied().unwrap_or(0.0) as f32;
        match space {
            ColorSpace::Gray if !n.is_empty() => Some(Color::Gray(f(0))),
            ColorSpace::Rgb if n.len() >= 3 => Some(Color::Rgb(f(0), f(1), f(2))),
            ColorSpace::Cmyk if n.len() >= 4 => Some(Color::Cmyk(f(0), f(1), f(2), f(3))),
            _ => None,
        }
    }

    fn space_named(name: &[u8]) -> (ColorSpace, Color) {
        match name {
            b"DeviceGray" | b"G" | b"CalGray" => (ColorSpace::Gray, Color::Gray(0.0)),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => (ColorSpace::Rgb, Color::Rgb(0.0, 0.0, 0.0)),
            b"DeviceCMYK" | b"CMYK" => (ColorSpace::Cmyk, Color::Cmyk(0.0, 0.0, 0.0, 1.0)),
            _ => (ColorSpace::Other, Color::BLACK),
        }
    }

    fn move_to(&mut self, x: f32, y: f32) {
        self.path.push(PathCommand::MoveTo(x, y));
        self.current = Some((x, y));
        self.subpath_start = (x, y);
    }

    fn operator(&mut self, page: &mut Page, op: &[u8], operands: &[Operand]) {
        let n = Self::numbers(operands);
        let num = |i: usize| n.get(i).copied().unwrap_or(0.0);
        if self.in_text {
            self.text_operator(page, op, operands, &n);
            return;
        }
        if matches!(op, b"g" | b"rg" | b"k" | b"cs" | b"sc" | b"scn") {
            self.state.fill_pattern = None;
        }
        match op {
            b"q" => self.save(),
            b"Q" => self.restore(),
            b"cm" if n.len() >= 6 => self.concat(Matrix([num(0), num(1), num(2), num(3), num(4), num(5)])),
            b"w" => self.state.line_width = num(0) as f32,
            b"J" => self.state.cap = num(0).clamp(0.0, 2.0) as u8,
            b"j" => self.state.join = num(0).clamp(0.0, 2.0) as u8,
            b"M" => self.state.miter_limit = num(0) as f32,
            b"d" => {
                self.state.dash = n.iter().take(n.len().saturating_sub(1)).map(|&v| v as f32).collect();
                self.state.dash_phase = n.last().copied().unwrap_or(0.0) as f32;
                if self.state.dash.iter().all(|&v| v == 0.0) {
                    self.state.dash.clear();
                }
            }
            b"ri" | b"i" => {}
            b"Tr" => {
                self.state.text_mode = num(0).clamp(0.0, 7.0) as u8;
                if self.state.text_mode >= 4 {
                    self.note("text as a clipping path (Tr 4 to 7)");
                }
            }
            b"gs" => self.set_parameters(page, operands),
            b"m" => self.move_to(num(0) as f32, num(1) as f32),
            b"l" => {
                if self.current.is_none() {
                    self.move_to(num(0) as f32, num(1) as f32);
                } else {
                    self.path.push(PathCommand::LineTo(num(0) as f32, num(1) as f32));
                    self.current = Some((num(0) as f32, num(1) as f32));
                }
            }
            b"c" | b"v" | b"y" => {
                let (cx, cy) = self.current.unwrap_or((0.0, 0.0));
                let v: Vec<f32> = n.iter().map(|&v| v as f32).collect();
                let get = |i: usize| v.get(i).copied().unwrap_or(0.0);
                let (x1, y1, x2, y2, x3, y3) = match op {
                    b"c" => (get(0), get(1), get(2), get(3), get(4), get(5)),
                    b"v" => (cx, cy, get(0), get(1), get(2), get(3)),
                    _ => (get(0), get(1), get(2), get(3), get(2), get(3)),
                };
                if self.current.is_none() {
                    self.move_to(cx, cy);
                }
                self.path.push(PathCommand::CurveTo(x1, y1, x2, y2, x3, y3));
                self.current = Some((x3, y3));
            }
            b"h" => self.close_subpath(),
            b"re" => {
                let [x, y, width, height] = [0, 1, 2, 3].map(|i| num(i) as f32);
                self.rectangle(x, y, width, height);
            }
            b"S" => self.paint(page, None, true),
            b"s" => {
                self.close_subpath();
                self.paint(page, None, true);
            }
            b"f" | b"F" => self.paint(page, Some(FillRule::NonZero), false),
            b"f*" => self.paint(page, Some(FillRule::EvenOdd), false),
            b"B" => self.paint(page, Some(FillRule::NonZero), true),
            b"B*" => self.paint(page, Some(FillRule::EvenOdd), true),
            b"b" => {
                self.close_subpath();
                self.paint(page, Some(FillRule::NonZero), true);
            }
            b"b*" => {
                self.close_subpath();
                self.paint(page, Some(FillRule::EvenOdd), true);
            }
            b"n" => self.paint(page, None, false),
            b"W" => self.pending_clip = Some(FillRule::NonZero),
            b"W*" => self.pending_clip = Some(FillRule::EvenOdd),
            b"g" => {
                self.state.fill_space = ColorSpace::Gray;
                self.state.fill = Color::Gray(num(0) as f32);
            }
            b"G" => {
                self.state.stroke_space = ColorSpace::Gray;
                self.state.stroke = Color::Gray(num(0) as f32);
            }
            b"rg" => {
                self.state.fill_space = ColorSpace::Rgb;
                self.state.fill = Color::Rgb(num(0) as f32, num(1) as f32, num(2) as f32);
            }
            b"RG" => {
                self.state.stroke_space = ColorSpace::Rgb;
                self.state.stroke = Color::Rgb(num(0) as f32, num(1) as f32, num(2) as f32);
            }
            b"k" => {
                self.state.fill_space = ColorSpace::Cmyk;
                self.state.fill = Color::Cmyk(num(0) as f32, num(1) as f32, num(2) as f32, num(3) as f32);
            }
            b"K" => {
                self.state.stroke_space = ColorSpace::Cmyk;
                self.state.stroke = Color::Cmyk(num(0) as f32, num(1) as f32, num(2) as f32, num(3) as f32);
            }
            b"cs" | b"CS" => {
                let name = operands.iter().rev().find_map(|o| match o {
                    Operand::Name(n) => Some(n.clone()),
                    _ => None,
                });
                let (space, initial) = Self::space_named(name.as_deref().unwrap_or(b""));
                if op == b"cs" {
                    self.state.fill_space = space;
                    self.state.fill = initial;
                } else {
                    self.state.stroke_space = space;
                    self.state.stroke = initial;
                }
            }
            b"sc" | b"scn" => match operands.last() {
                Some(Operand::Name(name)) => self.fill_with_pattern(page, name, &n),
                _ => match Self::color_from(self.state.fill_space, &n) {
                    Some(c) => self.state.fill = c,
                    None => self.note("colour in an unsupported colour space"),
                },
            },
            b"SCN" if matches!(operands.last(), Some(Operand::Name(_))) => {
                self.note("pattern as the colour of lines");
            }
            b"SC" | b"SCN" => match Self::color_from(self.state.stroke_space, &n) {
                Some(c) => self.state.stroke = c,
                None => self.note("colour in an unsupported colour space"),
            },
            b"BT" => {
                self.in_text = true;
                self.text_matrix = Matrix::IDENTITY;
                self.text_line = Matrix::IDENTITY;
            }
            b"Do" => self.note("XObject drawn by name (Do)"),
            b"sh" => self.shade(page, operands),
            b"BMC" | b"BDC" => self.marked.push(match operands {
                [Operand::Name(tag), Operand::Name(name)] if tag == b"OC" => {
                    self.resources.get(b"Properties").and_then(|layers| Place::of(layers, name))
                }
                _ => None,
            }),
            b"EMC" => _ = self.marked.pop(),
            b"MP" | b"DP" | b"BX" | b"EX" | b"d0" | b"d1" => {}
            other => {
                let name = String::from_utf8_lossy(other).into_owned();
                self.note(&format!("operator {name}"));
            }
        }
    }

    fn text_operator(&mut self, page: &mut Page, op: &[u8], operands: &[Operand], n: &[f64]) {
        let num = |i: usize| n.get(i).copied().unwrap_or(0.0);
        match op {
            b"ET" => self.in_text = false,
            b"Tf" => self.text_size = num(0),
            b"TL" => self.leading = num(0),
            b"Td" | b"TD" => {
                if op == b"TD" {
                    self.leading = -num(1);
                }
                self.text_line = self.text_line.pre(&Matrix::translate(num(0), num(1)));
                self.text_matrix = self.text_line;
            }
            b"Tm" if n.len() >= 6 => {
                self.text_line = Matrix([num(0), num(1), num(2), num(3), num(4), num(5)]);
                self.text_matrix = self.text_line;
            }
            b"T*" => {
                self.text_line = self.text_line.pre(&Matrix::translate(0.0, -self.leading));
                self.text_matrix = self.text_line;
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                if op != b"Tj" && op != b"TJ" {
                    self.text_line = self.text_line.pre(&Matrix::translate(0.0, -self.leading));
                    self.text_matrix = self.text_line;
                }
                let strings = operands.iter().filter(|o| **o == Operand::String).count().max(1);
                let size = self.text_size.abs().max(1.0);
                let (ux, uy) = self.text_matrix.apply(0.0, 0.0);
                let width = (size * 0.5 * strings as f64 * SP_PER_BP) as Sp;
                let height = (size * SP_PER_BP) as Sp;
                let saved = self.state.ctm;
                self.state.ctm = saved.pre(&Matrix::translate(ux, uy));
                self.placeholder(page, 0, 0, width, height);
                self.state.ctm = saved;
                self.note("text shown by a literal (BT ... ET)");
            }
            b"q" | b"Q" | b"cm" | b"w" | b"J" | b"j" | b"M" | b"d" | b"Tr" | b"g" | b"G" | b"rg" | b"RG" | b"k"
            | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN" | b"gs" | b"BMC" | b"BDC" | b"EMC" => {
                self.in_text = false;
                self.operator(page, op, operands);
                self.in_text = true;
            }
            _ => {}
        }
    }

    fn set_parameters(&mut self, page: &mut Page, operands: &[Operand]) {
        let Some(Operand::Name(name)) = operands.last() else { return };
        let before = self.state.parameters;
        let key = (before, name.clone(), self.state.ctm);
        let states = self.resources.get(b"ExtGState");
        let state = self.states.get(&key).copied().or_else(|| {
            let to_user = Matrix(self.state.ctm.0.map(|v| v / SP_PER_BP));
            page.state_after(before, states?, name, to_user)
        });
        match state {
            Some(state) => {
                self.states.insert(key, state);
                self.state.parameters = state;
            }
            None => self.note("graphics state not in the resources (gs)"),
        }
    }

    fn fill_with_pattern(&mut self, page: &mut Page, name: &[u8], color: &[f64]) {
        let space = match color.len() {
            1 => ColorSpace::Gray,
            3 => ColorSpace::Rgb,
            4 => ColorSpace::Cmyk,
            _ => ColorSpace::Other,
        };
        let color = Self::color_from(space, color).unwrap_or(Color::BLACK);
        match self.resources.get(b"Pattern").and_then(|patterns| Place::of(patterns, name)) {
            Some(place) => self.state.fill_pattern = Some(page.intern_pattern(place, color)),
            None => self.note("pattern not in the resources (scn)"),
        }
    }

    fn shade(&mut self, page: &mut Page, operands: &[Operand]) {
        let Some(Operand::Name(name)) = operands.last() else { return };
        let shading = self.resources.get(b"Shading").and_then(|shadings| shadings.get(name));
        let gradient = match shading.map(crate::shading::gradient) {
            Some(Ok(gradient)) => gradient,
            Some(Err(why)) => return self.note(why),
            None => return self.note("shading not in the resources (sh)"),
        };
        let commands = gradient.region();
        if commands.is_empty() {
            return;
        }
        let color = gradient.stops.first().map_or(Color::BLACK, |s| s.1);
        let (x, y) = self.page_point(0.0, 0.0);
        let shape = page.push_shape(Shape {
            commands,
            fill: Some(FillRule::NonZero),
            stroke: None,
            gradient: Some(gradient),
            pattern: None,
        });
        self.push(page, ItemKind::Path { shape, x, y }, color);
    }

    fn rectangle(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.move_to(x, y);
        self.path.push(PathCommand::LineTo(x + width, y));
        self.path.push(PathCommand::LineTo(x + width, y + height));
        self.path.push(PathCommand::LineTo(x, y + height));
        self.path.push(PathCommand::Close);
        self.current = Some((x, y));
    }

    fn close_subpath(&mut self) {
        if self.current.is_some() {
            self.path.push(PathCommand::Close);
            self.current = Some(self.subpath_start);
        }
    }

    fn paint(&mut self, page: &mut Page, fill: Option<FillRule>, stroke: bool) {
        let commands = std::mem::take(&mut self.path);
        self.current = None;
        let clip = self.pending_clip.take();
        if commands.is_empty() {
            return;
        }
        let (x, y) = self.page_point(0.0, 0.0);
        let transform = page.intern_transform(self.page_linear());
        if fill.is_some() || stroke {
            let stroke = stroke.then(|| self.stroke_style());
            let pattern = fill.and(self.state.fill_pattern);
            let shape = page.push_shape(Shape { commands: commands.clone(), fill, stroke, gradient: None, pattern });
            let color = page.intern_color(self.state.fill);
            let state = self.item_state(page);
            page.items.push(Item {
                kind: ItemKind::Path { shape, x, y },
                color,
                span: None,
                transform,
                clip: self.state.clip,
                paint: GlyphPaintIndex::FILL,
                state,
            });
        }
        if let Some(rule) = clip {
            let shape = page.push_shape(Shape { commands, fill: None, stroke: None, gradient: None, pattern: None });
            self.state.clip = page.push_clip(Clip { parent: self.state.clip, shape, rule, x, y, transform });
        }
    }
}

enum Token<'a> {
    Operand(Operand),
    Operator(&'a [u8]),
}

struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

fn is_delimiter(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if is_space(b) {
                self.pos += 1;
            } else if b == b'%' {
                while let Some(b) = self.peek() {
                    if b == b'\n' || b == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_space(b) || is_delimiter(b) {
                break;
            }
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    fn skip_string(&mut self) {
        let mut depth = 0;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'\\' => self.pos += 1,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    fn skip_dict(&mut self) {
        let mut depth = 0;
        while self.pos < self.data.len() {
            if self.data[self.pos..].starts_with(b"<<") {
                depth += 1;
                self.pos += 2;
            } else if self.data[self.pos..].starts_with(b">>") {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return;
                }
            } else if self.data[self.pos] == b'(' {
                self.skip_string();
            } else {
                self.pos += 1;
            }
        }
    }

    fn skip_inline_image(&mut self) {
        while self.pos + 1 < self.data.len() {
            let at_ei = self.data[self.pos..].starts_with(b"EI")
                && self.pos > 0
                && is_space(self.data[self.pos - 1])
                && self.data.get(self.pos + 2).is_none_or(|&b| is_space(b));
            self.pos += 1;
            if at_ei {
                self.pos += 1;
                return;
            }
        }
        self.pos = self.data.len();
    }

    fn next(&mut self) -> Option<Token<'a>> {
        self.skip_space();
        let b = self.peek()?;
        match b {
            b'(' => {
                self.skip_string();
                Some(Token::Operand(Operand::String))
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.skip_dict();
                Some(Token::Operand(Operand::Dict))
            }
            b'<' => {
                while let Some(b) = self.peek() {
                    self.pos += 1;
                    if b == b'>' {
                        break;
                    }
                }
                Some(Token::Operand(Operand::String))
            }
            b'[' => {
                self.pos += 1;
                Some(Token::Operand(Operand::ArrayStart))
            }
            b']' => {
                self.pos += 1;
                Some(Token::Operand(Operand::ArrayEnd))
            }
            b'/' => {
                self.pos += 1;
                Some(Token::Operand(Operand::Name(self.word().to_vec())))
            }
            b'>' | b')' | b'{' | b'}' => {
                self.pos += 1;
                self.next()
            }
            _ => {
                let w = self.word();
                if w.is_empty() {
                    self.pos += 1;
                    return self.next();
                }
                let is_number = w.iter().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+'));
                if is_number {
                    let text = std::str::from_utf8(w).unwrap_or("0");
                    let value = text.parse::<f64>().unwrap_or_else(|_| lenient_number(text));
                    Some(Token::Operand(Operand::Number(value)))
                } else {
                    Some(Token::Operator(w))
                }
            }
        }
    }
}

/// Reads numbers such as `-.5` or `1.` and malformed ones such as `--3` the way PDF
/// viewers do: by the longest prefix that makes sense.
fn lenient_number(text: &str) -> f64 {
    let negative = text.starts_with('-');
    let digits: String =
        text.trim_start_matches(['-', '+']).chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut seen_dot = false;
    let cleaned: String = digits
        .chars()
        .filter(|&c| {
            if c == '.' {
                if seen_dot {
                    return false;
                }
                seen_dot = true;
            }
            true
        })
        .collect();
    let v = format!("0{cleaned}").parse::<f64>().unwrap_or(0.0);
    if negative { -v } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> (Canvas, Page) {
        let page = Page::new(100 * 65536, 100 * 65536);
        (Canvas::new(page.height, user_to_device()), page)
    }

    #[test]
    fn rectangles_fill_with_the_current_colour() {
        let (mut c, mut page) = canvas();
        c.run(&mut page, b"1 0 0 rg 10 20 30 40 re f");
        assert_eq!(page.items.len(), 1);
        let item = page.items[0];
        assert_eq!(page.color(item.color), Color::Rgb(1.0, 0.0, 0.0));
        let ItemKind::Path { shape, x, y } = item.kind else { panic!("expected a path") };
        assert_eq!((x, y), (0, page.height));
        assert_eq!(page.shapes[shape.0 as usize].fill, Some(FillRule::NonZero));
        assert_eq!(page.shapes[shape.0 as usize].commands.len(), 5);
    }

    #[test]
    fn q_and_q_restore_colour_and_matrix() {
        let (mut c, mut page) = canvas();
        c.run(&mut page, b"q 0 0 1 RG 1 0 0 1 10 10 cm Q 0 0 m 1 1 l S");
        let item = page.items[0];
        let ItemKind::Path { shape, x, y } = item.kind else { panic!() };
        assert_eq!((x, y), (0, page.height));
        assert_eq!(page.shapes[shape.0 as usize].stroke.as_ref().unwrap().color, Color::BLACK);
    }

    #[test]
    fn rotated_matrices_become_transforms() {
        let (mut c, mut page) = canvas();
        c.run(&mut page, b"0 1 -1 0 0 0 cm 0 0 m 10 0 l S");
        let t = page.transform(page.items[0].transform);
        let (x, y) = t.apply(1.0, 0.0);
        assert!((x - 0.0).abs() < 1e-12 && (y + 1.0).abs() < 1e-12, "user +x maps to page up: {x} {y}");
    }

    #[test]
    fn clipping_applies_after_the_painting_operator() {
        let (mut c, mut page) = canvas();
        c.run(&mut page, b"0 0 10 10 re W n 0 0 m 5 5 l S");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].clip, ClipIndex(1));
        assert_eq!(page.clips[0].rule, FillRule::NonZero);
    }

    #[test]
    fn text_in_literals_is_marked() {
        let (mut c, mut page) = canvas();
        c.run(&mut page, b"BT /F1 10 Tf 5 5 Td (abc) Tj ET");
        assert!(matches!(page.items[0].kind, ItemKind::Placeholder { .. }));
        assert!(c.unsupported().keys().any(|k| k.contains("text")));
    }

    #[test]
    fn numbers_parse_leniently() {
        assert_eq!(lenient_number("-.5"), -0.5);
        assert_eq!(lenient_number("1..5"), 1.5);
    }

    #[test]
    fn glyph_positions_survive_a_round_trip_through_big_points() {
        let (mut c, mut page) = canvas();
        c.translate_sp(1234567, -7654321);
        c.translate_sp(-1234567, 7654321);
        c.glyph(&mut page, crate::FontId(0), crate::GlyphId(1), 3_333_333, 2_222_222);
        let ItemKind::Glyph { x, y, .. } = page.items[0].kind else { panic!() };
        assert_eq!((x, y), (3_333_333, page.height - 2_222_222));
    }

    #[test]
    fn the_text_rendering_mode_paints_glyphs_until_the_state_is_restored() {
        let (mut c, mut page) = canvas();
        let glyph = |c: &mut Canvas, page: &mut Page| c.glyph(page, crate::FontId(0), crate::GlyphId(1), 0, 0);
        c.run(&mut page, b"1 0 0 RG q 1 j 1 J 1 Tr 0.4 w");
        glyph(&mut c, &mut page);
        c.run(&mut page, b"BT 2 Tr ET");
        glyph(&mut c, &mut page);
        c.run(&mut page, b"3 Tr");
        glyph(&mut c, &mut page);
        c.run(&mut page, b"Q");
        glyph(&mut c, &mut page);
        let paints: Vec<_> = page.items.iter().map(|item| page.glyph_paint(item.paint)).collect();
        let outline = paints[0].unwrap();
        let stroke = outline.stroke.as_ref().unwrap();
        assert!(!outline.fill);
        assert_eq!((stroke.width, stroke.cap, stroke.join, stroke.color), (0.4, 1, 1, Color::Rgb(1.0, 0.0, 0.0)));
        assert_eq!(paints[1], Some(&GlyphPaint { fill: true, stroke: Some(stroke.clone()) }));
        assert_eq!(paints[2], Some(&GlyphPaint { fill: false, stroke: None }));
        assert_eq!(paints[3], None);
    }

    #[test]
    fn the_text_rendering_mode_is_part_of_an_item_s_hash() {
        let hash = |content: &[u8]| {
            let (mut c, mut page) = canvas();
            c.run(&mut page, content);
            c.glyph(&mut page, crate::FontId(0), crate::GlyphId(1), 0, 0);
            let mut state = std::hash::DefaultHasher::new();
            hash_item(&page, &page.items[0], (0, 0), &mut state);
            (state.finish(), page.content_hash())
        };
        let hashes = [hash(b""), hash(b"1 Tr"), hash(b"2 Tr"), hash(b"3 Tr"), hash(b"1 Tr 2 w")];
        for (i, a) in hashes.iter().enumerate() {
            for b in &hashes[i + 1..] {
                assert!(a.0 != b.0 && a.1 != b.1);
            }
        }
    }

    #[test]
    fn glyph_paints_are_imported_with_a_group() {
        let (mut c, mut form) = canvas();
        c.run(&mut form, b"1 Tr");
        c.glyph(&mut form, crate::FontId(0), crate::GlyphId(1), 0, 0);
        let mut page = Page::new(10, 10);
        page.intern_glyph_paint(GlyphPaint { fill: true, stroke: None });
        let group = page.import_group(&form);
        Canvas::new(page.height, user_to_device()).group(&mut page, group, 0, 0);
        let DrawnKind::Glyph { paint, .. } = page.drawn()[0].kind else { panic!("expected a glyph") };
        assert!(paint.unwrap().stroke.is_some());
    }

    #[test]
    fn groups_import_with_their_tables() {
        let (mut c, mut form) = canvas();
        c.run(&mut form, b"0 1 0 rg 0 0 5 5 re W n 0 0 10 10 re f");
        let mut page = Page::new(10, 10);
        let g = page.import_group(&form);
        let drawn = {
            let mut c2 = Canvas::new(page.height, user_to_device());
            c2.group(&mut page, g, 0, 0);
            page.drawn()
        };
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].clips.len(), 1);
        assert_eq!(drawn[0].color, Color::Rgb(0.0, 1.0, 0.0));
    }
}
