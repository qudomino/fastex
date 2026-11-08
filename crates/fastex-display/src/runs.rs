//! Splits a page into runs: stretches of items, usually one line of text, whose
//! content is described relative to the run's first item. A run that only moves
//! keeps its hash, so a viewer can reuse it when lines shift. Each run also carries
//! the text it shows, with word spaces inferred from the gaps between glyphs, for
//! selection, copying and search.

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use crate::compose::compose;
use crate::{FaceId, GlyphId, GlyphSource, ItemKind, Page, Sp};

/// What a glyph means as text, for the fonts that a [`GlyphSource`] resolves.
pub trait GlyphText: GlyphSource {
    /// The text a glyph stands for, with ligatures spelled out; `None` when unknown.
    fn glyph_text(&self, face: FaceId, glyph: GlyphId) -> Option<Cow<'static, str>>;
}

/// The longest run, in items; longer stretches are split so a change resends little.
pub const MAX_RUN_ITEMS: usize = 400;

/// Fraction of the font size above which a horizontal gap reads as a word space,
/// as in poppler's text extraction.
pub const WORD_SPACE: f64 = 0.1;

/// Fraction of the font size above which a gap also ends a span, so that table
/// columns and `\hfill` do not stretch the text between them.
pub const SPAN_BREAK: f64 = 0.8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub items: Range<usize>,
    /// Position of the first item: a glyph's origin or a rule's top-left corner.
    pub origin: (Sp, Sp),
    /// Hash of the items relative to `origin`, with colours resolved.
    pub hash: u64,
    pub text: Vec<TextSpan>,
}

/// Text on one baseline at one size, from `dx` to `dx + width`, relative to the
/// run's origin. Viewers stretch the text evenly over that width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextSpan {
    pub dx: Sp,
    pub dy: Sp,
    pub size: Sp,
    pub text: String,
    pub width: Sp,
}

struct Placed {
    x: Sp,
    y: Sp,
    size: Sp,
    advance: Sp,
}

impl Placed {
    fn end(&self) -> Sp {
        self.x + self.advance.max(0)
    }
}

fn placed(page: &Page, index: usize, source: &dyn GlyphSource) -> Option<Placed> {
    let ItemKind::Glyph { font, glyph, x, y } = page.items[index].kind else {
        return None;
    };
    let instance = source.font(font);
    let size = instance.map_or(0, |f| f.size);
    let advance = instance
        .and_then(|f| {
            let outline = source.outline(f.face, glyph)?;
            Some((outline.advance as f64 * f.matrix[0]).round() as Sp)
        })
        .unwrap_or(0);
    Some(Placed {
        x,
        y,
        size,
        advance,
    })
}

fn starts_new_line(previous: &Placed, next: &Placed) -> bool {
    let em = previous.size.max(next.size).max(1) as f64;
    let jumped_back = (next.x as f64) + em < previous.x as f64;
    let moved_vertically = ((next.y - previous.y).abs() as f64) > 0.75 * em;
    jumped_back || moved_vertically
}

/// Splits `page` into runs in painting order.
pub fn runs(page: &Page, source: &dyn GlyphText) -> Vec<Run> {
    let mut bounds = Vec::new();
    let mut start = 0;
    let mut last: Option<Placed> = None;
    for index in 0..page.items.len() {
        let current = placed(page, index, source);
        let split = index > start
            && (index - start >= MAX_RUN_ITEMS
                || matches!((&last, &current), (Some(p), Some(n)) if starts_new_line(p, n)));
        if split {
            bounds.push(start..index);
            start = index;
        }
        if current.is_some() {
            last = current;
        }
    }
    if start < page.items.len() {
        bounds.push(start..page.items.len());
    }
    bounds
        .into_iter()
        .map(|items| {
            let origin = item_origin(&page.items[items.start].kind);
            Run {
                hash: run_hash(page, items.clone(), origin),
                text: run_text(page, items.clone(), origin, source),
                items,
                origin,
            }
        })
        .collect()
}

pub fn item_origin(kind: &ItemKind) -> (Sp, Sp) {
    match *kind {
        ItemKind::Glyph { x, y, .. }
        | ItemKind::Rule { x, y, .. }
        | ItemKind::Placeholder { x, y, .. } => (x, y),
    }
}

fn run_hash(page: &Page, items: Range<usize>, (ox, oy): (Sp, Sp)) -> u64 {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    for item in &page.items[items] {
        page.color(item.color).hash(&mut hasher);
        match item.kind {
            ItemKind::Glyph { font, glyph, x, y } => {
                (0u8, font, glyph, x - ox, y - oy).hash(&mut hasher)
            }
            ItemKind::Rule {
                x,
                y,
                width,
                height,
            } => (1u8, x - ox, y - oy, width, height).hash(&mut hasher),
            ItemKind::Placeholder {
                x,
                y,
                width,
                height,
            } => (2u8, x - ox, y - oy, width, height).hash(&mut hasher),
        }
    }
    hasher.finish()
}

struct Letter {
    place: Placed,
    text: String,
}

fn spacing_accent_to_combining(c: char) -> Option<char> {
    Some(match c {
        '\u{60}' | '\u{2cb}' => '\u{300}',
        '\u{b4}' | '\u{2ca}' => '\u{301}',
        '\u{5e}' | '\u{2c6}' => '\u{302}',
        '\u{2dc}' | '\u{7e}' => '\u{303}',
        '\u{af}' | '\u{2c9}' => '\u{304}',
        '\u{2d8}' => '\u{306}',
        '\u{2d9}' => '\u{307}',
        '\u{a8}' => '\u{308}',
        '\u{2da}' => '\u{30a}',
        '\u{2dd}' => '\u{30b}',
        '\u{2c7}' => '\u{30c}',
        '\u{b8}' => '\u{327}',
        '\u{2db}' => '\u{328}',
        _ => return None,
    })
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

fn overlaps(a: &Placed, b: &Placed) -> bool {
    let (a0, a1) = (a.x, a.end().max(a.x + 1));
    let (b0, b1) = (b.x, b.end().max(b.x + 1));
    a0 < b1 && b0 < a1
}

fn accented(base: &str, mark: char) -> Option<String> {
    let base = single_char(base)?;
    let plain = match base {
        '\u{131}' => 'i',
        '\u{237}' => 'j',
        other => other,
    };
    if !plain.is_alphabetic() {
        return None;
    }
    Some(match compose(plain, mark) {
        Some(composed) => composed.to_string(),
        None => format!("{plain}{mark}"),
    })
}

fn slashed(base: &str) -> Option<&'static str> {
    match base {
        "l" => Some("ł"),
        "L" => Some("Ł"),
        _ => None,
    }
}

/// Folds accents that TeX builds by overprinting (`\'e`, `\c c`, `\l`) into the
/// letter they sit on.
fn merge_overprinted(letters: &mut Vec<Letter>) {
    let mut i = 0;
    while i < letters.len() {
        let is_suppress = letters[i].text == "\u{338}";
        let mark = single_char(&letters[i].text).and_then(spacing_accent_to_combining);
        if mark.is_none() && !is_suppress {
            i += 1;
            continue;
        }
        let merged = [i + 1, i.wrapping_sub(1)].into_iter().find_map(|j| {
            let neighbour = letters.get(j)?;
            if !overlaps(&letters[i].place, &neighbour.place) {
                return None;
            }
            let text = match mark {
                Some(mark) => accented(&neighbour.text, mark)?,
                None => slashed(&neighbour.text)?.to_string(),
            };
            Some((j, text))
        });
        match merged {
            Some((j, text)) => {
                letters[j].text = text;
                letters.remove(i);
                if j < i {
                    i -= 1;
                }
            }
            None => {
                if is_suppress {
                    letters[i].text.clear();
                }
                i += 1;
            }
        }
    }
}

fn run_text(
    page: &Page,
    items: Range<usize>,
    (ox, oy): (Sp, Sp),
    source: &dyn GlyphText,
) -> Vec<TextSpan> {
    let mut letters = Vec::new();
    for index in items {
        let ItemKind::Glyph { font, glyph, .. } = page.items[index].kind else {
            continue;
        };
        let Some(place) = placed(page, index, source) else {
            continue;
        };
        let text = source
            .font(font)
            .and_then(|f| source.glyph_text(f.face, glyph))
            .map(Cow::into_owned)
            .unwrap_or_default();
        letters.push(Letter { place, text });
    }
    merge_overprinted(&mut letters);
    let mut spans: Vec<TextSpan> = Vec::new();
    let mut reach: Option<(Sp, Sp)> = None;
    for letter in letters {
        let place = &letter.place;
        let mut gap = 0.0;
        if !letter.text.is_empty()
            && let Some((end, size)) = reach
        {
            gap = (place.x - end) as f64 / size.max(place.size).max(1) as f64;
            if gap > WORD_SPACE
                && let Some(span) = spans.last_mut()
            {
                span.text.push(' ');
            }
        }
        reach = match reach {
            Some((end, size)) if end > place.end() => Some((end, size)),
            _ => Some((place.end(), place.size)),
        };
        if letter.text.is_empty() {
            continue;
        }
        let (dx, dy) = (place.x - ox, place.y - oy);
        let continues = gap <= SPAN_BREAK
            && spans
                .last()
                .is_some_and(|s| s.dy == dy && s.size == place.size && dx >= s.dx);
        if !continues {
            spans.push(TextSpan {
                dx,
                dy,
                size: place.size,
                text: String::new(),
                width: 0,
            });
        }
        let span = spans.last_mut().unwrap();
        span.text.push_str(&letter.text);
        span.width = span.width.max(place.end() - ox - span.dx);
    }
    spans.retain(|s| !s.text.trim().is_empty());
    spans
}

/// The text of a page, one line per run, as a viewer's text layer would copy it.
pub fn page_text(runs: &[Run]) -> String {
    let mut out = String::new();
    for run in runs {
        let line: Vec<&str> = run.text.iter().map(|s| s.text.as_str()).collect();
        if line.is_empty() {
            continue;
        }
        out.push_str(&line.concat());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::{ColorIndex, FontId, FontInstance, Item, Outline};

    const SIZE: Sp = 10 * 65536;

    struct Fake {
        outlines: HashMap<u32, Outline>,
        names: HashMap<u32, &'static str>,
    }

    impl Fake {
        fn new(glyphs: &[(u32, &'static str, f32)]) -> Fake {
            Fake {
                outlines: glyphs
                    .iter()
                    .map(|&(g, _, advance)| {
                        (
                            g,
                            Outline {
                                commands: Vec::new(),
                                advance,
                            },
                        )
                    })
                    .collect(),
                names: glyphs.iter().map(|&(g, t, _)| (g, t)).collect(),
            }
        }
    }

    impl GlyphSource for Fake {
        fn font(&self, _: FontId) -> Option<FontInstance> {
            Some(FontInstance {
                face: FaceId(0),
                size: SIZE,
                matrix: [SIZE as f64 / 1000.0, 0.0, 0.0, -(SIZE as f64) / 1000.0],
            })
        }

        fn outline(&self, _: FaceId, glyph: GlyphId) -> Option<&Outline> {
            self.outlines.get(&glyph.0)
        }
    }

    impl GlyphText for Fake {
        fn glyph_text(&self, _: FaceId, glyph: GlyphId) -> Option<Cow<'static, str>> {
            self.names.get(&glyph.0).map(|&t| Cow::Borrowed(t))
        }
    }

    fn glyph(glyph: u32, x_pt: f64, y_pt: f64) -> Item {
        Item {
            kind: ItemKind::Glyph {
                font: FontId(0),
                glyph: GlyphId(glyph),
                x: (x_pt * 65536.0) as Sp,
                y: (y_pt * 65536.0) as Sp,
            },
            color: ColorIndex(0),
            span: None,
        }
    }

    fn page(items: Vec<Item>) -> Page {
        let mut page = Page::new(600 * 65536, 800 * 65536);
        page.items = items;
        page
    }

    #[test]
    fn lines_and_word_spaces() {
        let fake = Fake::new(&[(1, "a", 500.0), (2, "b", 500.0), (3, "fi", 550.0)]);
        let page = page(vec![
            glyph(1, 100.0, 100.0),
            glyph(2, 105.0, 100.0),
            glyph(1, 113.3, 100.0),
            glyph(3, 118.3, 100.0),
            glyph(2, 100.0, 112.0),
        ]);
        let runs = runs(&page, &fake);
        assert_eq!(runs.len(), 2);
        assert_eq!(page_text(&runs), "ab afi\nb\n");
        let first = &runs[0].text[0];
        assert_eq!(first.dx, 0);
        assert_eq!(
            first.width,
            (23.8 * 65536.0) as Sp,
            "from the a to where fi ends"
        );
    }

    #[test]
    fn wide_gaps_end_spans() {
        let fake = Fake::new(&[(1, "a", 500.0)]);
        let page = page(vec![
            glyph(1, 100.0, 100.0),
            glyph(1, 105.0, 100.0),
            glyph(1, 200.0, 100.0),
        ]);
        let runs = runs(&page, &fake);
        assert_eq!(page_text(&runs), "aa a\n");
        let spans: Vec<(&str, Sp)> = runs[0]
            .text
            .iter()
            .map(|s| (s.text.as_str(), s.dx))
            .collect();
        assert_eq!(spans, [("aa ", 0), ("a", 100 * 65536)]);
    }

    #[test]
    fn shifted_runs_keep_their_hash() {
        let fake = Fake::new(&[(1, "a", 500.0)]);
        let a = runs(
            &page(vec![glyph(1, 100.0, 100.0), glyph(1, 105.0, 100.0)]),
            &fake,
        );
        let b = runs(
            &page(vec![glyph(1, 100.0, 140.0), glyph(1, 105.0, 140.0)]),
            &fake,
        );
        assert_eq!(a[0].hash, b[0].hash);
        assert_ne!(a[0].origin, b[0].origin);
        let c = runs(
            &page(vec![glyph(1, 100.0, 100.0), glyph(1, 106.0, 100.0)]),
            &fake,
        );
        assert_ne!(a[0].hash, c[0].hash);
    }

    #[test]
    fn superscripts_stay_on_the_line() {
        let fake = Fake::new(&[(1, "a", 500.0), (2, "2", 500.0)]);
        let page = page(vec![
            glyph(1, 100.0, 100.0),
            glyph(2, 105.0, 96.4),
            glyph(1, 112.0, 100.0),
        ]);
        let runs = runs(&page, &fake);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text.len(), 3, "a span per baseline change");
        assert_eq!(page_text(&runs), "a2 a\n");
    }

    #[test]
    fn overprinted_accents_compose() {
        let fake = Fake::new(&[
            (1, "\u{b4}", 500.0),
            (2, "e", 444.0),
            (3, "\u{b8}", 444.0),
            (4, "c", 444.0),
            (5, "\u{338}", 280.0),
            (6, "l", 280.0),
            (7, "\u{131}", 280.0),
        ]);
        let page = page(vec![
            glyph(1, 100.0, 100.0),
            glyph(2, 99.7, 100.0),
            glyph(4, 104.1, 100.0),
            glyph(3, 104.1, 100.0),
            glyph(5, 108.5, 100.0),
            glyph(6, 108.5, 100.0),
            glyph(1, 111.3, 100.0),
            glyph(7, 111.0, 100.0),
        ]);
        assert_eq!(page_text(&runs(&page, &fake)), "éçłí\n");
    }

    #[test]
    fn long_lines_split() {
        let fake = Fake::new(&[(1, "a", 1.0)]);
        let items = (0..MAX_RUN_ITEMS + 5)
            .map(|i| glyph(1, i as f64 * 0.01, 0.0))
            .collect();
        let runs = runs(&page(items), &fake);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].items, 0..MAX_RUN_ITEMS);
    }
}
