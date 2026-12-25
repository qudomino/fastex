//! Formatting of `.tex` and `.bib` files (`docs/formatting.md`). [`facts`] takes from the
//! record of a build what white space of a `.tex` file may change; [`layout`] decides what
//! the text is to look like. [`databases`] does both for `.bib` files, which need no build.

mod databases;
mod facts;
mod layout;

use std::path::Path;
use std::sync::Arc;

use lsp_types::{Position, Range, TextEdit};

use crate::analysis::Index;
use crate::source::Doc;

/// The comment that leaves the paragraph, environment or entry after it as it is.
const OFF: &str = "fastex: format off";

/// The comments around lines that stay as they are. latexindent has the same ones.
const NOINDENT: [&str; 2] = [r"\begin{noindent}", r"\end{noindent}"];

/// How a source is to be formatted.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// Whether paragraphs and the values of `.bib` files are refilled.
    pub refill: bool,
    /// The column that lines are to end before.
    pub width: usize,
}

impl Default for Style {
    fn default() -> Style {
        Style { refill: true, width: 80 }
    }
}

/// A replacement of white space.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    range: std::ops::Range<usize>,
    text: String,
}

/// The line ending to use for a line end in place of `white_space`: the one in it, or
/// that of the line it is on.
fn line_ending<'a>(text: &'a str, white_space: &std::ops::Range<usize>) -> &'a str {
    let rest = &text[white_space.start..];
    let ending = |text: &'a str| match text.find(['\r', '\n']) {
        Some(at) if text[at..].starts_with("\r\n") => Some("\r\n"),
        Some(at) => Some(&text[at..at + 1]),
        None => None,
    };
    ending(rest).or_else(|| ending(text)).unwrap_or("\n")
}

/// The edits that format `doc`, or with `range` the paragraphs and environments it
/// touches, and a warning about it if there is reason for one. `index` must be that of a
/// build that read the text as it is now.
pub fn edits(
    index: &Index,
    doc: &Doc,
    style: Style,
    range: Option<Range>,
) -> Result<(Vec<TextEdit>, Option<String>), String> {
    let built = doc.file.filter(|&file| index.is_source(file)).and_then(|file| Some((file, index.text(file)?)));
    let Some((file, _)) = built.filter(|(_, text)| *text.text == *doc.text.text) else {
        return Err(format!(
            "fastex cannot format {}, since the document being previewed does not read it",
            name(&doc.path)
        ));
    };
    let lines = facts::lines(index, file, &doc.path, &doc.text);
    let range = range.map(|r| {
        let ends_before = r.end.character == 0 && r.end.line > r.start.line;
        (r.start.line as usize, r.end.line as usize - usize::from(ends_before))
    });
    let changes = layout::changes(&doc.text.text, &lines, style, range);
    let unended = layout::unended(&doc.text.text, &lines).filter(|&line| range.is_none_or(|(_, last)| line <= last));
    Ok((edits_of(doc, changes), unended.map(|line| has_no_end(doc, line))))
}

/// The edits that format the `.bib` file `doc`, or with `range` the entries it touches, and
/// a warning about it if there is reason for one.
pub fn database_edits(
    doc: &Doc,
    style: Style,
    range: Option<Range>,
) -> Result<(Vec<TextEdit>, Option<String>), String> {
    let range = range.map(|r| offset(doc, r.start)..offset(doc, r.end));
    let line_of = |at: usize| doc.range(doc.text.at(at), doc.text.at(at)).start.line as usize;
    let (changes, unended) = databases::changes(&doc.text.text, style, range).map_err(|error| {
        let line = line_of(error.at) + 1;
        format!("fastex cannot format {}, since it has an error at line {line}: {}", name(&doc.path), error.why)
    })?;
    Ok((edits_of(doc, changes), unended.map(|at| has_no_end(doc, line_of(at)))))
}

fn edits_of(doc: &Doc, changes: Vec<Change>) -> Vec<TextEdit> {
    let edit = |change: Change| {
        let (from, to) = (doc.text.at(change.range.start), doc.text.at(change.range.end));
        TextEdit { range: doc.range(from, to), new_text: change.text }
    };
    changes.into_iter().map(edit).collect()
}

fn has_no_end(doc: &Doc, line: usize) -> String {
    let (name, line) = (name(&doc.path), line + 1);
    format!("{name}:{line}: this \\begin{{noindent}} has no end, so nothing after it is formatted")
}

fn offset(doc: &Doc, position: Position) -> usize {
    let (line, column) = doc.at(position);
    doc.text.offset(line, column)
}

/// `text` with `edits` made to it.
pub fn applied(doc: &Doc, edits: &[TextEdit]) -> Arc<str> {
    let text = &doc.text.text;
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for edit in edits {
        let (from, to) = (offset(doc, edit.range.start), offset(doc, edit.range.end));
        out.push_str(&text[at..from]);
        out.push_str(&edit.new_text);
        at = to;
    }
    out.push_str(&text[at..]);
    out.into()
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}
