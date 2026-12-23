# fastex

fastex is a TeX engine meant to replace pdfLaTeX and later LuaLaTeX. It comes with its own language server and an incremental preview: while you edit, it typesets again only what the edit affects, and the preview follows the editor's unsaved buffers. Its pages are meant to be identical to pdfTeX's.

`cargo build --release` builds `fastex`, which runs the language server (`fastex lsp`), and `fastex-tex`, the engine on the command line. The VS Code extension is built from `editors/vscode`; the Neovim plugin in `editors/nvim` needs no building. `tools/pgo.sh` builds both with profile-guided optimisation, which makes the engine about a sixth faster ([docs/pgo.md](docs/pgo.md)).

## Project settings

A `fastex.toml` in the project's directory, or in one above it, fixes how the project is built. Every key is optional:

```toml
main = "main.tex"         # the root document, relative to this file
format = "latex"          # or "plain"
output-directory = "out"  # relative to the root document's directory
```

- `main`: without it, the root document is the one a `% !TEX root = …` line names, or the open file that is a complete document.
- `format`: without it, the format is the one a `%&pdflatex` or `%&pdftex` first line names, and otherwise LaTeX if the document or a file it reads with `\input` has `\documentclass`.
- `output-directory`: where other runs of TeX, such as latexmk with `$out_dir`, write their files. fastex writes nothing there, but looks there first for the files the document reads, as pdfTeX does with `-output-directory`.

Options of `fastex lsp` take precedence over `fastex.toml`, which takes precedence over the settings an editor sends.

## Links

- [Roadmap](docs/roadmap.md)
- [Engine design](docs/core-design.md)
- [Research](docs/research.md)
- [VS Code extension](editors/vscode/README.md)
- [Neovim plugin](editors/nvim/README.md)
- Licence: MIT or Apache-2.0, at your option

## Features

- [x] pdfTeX-compatible engine
- [x] Incremental preview in VS Code and Neovim, from unsaved buffers
- [x] Two-way sync between source and preview
- [ ] Counters and cross-references updated without rerunning the document
- [ ] Caching across runs and documents
- [x] Diagnostics, go to definition, hover and completion in fastex's language server
- [ ] Bibliographies without a separate BibTeX or Biber run
- [ ] PDF output
- [ ] LuaLaTeX compatibility
