# Formatting

fastex formats a `.tex` or `.bib` file when you ask for it, with `:Fastex format` in Neovim or **Format Document** in VS Code. It changes only spaces and line breaks, and the pages stay the same.

```latex
\begin{itemize}
\item Speeds call for the
harmonic   mean.
\end{itemize}
\begin{align*}
H &= \frac{2ab}{a+b} \\
A - G &= \tfrac12 (\sqrt a - \sqrt b)^2
\end{align*}
```

becomes

```latex
\begin{itemize}
  \item Speeds call for the harmonic mean.
\end{itemize}
\begin{align*}
  H     &= \frac{2ab}{a+b} \\
  A - G &= \tfrac12 (\sqrt a - \sqrt b)^2
\end{align*}
```

## Rules for `.tex` files

- **Lines** have at most 80 columns, or as many as `line-width` says in the project's [`fastex.toml`](../README.md#project-settings).
- **Paragraphs** are refilled. To keep their line breaks, set `refill-paragraphs = false` in the same file.
- **Environments** have their contents indented by two spaces. In a list, the further lines of an `\item` are indented by two more.
- **Tables and aligned equations** have one row on a line and their `&` signs lined up. A `&` with no space beside it gets none, so `1&2` stays.
- **Rows that are too long** are split. A long last cell goes on below its beginning, two spaces further in. A cell wider than its column has a line of its own, and its `&` begins the next one.
- **Columns** are as wide as their widest cell if all rows then fit. Otherwise their widths are chosen so that few cells are wider than their column and the table takes few lines, with at least a quarter of the line for the last cell.
- **Displayed equations** go on lines of their own and keep their line breaks.
- **Formulas**, also those in paragraphs, are split after a wide space such as `\quad`, or else before a relation or an operator, and inside brackets only if there is no other way. Your own macros and `\mathrel` count as well.
- **Arguments** such as those of `\frac` begin lines of their own if the command does not fit on one, or if one of them has a line break inside.
- **Blank lines, comments and commands** are kept. For example, `$$…$$` does not become `\[…\]`.

For example, a long left side and a long right side:

```latex
\begin{align*}
  F(x) &= x^2 + 1 \\
  \int_0^1 (a_0 + a_1 x + a_2 x^2 + a_3 x^3 + a_4 x^4) \, dx
       &= a_0 + \frac{a_1}{2} + \frac{a_2}{3} + \frac{a_3}{4} + \frac{a_4}{5} \\
  G(x) &= b_0 + b_1 x + b_2 x^2 + b_3 x^3 + b_4 x^4 + b_5 x^5 + b_6 x^6
            + b_7 x^7
\end{align*}
```

To leave a paragraph or an environment as it is, write `% fastex: format off` on the line before it. To leave any other lines as they are, put them between two comments, which latexindent also knows:

```latex
% \begin{noindent}
  a   &= 1 \\
  bcd &= 2 \\
% \end{noindent}
```

Each comment needs a line of its own with nothing else on it. If the second one is missing, nothing after the first is formatted, and your editor shows a warning.

## Rules for `.bib` files

```bibtex
@book{knuth, author={Donald E. Knuth}, title = "The {\TeX}book",
  note={The first of five volumes. The others describe the programs and the
fonts.}}
```

becomes

```bibtex
@book{knuth,
  author = {Donald E. Knuth},
  title  = "The {\TeX}book",
  note   = {The first of five volumes. The others describe the programs and the
            fonts.}
}
```

- **Fields** have a line each, indented by two spaces, and the `=` signs of an entry are lined up. The closing brace has a line of its own.
- **Long values** are refilled to the width that lines have in `.tex` files, unless `refill-paragraphs` is `false`. The further lines begin below the first, or four spaces in if that would leave them less than half of the width. A long word, such as a URL, stays whole.
- **Everything else is kept**: names and their case, the order of the fields, delimiters, commas, blank lines, comments, `@string`, `@preamble` and `@comment`.

The comments that leave parts of a `.tex` file as they are also work here, between entries.

A `.bib` file needs no build and can be formatted on its own. If it contains an error, fastex names the line and changes nothing, but you can still format a selection before that line. A comment inside an entry is such an error, because BibTeX does not allow one.

## How the pages stay the same

In a `.tex` file, fastex knows from its last build how TeX read each space and line break. It changes one only if TeX ignored it or took it for an ordinary space, and adds one only before an argument, where TeX skips it. Verbatim text and listings therefore stay as they are, and so does text that TeX did not reach. If the document does not build, fastex cannot format it.

In a `.bib` file, BibTeX and biber take white space in a value for one space, so a line break may stand in its place. biber keeps a tab in the first line of a value, so fastex leaves such a value alone.

After formatting, fastex compares the new pages in the preview with the old ones. If they differ, your editor shows a warning, and you can undo the change. The pages are not compared if you edit the document before the preview is up to date.

The [language server's page](language-server.md#formatting) describes the implementation.
