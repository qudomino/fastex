//! Columns lined up at their separators.

use unicode_width::UnicodeWidthStr;

use super::structure::Structure;
use super::{Kind, Line, Place};

/// A row of a table once lined up: its line, its width after the indentation, and the
/// widths of the white space before the tokens at these places.
pub struct Row {
    pub line: usize,
    pub width: usize,
    pub gaps: Vec<(Place, usize)>,
}

/// What stands between two separators.
struct Cell {
    /// The tokens, without the white space around them.
    from: usize,
    to: usize,
    space_before: bool,
    space_after: bool,
    /// Without the white space around it.
    width: usize,
}

impl Cell {
    fn is_empty(&self) -> bool {
        self.from == self.to
    }

    /// The width with one space where there is white space.
    fn outer_width(&self) -> usize {
        let spaces = usize::from(self.space_before) + usize::from(self.space_after);
        self.width + if self.is_empty() { spaces.min(1) } else { spaces }
    }
}

/// The rows of frame `f` lined up, or `None` when a row takes several lines or white
/// space would have to be added where there is none.
pub fn columns(text: &str, lines: &[Line], structure: &Structure, off: &[bool], f: usize) -> Option<Vec<Row>> {
    let frame = &structure.frames[f];
    let rows = structure.rows(lines, f);
    if rows.len() < 2 || frame.row_end.is_none() || rows[0].0 == frame.open.0 {
        return None;
    }
    let mut unfinished = false;
    for i in frame.open.0 + 1..=frame.close.0 {
        let line = &lines[i];
        if !line.is_code() || (i, 0) == frame.close {
            continue;
        }
        if unfinished || off[i] || !line.indentable || structure.around_line(i) != Some(f) {
            return None;
        }
        let is_row = rows.iter().any(|r| r.0 == i);
        let is_text = matches!(line.tokens.first(), Some(t) if t.kind == Kind::Text);
        unfinished = (is_row || is_text) && !structure.ends_row(lines, f, i);
    }
    let table: Vec<(usize, Vec<Cell>)> =
        rows.iter().map(|&(i, _)| (i, cells(text, &lines[i], &structure.cells(lines, f, i)))).collect();
    let most = table.iter().map(|(_, cells)| cells.len()).max()?;
    let mut widths = vec![0; most - 1];
    for (_, cells) in table.iter().filter(|(_, cells)| cells.len() == most) {
        for (width, cell) in widths.iter_mut().zip(cells) {
            *width = cell.outer_width().max(*width);
        }
    }
    table.iter().map(|(i, cells)| row(*i, &lines[*i], cells, &widths, most)).collect()
}

fn cells(text: &str, line: &Line, separators: &[usize]) -> Vec<Cell> {
    let tokens = &line.tokens;
    let end = tokens.iter().position(|t| t.kind == Kind::Comment).unwrap_or(tokens.len());
    let mut cells = Vec::with_capacity(separators.len() + 1);
    let mut start = 0;
    for &to in separators.iter().chain([&end]) {
        let is_space = |t: usize| matches!(tokens[t].kind, Kind::Space { .. });
        let space_before = start < to && is_space(start);
        let from = start + usize::from(space_before);
        let space_after = from < to && is_space(to - 1);
        let last = to - usize::from(space_after);
        let width = tokens[from..last]
            .iter()
            .map(|t| if matches!(t.kind, Kind::Space { .. }) { 1 } else { text[t.start..t.end].width() })
            .sum();
        cells.push(Cell { from, to: last, space_before, space_after, width });
        start = to + 1;
    }
    cells
}

fn row(i: usize, line: &Line, cells: &[Cell], widths: &[usize], most: usize) -> Option<Row> {
    let mut gaps: Vec<(Place, usize)> = Vec::new();
    let mut width = 0;
    let mut fits = true;
    for (c, cell) in cells.iter().enumerate() {
        let is_last = c + 1 == cells.len();
        let separator = cells.get(c + 1).map(|next| next.from - usize::from(next.space_before) - 1);
        let own = cell.outer_width();
        let aligned = widths.get(c).copied().filter(|_| !is_last);
        fits &= aligned.is_none_or(|w| own <= w);
        if !fits && cells.len() == most {
            return None;
        }
        let padding = if fits { aligned.map_or(0, |w| w - own) } else { 0 };
        if cell.space_before && !cell.is_empty() {
            gaps.push(((i, cell.from), 1));
        }
        for (t, token) in line.tokens.iter().enumerate().take(cell.to).skip(cell.from) {
            if matches!(token.kind, Kind::Space { .. }) {
                gaps.push(((i, t + 1), 1));
            }
        }
        if let Some(separator) = separator {
            let has_space = cell.space_after || cell.is_empty() && (cell.space_before || c == 0);
            if padding > 0 && !has_space {
                return None;
            }
            let space = usize::from(cell.space_after || cell.is_empty() && cell.space_before);
            if has_space {
                gaps.push(((i, separator), space + padding));
            }
        }
        width += own + padding + usize::from(!is_last);
    }
    Some(Row { line: i, width, gaps })
}
