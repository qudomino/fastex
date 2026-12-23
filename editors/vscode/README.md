# fastex Preview for VS Code

Shows a live preview of the LaTeX or plain TeX document being edited, in a panel beside the editor. It updates from the editor's unsaved buffers, not from files on disk.

The extension starts `fastex lsp`, a language server that receives the editor's buffers, builds the preview from them, and answers language requests from the engine's record of that build: diagnostics at their source, go to definition, hover (a control sequence's meaning where the cursor is, what a call typeset, a rendered formula), completion, signature help, semantic highlighting, references, rename, document and workspace symbols, folding, links to the files the document reads, inlay hints with the numbers and pages the document's counters reached, and formatting of `.tex` files on request (**Format Document** and **Format Selection**). `docs/language-server.md` in the repository says how each is derived. It activates on the `latex`, `tex` and `bibtex` language ids that LaTeX extensions already define.

The language features replace texlab's. With texlab also active, every hover, completion and diagnostic appears twice: disable texlab (the extension `efoerster.texlab`, or the language server of another LaTeX extension) in workspaces that use fastex. The extension says so once when it finds texlab installed. Setting `fastex.languageFeatures` to `false` turns fastex's features off and leaves only the preview, so that texlab can provide them instead.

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
- **fastex: Make PDF** saves the changed TeX and BibTeX files, makes a PDF of the document in the active editor, and opens it. Until fastex writes PDFs itself, it runs TeX Live's `pdflatex` or `pdftex`. Saving a file never makes one.
- **fastex: Toggle Following the Cursor** stops the preview from scrolling to the cursor, or starts it again.
- **fastex: Show Build Log** opens the log of the last build.
- **fastex: Restart Server** restarts `fastex lsp`, for example after rebuilding it.

The server's log, including the preview's address, is in the **fastex** output channel. The same address also works in a browser; add `?debug=1` for the build details.

## Settings

What belongs to a project rather than to the editor can be set in a `fastex.toml` in the project's directory (see the main README), which takes precedence over the settings here.

| Setting | Default | Meaning |
|---|---|---|
| `fastex.path` | `fastex` | The executable; a bare name is looked up on `PATH`. |
| `fastex.languageFeatures` | `true` | Answer language requests from fastex's run of the document; `false` keeps only the preview. Changing it restarts the server. |
| `fastex.debounceMs` | `80` | How long the buffers must stay unchanged before a rebuild. |
| `fastex.main` | empty | The root document. If empty, it is taken from `% !TEX root = …` lines or from the open file that has `\documentclass` or `\bye`. |
| `fastex.format` | empty | `plain` or `latex`. If empty, the format a `%&pdftex` or `%&pdflatex` first line names, as TeX Live's pdfTeX reads it; without such a line, LaTeX if the root document or a file it reads with `\input` has `\documentclass` outside a comment, plain TeX otherwise. |
| `fastex.outputDirectory` | empty | Where other runs of TeX on the document write their files, such as latexmk's `$out_dir`, relative to the root document's directory. |
| `fastex.engine` | `fastex` | `fastex`, or `texlive` to build with TeX Live's `pdftex` or `pdflatex` for comparison. |
| `fastex.port` | `0` | The preview server's port; `0` picks a free one. |
| `fastex.debug` | `false` | Show build details and the full error list in the preview. |
