# fastex for Neovim

This plugin shows a live preview of the LaTeX or plain TeX document you are editing, in a browser window beside the terminal. It can also answer language requests, such as completion and go to definition, in place of texlab. [Installing fastex](../../README.md#installation) covers both the program and the plugin.

## Commands

The keys work in TeX buffers.

| Key | Command | What it does |
|---|---|---|
| `<localleader>p` | `:Fastex preview` | Opens the preview. |
| `<localleader>f` | `:Fastex follow` | Turns following on or off. |
| | `:Fastex pdf` | Saves the project's TeX and BibTeX buffers, makes a PDF and shows it. |
| | `:Fastex log` | Shows the log of the last build. |
| | `:Fastex restart` | Restarts the server, for example after you install a new version. |

While following is on, the preview scrolls to the text at the cursor. A click in the preview moves the cursor to the source of what you clicked. In Ghostty on macOS, it also brings the terminal to the front.

<img src="../../docs/images/navigation.gif" width="938" alt="A click on a sentence in the preview moves the cursor to it in Neovim, and a search in Neovim scrolls the preview to the word found">

The preview opens in Google Chrome or Chromium if one of them is installed, and otherwise in the default browser. Pressing `<localleader>p` again opens a second window, because Neovim cannot tell whether the first is still there.

On macOS, a PDF opens in Skim at the cursor's line if Skim is installed. If TeX reports errors while making it, they go to the quickfix list, which `:copen` shows.

## Projects

One server runs for each project. A project's directory is the nearest one above the file that contains `fastex.toml`, or failing that `latexmkrc`, `.latexmkrc` or `.git`. The preview shows the document that was edited last in the project.

## Options

Pass these as `opts` in lazy.nvim, or to `require("fastex").setup()`.

| Option | Default | Meaning |
|---|---|---|
| `language_features` | `false` | Answer language requests too. Turn texlab off if you set this. |
| `keys` | `{ preview = "<localleader>p", follow = "<localleader>f" }` | The keys. `false` leaves one undefined. |
| `main` | found | The root document, relative to the project's directory. |
| `format` | found | `"latex"` or `"plain"`. |
| `output_directory` | none | Where the PDF goes, relative to the root document. |
| `debounce_ms` | `80` | How long you must stop typing before a build starts, in milliseconds. |
| `cmd` | `{ "fastex", "lsp" }` | The server's command. |
| `open` | none | `function(url)` that shows the preview, instead of opening Chrome. |
| `focus` | none | `function()` that runs after a click in the preview, instead of raising Ghostty. |
| `open_pdf` | none | `function(path, line, file)` that shows the PDF, instead of Skim. |

`main`, `format` and `output_directory` apply to all projects. For one project, set them in its [`fastex.toml`](../../README.md#project-settings), which takes precedence.

`require("fastex").status()` returns a statusline item that shows whether the preview follows the cursor. A click on it turns following on or off:

```lua
vim.o.statusline = "%f %=%{%v:lua.require'fastex'.status()%} %l:%c"
```

## Tests

From the root of the repository, with an optional word to choose tests by name:

```sh
nvim --headless --clean -l editors/nvim/test/run.lua 'click'
```

The tests against the real server run only if `FASTEX_BIN` is the path of a `fastex` program, and those of the browser window only on Linux.
