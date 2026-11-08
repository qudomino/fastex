# fastex Preview for VS Code

Shows a live preview of the LaTeX or plain TeX document being edited, in a panel beside the editor. It updates from the editor's unsaved buffers, not from files on disk.

The extension starts `fastex lsp`, a language server that only receives document changes (`didOpen`, `didChange`, `didClose`). It offers no completion, diagnostics or other language features, so it runs alongside texlab or LaTeX Workshop without duplicating anything. It activates on the `latex` and `tex` language ids those extensions already define.

The preview is built either by fastex's own engine, in process, or by TeX Live (`pdflatex` or `pdftex` in DVI mode), on the project with unsaved buffers overlaid. By default plain TeX documents use fastex and LaTeX documents use TeX Live. When fastex meets a construct it does not implement yet, that build falls back to TeX Live, and the output channel says why. The preview's `/log` page shows the log of the latest build.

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

The server's log, including the preview's address, is in the **fastex** output channel. The same address also works in a browser.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `fastex.path` | `fastex` | The executable; a bare name is looked up on `PATH`. |
| `fastex.debounceMs` | `80` | How long the buffers must stay unchanged before a rebuild. |
| `fastex.main` | empty | The root document. If empty, it is taken from `% !TEX root = …` lines or from the open file that has `\documentclass` or `\bye`. |
| `fastex.engine` | `auto` | `auto` (fastex, falling back to TeX Live for builds that need a feature fastex lacks), `fastex` (fastex only; such builds fail and say why) or `texlive`. |
| `fastex.port` | `0` | The preview server's port; `0` picks a free one. |
