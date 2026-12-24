# fastex

fastex is a TeX engine with a live preview. It shows your document as you type, from the editor's unsaved text, and after an edit it reuses what the edit does not affect. It is written in Rust and meant to replace pdfLaTeX, with pages identical to pdfTeX's.

<img src="docs/images/preview.gif" width="938" alt="A formula and a sentence typed in Neovim appear letter by letter in the preview beside it">

- **Live preview** in Neovim and VS Code. A click in the preview jumps to the source, and the preview follows the cursor.
- **Language features** such as completion, errors, go to definition, references and rename. fastex takes them from what TeX did with your document, so they work for your own macros too.

  <img src="docs/images/references.gif" width="938" alt="Completing a label inside \thmref, a command that the document defines itself, and listing the label's references">

- **Bibliographies** that update while you type, also from an unsaved `.bib` file.

  <img src="docs/images/bibliography.gif" width="938" alt="Correcting the title and the year of an entry in refs.bib changes the bibliography in the preview, without saving">

fastex is young. Of the 396 public LaTeX documents we test with, 395 come out identical to pdfLaTeX's output. See the [limitations](#limitations) before you rely on it.

## Speed

The table shows how long it takes until the preview has the new pages after an edit, next to one run of pdfLaTeX on the same text. These are medians in milliseconds, measured on an Apple M1 in December 2026:

| Document | A letter | A line | A section | References after a new section | pdfLaTeX, one run |
|---|---:|---:|---:|---:|---:|
| Manual of `enumitem`, 24 pages | 7 | 59 | 69 | 410 | 700 |
| Generated article, 112 pages | 6 | 54 | 92 | 230 | 510 |
| Generated book, 341 pages | 14 | 480 | 520 | 1240 | 1370 |

A line or a section takes longer because it moves the page breaks after it. In the book, one such edit in ten took 0.8 seconds or more. After a new section, pdfLaTeX needs at least two runs to get the references right.

The times leave out the pause before each build, which is 80 ms unless you change it in your editor's settings, and the drawing on the screen. `tools/timings.py` repeats the measurement and says how it is done.

## Installation

You need macOS or Linux, a recent stable [Rust](https://rustup.rs) toolchain, and [TeX Live](https://tug.org/texlive/) with its programs on the `PATH`. fastex uses TeX Live's packages and fonts, and its `biber` for documents with `biblatex`.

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
```

If you also use latexmk with an `$out_dir`, set `output-directory` to the same directory: fastex then reads the `.aux` and `.bbl` files there until it has made its own. The preview itself writes nothing into your project.

## Limitations

- LuaLaTeX and XeLaTeX are not supported.
- There is no formatter.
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
