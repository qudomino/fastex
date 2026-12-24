# fastex roadmap

Status as of 2026-12-23. The research behind it is in `research.md`, and the engine's state design in `core-design.md`.

## Goal

A live-edit TeX engine. While you type, the preview updates within a display frame or two, and its pages are identical to pdfTeX's.

### Targets

All targets are for a 300-page LaTeX book on an Apple M1.

| Edit | Engine time | Edit to pixels |
|---|---|---|
| A word that leaves the paragraph's line count unchanged | ≤ 5 ms | ≤ 20 ms |
| A word that adds or removes a line, so later page breaks shift | visible page ≤ 10 ms; the chapter settles in ≤ 100 ms | ≤ 30 ms for the visible page |
| A new numbered item (equation, figure, footnote) | as above, plus only the paragraphs that read the counter | ≤ 30 ms for the visible page |
| An edit in the preamble | ≤ one cold compile; less where the edited definitions are read by little of the document | — |
| Start of the preview, with the format built before | ≤ 0.1 s to load the format | — |
| Cold build of a document seen before | ≈ 0 (served from the cache) | — |
| Cold build of a new document | ≤ pdfLaTeX's time | — |

Correctness is not negotiable. The cached path must produce exactly what a from-scratch run produces, and a from-scratch run must lay out every page exactly as pdfTeX does.

## Principles

- **pdfTeX is the oracle.** Every slice is checked against `pdftex` output: the terminal and `.log` for the interpreter, box dumps and DVI for layout, and renders for pages.
- **Measure before optimising.** No optimisation lands without a comparison by the benchmark suite, against the commit it is based on, that shows the gain (see "Measurement").
- **Reuse first, and every pass as fast as it can be.** Reuse is worth orders of magnitude; a faster single pass is worth less, about 1.4–1.8× from the general interpreter work measured so far. Single-pass speed still matters everywhere, because every cold build and every re-run that does not cut off pays for it, so M9 runs alongside M5–M7 rather than after them.
- **Exact and general.** Speed never changes output: every page, log and written file stays identical to pdfTeX's. It comes from general mechanisms (interpreter work, reuse and memoisation), never from special handling of particular packages or macros. A native accelerator for a library macro is the one exception, acceptable only with a guard over its full dependency closure, differential tests against the real macros and a profile that shows it matters (`core-design.md`, "Native accelerators").
- **The state design is the risk, so it is measured first.** It is far cheaper to change before typesetting is built on top of it.

## Status

| Area | State |
|---|---|
| Research and prior-art survey | done (`research.md`, `core-design.md`) |
| M1: live preview in VS Code | done: clean native webview, line-level updates, two-way source sync |
| M2: interpreter matches pdfTeX | done: 856-case differential suite (855 pass, 1 expected difference: the engine's banner) |
| M3: benchmark gate | done: caching design costs 1.6% on the hot path after M5's hashing changes (`m3-benchmark-gate.md`) |
| M4: typesetting matches pdfTeX | done: fonts, boxes, line breaking, hyphenation, page builder and output, math, alignments, PDF mode and graphics, microtype, TeXXeT; trip and etrip pass; 395 of 396 public LaTeX documents byte-identical to pdfLaTeX (the exception, `polski/sample-polski.tex`, stops at an invalid UTF-8 byte) |
| Preview on fastex's own engine | done: the only engine by default, with TeX Live's pdfTeX as an explicit choice for comparison; engine source spans for sync |
| Project settings | done: `fastex.toml` (`main`, `format`, `output-directory`), read by the server and the command line, so that no editor needs logic of its own; the output directory is searched as pdfTeX searches `-output-directory`, never detected from latexmk |
| M5: checkpoints and early cut-off | incremental builds in the preview: paragraph-end checkpoints, triage by read log and read position, cut-off with the line-number read rule, splicing of pages, log, written files, DVI and spans, verified against builds from scratch (`core-design.md`, "Incremental runs"); and marks that follow later edits and line numbers stored in token lists, read only when used; not yet: liveness, re-tokenising triage, viewport-first scheduling |
| Benchmark suite | built |
| M9: single-pass speed | done: the first round of hot-path changes and PGO (`pgo.md`); the other items as in the performance plan |
| M10: language server | done: diagnostics, definitions, hover, completion, signature help, semantic tokens, references, rename, symbols, folding, links and inlay hints from the engine's record of the preview's build (`language-server.md`) |
| Trying commands out | done (`language-server.md`, "Trying commands out"): what a command does is learnt from what the engine does when it runs it, never from a list of command names. For a command whose effect the document's run has not shown, the engine goes back to a place in that run, runs the command there on a dummy argument, discards the result, and records what happened: which names it built, which files it looked for, what it wrote, which numbers it stepped. What is learnt holds for the command, so for every call of it: `\cite` completes keys at its first use, and `\section*` is a heading because `\section` makes headings |
| Neovim plugin | done, in `editors/nvim`: the preview in a Chrome app window opened by `<localleader>p`, following the cursor, with clicks jumping to the source; since December 2026 fastex also provides the language features there, in place of texlab |
| Bibliographies | in the preview, `fastex pdf`, `fastex render` and `fastex compare` (`language-server.md`, "Bibliographies"): BibTeX, with its `.bst` language, rewritten in Rust and run in memory on unsaved text, checked byte for byte against `bibtex`; documents that use biber run the installed `biber` in the background for now, and biber is to be rewritten in Rust later. The result stays in memory, takes precedence over a `.bbl` in the output directory, and is never written into the project. Checks of `.bib` files are done, as part of the language features and switched on and off with them: the messages of BibTeX and biber at the entry that causes them, duplicate keys, and citations of missing keys. Formatting has a row of its own |
| Formatting | being built; designed in `formatting.md`: on request only, paragraphs refilled to 80 columns, environments indented by two spaces, columns lined up where they fit, and the pages checked against the preview's next build. `.tex` first, then `.bib` |
| M6: memoisation and dependencies | started on 23 December 2026. The read record per segment and the reuse of segments by it are done (`core-design.md`, "Segments"): on a 133-page article, an edit that shifts a page break or adds a numbered item costs 0.45–0.62 of what it did. Not yet: line numbers stored by `\begin`, which make later segments run again after an edit that adds lines; memoised paragraphs; tracked counters |
| M7: caching across runs | formats are saved on disk; the rest not started |
| M8: parallel output | not started |
| PDF on request | done: `fastex pdf` on the command line and `:Fastex pdf` in Neovim, which also shows it in Skim; saving never builds one. fastex does not use latexmk. Until M11, TeX Live's `pdflatex` makes the file, started by fastex, which gives it its own `.aux` files and bibliography and decides whether another run is needed |
| M11: PDF output | last |

## Performance plan

Everything known to make fastex faster, in the order it is done. The evidence for each item is from profiles and prototypes; the milestone named gives the change, why, and how it is checked against pdfTeX. Each is merged only with its gain measured by the benchmark suite.

| # | Item | Where | Gain |
|---|---|---|---|
| 1 | The benchmark suite | Measurement | the means of measuring the rest |
| 2 | Recorded marks that follow later edits | M5 | p90 of a retyped, changed or deleted word on 404 LaTeX pages: 206–504 ms → 5.6–7.4 ms (measured) |
| 3 | Hot path, first round: fewer allocations, inlined fast path in `get_next`, command code beside the macro pointer | M9 | 22–28% per pass (measured) |
| 4 | Formats saved on disk | M7, brought forward | start of the preview: about 6 s → under 0.1 s (estimated) |
| 5 | Profile-guided optimisation | M9 | 16–22% on top of item 3 (measured) |
| 6 | Line numbers stored in token lists | M5 | an inserted line on 133 LaTeX pages: 79 ms → about 9 ms at the median (estimated) |
| 7 | Hot path, second round: macro arguments in one buffer, cheaper token-list entry and exit, pooled allocation | M9 | 10–15% (estimated) |
| 8 | Profiles of the format build and of taking a mark | M9 | not yet known |
| 9 | Read record per segment, then memoised paragraphs with only the page builder re-run | M6 | a page-shift edit mid-document: about 250 ms → about 80 ms (estimated) |
| 10 | Native accelerators for library macros | M9 | only if a profile after items 3, 5 and 7 shows one macro family dominating |

Not pursued, on the same evidence:
- **Checkpoint and restore costs.** Restore, comparison and splicing take 1–4 ms together, and the write journal costs nothing measurable.
- **Other build settings.** The workspace already uses thin LTO and one codegen unit; fat LTO measured the same as a rebuild with identical flags.
- **Line breaking, font metrics and node hashing.** Line breaking is 13% of a LaTeX pass with no single hot spot, node hashing 2.4%, and font metric lookups do not appear in the profile.
- **Compiling macros** (partial evaluation, a tracing JIT). It stays research (see "Later").
- **Speculative parallel typesetting.** It stays a gated experiment in M8.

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
- The harness runs as `cargo test -p fastex-core --test diff`, and `tools/check.sh` runs it with the rest of the workspace's tests, `cargo fmt --check` and clippy. There is no CI server, so the script is run by hand.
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
INCTEX (Harrison and Pan, 1991) built this design and stalled on exactly the cases our first measurements show: line counts, structure changes and counters. FlashTeX and PhiTeX later solved line numbers. See `research.md`, "Implications for M5–M9".

- **Checkpoints at paragraph ends in vertical mode.** Each records the journal position, the state hash, and snapshots of the input, condition and save stacks and of the nest. Input positions are stored relative to edit anchors.
- **Marks that follow later edits.** A mark's position key names the text its open files have left to read, as a file version plus the bytes remaining (`FileSystem::suffix_identity`). After an edit, the marks before it keep keys that name the previous version, so a later edit placed before an earlier one finds no recorded mark to compare with until its re-run has passed the earlier edit.
  - **Change.** Each mark keeps its open files' texts and read positions. After a completed re-run, every kept mark's positions are moved through the edits made since (unchanged at or before an edit's start, shifted at or after its end) and its key is recomputed. The position stays out of the state hash, and edits are looked up by their source text rather than by scanning the list. This is sound because a kept mark before an edit is a state the new text also reaches, and the recording's continuation from it is the new text's.
  - **Why.** Measured on a prototype: on a 404-page LaTeX article, the 90th percentile of a retyped, changed or deleted word falls from 206–504 ms to 5.6–7.4 ms, and in a 331-page plain TeX document from 112–226 ms to 1.2–6.7 ms. The preview applies each edit and then re-runs (`apply_edit`, then `rerun_recorded`), so in a session every edit placed before the furthest one so far re-runs at least as far as that one.
  - **Check.** The random edit-sequence tests against builds from scratch run with edits in ascending, descending and random order of position. A test that a re-run after an edit before an earlier one stops within a few marks makes a return of the missing marks fail a test rather than only slow a benchmark.
- **Line numbers as anchored data, read lazily.**
  - `line`, `if_line`, the save stack's lines, `mode_line` and `pack_begin_line` are stored relative to edit anchors and resolved only when printed.
  - Every `\inputlineno` read and every printed line number is journalled. A shifted one read after the convergence point stops reuse there.
  - A line number stored in a token list (as LaTeX's `\begin` does through `\@currenvline`) marks the list, and using the list counts as reading it. This comes first among what remains of M5 after the marks above. In LaTeX an inserted source line re-runs 0.8–0.9 of the rest of the document: after such an insertion in a 133-page article, 73 of 156 later paragraph ends differed from the recorded run only in line numbers and 78 only in `\@currenvline`. With the rule switched off, which is unsound and was done only to estimate the gain, an inserted line cost 8.7 ms at the median instead of 79 ms. Stopping at every later read instead would still re-run every segment that contains a `\begin`.
  - Each rule has a test that fails without it, and the random edit-sequence tests insert lines into LaTeX documents with environments.
- **Edit triage.** Re-tokenise only the edited lines. If the token stream is unchanged, do nothing. Otherwise restart from the last checkpoint whose consumed input, including lookahead, ends before the edit.
- **One read-set recorder.** M5 uses it for liveness at checkpoints, and M6 keeps it as the memo trace. It starts as the unordered record described under M6.
- **Restore and re-run** from that checkpoint, keeping the old run's later checkpoints and outputs so a cut-off can splice them in.
- **Early cut-off with liveness.** Equality at a checkpoint is checked only on locations that are still live, so scratch registers and `\@tempa`-style macros don't prevent convergence.
- **Cancellation and scheduling.**
  - The cancellation flag is checked at the top of the command loop.
  - A cancelled run's checkpoints that precede the new edit are kept and restarted from.
  - Results carry their source revision, and stale ones are dropped.
  - The segment for the page on screen runs first.
- **Checkpoint retention by budget.** Older checkpoints are thinned out once memory exceeds a budget.

**Exit:**
- On the corpus, the in-paragraph edit meets its target. On the 300-page book with edits at random positions, its 90th percentile is within 5 ms.
- Cached results are identical to a from-scratch run, checked automatically on random edits that include adding and removing lines.

### M6 — Incrementality 2: memoisation and dependencies
Edits that shift a page break, a counter or a line number never reach an equal state, so today they re-run 0.8–0.9 of the rest of the document. This milestone makes their cost the work that really depends on the change.

- **A read record per segment, the cheaper form first.**
  - **Change.** For each segment between two marks, one bit per location that the segment read before writing it. A segment is reusable when that set meets none of the locations that differ between the current state and the recorded one, which the two runs' journals give; the state outside locations (the input, condition and save stacks and the nest) is compared whole, as at a cut-off. This is sound: up to the first read of a differing location the run takes the recorded steps, and that read is in the set. Ordered reads with their values are built only where the differing locations are not known, as across runs and documents in M7.
  - **Why.** Measured with a bitmap of meanings only, and a new journal epoch at every paragraph: 0–8% of a pass on four generated documents; a log of every first read with its value cost 0–15%.
  - **Gate.** The cost stays under 10% of a pass with every kind of location included: meanings, registers, and the parameters the engine itself reads on every command or assignment, such as `\tracingcommands` and `\globaldefs`.
  - **Check.** A test per kind of location that fails when its reads are not recorded, and the random edit-sequence tests against builds from scratch with reuse by read record turned on.
- **Memoised paragraphs and environments.**
  - Each is keyed by the content hash of its input tokens, with several traces per key.
  - A trace is the reads plus a write delta. On a hit the delta is applied to the *current* state, so paragraphs that don't read a changed counter are reused after it changes.
  - Correctness depends only on the reads being complete, never on the key.
  - When page breaks shift, cached paragraph boxes are reused and only the page builder and output routine re-run.
- **Counters and cross-references as tracked dependencies.**
  - A changed `\ref`, `\cite` or counter value re-runs only the paragraphs that read it, instead of rerunning the whole document until the `.aux` file stops changing.
  - Relative counter writes (PhiTeX's +c) are added only if measurements show counter-caused misses that they would avoid; `\refstepcounter` reads the counter anyway.

**Exit:**
- The page-shift and new-numbered-item edits meet their targets on the corpus.
- After a page-shift edit, the cost is the page builder and output routine for the pages that follow, plus the segments that read something changed. The first is measured at 0.39 ms per page in LaTeX and 0.12 ms in plain TeX, so a page-shift edit in the middle of the 404-page article would cost about 80 ms instead of about 250 ms.

### M7 — Caching across runs and documents
- **Formats saved on disk, ahead of the rest of M7.** It depends on nothing else in this milestone.
  - **Change.** The format a host builds is written to disk: the equivalents table, the shared token lists, fonts, hyphenation tries and the name interner, so that control-sequence ids and hashes are those of the build. It is keyed by the contents of every file the build read, every file name it looked up, including those it did not find (LaTeX's build looks for optional configuration files such as `texsys.cfg`), and the engine build.
  - **Why.** `Engine::dump_format("pdflatex.ini")` runs before the first build after every start of the preview and takes 5.8 s, and its result is kept only in memory. pdfTeX loads its 3.3 MB saved format in about 0.1 s, process start included.
  - **Check.** A loaded format has the same state hash, in every component, as a freshly built one; the differential suite and the LaTeX sweep run once on a loaded format; changing a file the build read, adding a file it looked for, or changing the engine build gives a new key.
- **A content-addressed cache** keyed by (input content, read trace), holding outputs and write deltas, saved on disk. The state hash is only a fast path.
- **Name-based hashing.** Control sequences are hashed by name, not by interner id, so entries are valid across daemons and documents.
- **Durability classes.** TeX Live files are durable, project files normal and editor buffers volatile, so routine edits never re-check package files.
- **Automatic formats.** Documents that load the same packages share a cached preamble snapshot, keyed by the preamble's read set, including the date. It is invalidated correctly when a package file changes.
- **Cached tokenisation** of input files, keyed by (file hash, catcode-table hash).
- **Garbage collection by budget.** Memo entries are evicted by age, and the disk cache is capped by size and age.

**Exit:** the preview loads a saved format within 0.1 s; a cold start on a document seen before costs about 0; a new document that uses the same packages skips the preamble.

### M8 — Parallel output, and a speculation experiment
- **The PDF and display-list side** runs in parallel: compression, font subsetting and page encoding.
- **Speculative segments, as a gated experiment.** The previous run predicts the state at each checkpoint, segments run in parallel from those predictions, and the hash and liveness check validates them.
  - Prior art is discouraging: FlashTeX dropped speculative typesetting, and PhiTeX's builds get no faster with threads.
  - The misprediction rate is measured first, and speculation is built only if that measurement supports it.

**Exit:**
- The output side scales with the number of cores.
- A measured misprediction rate decides whether speculation is attempted.

### M9 — Single-pass speed
Runs alongside M5–M7, in the order below. Every item changes how fast the engine computes, never what it computes. Each is checked by the differential suite, trip and etrip, the LaTeX sweep and the incremental identity tests, and merged only with its gain measured by the benchmark suite against its base (see "Measurement").

A pass on the 404-page LaTeX article spends its self time in `get_next` (16.4%), `token_from_list` (11.1%), `macro_call` (6.2%) and `main_loop` (5.1%); the allocator takes 21.6% more. On a TikZ document `get_next` and `token_from_list` together are 47%.

1. **Hot path, first round.**
   - Reusable buffers where a pass now allocates: `\csname` (a new vector and string per name), macro arguments (one reference-counted list each), the ligature loop (a vector per character), `scan_keyword`, and regrowth in `scan_toks`.
   - `get_next` split into an inlined fast path for a token from a token list, with the rest out of line. It is a 3.5 KB function that saves twelve registers on every call, and about half of its samples are in its entry and exit.
   - The command code stored beside the macro pointer in the meaning cell, so that dispatching on a macro does not follow the pointer.
   - The stack-growth check moved out of line.
   - Measured on a prototype: 22–28% less time on four generated documents and 26% on the TeX Live documentation corpus (geometric mean); the allocation changes alone give 9–12%.
2. **Profile-guided optimisation** in the release build, trained on a fixed sample of the corpus that is disjoint from the documents it is measured on. `llvm-profdata` comes with rustup's `llvm-tools`. Measured: a further 16–22% on top of the first round; texres reports PGO with fat LTO nearly halving the cycles on a TikZ document, mostly through fewer instruction-cache misses (`research.md`). The tests run on the optimised binary too, since it is the one users get.
3. **Hot path, second round.** After the first round the profile is flat. Macro arguments become slices of one shared buffer, so that a macro call allocates nothing; entering and leaving a token list gets cheaper; then a pooled allocator for token lists, if the allocator is still above a few per cent. Estimated: 10–15%, of which a free-list pool for blocks up to 512 bytes, tried in a harness, gave 6–11%.
4. **Profiles of the format build and of taking a mark.** The format build takes 5.8 s, and the first round did not shorten it, so its hot spots differ from a document's. A mark costs about 37 µs, which is why only one paragraph end in three gets one; cheaper marks give closer cut-offs.
5. **Native accelerators for library macros, only on evidence.** Considered only if a profile of real documents, taken after items 1–3, shows one macro family dominating, and then only under the rules of `core-design.md`, "Native accelerators": a guard over the macro's full dependency closure, differential tests against the real macros, and a profile that shows the gain. After the first round a TikZ document already runs in 0.86 of pdfTeX's time, and no macro family stands out.

**Exit:**
- Items 1–3 are merged, each with its measured gain.
- A pass, from a format already loaded, is faster than pdfTeX's on every document of the benchmark suite.
- A profile of the corpus after items 1–3 is recorded and decides whether item 5 is attempted.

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
- **Limits.**
  - It works where the engine can run the document: pdfLaTeX-compatible documents, and XeTeX-style ones once Unicode lands.
  - Bibliography databases are parsed by our own `.bib` support (see Later).

**Exit:** on the corpus, diagnostics, definitions, hover and completion are correct where texlab's differ, and completion and hover answer within 50 ms on a 300-page book.

### M11 — PDF output (last)
Output is a text-extractable PDF identical to pdfTeX's apart from byte order. It has subset Type 1 fonts and ToUnicode maps, and compression runs in parallel.

**Exit:**
- `pdftotext` output is identical to pdfTeX's.
- Renders differ by no more than the noise floor.
- `qpdf --check` passes.
- Writing is faster than pdfTeX's.

The PDF backend comes last: the preview needs only the display list, and TeX Live's `pdflatex` makes the PDFs until then. A partial PDF writer exists on a branch.

### Later, not scheduled
- **Unicode and OpenType** (XeTeX-like). The core's types are already Unicode-wide.
- **Our own bibliography processing.** The `.bib` reader (`fastex-bib`) exists for the language server. Next, BibTeX/biber processing in-process, with `.bst` styles for BibTeX and biblatex's data model for biber, checked against their output. The bibliography becomes a tracked dependency like cross-references, instead of an external tool run between passes.
- **A tracing JIT for macro expansion**, with guards on per-location versions. This is research only. In TeX every meaning and category code can change at any token, so compiled code needs a guard on everything it assumed, and the profile after the first round of M9 has no dominant target. FlashTeX's generic macro replay failed its gate.
- **Semantic, reflowable HTML export.** Out of scope; the preview is fixed-layout.

## Measurement

- **The benchmark suite**: `tools/bench.py run` measures cold builds, edit latency in the engine and in the preview, checkpoint and restore costs, memory and throughput, against pdfTeX and pdfLaTeX. `tools/bench.py compare A B` builds two commits and measures them in alternating runs. Every change in the performance plan is merged with that comparison against its base.
  - **Edits** are replayed from scripts of each kind in the target table, at several positions, and reported separately for edits in ascending, descending and random order of position. Each edit reports the time until the page on screen is ready as well as the time to the end of the re-run, with p50 and p95, for engine time and for the preview's time from `didChange` to the page reaching the webview's connection.
  - **Noise.** On this shared Mac, times differ by up to 1.5× between runs and by up to 3% between two builds with identical flags; instruction counts vary by well under 1%. Instruction counts are therefore the regression signal for changes to the source. Changes that act through code layout, such as PGO and inlining, may move instruction counts little, so they are judged by time, in alternating runs beside a rebuild with identical flags as the control.
  - The M3 micro-programs and the caching-cost gate (`benches/interp.rs`, `benches/checkpoint.rs`) remain, and `benches/cutoff.rs` and `benches/incremental.rs` remain as diagnostics.
- **Profiles** of the documents in the suite, from macOS `sample`, summarised per symbol and per instruction, are taken before each round of M9 and recorded with it.
- **Correctness:**
  - the differential corpus;
  - trip and etrip;
  - page identity against pdfTeX;
  - cached against from-scratch identity under random edits, in every order of position;
  - a loaded format against a freshly built one.

  Performance changes run these on the release build as shipped, PGO included.
- **Material:** public or synthetic documents only.

## Risks

| Risk | Consequence | Mitigation |
|---|---|---|
| Journalling and hashing make the hot path too slow | M3 fails | Redesign at M3, before typesetting depends on it |
| States rarely reconverge on real LaTeX | early cut-off stops late | liveness-based comparison (M5), memoised paragraphs (M6) |
| LaTeX's output routine is expensive per page | page-shift edits miss the target | measured at 0.39 ms per page, 30% of a pass on prose; memoise output-routine runs keyed by their read sets |
| Packages read volatile global state (`lineno`, timers, random numbers) | caches miss | treat these as tracked dependencies; accept falling back to re-running |
| Native library macros drift from the real macros | wrong output | definition-hash guards and differential tests; never on unless verified |
| A convergence rule is unsound | wrong pages after an edit | a test per rule that fails without it; random-edit identity sweeps (FlashTeX found two unsound rules this way) |
| The test corpus is too narrow | hidden divergences from pdfTeX | grow it from public TeX Live documentation sources |
| A speed change alters what the engine computes | wrong output | the correctness checks above on every such change, on the binary as shipped |
| A gain within the noise is merged on a lucky run | no gain, or a hidden slowdown | instruction counts; alternating runs beside an identical-flags control |
| A saved format is stale | wrong output | key by every file read, every name looked up and the engine build; a loaded format's state hash equals a fresh one's |
| The read record misses a kind of read | segments reused wrongly | a test per kind of location that fails without it; random-edit identity with reuse by read record on |

