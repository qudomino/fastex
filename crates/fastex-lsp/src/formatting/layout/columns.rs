//! How wide the columns of a table are.

use std::collections::{BTreeMap, BTreeSet};

use super::STEP;

/// The part of a line that a table which does not fit leaves at least to its last column.
const LAST_COLUMN: usize = 4;

/// A cell as it would stand on one line.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub column: usize,
    /// Where it begins, if that is not where its column does.
    pub start: Option<usize>,
    /// How many of the following columns it covers as well.
    pub span: usize,
    /// With the white space around it.
    pub width: usize,
    /// No separator follows it.
    pub is_last: bool,
}

/// The columns at which the separators stand, by the number of the column that each begins.
/// The first column has none, and its place is where the text of the rows begins.
///
/// Every column is as wide as its widest cell if all rows then fit on their lines. Otherwise
/// the table is to take as few lines as possible, where a cell that is wider than its column
/// has a line of its own, which counts twice since it breaks up the row, and the last cell of
/// a row is continued on more lines.
pub fn places(cells: &[Cell], start: usize, limit: usize) -> Vec<usize> {
    let count = cells.iter().filter(|c| !c.is_last).map(|c| c.column + c.span + 1).max().unwrap_or(0);
    let natural = natural(cells, start, count);
    let text = |column: usize| natural[column] + usize::from(column > 0);
    if cells.iter().filter(|c| c.is_last).all(|c| text(c.column) + c.width <= limit) {
        return natural;
    }
    fewest_lines(cells, start, limit, count)
}

fn natural(cells: &[Cell], start: usize, count: usize) -> Vec<usize> {
    let mut places = vec![start];
    for next in 1..=count {
        let text = |column: usize| places[column] + usize::from(column > 0);
        let ends = cells.iter().filter(|c| !c.is_last && c.column + c.span + 1 == next);
        let place = ends.map(|c| c.start.unwrap_or(text(c.column)) + c.width).max().unwrap_or(0);
        places.push(place.max(places[next - 1] + usize::from(next > 1)));
    }
    places
}

/// How many more lines than one a cell takes if its first line has `room` columns, `before`
/// of them for white space before the text.
fn more_lines(width: usize, room: usize, before: usize) -> usize {
    match width.saturating_sub(room) {
        0 => 0,
        rest => rest.div_ceil(room.saturating_sub(before + STEP).max(1)),
    }
}

/// What a choice of widths costs; the least is the best.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Cost {
    /// By how much the last column has too little room.
    excess: usize,
    lines: usize,
    /// The cells that are wider than their columns.
    overflowing: usize,
}

fn fewest_lines(cells: &[Cell], start: usize, limit: usize, count: usize) -> Vec<usize> {
    let room = |text: usize| limit.saturating_sub(text);
    let continued = |column: usize, text: usize| -> usize {
        let own = cells.iter().filter(|c| c.column == column && (c.is_last || c.span == 0));
        own.map(|c| more_lines(c.width, room(text), usize::from(column > 0))).sum()
    };
    let mut best: Vec<BTreeMap<usize, (Cost, usize)>> = vec![BTreeMap::from([(start, (Cost::default(), 0))])];
    for column in 0..count {
        let own = || cells.iter().filter(|c| c.column == column && !c.is_last && c.span == 0);
        let mut next: BTreeMap<usize, (Cost, usize)> = BTreeMap::new();
        for (&place, &(cost, _)) in &best[column] {
            let text = place + usize::from(column > 0);
            let lines = cost.lines + continued(column, text);
            let mut widths: Vec<usize> =
                own().map(|c| c.start.map_or(c.width, |start| (start + c.width).saturating_sub(text))).collect();
            widths.sort_unstable();
            let least = widths.last().map_or(STEP, |&widest| widest.min(STEP));
            let candidates: BTreeSet<usize> = widths.iter().copied().filter(|&w| w <= limit).chain([least]).collect();
            for &width in candidates.range(least..) {
                let overflowing = widths.len() - widths.partition_point(|&w| w <= width);
                let cost = Cost { lines: lines + 2 * overflowing, overflowing: cost.overflowing + overflowing, ..cost };
                let entry = next.entry(text + width).or_insert((cost, place));
                *entry = (*entry).min((cost, place));
            }
        }
        best.push(next);
    }
    let widest = cells.iter().filter(|c| c.is_last && c.column == count).map(|c| c.width).max().unwrap_or(0);
    let last = best[count].iter().map(|(&place, &(cost, _))| {
        let text = place + usize::from(count > 0);
        let excess = (text + widest.min(limit / LAST_COLUMN)).saturating_sub(limit);
        (Cost { excess, lines: cost.lines + continued(count, text), ..cost }, place)
    });
    let mut places = vec![last.min().map_or(start, |(_, place)| place)];
    for column in (1..=count).rev() {
        places.push(best[column][&places[places.len() - 1]].1);
    }
    places.reverse();
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(column: usize, width: usize, is_last: bool) -> Cell {
        Cell { column, start: None, span: 0, width, is_last }
    }

    #[test]
    fn columns_are_as_wide_as_their_widest_cells_if_the_rows_fit() {
        let cells = [cell(0, 3, false), cell(1, 5, true), cell(0, 7, false), cell(1, 60, true)];
        assert_eq!(places(&cells, 2, 80), [2, 9]);
    }

    #[test]
    fn a_long_cell_gets_a_line_of_its_own_if_the_last_ones_need_the_room() {
        let cells = [cell(0, 5, false), cell(1, 40, true), cell(0, 60, false), cell(1, 40, true)];
        assert_eq!(places(&cells, 2, 80), [2, 7]);
    }

    #[test]
    fn a_long_last_cell_is_continued_rather_than_the_other_columns_narrowed() {
        let cells = [cell(0, 9, false), cell(1, 90, true), cell(0, 5, false), cell(1, 4, true)];
        assert_eq!(places(&cells, 2, 80), [2, 11]);
    }

    #[test]
    fn a_cell_over_several_columns_widens_the_last_of_them() {
        let wide = Cell { column: 0, start: None, span: 1, width: 20, is_last: false };
        let cells = [wide, cell(2, 4, true), cell(0, 5, false), cell(1, 5, false), cell(2, 4, true)];
        assert_eq!(places(&cells, 0, 80), [0, 5, 20]);
    }

    /// Rows of the widths of their cells, without the white space around them.
    fn table(rows: &[[usize; 4]]) -> Vec<Cell> {
        let cells = rows.iter().flat_map(|row| row.iter().enumerate());
        cells
            .map(|(n, &width)| {
                let spaces = usize::from(n > 0) + usize::from(n < 3);
                cell(n, width + spaces, n == 3)
            })
            .collect()
    }

    #[test]
    fn few_cells_are_wider_than_their_columns() {
        let rows = [[4, 8, 14, 10], [7, 12, 24, 2], [3, 7, 24, 55], [18, 20, 35, 2], [8, 9, 32, 26], [4, 3, 9, 26]];
        assert_eq!(places(&table(&rows), 2, 80), [2, 11, 26, 53]);
    }

    #[test]
    fn the_last_column_keeps_room() {
        let mut cells: Vec<Cell> = (0..6).map(|column| cell(column, 15, false)).collect();
        cells.push(cell(6, 30, true));
        let places = places(&cells, 2, 80);
        assert!(places[6] + 1 + 80 / LAST_COLUMN <= 80, "{places:?}");
    }
}
