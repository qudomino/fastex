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

/// `file` is 0 for no file, otherwise one more than the index of the name in
/// [`Spans::files`]; `line` counts from 1 and `column` is a byte offset into
/// the line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SourcePos {
    pub file: u32,
    pub line: u32,
    pub column: u32,
}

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
    shipped: Vec<(usize, Span)>,
}

/// The positions a table held past a mark, kept across a restore so that pages
/// reused from the abandoned run can still be resolved.
pub struct DetachedSpans {
    first: u32,
    files: Vec<Rc<str>>,
    positions: Vec<SourcePos>,
}

impl DetachedSpans {
    /// The positions of a whole table detached from its first entry that come
    /// after `mark`.
    pub fn after(&self, mark: &SpansMark) -> DetachedSpans {
        self.from_id(mark.positions as u32 + 1)
    }

    /// The positions of a whole detached table from span id `first` on.
    pub fn from_id(&self, first: u32) -> DetachedSpans {
        assert_eq!(self.first, 1, "only a whole detached table can be cut");
        let from = (first as usize).saturating_sub(1).min(self.positions.len());
        DetachedSpans { first: from as u32 + 1, files: self.files.clone(), positions: self.positions[from..].to_vec() }
    }
}

/// Maps span ids of reused pages to the ids their positions were given again.
#[derive(Clone, Copy, Debug)]
pub struct Rebase {
    first: u32,
    end: u32,
    to: u32,
}

impl Rebase {
    pub fn map(&self, id: Option<SpanId>) -> Option<SpanId> {
        let id = id?;
        let n = id.0.get();
        if n < self.first || n >= self.end {
            return Some(id);
        }
        NonZeroU32::new(n - self.first + self.to).map(SpanId)
    }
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
        if self.files.len() > mark.files {
            for name in self.files.drain(mark.files..) {
                self.file_index.remove(&name);
            }
        }
        self.call_site = mark.call_site;
    }

    pub(crate) fn set_aside(&mut self) -> SpansAside {
        SpansAside { positions: std::mem::take(&mut self.positions), shipped: std::mem::take(&mut self.shipped) }
    }

    /// Puts back what [`Spans::set_aside`] took when the table was as long as `mark`.
    pub(crate) fn take_back(&mut self, aside: SpansAside, mark: &SpansMark) {
        self.positions = aside.positions;
        self.shipped = aside.shipped;
        self.truncate(mark);
    }

    pub fn detach_all(&self) -> DetachedSpans {
        DetachedSpans { first: 1, files: self.files.clone(), positions: self.positions.clone() }
    }

    pub fn detach(&self, mark: &SpansMark) -> DetachedSpans {
        DetachedSpans {
            first: mark.positions as u32 + 1,
            files: self.files.clone(),
            positions: self.positions[mark.positions.min(self.positions.len())..].to_vec(),
        }
    }

    /// Appends `detached`'s positions, each passed through `shift` with its
    /// file name, and returns how to renumber the ids that referred to them.
    pub fn reattach(&mut self, detached: &DetachedSpans, shift: impl Fn(&str, SourcePos) -> SourcePos) -> Rebase {
        let to = self.positions.len() as u32 + 1;
        let mut files: Vec<Option<u32>> = vec![None; detached.files.len()];
        for pos in &detached.positions {
            let name = &detached.files[pos.file as usize - 1];
            let file = *files[pos.file as usize - 1].get_or_insert_with(|| self.file(name));
            self.positions.push(SourcePos { file, ..shift(name, *pos) });
        }
        Rebase { first: detached.first, end: detached.first + detached.positions.len() as u32, to }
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

/// Moves a position read from `edit`'s old text to where the same text sits in
/// its new text. Positions before the edit, and those inside it, stay put.
pub fn shift_through(edit: &TextEdit, file: &str, pos: SourcePos) -> SourcePos {
    LineShift::new(edit).apply(file, pos)
}

/// [`shift_through`] for one edit, with the edit's lines found once, for moving
/// many positions.
pub struct LineShift {
    file: String,
    end: (u32, u32),
    new_end: (u32, u32),
}

impl LineShift {
    pub fn new(edit: &TextEdit) -> LineShift {
        LineShift {
            file: edit.file.clone(),
            end: line_and_column(&edit.from, edit.range.end),
            new_end: line_and_column(&edit.to, edit.range.start + edit.new_len),
        }
    }

    pub fn apply(&self, file: &str, pos: SourcePos) -> SourcePos {
        if !same_file(&self.file, file) {
            return pos;
        }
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
    fn reattached_positions_follow_the_edit_and_get_new_ids() {
        let mut spans = Spans::default();
        let main = spans.file(&Rc::from("main.tex"));
        spans.intern(pos(main, 1, 0));
        let mark = spans.mark();
        spans.intern(pos(main, 1, 6));
        let later = spans.intern(pos(main, 3, 2));
        let detached = spans.detach(&mark);
        spans.truncate(&mark);
        let old_first = Span(mark.positions as u32 + 1);
        spans.intern(pos(main, 1, 6));
        let edit = TextEdit {
            file: "./main.tex".to_string(),
            from: Rc::from(&b"one two\nthree\nfour\n"[..]),
            to: Rc::from(&b"one two\nthree\nmore\nfour\n"[..]),
            range: 14..14,
            new_len: 5,
        };
        let rebase = spans.reattach(&detached, |name, p| shift_through(&edit, name, p));
        let moved = rebase.map(later.id()).unwrap();
        assert_eq!(spans.get(Span(moved.0.get())), Some(pos(main, 4, 2)));
        let unmoved = rebase.map(old_first.id()).unwrap();
        assert_eq!(spans.get(Span(unmoved.0.get())), Some(pos(main, 1, 6)));
        assert_eq!(rebase.map(Span(1).id()), Span(1).id(), "ids before the mark are shared and stay");
    }
}
