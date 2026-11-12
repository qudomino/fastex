//! Which source line produced each part of a page, for jumping between the
//! preview and the editor in both directions. A map comes from a SyncTeX file
//! when TeX Live builds the pages, or from the span ids on display-list items
//! when fastex does; either way it is a list of line boxes per page, each holding
//! marks. A mark is where material from a file, line and maybe column ends:
//! SyncTeX's interword glue follows the word it was typed after, and fastex
//! marks the right edge of each item.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use fastex_display::spans::SpanTable;
use fastex_display::{GlyphSource, ItemKind, Page, Sp};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Rect {
    pub x: Sp,
    pub y: Sp,
    pub w: Sp,
    pub h: Sp,
}

impl Rect {
    pub fn from_edges(x0: Sp, y0: Sp, x1: Sp, y1: Sp) -> Rect {
        Rect { x: x0.min(x1), y: y0.min(y1), w: (x1 - x0).abs(), h: (y1 - y0).abs() }
    }

    fn right(&self) -> Sp {
        self.x + self.w
    }

    fn bottom(&self) -> Sp {
        self.y + self.h
    }

    fn contains(&self, x: Sp, y: Sp) -> bool {
        (self.x..=self.right()).contains(&x) && (self.y..=self.bottom()).contains(&y)
    }

    fn area(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }

    fn distance(&self, x: Sp, y: Sp) -> f64 {
        let dx = (f64::from(self.x) - f64::from(x)).max(f64::from(x) - f64::from(self.right())).max(0.0);
        let dy = (f64::from(self.y) - f64::from(y)).max(f64::from(y) - f64::from(self.bottom())).max(0.0);
        dx.hypot(dy)
    }
}

/// A place in a source file: `line` counts from 1, `column` is a byte offset into
/// the line counted from 0 when the backend knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceLocation {
    pub file: PathBuf,
    pub line: u32,
    pub column: Option<u32>,
}

/// Where a source position landed: a rectangle on the page with this index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Target {
    pub page: usize,
    #[serde(flatten)]
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub x: Sp,
    pub y: Sp,
    pub file: u32,
    pub line: u32,
    pub column: Option<u32>,
}

/// Usually one line of text: its extent on the page and the marks inside it,
/// left to right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineBox {
    pub rect: Rect,
    pub marks: Vec<Mark>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceMap {
    files: Vec<PathBuf>,
    file_index: HashMap<PathBuf, u32>,
    pages: Vec<Vec<LineBox>>,
}

/// `path` with `.` and `..` resolved, and symbolic links too when it exists.
pub fn normalize(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

impl SourceMap {
    pub fn is_empty(&self) -> bool {
        self.pages.iter().all(Vec::is_empty)
    }

    #[cfg(test)]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[cfg(test)]
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// The index of `path`, which callers have already normalised.
    pub fn file(&mut self, path: PathBuf) -> u32 {
        if let Some(&index) = self.file_index.get(&path) {
            return index;
        }
        let index = self.files.len() as u32;
        self.file_index.insert(path.clone(), index);
        self.files.push(path);
        index
    }

    /// Makes sure the map has `index + 1` pages and returns page `index`.
    pub fn page_mut(&mut self, index: usize) -> &mut Vec<LineBox> {
        if self.pages.len() <= index {
            self.pages.resize_with(index + 1, Vec::new);
        }
        &mut self.pages[index]
    }

    /// The source behind the point `(x, y)` on page `page`: the first mark at or
    /// after the point in the innermost line box around it, or in the nearest line
    /// box when none surrounds it; the box's last mark when the point lies beyond
    /// all of them.
    pub fn inverse(&self, page: usize, x: Sp, y: Sp) -> Option<SourceLocation> {
        let boxes = self.pages.get(page)?;
        let candidates = boxes.iter().filter(|b| !b.marks.is_empty());
        let chosen = candidates
            .clone()
            .filter(|b| b.rect.contains(x, y))
            .min_by_key(|b| b.rect.area())
            .or_else(|| candidates.min_by(|a, b| a.rect.distance(x, y).total_cmp(&b.rect.distance(x, y))))?;
        let after = chosen.marks.iter().filter(|m| m.x >= x).min_by_key(|m| (m.x, (m.y - y).abs()));
        let mark = after.or_else(|| chosen.marks.iter().max_by_key(|m| m.x))?;
        Some(SourceLocation { file: self.files[mark.file as usize].clone(), line: mark.line, column: mark.column })
    }

    /// Where `line` of `file` landed: one rectangle per line box holding its
    /// marks. Without marks on that line, the nearest later line that has some
    /// stands in, then the nearest earlier one. A column narrows the rectangles
    /// to the marks of the closest column at or before it when the map has
    /// columns.
    pub fn forward(&self, file: &Path, line: u32, column: Option<u32>) -> Vec<Target> {
        let Some(&file) = self.file_index.get(&normalize(file)) else {
            return Vec::new();
        };
        let marks = || self.pages.iter().flatten().flat_map(|b| &b.marks).filter(|m| m.file == file);
        let chosen = marks()
            .map(|m| m.line)
            .filter(|&l| l >= line)
            .min()
            .or_else(|| marks().map(|m| m.line).filter(|&l| l < line).max());
        let Some(chosen) = chosen else {
            return Vec::new();
        };
        let on_line = |m: &&Mark| m.file == file && m.line == chosen;
        let wanted_column = column.filter(|_| chosen == line).and_then(|column| {
            let columns = marks().filter(on_line).filter_map(|m| m.column);
            columns.clone().filter(|&c| c <= column).max().or_else(|| columns.min())
        });
        let matches = |m: &Mark| on_line(&m) && wanted_column.is_none_or(|c| m.column == Some(c));
        let mut targets = Vec::new();
        for (page, boxes) in self.pages.iter().enumerate() {
            for line_box in boxes {
                let marks = &line_box.marks;
                let Some(first) = marks.iter().position(matches) else {
                    continue;
                };
                let last = marks.iter().rposition(matches).unwrap_or(first);
                let x0 = marks[..first].iter().rfind(|m| !matches(m)).map_or(line_box.rect.x, |m| m.x);
                let x1 = if last + 1 == marks.len() { line_box.rect.right() } else { marks[last].x }.max(x0);
                targets.push(Target { page, rect: Rect::from_edges(x0, line_box.rect.y, x1, line_box.rect.bottom()) });
            }
        }
        targets
    }

    /// A map from the span ids on `pages`' items. Paths in `spans` that are
    /// relative are taken relative to `dir`, and `rename` turns each into the
    /// path the editor knows.
    pub fn from_spans<P: std::borrow::Borrow<Page>>(
        pages: &[P],
        spans: &SpanTable,
        fonts: &impl GlyphSource,
        dir: &Path,
        rename: impl Fn(PathBuf) -> PathBuf,
    ) -> SourceMap {
        let mut map = SourceMap::default();
        let mut files = HashMap::new();
        for (index, page) in pages.iter().enumerate() {
            let page = page.borrow();
            let mut boxes: Vec<LineBox> = Vec::new();
            let mut open: Option<(Sp, LineBox)> = None;
            for item in &page.items {
                let Some(source) = item.span.and_then(|id| spans.get(id)) else {
                    continue;
                };
                let file = *files.entry(source.file).or_insert_with(|| {
                    let path = spans.path(source.file).unwrap_or(Path::new(""));
                    map.file(rename(normalize(&dir.join(path))))
                });
                let (rect, baseline) = match item.kind {
                    ItemKind::Glyph { font, x, y, .. } => {
                        let size = fonts.font(font).map_or(10 * 65536, |f| f.size);
                        (Rect::from_edges(x, y - size * 3 / 4, x + size / 2, y + size / 4), Some(y))
                    }
                    ItemKind::Rule { x, y, width, height }
                    | ItemKind::Placeholder { x, y, width, height }
                    | ItemKind::Image { x, y, width, height, .. } => {
                        (Rect::from_edges(x, y, x + width, y + height), None)
                    }
                    ItemKind::Path { x, y, .. } | ItemKind::Group { x, y, .. } => (Rect::from_edges(x, y, x, y), None),
                };
                let mark = Mark {
                    x: rect.right(),
                    y: baseline.unwrap_or(rect.bottom()),
                    file,
                    line: source.line,
                    column: source.column,
                };
                match (&mut open, baseline) {
                    (Some((open_baseline, line_box)), Some(y)) if *open_baseline == y && rect.x >= line_box.rect.x => {
                        let r = line_box.rect;
                        line_box.rect = Rect::from_edges(
                            r.x,
                            r.y.min(rect.y),
                            r.right().max(rect.right()),
                            r.bottom().max(rect.bottom()),
                        );
                        line_box.marks.push(mark);
                    }
                    _ => {
                        if let Some((_, finished)) = open.take() {
                            boxes.push(finished);
                        }
                        let line_box = LineBox { rect, marks: vec![mark] };
                        match baseline {
                            Some(y) => open = Some((y, line_box)),
                            None => boxes.push(line_box),
                        }
                    }
                }
            }
            if let Some((_, finished)) = open.take() {
                boxes.push(finished);
            }
            *map.page_mut(index) = boxes;
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(x: Sp, line: u32) -> Mark {
        Mark { x, y: 100, file: 0, line, column: None }
    }

    fn map() -> SourceMap {
        let mut map = SourceMap::default();
        map.file(PathBuf::from("/doc/main.tex"));
        map.page_mut(0).push(LineBox {
            rect: Rect::from_edges(0, 80, 1000, 110),
            marks: vec![mark(100, 4), mark(300, 4), mark(500, 5), mark(700, 5)],
        });
        map.page_mut(1).push(LineBox { rect: Rect::from_edges(0, 80, 1000, 110), marks: vec![mark(50, 9)] });
        map
    }

    #[test]
    fn inverse_takes_the_mark_at_or_after_the_point() {
        let map = map();
        assert_eq!(map.inverse(0, 250, 95).map(|s| s.line), Some(4));
        assert_eq!(map.inverse(0, 350, 95).map(|s| s.line), Some(5));
        assert_eq!(map.inverse(0, 20, 95).map(|s| s.line), Some(4), "before the first mark");
        assert_eq!(map.inverse(0, 900, 95).map(|s| s.line), Some(5), "after the last mark");
        assert_eq!(map.inverse(0, 600, 400).map(|s| s.line), Some(5), "below every box");
        assert_eq!(map.inverse(2, 0, 0), None);
    }

    #[test]
    fn forward_covers_the_line_and_falls_back_to_the_next() {
        let map = map();
        let main = Path::new("/doc/main.tex");
        assert_eq!(map.forward(main, 4, None), vec![Target { page: 0, rect: Rect::from_edges(0, 80, 300, 110) }]);
        assert_eq!(map.forward(main, 5, None), vec![Target { page: 0, rect: Rect::from_edges(300, 80, 1000, 110) }]);
        assert_eq!(map.forward(main, 7, None)[0].page, 1, "line 7 has no marks; line 9 does");
        assert_eq!(map.forward(main, 12, None)[0].page, 1, "past the end: the last line");
        assert!(map.forward(Path::new("/doc/other.tex"), 4, None).is_empty());
    }
}
