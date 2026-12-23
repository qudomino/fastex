# Formatting

Status: `.tex` files done, `.bib` files not started. Decided on 23 December 2026.

fastex formats LaTeX source on request. `.tex` files come first, then `.bib` files. Where this page decides nothing, Typst's formatter, typstyle, is the guide.

## Rules

- **The pages do not change.** They are the same before and after, byte for byte in the display list. Formatting a formatted file changes nothing.
- **Only on request.** `textDocument/formatting` and `textDocument/rangeFormatting`; fastex never formats on save by its own doing.
- **Paragraphs are refilled to 80 columns.** `fastex.toml` can turn this off for a project.
- **Indentation** is two spaces per level, for the contents of every environment except `document`. The lines of an `\item` after its first are indented by two more.
- **Columns.** The `&` signs of a table or aligned equation are lined up when every row then fits in 80 columns and stands on one line. Otherwise only the indentation changes.
- **Displayed equations** keep their line breaks. One in the middle of a paragraph is put on lines of its own.
- **Blank lines** are neither added nor removed.
- **Comments** keep their text and are never joined with the text around them.
- **Commands are never rewritten**: `$$…$$` stays `$$…$$`.
- **`% fastex: format off`** leaves the next paragraph or environment as it is.

## What may move

Which spaces and line ends are harmless is learnt from the engine's record of the run, never from a list of commands, environments or packages. A line end or space may be changed only where the run shows that the engine read it under ordinary category codes and used it as an ordinary space, or ignored it. Text the engine read in any other way, such as `verbatim`, listings and text under `\obeylines`, and text the run never reached, stays as it is.

## The check

The edit is applied at once. The preview's next build is compared with the one before the edit; if any page differs, the editor shows a warning that names the first place, and the user can undo. The two builds are compared only when no other edit has come between them.
