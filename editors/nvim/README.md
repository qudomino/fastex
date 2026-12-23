# fastex for Neovim

A live preview of the LaTeX or plain TeX document being edited, for Neovim 0.12
or later. The preview is a page served by `fastex lsp` and shown in a browser
window of its own. It is built from Neovim's buffers, so it shows unsaved text.

The plugin runs beside texlab. By default fastex's own language features are
off, and texlab answers every language request as before.

## Installing

`fastex` must be on the `PATH`; `cargo install --path crates/fastex-view`
installs it. With lazy.nvim and a local checkout:

```lua
{ dir = "~/git/fastex/editors/nvim", name = "fastex", main = "fastex", lazy = false, opts = {} }
```

Loading the plugin at startup defines only the command, the keys and the
options. The server starts when a preview is first opened.

## Use

The keys are defined in `tex` and `plaintex` buffers.

| key | command | action |
|---|---|---|
| `<localleader>p` | `:Fastex preview` | Open the preview, or open its window again after it was closed. |
| `<localleader>f` | `:Fastex follow` | Turn following on or off. |
| | `:Fastex pdf` | Make a PDF and show it at the cursor's line. |
| | `:Fastex log` | Show the log of the last build in a read-only buffer. Run it again to refresh it. |
| | `:Fastex restart` | Restart the server, for example after installing a new version of fastex. |

While following is on, which is the default, the preview scrolls to the text at
the cursor. A click in the preview moves the cursor to the source of what was
clicked and, in Ghostty on macOS, brings the terminal that runs Neovim to the
front.

The preview opens in a Google Chrome window without tabs or an address bar,
with a browser profile kept in `stdpath("cache")/fastex-preview-chrome`. If
Chrome is not installed, Chromium is used, and otherwise the default browser.
The key shows the document of the buffer it is pressed in; after that, the
preview shows the document of the project that was edited last. Pressing
`<localleader>p` while the window is open opens a second one, because
Neovim cannot tell whether the window is still there.

`:Fastex restart` starts the new server on the address of the old one, so an
open window connects to it again. If the address changes, a new window opens.

One server runs for each project whose preview has been opened. The project's
directory is the nearest one above the file that contains `fastex.toml`; if
there is none, the same search is made for `latexmkrc`, `.latexmkrc` and `.git`
in turn. Files for which none is found share one server. The server receives the
text of all TeX and BibTeX buffers of its project.

### PDF

`:Fastex pdf`, or `require("fastex").pdf()`, makes a PDF of the document of the
current TeX buffer; saving a file never makes one. The PDF is made from the files
on disk, so the command first writes the modified TeX and BibTeX buffers of the
project. It starts the server if necessary, but opens no preview. fastex runs TeX
Live's `pdflatex`, or `pdftex` for plain TeX, which must be on the `PATH`.

The PDF is put in the output directory if one is set, and otherwise beside the
root document. On macOS it opens in Skim, if Skim is in `/Applications`, at the
cursor's line. Otherwise `vim.ui.open()` shows it.

If TeX reports errors with a file and a line, they are put in the quickfix list,
which `:copen` shows, also when there is a PDF in spite of them. If there is no
PDF, the old one stays.

### Statusline

`require("fastex").status()` returns a statusline item that shows whether the
preview follows the cursor, and that toggles following when clicked. It is empty
in a buffer that is not TeX or has no preview. For example:

```lua
vim.o.statusline = "%f %=%{%v:lua.require'fastex'.status()%} %l:%c"
```

## Options

These are the arguments of `require("fastex").setup()`. An unknown name is an
error.

| option | default | meaning |
|---|---|---|
| `cmd` | `{ "fastex", "lsp" }` | The server's command. A restart adds `--port` and a number at its end, unless it already contains `--port`. |
| `main` | unset | The root document, relative to the project's directory. If unset, it is taken from a `% !TEX root = …` line or from the open files. |
| `format` | unset | `"latex"` or `"plain"`. If unset, it is detected from the document. |
| `output_directory` | unset | Where the PDF is put and other runs of TeX write their files, such as latexmk's `$out_dir`, relative to the root document's directory. |
| `debounce_ms` | unset | How long the text must stay unchanged before a build starts, in milliseconds. If unset, the server's own default, 80, applies. |
| `language_features` | `false` | Whether fastex answers language requests too. The server then starts with the first TeX or BibTeX buffer. Disable texlab if you turn this on, or every answer appears twice. |
| `keys` | `{ preview = "<localleader>p", follow = "<localleader>f" }` | The keys. `false` in place of a key leaves it undefined. |
| `open` | unset | `function(url)` that shows the preview, in place of the Chrome window. |
| `focus` | unset | `function()` called after a click in the preview, in place of bringing Ghostty to the front. |
| `open_pdf` | unset | `function(path, line, file)` that shows the PDF at `path`, in place of Skim. `line` is the cursor's line in the TeX file `file`. |

`main`, `format` and `output_directory` apply to every project. For a single
project, set them in its `fastex.toml`, which takes precedence over these
options.

The server is an ordinary Neovim language client named `fastex`, so
`vim.lsp.config("fastex", …)` can change the rest of its configuration.

With `language_features = true` the server also formats `.tex` files. Nothing is
formatted until you ask for it:

```lua
vim.keymap.set("n", "<localleader>=", function()
  vim.lsp.buf.format({ name = "fastex", timeout_ms = 10000 })
end)
```

The answer waits for the build of the text as it is now, hence the longer
timeout. `gq` formats the paragraphs and environments in the lines it is given,
as Neovim does with any server that formats ranges.

## Tests

From the root of the repository:

```sh
nvim --headless --clean -l editors/nvim/test/run.lua            # all
nvim --headless --clean -l editors/nvim/test/run.lua 'click'    # those whose names contain the word
```

They use a language server written in Lua and open no window. The tests against
the real server run only when `FASTEX_BIN` is the path of a `fastex`
executable:

```sh
FASTEX_BIN=$PWD/target/release/fastex nvim --headless --clean -l editors/nvim/test/run.lua 'real server'
```

The tests of the browser window replace the browser with a script and run only
on Linux. The build log is read with `curl`, which the tests also need. The
test that makes a PDF with the real server needs `pdftex`.
