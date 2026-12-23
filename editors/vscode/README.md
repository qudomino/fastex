# fastex Preview for VS Code

Shows a live preview of the LaTeX or plain TeX document being edited, in a panel beside the editor. It updates from the editor's unsaved buffers, not from files on disk.

The extension starts `fastex lsp`, a language server that only receives document changes (`didOpen`, `didChange`, `didClose`). It offers no completion, diagnostics or other language features, so it runs alongside texlab or LaTeX Workshop without duplicating anything. It activates on the `latex` and `tex` language ids those extensions already define.

The preview is built by fastex's own engine, in process, on the project with unsaved buffers overlaid. When a document needs a feature fastex does not implement yet, the preview shows the pages fastex made and its error, and the output channel names the feature. For comparison, the setting `fastex.engine` can select TeX Live instead (`pdflatex` or `pdftex` in DVI mode).

The preview is a native webview: the extension inlines the client that the server provides, and the client talks to the server's WebSocket directly. It shows only the pages, fitted to the panel's width, on the theme's editor background. When the last build failed, a small badge in the bottom-right corner lists the errors in its tooltip; clicking it opens the build log. Turn on `fastex.debug` to see the build number, engine, timings and the full error list.

The server keeps one fastex engine for each format (plain TeX and LaTeX), started by the first build in that format. Every later build in the format uses that engine's date and time: `\today`, `\time` and `\pdfcreationdate` keep the value they had in the first build, `\pdfrandomseed` stays the same, and `\pdfelapsedtime` counts from the start of the first build. **fastex: Restart Server** starts new engines.

Text in the preview can be selected and copied (Cmd/Ctrl+C or the context menu), Cmd/Ctrl+A selects the document's text, and Cmd/Ctrl+F searches it.

Clicking a word in the preview opens its source line in the editor you were using. Moving the cursor in a `.tex` file scrolls the preview to where that line landed, if it is off screen. Both work with unsaved buffers. For fastex builds the positions come from the source spans the engine records, which give the line and the column. For TeX Live builds they come from SyncTeX, which gives lines but not columns.

## Build

```sh
cargo install --path crates/fastex-view   # installs `fastex` into ~/.cargo/bin
cd editors/vscode
npm install
npm run compile
npm run package                            # writes fastex-preview-0.1.0.vsix
code --install-extension fastex-preview-0.1.0.vsix
```

## Use

- **fastex: Open Preview to the Side** (also an editor-title button on `.tex` files) opens the preview panel.
- **fastex: Restart Server** restarts `fastex lsp`, for example after rebuilding it.

The server's log, including the preview's address, is in the **fastex** output channel. The same address also works in a browser; add `?debug=1` for the build details.

## Settings

What belongs to a project rather than to the editor can be set in a `fastex.toml` in the project's directory (see the [main README](../../README.md#project-settings)), which takes precedence over the settings here.

| Setting | Default | Meaning |
|---|---|---|
| `fastex.path` | `fastex` | The executable; a bare name is looked up on `PATH`. |
| `fastex.debounceMs` | `80` | How long the buffers must stay unchanged before a rebuild. |
| `fastex.main` | empty | The root document. If empty, it is taken from `% !TEX root = …` lines or from the open file that has `\documentclass` or `\bye`. |
| `fastex.format` | empty | `plain` or `latex`. If empty, the format a `%&pdftex` or `%&pdflatex` first line names, as TeX Live's pdfTeX reads it; without such a line, LaTeX if the root document or a file it reads with `\input` has `\documentclass` outside a comment, plain TeX otherwise. |
| `fastex.outputDirectory` | empty | Where other runs of TeX on the document write their files, such as latexmk's `$out_dir`, relative to the root document's directory. |
| `fastex.engine` | `fastex` | `fastex`, or `texlive` to build with TeX Live's `pdftex` or `pdflatex` for comparison. |
| `fastex.port` | `0` | The preview server's port; `0` picks a free one. |
| `fastex.debug` | `false` | Show build details and the full error list in the preview. |
