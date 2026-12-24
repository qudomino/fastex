//! Source provenance for typeset material: which file, line and column each
//! character, rule and math character came from. The rule that picks the
//! position is in `docs/core-design.md` ("Source spans").

use crate::engine::Engine;
use crate::input::{InputLevel, TextEdit};
use fastex_display::SpanId;
use fastex_display::spans::{FileIndex, SourceSpan, SpanTable};
use rustc_hash::{FxHashMap, FxHashSet};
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

/// The engine's append-only table of source positions. Consecutive equal
/// positions share one entry, so a word read straight from a file costs one
/// entry and a macro's whole expansion one more.
pub struct Spans {
    pub enabled: bool,
    files: Vec<Rc<str>>,
    file_index: FxHashMap<Rc<str>, u32>,
    positions: Vec<SourcePos>,
    pub(crate) call_site: SourcePos,
    pub(crate) shipped: Vec<(usize, Span)>,
    /// How many of the edits to the texts the positions have been moved through.
    edits_followed: usize,
    /// The spans whose text the edits followed since [`Spans::forget_replaced`] replaced, so
    /// that where it is now is not known.
    replaced: FxHashSet<Span>,
}

impl Default for Spans {
    fn default() -> Spans {
        Spans {
            enabled: true,
            files: Vec::new(),
            file_index: FxHashMap::default(),
            positions: Vec::new(),
            call_site: SourcePos::default(),
            shipped: Vec::new(),
            edits_followed: 0,
            replaced: FxHashSet::default(),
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
    pub fn intern(&mut self, pos: SourcePos) -> Span {
        if pos.file == 0 {
            return Span::NONE;
        }
        if self.positions.last() != Some(&pos) {
            self.positions.push(pos);
        }
        Span(u32::try_from(self.positions.len()).expect("fewer than 2^32 source positions"))
    }

    pub fn get(&self, span: Span) -> Option<SourcePos> {
        self.positions.get((span.0 as usize).checked_sub(1)?).copied()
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
        self.positions.truncate(mark.positions);
        self.replaced.retain(|span| span.0 as usize <= mark.positions);
        if self.files.len() > mark.files {
            for name in self.files.drain(mark.files..) {
                self.file_index.remove(&name);
            }
        }
        self.call_site = mark.call_site;
    }

    /// Takes the table out, leaving one that a restore can cut without losing positions.
    pub(crate) fn take(&mut self) -> Spans {
        std::mem::replace(self, Spans { enabled: self.enabled, ..Spans::default() })
    }

    /// Puts back a table taken out, except for the call site, which stays.
    pub(crate) fn put_back(&mut self, table: Spans) {
        *self = Spans { call_site: self.call_site, ..table };
    }

    /// Moves every position through the edits made since the last call.
    pub(crate) fn follow_edits(&mut self, edits: &[TextEdit]) {
        for edit in &edits[self.edits_followed.min(edits.len())..] {
            let moved = LineShift::new(edit);
            let concerned: Vec<bool> = self.files.iter().map(|name| moved.concerns(name)).collect();
            for (i, pos) in self.positions.iter_mut().enumerate() {
                if concerned[pos.file as usize - 1] {
                    if moved.replaces(*pos) {
                        self.replaced.insert(Span(i as u32 + 1));
                    }
                    *pos = moved.moved(*pos);
                }
            }
        }
        self.edits_followed = edits.len();
    }

    pub(crate) fn is_replaced(&self, span: SpanId) -> bool {
        self.replaced.contains(&Span(span.0.get()))
    }

    /// Called when the engine is given other texts, which have edits of their own.
    pub(crate) fn forget_edits(&mut self) {
        self.edits_followed = 0;
        self.replaced.clear();
    }

    /// Called once nothing the host keeps refers to text that edits have replaced.
    pub(crate) fn forget_replaced(&mut self) {
        self.replaced.clear();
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
    start: (u32, u32),
    end: (u32, u32),
    new_end: (u32, u32),
}

impl LineShift {
    pub fn new(edit: &TextEdit) -> LineShift {
        LineShift {
            file: edit.file.clone(),
            start: line_and_column(&edit.from, edit.range.start),
            end: line_and_column(&edit.from, edit.range.end),
            new_end: line_and_column(&edit.to, edit.range.start + edit.new_len),
        }
    }

    pub fn apply(&self, file: &str, pos: SourcePos) -> SourcePos {
        if self.concerns(file) { self.moved(pos) } else { pos }
    }

    pub fn changes_lines(&self) -> bool {
        self.end.0 != self.new_end.0
    }

    /// Whether the edit was made in `file`.
    pub fn concerns(&self, file: &str) -> bool {
        same_file(&self.file, file)
    }

    /// Whether what is at `pos`, in the edited file, is or touches the text the edit replaced.
    /// The edit does not say where that is afterwards: a position is a character's or the end
    /// of a command's name, and at either end of the text it depends on which.
    fn replaces(&self, pos: SourcePos) -> bool {
        (self.start..=self.end).contains(&(pos.line, pos.column))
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

pub(crate) fn moved_through(moves: &[Vec<LineShift>], pos: SourcePos) -> SourcePos {
    let moves = (pos.file as usize).checked_sub(1).and_then(|i| moves.get(i));
    moves.map_or(pos, |moves| moves.iter().fold(pos, |p, m| m.moved(p)))
}

/// Whether an edit replaced what was at `pos`.
pub(crate) fn replaced_by(moves: &[Vec<LineShift>], mut pos: SourcePos) -> bool {
    let moves = (pos.file as usize).checked_sub(1).and_then(|i| moves.get(i));
    moves.is_some_and(|moves| {
        moves.iter().any(|m| {
            let replaced = m.replaces(pos);
            pos = m.moved(pos);
            replaced
        })
    })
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
        let pos = match &self.cur {
            InputLevel::File(f) if f.span_file != 0 => {
                SourcePos { file: f.span_file, line: f.line as u32, column: f.loc.saturating_sub(1) as u32 }
            }
            _ => self.spans.call_site,
        };
        self.spans.intern(pos)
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
        let a = spans.intern(pos(main, 3, 0));
        assert_eq!(spans.intern(pos(main, 3, 0)), a);
        let b = spans.intern(pos(main, 3, 6));
        assert_ne!(a, b);
        assert_eq!(spans.intern(pos(0, 3, 6)), Span::NONE);
        assert_eq!(spans.get(b), Some(pos(main, 3, 6)));
        let table = spans.table();
        let resolved = table.get(b.id().unwrap()).unwrap();
        assert_eq!((resolved.line, resolved.column), (3, Some(6)));
        assert_eq!(table.path(resolved.file), Some(Path::new("main.tex")));
    }

    #[test]
    fn truncating_to_a_mark_forgets_later_positions_and_files() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        spans.intern(pos(main, 1, 0));
        let mark = spans.mark();
        let chapter = spans.file(&Rc::from("chapter.tex"));
        spans.intern(pos(chapter, 1, 0));
        spans.truncate(&mark);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans.file(&Rc::from("other.tex")), 2);
    }

    #[test]
    fn positions_kept_across_a_restore_follow_later_edits_once() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let first = spans.intern(pos(main, 1, 0));
        let later = spans.intern(pos(main, 3, 2));
        let edit = TextEdit {
            file: "./main.tex".to_string(),
            from: Rc::from(&b"one two\nthree\nfour\n"[..]),
            to: Rc::from(&b"one two\nthree\nmore\nfour\n"[..]),
            range: 14..14,
            new_len: 5,
        };
        let table = spans.take();
        spans.put_back(table);
        let edits = [edit];
        spans.follow_edits(&edits);
        spans.follow_edits(&edits);
        assert_eq!(spans.get(first), Some(pos(main, 1, 0)));
        assert_eq!(spans.get(later), Some(pos(main, 4, 2)));
    }

    #[test]
    fn what_an_edit_replaces_or_touches_has_no_known_place_afterwards() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        let at = |column| pos(main, 1, column);
        let made = [3, 4, 5, 7, 8].map(|column| spans.intern(at(column)));
        let edit = TextEdit {
            file: "main.tex".to_string(),
            from: Rc::from(&b"one two three\n"[..]),
            to: Rc::from(&b"one 2 three\n"[..]),
            range: 4..7,
            new_len: 1,
        };
        let moves = moves_by_file(&spans.file_names(), std::slice::from_ref(&edit));
        let expected = [false, true, true, true, false];
        assert_eq!([3, 4, 5, 7, 8].map(|column| replaced_by(&moves, at(column))), expected);
        spans.follow_edits(&[edit]);
        assert_eq!(made.map(|span| spans.is_replaced(span.id().unwrap())), expected);
        spans.forget_replaced();
        assert!(!spans.is_replaced(made[2].id().unwrap()));
    }
}
