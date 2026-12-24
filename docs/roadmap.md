# Roadmap

fastex is a TeX engine for editing with a live preview. While you type, the preview should follow within a frame or two of the display, and its pages should be those pdfTeX would make. This page says what is still missing. How the engine works is described in [the engine design](core-design.md), and work by others in [the research notes](research.md).

## Performance targets

For a LaTeX book of 300 pages on an Apple M1:

| Edit or build | Engine time | Until it is on screen |
|---|---|---|
| A word, with the paragraph keeping its number of lines | ≤ 5 ms | ≤ 20 ms |
| A word that adds or removes a line, so that later page breaks move | ≤ 10 ms for the visible page, ≤ 100 ms for the chapter | ≤ 30 ms for the visible page |
| A new numbered item, such as an equation or a figure | as above, and the paragraphs that use the number | ≤ 30 ms for the visible page |
| An edit in the preamble | ≤ one build from scratch, and less if little of the document uses what changed | |
| Loading the saved format when the preview starts | ≤ 0.1 s | |
| The first build of a document built before | about 0, from a cache | |
| The first build of a new document | ≤ pdfLaTeX's time | |

## Design principles

- **pdfTeX is the reference.** Logs, box dumps, DVI files and rendered pages are compared with those of the installed pdfTeX.
- **Speed never changes output.** A re-run after an edit gives exactly what a build from scratch gives. Tests with random edits check this.
- **No special handling of packages.** Speed comes from reuse and a faster interpreter, which help every document. A macro may be replaced by native code only if a profile shows that it matters, if the code does exactly what the macro does, tested against it, and if a guard covers everything the macro depends on ([rules](core-design.md#rules-for-native-accelerators)).
- **Measure before optimising.** A change for speed is merged only if a comparison with its base shows the gain. On a shared machine, times vary by up to 1.5 times between runs, so changes to the source are judged by instruction counts. Changes that act through the layout of the code, such as profile-guided optimisation, are judged by time, in alternating runs.
- **Reuse comes first.** It can make an update orders of magnitude faster, while work on the interpreter has made a run about 1.4 to 1.8 times as fast. The interpreter still matters, since every first build depends on it.

## In progress

- **The formatter**, designed in [formatting.md](formatting.md): `.tex` files first, then `.bib` files.
- **Trying commands out**, so that completion and the outline know commands which the document has not called yet.
- **Performance tests.** A benchmark suite is being built. A test that fails when a change makes fastex do noticeably more work is to be added to the normal tests.

## Planned work

1. **Faster updates after edits that move page breaks or change numbers.** In a 133-page article such an edit costs 0.45 to 0.62 of what it would without reusing [parts of the last run](core-design.md#reuse-of-unaffected-segments). Three things remain:
   - *Line numbers stored by `\begin`.* LaTeX stores the current line number at every `\begin`, so after an edit that adds a line, the parts of the run that contain one still run again.
   - *Memoised paragraphs.* When page breaks move, paragraphs should be reused as they are, and only the page builder and the output routine should run again. For an edit in the middle of a 404-page article, the estimate is about 80 ms. It took about 250 ms before parts of the last run were reused.
   - *Tracked counters.* A changed counter or reference should affect only the paragraphs that use it, instead of the document being built again until its `.aux` file no longer changes.
2. **biber in Rust.** BibTeX is part of fastex already. Documents that need biber run the installed program, which takes a second or more.
3. **Caching across runs.** Results should be kept on disk, so that a document built before opens at once, and documents with the same packages share the work of the preamble. Only formats are saved now. The cache needs hashes of names, since the engine's present hashes depend on the order in which it met them. It should also have a size limit, keep the tokens of files that have not changed, and not check TeX Live's files again after every edit.
4. **PDF output of fastex's own**, with the same text and appearance as pdfTeX's.

## Unscheduled ideas

- Unicode and OpenType fonts, as in XeTeX.
- LuaLaTeX compatibility. It needs Unicode and OpenType fonts first, then Lua inside the engine with LuaTeX's libraries. After an edit, the state of the Lua program has to be restored and compared like the rest.
- Typesetting the visible page first, which the targets for moved page breaks assume.
- Comparing only the state that is still in use when deciding whether a re-run may stop, so that leftover scratch values do not keep it going.
- Doing nothing after an edit that leaves the tokens of its lines unchanged.
- Dropping older checkpoints when memory runs short.
- Producing output on several threads. Typesetting later parts in advance, from predicted states, is worth trying only if measurements show that the predictions are usually right.
- More work on the interpreter: macro arguments that allocate nothing, faster building of formats, and cheaper checkpoints, so that more paragraph ends can have one.
- Compiling macros while a document runs (a tracing JIT). This is a research question, since any token can change the meaning of the ones after it.

