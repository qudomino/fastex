# Formatting

fastex formats `.tex` files. Formatting `.bib` files is still to be built. Where the rules say nothing, the formatter follows typstyle, the formatter for Typst. [The language server's page](language-server.md#formatting) says how it learns what it needs from the run.

## Formatting rules

- **The pages do not change.** Their display lists are the same before and after, byte for byte.
- **Formatting twice is the same as formatting once.**
- **Only on request.** The editor asks with `textDocument/formatting` or `textDocument/rangeFormatting`. fastex does not format on save by itself.
- **Paragraphs are refilled to 80 columns.** A project can turn this off with `refill-paragraphs = false` in `fastex.toml`.
- **Indentation** is two spaces per level, for the contents of every environment except `document`. The lines of an `\item` after its first are indented by two more.
- **Columns.** The `&` signs of a table or an aligned equation are lined up if every row then stands on one line and fits in 80 columns. Otherwise only the indentation changes. A `&` without a space beside it gets none, so `1&2` stays, since TeX's record does not show whether a new space there would be harmless.
- **Displayed equations** keep their line breaks. One in the middle of a paragraph is put on lines of its own.
- **Blank lines** are neither added nor removed.
- **Comments** keep their text and are never joined with the text around them.
- **Commands are never rewritten.** `$$…$$` stays `$$…$$`.
- **`% fastex: format off`** leaves the next paragraph or environment as it is.

## Which spaces and line breaks can change

The formatter does not guess which spaces and line ends are harmless, and it has no list of commands, environments or packages. It learns this from the engine's record of the run. A space or line end may change only if the engine read it under ordinary category codes and either used it as an ordinary space or ignored it.

Everything else stays as it is. This includes `verbatim`, listings, text under `\obeylines` and text that the run never reached.

## Checking that the pages stay the same

The editor applies the formatter's changes at once, and fastex compares the preview's next build with the one before. If a page differs, the editor shows a warning that names the first difference, and you can undo the formatting. If you have edited the document in between, the builds are not compared.
