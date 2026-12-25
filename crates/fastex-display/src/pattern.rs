//! Tiling patterns: small drawings that fill an area again and again. As with
//! [`crate::state`], a page can name a pattern before the document writes it.

use std::hash::{Hash, Hasher};

use serde::Serialize;

use crate::graphics::{Affine, Canvas, Matrix, Shape, user_to_device};
use crate::object::Object;
use crate::state::{Objects, Place};
use crate::{Color, Page, SP_PER_BP, Sp};

/// Index into [`Page::patterns`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct PatternIndex(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pattern {
    place: Place,
    /// The colour of a pattern that has none of its own.
    color: Color,
    tile: Option<Tile>,
    pub(crate) unsupported: Vec<String>,
}

/// Leaves out where the pattern comes from.
impl Hash for Pattern {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.tile.hash(state);
    }
}

/// What is repeated: a page as large as the distance from one repetition to the next.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
struct Tile {
    page: Box<Page>,
    /// From the pattern's units to those of the page or group that uses it.
    matrix: Matrix,
}

/// The pattern that fills a shape.
#[derive(Clone, Copy, Debug)]
pub struct DrawnPattern<'p> {
    pub tile: &'p Page,
    /// From the tile, in page orientation, to the units of the shape.
    pub matrix: Affine,
}

/// More repetitions than this overlap in one place only where the numbers make no sense.
const MOST_OVERLAPPING: f64 = 1000.0;

fn read(dictionary: &Object, content: &[u8], color: Color) -> Result<Tile, String> {
    let number = |key: &[u8]| dictionary.get(key).and_then(Object::number).map(f64::from);
    if number(b"PatternType") != Some(1.0) {
        return Err("pattern other than a tiling".to_string());
    }
    let numbers = |key| dictionary.get(key).and_then(Object::numbers).unwrap_or_default();
    let bounds = numbers(b"BBox");
    let (&[x0, y0, x1, y1], Some(across), Some(up)) = (&bounds[..], number(b"XStep"), number(b"YStep")) else {
        return Err("tiling pattern without its size".to_string());
    };
    let [x0, y0, x1, y1] = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)].map(f64::from);
    let [across, up] = [across, up].map(f64::abs);
    let matrix = match numbers(b"Matrix")[..] {
        [a, b, c, d, e, f] => Matrix([a, b, c, d, e, f].map(f64::from)),
        _ => Matrix::IDENTITY,
    };
    let columns = Repetitions::new(x1 - x0, across);
    let rows = Repetitions::new(y1 - y0, up);
    let overlapping = columns.count * rows.count;
    if overlapping.is_nan() || overlapping > MOST_OVERLAPPING {
        return Err("tiling pattern with too many overlapping tiles".to_string());
    }
    let [width, height] = [across, up].map(|step| ((step * SP_PER_BP).round() as Sp).max(1));
    let mut page = Page::new(width, height);
    let mut canvas = Canvas::new(height, user_to_device());
    canvas.begin_tile(color, dictionary.get(b"Resources"));
    let bounds = [-columns.margin, -rows.margin, x1 - x0 + 2.0 * columns.margin, y1 - y0 + 2.0 * rows.margin];
    for row in 0..rows.count as i32 {
        for column in 0..columns.count as i32 {
            canvas.save();
            canvas.concat(Matrix::translate(-column as f64 * across, -row as f64 * up));
            canvas.clip(&mut page, bounds.map(|v| v as f32));
            canvas.concat(Matrix::translate(-x0, -y0));
            canvas.run(&mut page, content);
            canvas.restore();
        }
    }
    page.unsupported = canvas.unsupported().keys().cloned().collect();
    Ok(Tile { page: Box::new(page), matrix: matrix.pre(&Matrix::translate(x0, y0)) })
}

/// The repetitions along one axis that reach into a tile that begins where one of them does.
struct Repetitions {
    count: f64,
    /// How much further than its bounds a repetition may draw. Where the bounds are the
    /// edges of the tile, cutting it off there as well would leave a thin gap.
    margin: f64,
}

impl Repetitions {
    fn new(length: f64, step: f64) -> Repetitions {
        const ROUNDING: f64 = 1e-3;
        let is_whole_tile = (length / step - 1.0).abs() < ROUNDING;
        let count = if is_whole_tile { 1.0 } else { (length / step).ceil() };
        Repetitions { count, margin: if is_whole_tile { step } else { 0.0 } }
    }
}

impl Page {
    pub(crate) fn intern_pattern(&mut self, place: Place, color: Color) -> PatternIndex {
        let known = self.patterns.iter().position(|p| p.place == place && p.color == color);
        let index = known.unwrap_or_else(|| {
            self.patterns.push(Pattern { place, color, tile: None, unsupported: Vec::new() });
            self.patterns.len() - 1
        });
        PatternIndex(index as u32)
    }

    /// The page's patterns with those read that are in `objects`.
    pub(crate) fn resolved_patterns(&self, objects: &mut Objects) -> Vec<Pattern> {
        let mut resolve = |pattern: &Pattern| {
            let number = pattern.place.number(objects);
            let read = |number| {
                let (entries, content) = objects.stream(number)?;
                Some((number, read(&entries, &content, pattern.color)))
            };
            let (tile, unsupported) = match number.and_then(read) {
                Some((number, Ok(mut tile))) => {
                    objects.within(number, |objects| tile.page.resolve(objects));
                    let unsupported: Vec<String> = tile.page.not_drawn().map(str::to_string).collect();
                    (Some(tile), unsupported)
                }
                Some((_, Err(why))) => (None, vec![why]),
                None if number.is_some_and(|number| objects.get(number).is_some()) => {
                    (None, vec!["pattern other than a tiling".to_string()])
                }
                None => (None, Vec::new()),
            };
            Pattern { place: pattern.place.clone(), color: pattern.color, tile, unsupported }
        };
        self.patterns.iter().map(&mut resolve).collect()
    }

    /// The pattern that fills `shape`, which `matrix` maps to where it is drawn, on a page or
    /// group of this `height` that `outer` maps there. Nothing if it has not been read.
    pub(crate) fn drawn_pattern(
        &self,
        shape: &Shape,
        matrix: &Affine,
        outer: &Affine,
        height: Sp,
    ) -> Option<DrawnPattern<'_>> {
        let Tile { page, matrix: to_page } = self.patterns[shape.pattern?.0 as usize].tile.as_ref()?;
        let to_drawn = page.placed(to_page, outer, height);
        Some(DrawnPattern { tile: page, matrix: matrix.inverse()?.then(&to_drawn) })
    }

    /// Hashes how the pattern of `shape` looks from `origin`.
    pub(crate) fn hash_pattern<H: Hasher>(&self, shape: &Shape, origin: (Sp, Sp), state: &mut H) {
        if let Some(index) = shape.pattern {
            (&self.patterns[index.0 as usize], origin, self.height).hash(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::graphics::DrawnKind;
    use crate::state::Content;

    /// A page with a square filled with the pattern that `stream` describes.
    fn filled(stream: &str) -> Page {
        let mut page = Page::new(100 << 16, 100 << 16);
        let mut canvas = Canvas::new(page.height, user_to_device());
        canvas.set_resources(b"/Pattern <</p 5 0 R>>");
        canvas.run(&mut page, b"/Pattern cs 1 0 0 /p scn 10 10 20 20 re f");
        let mut text = |number| (number == 5).then(|| Content::Text(Arc::from(stream.as_bytes())));
        page.resolve(&mut Objects::new(&mut text));
        page
    }

    #[test]
    fn a_tile_has_the_parts_of_all_repetitions_that_reach_into_it() {
        let entries = "/PatternType 1 /PaintType 2 /XStep 4 /YStep -8 /BBox";
        for (bounds, parts) in [("[0 0 2 2]", 1), ("[0 0 6 6]", 2), ("[-1 -1 5 9]", 4)] {
            let page = filled(&format!("<<{entries} {bounds}>>stream\n0 0 1 1 re f"));
            let drawn = page.drawn();
            let DrawnKind::Shape(_, Some(pattern)) = drawn[0].kind else { panic!("no pattern") };
            assert_eq!([pattern.tile.width, pattern.tile.height], [4.0, 8.0].map(|v| (v * SP_PER_BP).round() as Sp));
            assert_eq!(pattern.tile.drawn().len(), parts, "{bounds}");
            assert_eq!(pattern.tile.drawn()[0].color, Color::Rgb(1.0, 0.0, 0.0));
            assert_eq!(page.not_drawn().count(), 0);
        }
    }

    #[test]
    fn a_pattern_that_is_no_tiling_is_not_drawn() {
        let page = filled("<</PatternType 2 /Shading 6 0 R>>");
        assert!(matches!(page.drawn()[0].kind, DrawnKind::Shape(shape, None) if shape.pattern.is_some()));
        assert_eq!(page.not_drawn().collect::<Vec<_>>(), ["pattern other than a tiling"]);
    }

    #[test]
    fn a_pattern_whose_tiles_overlap_too_often_is_reported() {
        let page = filled("<</PatternType 1 /PaintType 2 /XStep 1 /YStep 1 /BBox [0 0 40 40]>>stream\n0 0 1 1 re f");
        assert!(matches!(page.drawn()[0].kind, DrawnKind::Shape(_, None)));
        assert_eq!(page.not_drawn().collect::<Vec<_>>(), ["tiling pattern with too many overlapping tiles"]);
    }
}
