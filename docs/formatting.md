# Formatting

fastex is getting a formatter for LaTeX source. It is being built, for `.tex` files first and then for `.bib` files. Where the rules on this page say nothing, typstyle, the formatter for Typst, is the guide.

## Formatting rules

- **The pages do not change.** They are the same before and after, byte for byte in the display list. Formatting a formatted file changes nothing.
- **Only on request.** The editor asks with `textDocument/formatting` or `textDocument/rangeFormatting`. fastex never formats on save of its own accord.
- **Paragraphs are refilled to 80 columns.** A project can turn this off in `fastex.toml`.
- **Indentation** is two spaces per level, for the contents of every environment except `document`. The lines of an `\item` after its first are indented by two more.
- **Columns.** The `&` signs of a table or an aligned equation are lined up if every row then stands on one line and fits in 80 columns. Otherwise only the indentation changes.
- **Displayed equations** keep their line breaks. One in the middle of a paragraph is put on lines of its own.
- **Blank lines** are neither added nor removed.
- **Comments** keep their text and are never joined with the text around them.
- **Commands are never rewritten.** `$$…$$` stays `$$…$$`.
- **`% fastex: format off`** leaves the next paragraph or environment as it is.

## Which spaces and line breaks can change

The formatter does not guess which spaces and line ends are harmless, and it has no list of commands, environments or packages. It learns this from the engine's record of the run. A space or line end may change only if the engine read it under ordinary category codes and either used it as an ordinary space or ignored it.

Everything else stays as it is. This includes `verbatim`, listings, text under `\obeylines` and text that the run never reached.

## Checking that the pages stay the same

The edit is applied at once, and the preview's next build is compared with the one before it. If a page differs, the editor shows a warning that names the first place, and the user can undo the edit. The builds are compared only if no other edit has come between them.
