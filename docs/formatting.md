# Formatting

fastex formats a `.tex` file when you ask for it, with `:Fastex format` in Neovim or **Format Document** in VS Code. It changes only spaces and line breaks, and the pages stay the same.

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

`.bib` files cannot be formatted yet.

## Rules

- **Paragraphs** are refilled to 80 columns. To keep their line breaks, set `refill-paragraphs = false` in the project's [`fastex.toml`](../README.md#project-settings).
- **Environments** have their contents indented by two spaces. In a list, the further lines of an `\item` are indented by two more.
- **Tables and aligned equations** have their `&` signs lined up, if every row fits on a line of 80 columns. A `&` with no space beside it gets none, so `1&2` stays.
- **Displayed equations** go on lines of their own and keep their line breaks.
- **Blank lines, comments and commands** are kept. For example, `$$…$$` does not become `\[…\]`.

To leave a paragraph or an environment as it is, write `% fastex: format off` on the line before it.

## How the pages stay the same

fastex knows from its last build how TeX read each space and line break. It changes one only if TeX ignored it or took it for an ordinary space. Verbatim text and listings therefore stay as they are, and so does text that TeX did not reach. If the document does not build, fastex cannot format it.

After formatting, fastex compares the new pages in the preview with the old ones. If they differ, your editor shows a warning, and you can undo the change. The pages are not compared if you edit the document before the preview is up to date.

The [language server's page](language-server.md#formatting) describes the implementation.
