//! The rows of displays and tables: their separators are lined up, and a row that does not
//! fit on a line is split.

use std::collections::HashMap;
use std::ops::Range;

use super::columns::{self, Cell};
use super::words::{Break, Filler, Indent, Part, Source, White, Word, words};
use super::{Kind, Layout, Place, STEP};

/// Where the tokens of displays and tables go.
#[derive(Default)]
pub struct Placed {
    /// The indentation of the lines of the source.
    pub lines: HashMap<usize, usize>,
    /// The tokens that begin lines where the source has none, with their indentation.
    pub breaks: HashMap<Place, usize>,
    /// The width of the white space before other tokens.
    pub gaps: HashMap<Place, usize>,
    /// The indentation of the lines on which environments and displays begin and end.
    pub outer: HashMap<usize, usize>,
}

/// A part of the contents of a display or a table.
enum Item {
    /// Commands that stand between the rows.
    Commands(Range<usize>),
    Row(Row),
}

#[derive(Default)]
struct Row {
    cells: Vec<RowCell>,
    /// Some of it is on lines that stay as they are.
    is_partial: bool,
}

struct RowCell {
    column: usize,
    span: usize,
    /// With what ends the row, in its last cell.
    words: Range<usize>,
    separator: Option<usize>,
}

impl Row {
    fn first_word(&self) -> usize {
        let first = &self.cells[0];
        first.separator.filter(|_| first.words.is_empty()).unwrap_or(first.words.start)
    }
}

impl Layout<'_> {
    /// Lays out the rows of frame `f`, where `outer` is the indentation of the line on which
    /// it begins and `column` the one behind what begins it.
    pub fn lay_out_rows(&mut self, f: usize, outer: usize, column: usize) {
        loop {
            let mut placed = Placed::default();
            match self.place_rows(f, outer, column, &mut placed) {
                Ok(()) => {
                    self.placed.lines.extend(placed.lines);
                    self.placed.breaks.extend(placed.breaks);
                    self.placed.gaps.extend(placed.gaps);
                    self.placed.outer.extend(placed.outer);
                    return;
                }
                Err(inner) => self.structure.frames[inner].spread = true,
            }
        }
    }

    /// An environment written on one line that has to take several is an error.
    fn place_rows(&self, f: usize, outer: usize, column: usize, placed: &mut Placed) -> Result<(), usize> {
        placed.outer.insert(f, outer);
        let contents = outer + STEP;
        let frame = &self.structure.frames[f];
        let (open, close) = (self.structure.head(f), frame.close);
        let mut words = words(self, (open.0, open.1 + 1), close, Source::Rows(f));
        let items = items(&mut words, self.structure.is_formula(f), contents);
        let rows = || items.iter().filter_map(|item| if let Item::Row(row) = item { Some(row) } else { None });
        let limit = if self.style.refill { self.style.width } else { usize::MAX / 2 };
        let goes_on = |w: &&Word| !matches!(w.before, White::LineEnd(_));
        let first_line = column + words.iter().take_while(goes_on).map(|w| w.gap + w.width).sum::<usize>();
        let has_own_lines = self.style.refill
            && (rows().count() > 1 || frame.has_cells || frame.open.0 == frame.close.0 || first_line > limit);
        let cells = measured(&words, contents, rows().filter(|row| !row.is_partial));
        let places = columns::places(&cells, contents, limit);
        let mut filler = Filler::new(&words, limit, outer, column);
        filler.least = contents;
        for item in &items {
            let first = match item {
                Item::Commands(range) => range.start,
                Item::Row(row) => row.first_word(),
            };
            let begins_line = match words[first].before {
                White::Nothing => false,
                White::Space(_) => self.style.refill && !words[first].comment && (first > 0 || has_own_lines),
                White::LineEnd(_) => true,
            };
            match item {
                Item::Commands(range) => {
                    begin(&mut filler, first, begins_line, contents);
                    filler.fill(range.clone(), true)?;
                }
                Item::Row(row) => self.place_row(&mut filler, &words, row, &places, begins_line, contents)?,
            }
        }
        note_places(&words, &filler, placed);
        for (k, word) in words.iter().enumerate() {
            let Some(inner) = word.begins else { continue };
            if self.structure.is_grid(inner) {
                self.place_rows(inner, filler.lines[k], filler.columns[k], placed)?;
            } else {
                placed.outer.insert(inner, filler.lines[k]);
            }
        }
        if close.1 == 0 {
            placed.lines.insert(close.0, outer);
        } else if let Kind::Space { .. } = self.lines[close.0].tokens[close.1 - 1].kind {
            if has_own_lines {
                placed.breaks.insert(close, outer);
            } else {
                placed.gaps.insert(close, 1);
            }
        }
        Ok(())
    }

    fn place_row(
        &self,
        filler: &mut Filler,
        words: &[Word],
        row: &Row,
        places: &[usize],
        begins_line: bool,
        contents: usize,
    ) -> Result<(), usize> {
        for (n, cell) in row.cells.iter().enumerate() {
            let is_empty = cell.words.is_empty();
            if !is_empty {
                let first = cell.words.start;
                let begins = if n == 0 { begins_line } else { matches!(words[first].before, White::LineEnd(_)) };
                let indent = match places.get(cell.column) {
                    _ if words[first].part == Part::RowEnd => contents,
                    Some(place) if n == 0 && cell.column > 0 => place + STEP,
                    _ if n == 0 => contents,
                    place => place.map_or(filler.column, |&place| place) + 1,
                };
                begin(filler, first, begins, indent);
                let continues_first_line = first == 0 && !begins;
                filler.following =
                    if continues_first_line { contents } else { filler.column - words[first].width + STEP };
                filler.fill(cell.words.clone(), true)?;
            }
            let Some(separator) = cell.separator else { continue };
            let place = places.get(cell.column + cell.span + 1).copied().unwrap_or(filler.column + 1);
            let begins = match words[separator].before {
                White::Nothing => false,
                White::LineEnd(_) => true,
                White::Space(_) if n == 0 && is_empty => begins_line,
                White::Space(_) => self.style.refill && filler.column >= place,
            };
            if begins {
                filler.begin_line_at(separator, place);
            } else if words[separator].before == White::Nothing {
                filler.follow(separator, 0);
            } else {
                filler.follow(separator, place.saturating_sub(filler.column).max(1));
            }
        }
        Ok(())
    }
}

fn begin(filler: &mut Filler, k: usize, begins_line: bool, indent: usize) {
    if begins_line {
        filler.begin_line_at(k, indent);
    } else {
        filler.follow(k, filler.gaps[k]);
    }
}

fn note_places(words: &[Word], filler: &Filler, placed: &mut Placed) {
    for (k, word) in words.iter().enumerate() {
        match (filler.begun[k], &word.before) {
            (Some(indent), White::LineEnd(_)) => {
                placed.lines.insert(word.place.0, indent);
            }
            (Some(indent), _) => {
                placed.breaks.insert(word.place, indent);
            }
            (None, White::Space(_)) if !word.comment => {
                placed.gaps.insert(word.place, filler.gaps[k]);
            }
            _ => {}
        }
    }
}

/// The cells of `rows` as they would stand on one line each. Of one with an environment that
/// takes several lines, the line counts that the separator is to follow, or the first one if
/// there is none. `contents` is the indentation of the rows.
fn measured<'r>(words: &[Word], contents: usize, rows: impl Iterator<Item = &'r Row>) -> Vec<Cell> {
    let spaces = |k: usize| usize::from(words[k].before != White::Nothing);
    let mut cells = Vec::new();
    for (n, cell) in rows.flat_map(|row| row.cells.iter().enumerate()) {
        let mut width = 0;
        let mut start = None;
        for k in cell.words.clone().filter(|&k| !words[k].alone && !words[k].comment) {
            width += words[k].width + if width > 0 { words[k].gap } else { 0 };
            if words[k].begins.is_some() {
                if cell.separator.is_none() {
                    break;
                }
                (start, width) = (Some(contents), 0);
            }
        }
        let is_empty = cell.words.clone().all(|k| words[k].alone);
        let before = if n > 0 && !is_empty && start.is_none() { spaces(cell.words.start) } else { 0 };
        let after = cell.separator.filter(|_| n > 0 || !is_empty).map_or(0, spaces);
        let is_last = cell.separator.is_none();
        cells.push(Cell { column: cell.column, start, span: cell.span, width: width + before + after, is_last });
    }
    cells
}

/// Divides the contents of a display or a table into rows and the commands between them.
fn items(words: &mut [Word], formula: bool, contents: usize) -> Vec<Item> {
    let mut items = Vec::new();
    let mut row = Row::default();
    let mut column = 0;
    let mut k = 0;
    while k < words.len() {
        if let Some(skipped) = words[k].skipped {
            if skipped.row_ended {
                if !row.cells.is_empty() {
                    items.push(Item::Row(Row { is_partial: true, ..std::mem::take(&mut row) }));
                }
                column = 0;
            }
            column += skipped.cells;
            row.is_partial |= !skipped.row_ended || skipped.cells > 0 || skipped.text;
        }
        if (k == 0 || begins_line(&words[k])) && row.cells.is_empty() {
            let end = line_end(words, k);
            if are_commands(&words[k..end], formula) {
                set_apart(&mut words[k..end], contents);
                items.push(Item::Commands(k..end));
                k = end;
                continue;
            }
        }
        let start = k;
        let continues = |k: usize, words: &[Word]| {
            words.get(k).is_some_and(|w| w.part == Part::Text && (k == start || w.skipped.is_none()))
        };
        while continues(k, words) {
            if formula && begins_line(&words[k]) && (k > start || !row.cells.is_empty()) {
                let end = line_end(words, k);
                let end = (k..end).find(|&n| words[n].part != Part::Text).unwrap_or(end);
                if are_commands(&words[k..end], true) {
                    set_apart(&mut words[k..end], contents);
                    k = end;
                    continue;
                }
            }
            k += 1;
        }
        if formula {
            let is_last = words.get(k).is_none_or(|w| w.part != Part::Separator);
            keep_commands(&mut words[start..k], row.cells.is_empty(), is_last, contents);
        }
        let span = words[start..k].iter().map(|w| w.span).sum();
        let mut cell = RowCell { column, span, words: start..k, separator: None };
        match words.get(k).filter(|w| k == start || w.skipped.is_none()).map(|w| w.part) {
            Some(Part::Separator) => {
                cell.separator = Some(k);
                row.cells.push(cell);
                column += span + 1;
                k += 1;
            }
            Some(Part::RowEnd) => {
                if begins_line(&words[k]) {
                    words[k].indent = Indent::At(contents);
                } else {
                    words[k].at = Break::Never;
                }
                k = after_row(words, k);
                cell.words.end = k;
                row.cells.push(cell);
                items.push(Item::Row(std::mem::take(&mut row)));
                column = 0;
            }
            _ => row.cells.push(cell),
        }
    }
    if !row.cells.is_empty() {
        items.push(Item::Row(row));
    }
    items
}

/// Makes the lines of commands that make nothing, which stand apart from the cell they are in.
fn set_apart(words: &mut [Word], contents: usize) {
    for word in words {
        word.alone = true;
        if word.outermost && word.begins_with_command {
            word.indent = Indent::At(contents);
        } else if let Indent::Following = word.indent {
            word.indent = Indent::At(contents + STEP);
        }
    }
}

/// Sees to it that no line of a cell in a formula gets only commands that make nothing, except
/// those that end a row, such as labels, which are the first to go on a line of their own.
/// A row can also begin with a line of them.
fn keep_commands(cell: &mut [Word], is_first: bool, is_last: bool, contents: usize) {
    let makes_nothing = |w: &Word| !w.typesets && (w.comment || !w.outermost || w.begins_with_command);
    let mut end = cell.iter().rposition(|w| !makes_nothing(w)).map_or(0, |last| last + 1);
    while end < cell.len() && !(cell[end].outermost && cell[end].begins_with_command) {
        end += 1;
    }
    if is_first && end == 0 {
        return set_apart(cell, contents);
    }
    if is_last && end > 0 && end < cell.len() {
        set_apart(&mut cell[end..], contents);
        cell[end].at = cell[end].at.or_first();
    } else {
        end = cell.len();
    }
    let mut is_beginning = true;
    for (k, word) in cell[..end].iter_mut().enumerate() {
        is_beginning |= word.at == Break::Always && word.outermost;
        let nothing = makes_nothing(word);
        let may_begin = word.at == Break::Always || matches!(word.indent, Indent::Argument(_));
        if k > 0 && (is_beginning || nothing) && word.outermost && !may_begin {
            word.at = Break::Never;
        }
        is_beginning &= nothing;
    }
}

/// Whether `word` begins a line of the source outside all brackets, other than as an argument.
fn begins_line(word: &Word) -> bool {
    matches!(word.before, White::LineEnd(_)) && word.outermost && !matches!(word.indent, Indent::Argument(_))
}

/// The first word after `k` that begins a line outside all brackets.
fn line_end(words: &[Word], k: usize) -> usize {
    let ends = |&n: &usize| begins_line(&words[n]) || words[n].skipped.is_some();
    (k + 1..words.len()).find(ends).unwrap_or(words.len())
}

/// Whether `words` are only commands that belong between rows, or that make nothing in a formula.
fn are_commands(words: &[Word], formula: bool) -> bool {
    let makes_nothing = |w: &Word| w.comment || !w.outermost || w.between_rows || formula && !w.typesets;
    let first = &words[0];
    (first.between_rows || first.comment || formula && first.begins_with_command)
        && words.iter().all(|w| w.part == Part::Text && makes_nothing(w))
}

/// The end of what belongs to the command that ends a row, the word `k`: its arguments, and
/// the commands and comments behind it on its line, but not another row.
fn after_row(words: &mut [Word], k: usize) -> usize {
    let line = line_end(words, k);
    let behind = (k + 1..line).find(|&n| words[n].outermost && words[n].before != White::Nothing).unwrap_or(line);
    let is_row = !words[behind..line].iter().all(|w| w.comment) && !are_commands(&words[behind..line], true);
    let end = if is_row { behind } else { line };
    words[k + 1..end].iter_mut().for_each(|w| w.at = Break::Never);
    end
}
