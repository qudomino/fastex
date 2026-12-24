//! Source provenance for typeset material: which file, line and column each
//! character, rule and math character came from. The rule that picks the
//! position is in `docs/core-design.md` ("Source spans").

use crate::engine::Engine;
use crate::input::{InputLevel, TextEdit};
use fastex_display::SpanId;
use fastex_display::spans::{FileIndex, SourceSpan, SpanTable};
use rustc_hash::FxHashMap;
use std::num::NonZeroU32;
use std::path::Path;
use std::rc::Rc;

/// A recorded source position, as an index into [`Spans`]: 0 for none,
/// otherwise one more than the position's index. It is the [`SpanId`] the
/// display list carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span(pub u32);

impl Span {
    pub const NONE: Span = Span(0);

    pub fn id(self) -> Option<SpanId> {
        NonZeroU32::new(self.0).map(SpanId)
    }
}

pub use fastex_record::Pos as SourcePos;

/// What a position in the table is, which decides where text inserted right there leaves
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    /// The end of what was read before it: inserted text comes after it.
    End,
    /// The beginning of a character: inserted text comes before it.
    Start,
}

/// The engine's table of source positions. Equal positions on the same side share one
/// entry, also between a run and a later one that reads the same text again: an edit
/// moves them to the same place, so they stay equal.
pub struct Spans {
    pub enabled: bool,
    files: Vec<Rc<str>>,
    file_index: FxHashMap<Rc<str>, u32>,
    positions: Vec<SourcePos>,
    places: Places,
    latest: (Span, Side),
    pub(crate) call_site: SourcePos,
    pub(crate) shipped: Vec<(usize, Span)>,
}

impl Default for Spans {
    fn default() -> Spans {
        Spans {
            enabled: true,
            files: Vec::new(),
            file_index: FxHashMap::default(),
            positions: Vec::new(),
            places: Places::default(),
            latest: (Span::NONE, Side::End),
            call_site: SourcePos::default(),
            shipped: Vec::new(),
        }
    }
}

type Column = (u32, Side);

/// The spans of a table by file, line and column.
#[derive(Default)]
struct Places {
    /// For each file, for each line, the columns with their spans, in order.
    files: Vec<Vec<Vec<(Column, Span)>>>,
}

impl Places {
    /// The span at `side` of `pos`, which becomes `new` when there is none.
    fn find_or_insert(&mut self, pos: SourcePos, side: Side, new: Span) -> Span {
        let (file, line) = (pos.file as usize - 1, pos.line as usize);
        if self.files.len() <= file {
            self.files.resize_with(file + 1, Vec::new);
        }
        let lines = &mut self.files[file];
        if lines.len() <= line {
            lines.resize_with(line + 1, Vec::new);
        }
        let columns = &mut lines[line];
        let wanted = (pos.column, side);
        let at = match columns.last() {
            Some(&(last, _)) if last >= wanted => columns.partition_point(|&(column, _)| column < wanted),
            _ => columns.len(),
        };
        match columns.get(at) {
            Some(&(column, span)) if column == wanted => span,
            _ => {
                columns.insert(at, (wanted, new));
                new
            }
        }
    }

    fn remove(&mut self, pos: SourcePos, span: Span) {
        let columns = &mut self.files[pos.file as usize - 1][pos.line as usize];
        let from = columns.partition_point(|&((column, _), _)| column < pos.column);
        let at = columns[from..].iter().position(|&(_, s)| s == span).expect("every position has its place");
        columns.remove(from + at);
    }

    /// Moves the places in `file` through an edit of it, and calls `moved` with each that
    /// changes.
    fn follow(&mut self, file: usize, edit: &LineShift, mut moved: impl FnMut(Span, SourcePos)) {
        let Some(lines) = self.files.get_mut(file) else { return };
        let number = file as u32 + 1;
        let last = edit.end.0 as usize;
        let after: Vec<Vec<(Column, Span)>> = lines.split_off(lines.len().min(last + 1));
        let rest = lines.get_mut(last).map(|columns| {
            let first_moved = (edit.end.1, if edit.inserts { Side::Start } else { Side::End });
            let from = columns.partition_point(|&(column, _)| column < first_moved);
            columns.split_off(from)
        });
        let mut put = |line: usize, mut columns: Vec<(Column, Span)>| {
            if lines.len() <= line {
                lines.resize_with(line + 1, Vec::new);
            }
            if lines[line].is_empty() {
                lines[line] = columns;
            } else if !columns.is_empty() {
                lines[line].append(&mut columns);
                lines[line].sort_by_key(|&(column, _)| column);
            }
        };
        let mut rest = rest.unwrap_or_default();
        for ((column, _), span) in &mut rest {
            let to = edit.moved(SourcePos { file: number, line: edit.end.0, column: *column });
            *column = to.column;
            moved(*span, to);
        }
        put(edit.new_end.0 as usize, rest);
        for (line, columns) in after.into_iter().enumerate() {
            let line = edit.new_end.0 + 1 + line as u32;
            if edit.changes_lines() {
                columns.iter().for_each(|&((column, _), span)| moved(span, SourcePos { file: number, line, column }));
            }
            put(line as usize, columns);
        }
    }
}

/// The lengths of a [`Spans`] table at a checkpoint, and the call site then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpansMark {
    files: usize,
    positions: usize,
    call_site: SourcePos,
}

/// The positions of a table set aside while its file names stay in use.
pub(crate) struct SpansAside {
    positions: Vec<SourcePos>,
    places: Places,
    shipped: Vec<(usize, Span)>,
}

impl Spans {
    pub fn file(&mut self, name: &Rc<str>) -> u32 {
        if let Some(&index) = self.file_index.get(name) {
            return index;
        }
        self.files.push(name.clone());
        let index = u32::try_from(self.files.len()).expect("fewer than 2^32 source files");
        self.file_index.insert(name.clone(), index);
        index
    }

    #[inline]
    pub fn intern(&mut self, pos: SourcePos, side: Side) -> Span {
        if pos.file == 0 {
            return Span::NONE;
        }
        let (latest, latest_side) = self.latest;
        if latest_side != side || self.get(latest) != Some(pos) {
            let next = u32::try_from(self.positions.len() + 1).expect("fewer than 2^32 source positions");
            let span = self.places.find_or_insert(pos, side, Span(next));
            if span == Span(next) {
                self.positions.push(pos);
            }
            self.latest = (span, side);
        }
        self.latest.0
    }

    pub fn get(&self, span: Span) -> Option<SourcePos> {
        self.positions.get((span.0 as usize).checked_sub(1)?).copied()
    }

    /// Whether two spans stand for the same position. Different spans do once an edit has
    /// removed the text between them.
    pub fn same_place(&self, a: Span, b: Span) -> bool {
        a == b || self.get(a) == self.get(b)
    }

    pub fn file_name(&self, file: u32) -> Option<&str> {
        self.files.get((file as usize).checked_sub(1)?).map(|n| &**n)
    }

    pub fn file_names(&self) -> Vec<Rc<str>> {
        self.files.clone()
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn mark(&self) -> SpansMark {
        SpansMark { files: self.files.len(), positions: self.positions.len(), call_site: self.call_site }
    }

    pub fn truncate(&mut self, mark: &SpansMark) {
        while self.positions.len() > mark.positions {
            let span = Span(self.positions.len() as u32);
            let pos = self.positions.pop().expect("the table is longer than the mark");
            self.places.remove(pos, span);
        }
        if self.files.len() > mark.files {
            for name in self.files.drain(mark.files..) {
                self.file_index.remove(&name);
            }
        }
        self.call_site = mark.call_site;
    }

    pub(crate) fn set_aside(&mut self) -> SpansAside {
        SpansAside {
            positions: std::mem::take(&mut self.positions),
            places: std::mem::take(&mut self.places),
            shipped: std::mem::take(&mut self.shipped),
        }
    }

    /// Puts back what [`Spans::set_aside`] took when the table was as long as `mark`.
    pub(crate) fn take_back(&mut self, aside: SpansAside, mark: &SpansMark) {
        self.positions = aside.positions;
        self.places = aside.places;
        self.shipped = aside.shipped;
        self.truncate(mark);
    }

    /// Takes the table out, leaving one that a restore can cut without losing positions.
    pub(crate) fn take(&mut self) -> Spans {
        std::mem::replace(self, Spans { enabled: self.enabled, ..Spans::default() })
    }

    /// Puts back a table taken out, except for the call site, which stays.
    pub(crate) fn put_back(&mut self, table: Spans) {
        *self = Spans { call_site: self.call_site, ..table };
    }

    /// Moves every position through `edits`.
    pub(crate) fn follow_edits(&mut self, edits: &[TextEdit]) {
        for edit in edits {
            let moved = LineShift::new(edit);
            for (file, name) in self.files.iter().enumerate() {
                if moved.concerns(name) {
                    self.places.follow(file, &moved, |span, pos| self.positions[span.0 as usize - 1] = pos);
                }
            }
        }
    }

    /// The table in the display list's terms, with ids unchanged.
    pub fn table(&self) -> SpanTable {
        let mut table = SpanTable::default();
        let files: Vec<FileIndex> = self.files.iter().map(|name| table.file(Path::new(&**name))).collect();
        for pos in &self.positions {
            table.push(SourceSpan { file: files[pos.file as usize - 1], line: pos.line, column: Some(pos.column) });
        }
        table
    }
}

fn line_and_column(text: &[u8], at: usize) -> (u32, u32) {
    let before = &text[..at.min(text.len())];
    let line = before.iter().filter(|&&b| b == b'\n').count() as u32 + 1;
    let column = before.iter().rev().take_while(|&&b| b != b'\n').count() as u32;
    (line, column)
}

fn same_file(a: &str, b: &str) -> bool {
    a.strip_prefix("./").unwrap_or(a) == b.strip_prefix("./").unwrap_or(b)
}

/// Moves positions read from an edit's old text to where the same text sits in its new
/// text. Positions before the edit, and those inside it, stay put.
#[derive(Clone)]
pub struct LineShift {
    file: String,
    end: (u32, u32),
    new_end: (u32, u32),
    /// Whether the edit removes nothing.
    inserts: bool,
}

impl LineShift {
    pub fn new(edit: &TextEdit) -> LineShift {
        LineShift {
            file: edit.file.clone(),
            end: line_and_column(&edit.from, edit.range.end),
            new_end: line_and_column(&edit.to, edit.range.start + edit.new_len),
            inserts: edit.range.is_empty(),
        }
    }

    pub fn apply(&self, file: &str, pos: SourcePos) -> SourcePos {
        if self.concerns(file) { self.moved(pos) } else { pos }
    }

    pub fn changes_lines(&self) -> bool {
        self.end.0 != self.new_end.0
    }

    /// The new number of a line of the edited file, some of which is read after the edit.
    pub(crate) fn moved_line(&self, line: u32) -> u32 {
        if line >= self.end.0 { line + self.new_end.0 - self.end.0 } else { line }
    }

    /// Whether the edit was made in `file`.
    pub fn concerns(&self, file: &str) -> bool {
        same_file(&self.file, file)
    }

    /// `pos`, in the edited file, moved through the edit.
    pub fn moved(&self, pos: SourcePos) -> SourcePos {
        let ((end_line, end_column), (new_end_line, new_end_column)) = (self.end, self.new_end);
        if pos.line > end_line {
            SourcePos { line: pos.line + new_end_line - end_line, ..pos }
        } else if pos.line == end_line && pos.column >= end_column {
            SourcePos { line: new_end_line, column: pos.column + new_end_column - end_column, ..pos }
        } else {
            pos
        }
    }
}

/// The moves that `edits` make in each of `files`, in the order of their numbers.
pub(crate) fn moves_by_file(files: &[Rc<str>], edits: &[TextEdit]) -> Vec<Vec<LineShift>> {
    let moves: Vec<LineShift> = edits.iter().map(LineShift::new).collect();
    files.iter().map(|name| moves.iter().filter(|m| m.concerns(name)).cloned().collect()).collect()
}

fn moves_of(moves: &[Vec<LineShift>], file: u32) -> &[LineShift] {
    (file as usize).checked_sub(1).and_then(|i| moves.get(i)).map_or(&[], Vec::as_slice)
}

pub(crate) fn moved_through(moves: &[Vec<LineShift>], pos: SourcePos) -> SourcePos {
    moves_of(moves, pos.file).iter().fold(pos, |p, m| m.moved(p))
}

/// The new number of a line of `file`, some of which is read after the edits.
pub(crate) fn line_moved_through(moves: &[Vec<LineShift>], file: u32, line: u32) -> u32 {
    moves_of(moves, file).iter().fold(line, |line, m| m.moved_line(line))
}

impl Engine {
    /// Where material made now comes from: the token being read when the
    /// innermost input level is a file, otherwise the call site recorded when
    /// the expansion above that file began.
    #[inline]
    pub fn source_span(&mut self) -> Span {
        if !self.spans.enabled {
            return Span::NONE;
        }
        let (pos, side) = match &self.cur {
            InputLevel::File(f) if f.span_file != 0 => {
                let column = f.loc.saturating_sub(1) as u32;
                (SourcePos { file: f.span_file, line: f.line as u32, column }, Side::Start)
            }
            _ => (self.spans.call_site, Side::End),
        };
        self.spans.intern(pos, side)
    }

    #[inline]
    pub(crate) fn note_call_site(&mut self) {
        if let InputLevel::File(f) = &self.cur
            && f.span_file != 0
            && (self.spans.enabled || self.prov.enabled)
        {
            self.spans.call_site = SourcePos { file: f.span_file, line: f.line as u32, column: f.loc as u32 };
        }
    }

    #[inline]
    pub(crate) fn note_shipped_span(&mut self, span: Span) {
        if self.spans.shipped.last().map_or(Span::NONE, |&(_, s)| s) != span {
            self.spans.shipped.push((self.dvi.pos(), span));
        }
    }

    pub fn span_table(&self) -> SpanTable {
        self.spans.table()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(file: u32, line: u32, column: u32) -> SourcePos {
        SourcePos { file, line, column }
    }

    #[test]
    fn consecutive_equal_positions_share_a_span() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let a = spans.intern(pos(main, 3, 0), Side::Start);
        assert_eq!(spans.intern(pos(main, 3, 0), Side::Start), a);
        let b = spans.intern(pos(main, 3, 6), Side::Start);
        assert_ne!(a, b);
        assert_eq!(spans.intern(pos(0, 3, 6), Side::Start), Span::NONE);
        assert_eq!(spans.get(b), Some(pos(main, 3, 6)));
        let table = spans.table();
        let resolved = table.get(b.id().unwrap()).unwrap();
        assert_eq!((resolved.line, resolved.column), (3, Some(6)));
        assert_eq!(table.path(resolved.file), Some(Path::new("main.tex")));
    }

    #[test]
    fn text_read_again_after_edits_gets_the_spans_it_had() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let mut places = [(1, 0), (2, 0), (2, 4), (3, 0), (3, 6), (5, 2)].map(|(l, c)| pos(main, l, c));
        let ids = places.map(|p| spans.intern(p, Side::Start));
        assert_eq!(places.map(|p| spans.intern(p, Side::Start)), ids);
        let edit = |from: &str, range: std::ops::Range<usize>, new: &str| {
            let mut to = from.to_string();
            to.replace_range(range.clone(), new);
            let edit = TextEdit {
                file: "main.tex".to_string(),
                from: Rc::from(from.as_bytes()),
                to: Rc::from(to.as_bytes()),
                range,
                new_len: new.len(),
            };
            (edit, to)
        };
        let text = "a\nbcd ef\nghijk lm\n\n  n\n";
        let mut current = text.to_string();
        for (range, new) in
            [(4..4, "x"), (4..5, ""), (2..2, "o\np\n"), (2..6, ""), (5..16, " "), (5..6, "d\nq\nrst uv")]
        {
            let (edit, to) = edit(&current, range, new);
            current = to;
            places = places.map(|place| LineShift::new(&edit).apply("main.tex", place));
            spans.follow_edits(&[edit]);
            for (id, place) in ids.into_iter().zip(places) {
                assert_eq!(spans.get(id), Some(place), "after an edit to {current:?}");
                let again = spans.intern(place, Side::Start);
                assert_eq!(spans.get(again), Some(place), "after an edit to {current:?}");
            }
            assert_eq!(spans.len(), ids.len(), "after an edit to {current:?}");
        }
    }

    #[test]
    fn spans_whose_text_an_edit_removed_can_stand_for_one_place() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let (one, two, later) = (pos(main, 1, 2), pos(main, 1, 6), pos(main, 1, 10));
        let [one, two, later] = [one, two, later].map(|place| spans.intern(place, Side::Start));
        assert!(!spans.same_place(one, two));
        spans.follow_edits(&[TextEdit {
            file: "main.tex".to_string(),
            from: Rc::from(&b"a one two later"[..]),
            to: Rc::from(&b"a later"[..]),
            range: 2..10,
            new_len: 0,
        }]);
        assert!(one != later && spans.same_place(one, later));
        assert!(!spans.same_place(two, later));
    }

    #[test]
    fn text_inserted_between_a_command_and_a_character_moves_only_the_character() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let between = pos(main, 1, 4);
        let [end, start] = [Side::End, Side::Start].map(|side| spans.intern(between, side));
        assert!(end != start && spans.same_place(end, start));
        let edit = |from: &'static [u8], to: &'static [u8], range: std::ops::Range<usize>, new_len| TextEdit {
            file: "main.tex".to_string(),
            from: Rc::from(from),
            to: Rc::from(to),
            range,
            new_len,
        };
        spans.follow_edits(&[edit(b"\\foo.", b"\\foo~~.", 4..4, 2)]);
        assert_eq!((spans.get(end), spans.get(start)), (Some(between), Some(pos(main, 1, 6))));
        assert_eq!(spans.intern(between, Side::End), end);
        assert_eq!(spans.intern(pos(main, 1, 6), Side::Start), start);
        spans.follow_edits(&[edit(b"\\foo~~.", b"\\x~~.", 1..4, 1)]);
        assert_eq!((spans.get(end), spans.get(start)), (Some(pos(main, 1, 2)), Some(pos(main, 1, 4))));
    }

    #[test]
    fn truncating_to_a_mark_forgets_later_positions_and_files() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        spans.intern(pos(main, 1, 0), Side::Start);
        let mark = spans.mark();
        let chapter = spans.file(&Rc::from("chapter.tex"));
        spans.intern(pos(chapter, 1, 0), Side::Start);
        spans.intern(pos(main, 1, 4), Side::Start);
        spans.truncate(&mark);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans.file(&Rc::from("other.tex")), 2);
        assert_eq!(spans.intern(pos(main, 1, 4), Side::Start), Span(2));
    }

    #[test]
    fn positions_kept_across_a_restore_follow_later_edits() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let first = spans.intern(pos(main, 1, 0), Side::Start);
        let later = spans.intern(pos(main, 3, 2), Side::Start);
        let edit = TextEdit {
            file: "./main.tex".to_string(),
            from: Rc::from(&b"one two\nthree\nfour\n"[..]),
            to: Rc::from(&b"one two\nthree\nmore\nfour\n"[..]),
            range: 14..14,
            new_len: 5,
        };
        let table = spans.take();
        spans.put_back(table);
        spans.follow_edits(&[edit]);
        assert_eq!(spans.get(first), Some(pos(main, 1, 0)));
        assert_eq!(spans.get(later), Some(pos(main, 4, 2)));
    }
}
