//! Where items came from, for moving between a page and its source.
//!
//! An engine that attributes items to source positions interns each position
//! here with [`SpanTable::span`] and stores the returned [`SpanId`] in
//! [`Item::span`](crate::Item::span). A viewer turns a clicked item back into its
//! file, line and column, and gathers the items of a source line to show where it
//! landed on the page.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::SpanId;

/// Index into [`SpanTable::files`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileIndex(pub u32);

/// A position in a source file. `line` counts from 1. `column` is a byte offset
/// into the line counted from 0, or `None` when only the line is known, as for
/// TeX's `\inputlineno`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceSpan {
    pub file: FileIndex,
    pub line: u32,
    pub column: Option<u32>,
}

/// The source positions behind the [`SpanId`]s of one build's pages.
///
/// File paths are the ones the engine opened: absolute, or relative to the
/// directory the job ran in. The table only grows during a build, so ids handed
/// out early stay valid on every later page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpanTable {
    files: Vec<PathBuf>,
    file_index: HashMap<PathBuf, FileIndex>,
    spans: Vec<SourceSpan>,
    span_index: HashMap<SourceSpan, SpanId>,
}

impl SpanTable {
    /// The index of `path`, adding it on first use.
    pub fn file(&mut self, path: &Path) -> FileIndex {
        if let Some(&index) = self.file_index.get(path) {
            return index;
        }
        let index = FileIndex(u32::try_from(self.files.len()).expect("fewer than 2^32 source files"));
        self.files.push(path.to_path_buf());
        self.file_index.insert(path.to_path_buf(), index);
        index
    }

    /// The id of `span`, adding it on first use; equal spans share an id.
    pub fn span(&mut self, span: SourceSpan) -> SpanId {
        if let Some(&id) = self.span_index.get(&span) {
            return id;
        }
        let next = u32::try_from(self.spans.len() + 1).ok().and_then(std::num::NonZeroU32::new);
        let id = SpanId(next.expect("fewer than 2^32 - 1 source spans"));
        self.spans.push(span);
        self.span_index.insert(span, id);
        id
    }

    /// Appends `span` as the next id without looking for an equal span, for an
    /// engine whose ids are already positions in its own table.
    pub fn push(&mut self, span: SourceSpan) -> SpanId {
        let next = u32::try_from(self.spans.len() + 1).ok().and_then(std::num::NonZeroU32::new);
        let id = SpanId(next.expect("fewer than 2^32 - 1 source spans"));
        self.spans.push(span);
        self.span_index.entry(span).or_insert(id);
        id
    }

    pub fn get(&self, id: SpanId) -> Option<SourceSpan> {
        self.spans.get(id.0.get() as usize - 1).copied()
    }

    pub fn path(&self, file: FileIndex) -> Option<&Path> {
        self.files.get(file.0 as usize).map(PathBuf::as_path)
    }

    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_spans_share_an_id_and_resolve_back() {
        let mut table = SpanTable::default();
        let main = table.file(Path::new("main.tex"));
        let chapter = table.file(Path::new("chapter.tex"));
        assert_eq!(table.file(Path::new("main.tex")), main);
        let a = table.span(SourceSpan { file: main, line: 3, column: Some(4) });
        let b = table.span(SourceSpan { file: chapter, line: 3, column: None });
        assert_ne!(a, b);
        assert_eq!(table.span(SourceSpan { file: main, line: 3, column: Some(4) }), a);
        assert_eq!(table.get(b), Some(SourceSpan { file: chapter, line: 3, column: None }));
        assert_eq!(table.path(chapter), Some(Path::new("chapter.tex")));
    }
}
