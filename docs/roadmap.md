# fastex roadmap

Status as of 2026-11-08. The research behind it is in `research.md`, and the engine's state design in `core-design.md`.

## Goal

A live-edit TeX engine. While you type, the preview updates within a display frame or two, and its pages are identical to pdfTeX's.

### Targets

All targets are for a 300-page LaTeX book on an Apple M1.

| Edit | Engine time | Edit to pixels |
|---|---|---|
| A word that leaves the paragraph's line count unchanged | ≤ 5 ms | ≤ 20 ms |
| A word that adds or removes a line, so later page breaks shift | visible page ≤ 10 ms; the chapter settles in ≤ 100 ms | ≤ 30 ms for the visible page |
| A new numbered item (equation, figure, footnote) | as above, plus only the paragraphs that read the counter | ≤ 30 ms for the visible page |
| An edit in the preamble | ≤ one cold compile divided by the number of cores | — |
| Cold build of a document seen before | ≈ 0 (served from the cache) | — |
| Cold build of a new document | ≤ pdfLaTeX's time | — |

Correctness is not negotiable. The cached path must produce exactly what a from-scratch run produces, and a from-scratch run must lay out every page exactly as pdfTeX does.

## Principles

- **pdfTeX is the oracle.** Every slice is checked against `pdftex` output: the terminal and `.log` for the interpreter, box dumps and DVI for layout, and renders for pages.
- **Measure before optimising.** No optimisation lands without a benchmark that shows the gain.
- **Caching is where the speed comes from.** pdfTeX already runs about 3 M expansions/s, so a faster single pass is worth perhaps 1.2–3×. Reuse is worth orders of magnitude.
- **The state design is the risk, so it is measured first.** It is far cheaper to change before typesetting is built on top of it.

## Status

| Area | State |
|---|---|
| Research | done (`research.md`, `core-design.md`) |
| Display list, DVI and VF reader, Type 1 fonts, canvas viewer (DVI from TeX Live) | done, on main |
| Engine slice 1: input, expansion, conditionals, scanning, grouping, assignments | done, on main; first differential test byte-identical to pdfTeX |
| Differential test harness and corpus | in progress |
| TFM font loading | in progress |
| Boxes, node lists, semantic nest | in progress |
| In-process kpathsea | in progress |
| LSP (`didChange` only, alongside texlab) and VS Code preview webview | in progress |
| Hyphenation patterns and trie | paused |
| PDF backend | last |

## Milestones

### M1 — Live preview in VS Code (stand-in engine)
The preview updates from unsaved buffers, inside VS Code. `fastex lsp` advertises only document sync, so it runs alongside texlab. TeX Live builds the DVI until M4.

**Exit:**
- An edit to an unsaved buffer shows up in the VS Code webview.
- Latency from edit to page is measured, with p50 and p95 reported.
- The `.vsix` builds.

### M2 — Engine slice 1 matches pdfTeX
The interpreter is byte-identical to `pdftex -ini -etex` on a corpus of several hundred focused cases: tokenizer, expansion, conditionals, scanning, assignments, tracing, error recovery and context display.

**Exit:**
- The harness runs in CI as `cargo test -p fastex-core --test diff`.
- Every case passes, or carries a reason it is expected to fail.

### M3 — Benchmark gate
Load `etex.src` from source, with all hyphenation patterns, then `expl3-generic` and pgfmath. Measure against pdfTeX:
- throughput: the macro micro-programs, the l3fp loop, pgfmath and plain TikZ (once boxes exist);
- journalling and hashing turned on versus off, which gives the cost of the caching design;
- checkpoint size, restore time, and how fast the journal grows across a full document.

**Exit:** a written result.
- If the caching design's overhead on the hot path is above about 10%, redesign that part now: journal batching, per-segment arenas, or a cheaper write path.
- Interpreter speed should already be within about 1.3× of pdfTeX.

### M4 — Typesetting matches pdfTeX
These follow `pdftex.web`'s order. Each step is byte-checked against pdfTeX:

1. TFM loading, characters, ligatures and kerns, boxes, glue and kerns, `hpack`/`vpack`, and `show_box`.
2. Hyphenation and line breaking, including `\parshape`, `\lastlinefit` and pdfTeX's font expansion and protrusion.
3. The page builder, inserts, marks, the output routine and `\vsplit`.
4. Math.
5. Alignments.
6. pdfTeX's extensions: `\pdfliteral`, link annotations, images, `\pdfsave`/`\pdfrestore`, colour stacks.
7. Whatsits and deferred `\write`.
8. The trip and etrip tests.
9. The engine emits the display list directly, and the preview stops using TeX Live.

**Exit:**
- `trip` and `etrip` pass.
- Plain TeX, LaTeX articles, beamer and the pgf manual produce pages identical to pdfTeX's: box dumps identical, glyph positions identical, pixel differences at the noise floor.

### M5 — Incrementality 1: checkpoints and early cut-off
- **Checkpoints at paragraph ends in vertical mode.** Each records the journal position, the state hash, and snapshots of the input, condition and save stacks and of the nest. Input positions are stored relative to edit anchors.
- **Edit triage.** Re-tokenise only the edited lines. If the token stream is unchanged, do nothing; otherwise the first token that differs picks the restart checkpoint.
- **Restore and re-run** from that checkpoint, keeping a redo log so the old run's later segments can still be reused.
- **Early cut-off with liveness.** The old run records which locations each segment reads before writing them. Equality at a checkpoint is checked only on locations that are still live, so scratch registers and `\@tempa`-style macros don't prevent convergence.
- **Viewport-first scheduling.** The segment for the page on screen runs first.

**Exit:** on the corpus, the in-paragraph edit meets its target, and cached results are identical to a from-scratch run (checked automatically on random edits).

### M6 — Incrementality 2: memoisation and dependencies
- **Memoised paragraphs and environments.** Each is keyed by its input tokens plus the state it actually read (the read set). When page breaks shift, cached paragraph boxes are reused and only the page builder and output routine re-run.
- **Counters and cross-references as tracked dependencies.** A changed `\ref`, `\cite` or counter value re-runs only the paragraphs that read it. This replaces rerunning the whole document until the `.aux` file stops changing.
- **Two-tier updates.** On each keystroke the edited paragraph is re-broken in place and shown immediately; the exact result replaces it when ready.

**Exit:** the page-shift and new-numbered-item edits meet their targets on the corpus.

### M7 — Caching across runs and documents
- **A content-addressed cache** keyed by (state hash at the checkpoint, hashes of the inputs the segment read), holding outputs and state deltas, saved on disk.
- **Automatic formats.** Documents that load the same packages share a cached preamble snapshot, and it is invalidated correctly when a package file changes.
- **Cached tokenisation** of input files, keyed by (file hash, catcode-table hash).

**Exit:** a cold start on a document seen before costs about 0; a new document that uses the same packages skips the preamble.

### M8 — Parallelism
- **Speculative segments.** The previous run predicts the state at each checkpoint; segments run in parallel from those predictions and are validated by the hash and liveness check. A wrong prediction re-runs that segment and the ones after it.
- **The PDF and display-list side** runs in parallel: compression, font subsetting and page encoding.

**Exit:** preamble edits and full rebuilds scale with the number of cores on long documents.

### M9 — Single-pass speed
- **Profile-guided work on the hot paths:**
  - `get_next`, `macro_call` and `expand`
  - arguments as slices of one shared buffer, without reference-count churn
  - allocation-free `scan_keyword` and `\csname`
  - profile-guided optimisation of the build
- **Native versions of hot library macros** (pgfmath, pgfkeys, l3fp), selected by the hash of the macro's definition. If the definition differs, the guard fails and the real macros run. Each native version is differentially tested against the macros it replaces.
- **A tracing JIT for macro expansion**, with guards on per-location versions. This is research and happens only if profiles still show interpretation dominating after the above.

**Exit:**
- On macro-heavy work the interpreter is at least as fast as pdfTeX.
- TikZ-heavy documents are 5× faster where native versions apply.

### M10 — A language server built on the engine
texlab and other TeX language servers analyse LaTeX statically: they parse it as if its syntax were fixed and guess meaning from a bundled database of package commands. TeX's syntax and meaning are only defined by running it (catcodes, `\makeatletter`, verbatim, `\def`/`\let`/`\csname`, environments defined by packages). The engine runs the document and knows the exact state at every checkpoint, so its language server can be correct instead of approximate.

- **Two layers.**
  - **Syntactic:** a fast, error-tolerant parser for positions and for the line being typed, since documents are often broken mid-edit.
  - **Semantic:** the engine's state at the last good checkpoint before the cursor, at most one edit stale, so queries stay well under 50 ms without running the engine per keystroke.
- **Source provenance.** Tokens read from files carry their position. Macro bodies carry their definition site, and arguments carry their call site. Provenance is tracked per input level, not per token, to keep it off the hot path. Shared with the preview's source sync; its cost is measured against M3's gate.
- **Features, in order.**
  1. Diagnostics: TeX errors and warnings (undefined references, overfull lines, multiply-defined labels) from the actual run, at exact source positions and updated on every edit.
  2. Go to definition for any control sequence, via where its current meaning was assigned. Also `\ref` → `\label` and `\cite` → bibliography entry.
  3. Hover: a control sequence's meaning at that point (what `\show` prints), a reference's real number, and a rendered preview of a formula from the display list.
  4. Completion: the commands, environments and labels actually defined at the cursor; argument counts from parameter text; math-only commands only in math mode.
  5. Semantic tokens under the real catcodes.
  6. Find references, and rename for labels and user macros. Names built with `\csname` are excluded from rename, since it cannot be done safely.
  7. Outline from the sectioning that actually ran; inlay hints with equation, section and page numbers.
- **Transition.** It runs alongside texlab, advertising only the capabilities it implements, until texlab is redundant.
- **Limits.**
  - It works where the engine can run the document: pdfLaTeX-compatible documents, and XeTeX-style ones once Unicode lands.
  - Formatting is out of scope.
  - Bibliography databases are parsed by our own `.bib` support (see Later).

**Exit:** on the corpus, diagnostics, definitions, hover and completion are correct where texlab's differ, and completion and hover answer within 50 ms on a 300-page book.

### M11 — PDF output (last)
Output is a text-extractable PDF identical to pdfTeX's apart from byte order. It has subset Type 1 fonts and ToUnicode maps, and compression runs in parallel.

**Exit:**
- `pdftotext` output is identical to pdfTeX's.
- Renders differ by no more than the noise floor.
- `qpdf --check` passes.
- Writing is faster than pdfTeX's.

The PDF backend comes last: the preview needs only the display list, and PDF output is kept until everything else is done.

### Later, not scheduled
- **Unicode and OpenType** (XeTeX-like). The core's types are already Unicode-wide.
- **Our own bibliography processing.** A `.bib` parser for the language server first. Then BibTeX/biber processing in-process, with `.bst` styles for BibTeX and biblatex's data model for biber, checked against their output. The bibliography becomes a tracked dependency like cross-references, instead of an external tool run between passes.
- **Semantic, reflowable HTML export.** Out of scope; the preview is fixed-layout.

## Measurement

- **Benchmarks:** `cargo bench` suites for the macro micro-programs, l3fp, pgfmath, plain TikZ, and full public documents (TeX by Topic, the beamer example, the pgf manual, the synthetic stress tests).
- **Edit-latency harness:** replays scripted edits of each kind from the target table on corpus documents and records p50 and p95 for engine time and for edit to pixels.
- **Correctness:**
  - the differential corpus;
  - trip and etrip;
  - page identity against pdfTeX;
  - cached against from-scratch identity under random edits.
- **Material:** public or synthetic documents only.

## Risks

| Risk | Consequence | Mitigation |
|---|---|---|
| Journalling and hashing make the hot path too slow | M3 fails | Redesign at M3, before typesetting depends on it |
| States rarely reconverge on real LaTeX | early cut-off stops late | liveness-based comparison (M5), memoised paragraphs (M6) |
| LaTeX's output routine is expensive per page | page-shift edits miss the target | measure in M4; memoise output-routine runs keyed by their read sets |
| Packages read volatile global state (`lineno`, timers, random numbers) | caches miss | treat these as tracked dependencies; accept falling back to re-running |
| Native library macros drift from the real macros | wrong output | definition-hash guards and differential tests; never on unless verified |
| The test corpus is too narrow | hidden divergences from pdfTeX | grow it from public TeX Live documentation sources |
