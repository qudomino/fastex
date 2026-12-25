# fastex

fastex is a TeX engine with a live preview. It shows your document as you type, from the editor's unsaved text, and after an edit it reuses what the edit does not affect. It is written in Rust and meant to replace pdfLaTeX, with pages identical to pdfTeX's.

<img src="docs/images/preview.gif" width="938" alt="A formula and a sentence typed in Neovim appear letter by letter in the preview beside it">

- **Live preview** in Neovim and VS Code. A click in the preview jumps to the source, and the preview follows the cursor.
- **Language features** such as completion, errors, go to definition, references and rename. fastex takes them from what TeX did with your document, so they work for your own macros too.

  <img src="docs/images/references.gif" width="938" alt="Completing a label inside \thmref, a command that the document defines itself, and listing the label's references">

- **Formatting** of `.tex` files when you ask for it. It changes only white space that does not affect the pages ([rules](docs/formatting.md)).

  <img src="docs/images/formatting.gif" width="938" alt="Formatting joins the short lines of a paragraph, indents a list and lines up an equation at its & signs, while the preview stays the same">

- **Bibliographies** that update while you type, also from an unsaved `.bib` file.

  <img src="docs/images/bibliography.gif" width="938" alt="Correcting the title and the year of an entry in refs.bib changes the bibliography in the preview, without saving">

fastex is young. Of the 396 public LaTeX documents we test with, 395 come out identical to pdfLaTeX's output. See the [limitations](#limitations) before you rely on it.

The [timings](docs/timings.md) compare fastex with pdfLaTeX, and show how soon the preview follows an edit.

## Installation

You need macOS or Linux, a recent stable [Rust](https://rustup.rs) toolchain, and [TeX Live](https://tug.org/texlive/) with its programs on the `PATH`. fastex uses TeX Live's packages and fonts, and its `biber` for documents with `biblatex`. To show the PDF files that a document includes, the preview also needs `pdftocairo`, which is part of [Poppler](https://poppler.freedesktop.org).

Clone this repository, and in it run:

```sh
cargo install --locked --path crates/fastex-view
```

This installs the program `fastex`. Then set up your editor. The first preview takes several seconds, because fastex loads LaTeX once and keeps the result.

### Neovim

This needs Neovim 0.12 or later. With [lazy.nvim](https://lazy.folke.io), where `dir` is the path of your clone:

```lua
{
  dir = "~/path/to/fastex/editors/nvim",
  name = "fastex",
  main = "fastex",
  lazy = false,
  opts = { language_features = true },
}
```

If you use texlab or another LaTeX language server, turn it off, or every answer appears twice. To keep it instead, leave out `language_features`. fastex then provides only the preview.

Open a `.tex` file and press `<localleader>p`. The [plugin's README](editors/nvim/README.md) lists the other commands and the options.

### VS Code

Building the extension needs [Node.js](https://nodejs.org):

```sh
cd editors/vscode
npm install
npm run compile
npm run package
code --install-extension fastex-preview-0.1.0.vsix
```

Open a `.tex` file and run **fastex: Open Preview to the Side**. See also the [extension's README](editors/vscode/README.md).

## Making a PDF

Run `fastex pdf main.tex`, `:Fastex pdf` in Neovim, or **fastex: Make PDF** in VS Code. fastex does not write PDFs itself yet, so this runs TeX Live's `pdflatex` or `pdftex` as often as the document needs. Saving a file never makes a PDF.

## Project settings

fastex usually finds the root document and the format by itself. To set them, put a `fastex.toml` in the project's directory. Every key is optional:

```toml
main = "main.tex"         # the root document, relative to this file
format = "latex"          # or "plain"
output-directory = "out"  # where the PDF goes, relative to the root document
refill-paragraphs = false # keep the line breaks of paragraphs when formatting
line-width = 100          # how long lines may be when formatting, 80 if not set
```

If you also use latexmk with an `$out_dir`, set `output-directory` to the same directory: fastex then reads the `.aux` and `.bbl` files there until it has made its own. The preview itself writes nothing into your project.

## Limitations

- LuaLaTeX and XeLaTeX are not supported.
- The preview does not draw everything that a PDF viewer draws. Blend modes, patterns made of shadings, patterns as the colour of text or lines, soft masks with a backdrop or a transfer function, visibility expressions of layers, and text or inline images inside `\pdfliteral` are missing, and the letters of fonts that METAFONT makes as bitmaps are drawn as boxes. fastex shows a warning when a document uses one of them.
- Included PDF files are drawn with their annotations, such as the coloured boxes around links, which pdfLaTeX leaves out.
- An edit that changes the numbering, such as a new section, takes longer to appear than one inside a paragraph.
- The language features start once the first build has finished. They need 0.2 to 0.5 GB of memory for most documents, but 5 to 10 GB for some large manuals.
- `\today` keeps the date of the first build until you restart the server.

The [roadmap](docs/roadmap.md) says what comes next.

## Development

Start with the [engine design](docs/core-design.md) and the [language server](docs/language-server.md). The [research notes](docs/research.md) describe earlier systems and what fastex takes from them. A [build with profile-guided optimisation](docs/pgo.md) needs about a sixth less time for the same work.

`tools/check.sh` checks the formatting, runs the lints and runs all tests. Many of them compare fastex with TeX Live's own programs, so TeX Live must be installed.

The test `work` counts the instructions of builds, edits and completions, and fails if one takes noticeably more than its figure in `crates/fastex-view/tests/work/figures.txt`. If the extra work is intended, renew the figures on Linux and on macOS with `cargo test --release -p fastex-view --test work -- --renew`.

## Use of AI

This project was designed and directed by a software engineer with a formal education in computer science and extensive experience of building software without AI. The code was written largely by AI agents, under their direction.

## Licence

fastex is free software under the [GNU General Public License](LICENSE), version 3 or later. pdfTeX is under the GPL too, and fastex's engine follows its source closely.

Two benchmark programs come from [Texcraft](https://github.com/jamespfennell/texcraft) and keep its [MIT licence](crates/fastex-core/benches/tex/LICENCE-texcraft).
