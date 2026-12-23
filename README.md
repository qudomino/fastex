# fastex

fastex is a TeX engine with a live preview. While you type, it typesets again only what your edit affects, and shows the result from the editor's unsaved text. It is written in Rust and meant to replace pdfLaTeX, with pages identical to pdfTeX's.

- **Live preview** in Neovim and VS Code. A click in the preview jumps to the source, and the preview follows the cursor.
- **Language features** (completion, errors, go to definition, hover, references, rename and more) taken from what TeX did with your document, not from a list of known commands, so they also work for your own macros.
- **Bibliographies** updated while you type, also from an unsaved `.bib` file.

fastex is young. Of 396 public LaTeX documents, 395 come out identical to pdfLaTeX's output. It does not write PDFs itself yet, and does not support LuaLaTeX or XeLaTeX.

## Getting started

You need:

- macOS or Linux
- a recent stable [Rust](https://rustup.rs) toolchain
- [TeX Live](https://tug.org/texlive/), with its programs on the `PATH`: fastex uses its packages, its fonts and, for documents with `biblatex`, its `biber`
- Neovim 0.12 or later, or VS Code

Clone this repository, and in it run:

```sh
cargo install --locked --path crates/fastex-view
```

This installs the program `fastex`. The first preview after installing takes several seconds, because fastex prepares LaTeX once and keeps the result.

### Neovim

With [lazy.nvim](https://lazy.folke.io), where `dir` is the path of your clone:

```lua
{
  dir = "~/path/to/fastex/editors/nvim",
  name = "fastex",
  main = "fastex",
  lazy = false,
  opts = { language_features = true },
}
```

Open a `.tex` file and press `<localleader>p`, or run `:Fastex preview`. The preview opens in a window of Google Chrome or Chromium if one of them is installed, and otherwise in the default browser. `:Fastex pdf` makes a PDF, and `:Fastex log` shows what went wrong in the last build.

With `language_features = true`, turn off texlab or any other LaTeX language server, or every answer appears twice. To keep the other server, leave the option out: fastex then provides only the preview. All options are in the [plugin's README](editors/nvim/README.md).

### VS Code

This needs [Node.js](https://nodejs.org) to build the extension:

```sh
cd editors/vscode
npm install
npm run compile
npm run package
code --install-extension fastex-preview-0.1.0.vsix
```

Open a `.tex` file and run **fastex: Open Preview to the Side**. **fastex: Make PDF** makes a PDF. The settings are in the [extension's README](editors/vscode/README.md).

## Project settings

A `fastex.toml` in the project's directory, or in one above it, fixes how the project is built and formatted. Every key is optional:

```toml
main = "main.tex"         # the root document, relative to this file
format = "latex"          # or "plain"
output-directory = "out"  # relative to the root document's directory
refill-paragraphs = false # keep the line breaks of paragraphs when formatting
```

- `main`: without it, the root document is the one a `% !TEX root = …` line names, or the open file that is a complete document.
- `format`: without it, the format is the one a `%&pdflatex` or `%&pdftex` first line names, and otherwise LaTeX if the document or a file it reads with `\input` has `\documentclass`.
- `output-directory`: where `fastex pdf` puts the PDF and its SyncTeX file, and where other runs of TeX, such as latexmk with `$out_dir`, write their files. fastex looks there first for the files the document reads, as pdfTeX does with `-output-directory`. The preview writes nothing there. Without it, the PDF is put beside the root document.
- `refill-paragraphs`: formatting fills the lines of paragraphs to 80 columns unless this is `false`.

Options of `fastex lsp` and `fastex pdf` take precedence over `fastex.toml`, which takes precedence over the settings an editor sends.

## Making a PDF

`fastex pdf main.tex`, `:Fastex pdf` in Neovim or **fastex: Make PDF** in VS Code, makes a PDF of the saved files. Until fastex writes PDFs itself, it runs TeX Live's `pdflatex` or `pdftex` as often as the document needs ([details](docs/language-server.md#a-pdf-on-request)).

## Known limits

- The language features keep a record of everything TeX does. Most documents need 0.2 to 0.5 GB of memory; a manual that draws for minutes can need several.
- The language features start once the first build has finished.
- `.tex` files can be formatted ([rules](docs/formatting.md)), `.bib` files not yet.

## Features

- [x] pdfTeX-compatible engine
- [x] Incremental preview in VS Code and Neovim, from unsaved buffers
- [x] Two-way sync between source and preview
- [x] Diagnostics, go to definition, hover and completion in fastex's language server
- [x] BibTeX built in
- [ ] biber built in
- [ ] Counters and cross-references updated without rerunning the document
- [ ] Caching across runs and documents
- [ ] PDF output of its own
- [ ] LuaLaTeX compatibility

## Documentation

- [Roadmap](docs/roadmap.md)
- [Engine design](docs/core-design.md)
- [Language server](docs/language-server.md)
- [Research](docs/research.md)
- [Builds with profile-guided optimisation](docs/pgo.md), which make the engine about a sixth faster

`tools/check.sh` runs the formatter's check, the lints and all tests. The tests compare fastex with TeX Live's own programs.

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
