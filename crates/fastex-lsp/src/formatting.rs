//! Formatting of `.tex` files (`docs/formatting.md`). [`facts`] takes from the record of
//! a build what white space may change; [`layout`] decides what the text is to look like.

mod facts;
mod layout;

use std::path::Path;
use std::sync::Arc;

use lsp_types::{Range, TextEdit};

use crate::analysis::Index;
use crate::source::Doc;

pub use layout::Style;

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
    let edit = |change: layout::Change| {
        let (from, to) = (doc.text.at(change.range.start), doc.text.at(change.range.end));
        TextEdit { range: doc.range(from, to), new_text: change.text }
    };
    let unended = layout::unended(&doc.text.text, &lines).filter(|&line| range.is_none_or(|(_, last)| line <= last));
    let warning = unended.map(|line| {
        format!(
            "{}:{}: this \\begin{{noindent}} has no end, so nothing after it is formatted",
            name(&doc.path),
            line + 1
        )
    });
    Ok((changes.into_iter().map(edit).collect(), warning))
}

/// `text` with `edits` made to it.
pub fn applied(doc: &Doc, edits: &[TextEdit]) -> Arc<str> {
    let text = &doc.text.text;
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for edit in edits {
        let offset = |p| {
            let (line, column) = doc.at(p);
            doc.text.offset(line, column)
        };
        let (from, to) = (offset(edit.range.start), offset(edit.range.end));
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
