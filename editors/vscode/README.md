# fastex Preview for VS Code

This extension shows a live preview of the LaTeX or plain TeX document you are editing, in a panel beside the editor. It also provides completion, errors, go to definition, references, rename, formatting and other language features. [Installing fastex](../../README.md#installation) covers both the program and the extension.

Turn texlab off in workspaces that use fastex, or every completion and error appears twice. To keep texlab and use only fastex's preview, set `fastex.languageFeatures` to `false`.

## Commands

| Command | What it does |
|---|---|
| **fastex: Open Preview to the Side** | Opens the preview. The button in the title bar of a `.tex` file does the same. |
| **fastex: Make PDF** | Saves all open TeX and BibTeX files, makes a PDF and opens it. |
| **fastex: Toggle Following the Cursor** | Turns following on or off. |
| **fastex: Show Build Log** | Shows the log of the last build. |
| **fastex: Restart Server** | Restarts the server, for example after you install a new version. |

While following is on, the preview scrolls to the text at the cursor. A click in the preview moves the cursor to the source of what you clicked. You can select, copy and search the preview's text as usual.

**Format Document** and **Format Selection** [format `.tex` and `.bib` files](../../docs/formatting.md).

If a build fails, a badge appears in the bottom-right corner of the preview. Point at it to see the first errors, or click it for the log.

## Settings

Search for `fastex` in VS Code's settings, which describe each option. Settings that belong to a project, such as its root document, can go in a [`fastex.toml`](../../README.md#project-settings) instead, which takes precedence.
