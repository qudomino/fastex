# fastex: research

Status as of 2026-11-08.

## Goal

A live-edit TeX engine. Speed comes mainly from caching and incremental reuse, not from a faster single pass. PDF is the first backend. HTML is the live-preview surface.

## Local measurements

Machine: Apple M1, TeX Live 2025, pdfTeX 1.40.27. Each figure is the best of 3–5 runs. The corpus is public or synthetic only:
- TeX Live's own documentation sources
- four generated stress tests (plain text, lipsum, amsmath, TikZ)

### Whole runs

| Document | pdf(La)TeX | Xe(La)TeX | Lua(La)TeX |
|---|---|---|---|
| plain TeX text, 462 pp | 0.58 s | 0.72 s | 0.85 s |
| lipsum article, 109 pp | 0.50 s | 1.41 s | 1.43 s |
| amsmath theorems, 300 pp | 1.27 s | 1.72 s | 3.32 s |
| 300 small TikZ pictures, 38 pp | 6.29 s | 6.22 s | 6.57 s |
| beamer example talk, 31 pp | 3.50 s | — | 3.77 s |
| TeX by Topic, 311 pp | 2.18 s | 6.03 s | 4.55 s |

The pgf manual failed to compile under pdfLaTeX and XeLaTeX, so it is not included.

### Where pdfTeX's time goes

- **Font map: a fixed 0.2 s per PDF run.** pdfTeX parses the 5.4 MB `pdftex.map` at the first shipout.
  - One page: 0.32 s with the full map, 0.11 s with a 1,600-line map.
  - 462-page plain text document: 0.57 s with the full map, 0.38 s with the small one.
- **Startup and format load: about 0.11 s.** `pdftex '\end'` takes 0.11 s, `pdflatex '\stop'` 0.12 s, Knuth's `tex '\end'` 0.09 s.
- **Compression is small.** Turning it off saves 0.02–0.06 s per document, which is 5–10% on text and negligible on TikZ. This contradicts the 49% zlib share in the 2023 gprof profile on the luatex mailing list.
- **PDF instead of DVI costs about 0.1 s on 462 pages of text.** With the small map and no compression pdfTeX takes 0.33 s, versus 0.23 s for pdfTeX in DVI mode and 0.21 s for Knuth's `tex`.
- **The LaTeX preamble takes 0.16–0.31 s** for these documents, including format load.
- **TikZ is almost entirely macro expansion.** 300 pictures take 6.30 s producing PDF and 6.13 s producing DVI. Tracing a tenth of the document counted 1.78 M macro expansions and 5.6 M primitive commands. Over the whole run that is about 3 M expansions/s, and about 60 k expansions per small picture.
- **amsmath runs at a similar rate.** It does about 2.9 M expansions for 1500 theorems.

### Consequences

- **Fixed costs** (format load, font map, kpathsea) vanish in a persistent daemon.
- **Single-pass headroom is small.** pdfTeX's interpreter already runs about 3 M expansions/s, so a faithful rewrite can expect perhaps 1.2–3×. FlashTeX's own evidence bears this out: its 1.2–3.3× per pass over pdflatex comes from fixed start-up costs on short documents and from native replacements of hyperref's per-page macros on long ones. On 1,000 pages of plain text it is at 0.95× pdfTeX's CPU time, and its micro-optimisations (a 64-bit `divide_scaled`, an inlined `get_next` fast path) each save about 3% [C] (see "What the Rust engines and rtex actually do" below).
- **Large wins must come from not re-expanding.** Memoize paragraphs and environments keyed on input tokens plus the state they read. Then re-run page building over cached boxes.

Not done: a symbolized C profile of pdfTeX. Building it from source was blocked in this session.

## Prior art

Labels: **[V]** verified in a primary source (a paper, the project's code or its design documents, read for this survey); **[C]** the project's own claim, usually a number it measured itself; **[U]** unverified: known only from a listing, an abstract or a secondary source. Most of the Rust engines below are from 2026, largely written by AI agents, and their benchmarks are self-run. None has been independently reproduced.

### Historical live and incremental TeX systems

- **VorTeX**, UC Berkeley, Harrison's group, 1980s. Chen, Coker, Harrison, McCarrell, Procter, "The VORTEX document preparation environment", 2nd European Conference on TeX for Scientific Documentation, 1986 (LNCS 236), https://link.springer.com/chapter/10.1007/BFb0022691.
  - A two-view (source and formatted) editor on a TeX-based formatter, incremental per page [V, secondary: INCTEX's report]. That report also says it did not compress checkpoints and did not solve the stopping problem, "because of the potentially unrestricted scope of side-effects due to macro redefinitions" [V, secondary].
  - Chen, Harrison, Minakata, "Incremental document formatting", ACM Conference on Document Processing Systems, 1988, pp. 93–100 [U, cited by INCTEX]. Pehong Chen's 1988 thesis, "A Multiple-Representation Paradigm for Document Development" [U].
  - The project ended; the CTAN Emacs mode's README calls it "no longer active" [U].
- **INCTEX**, Harrison and Pan, UCB/CSD-91-614, 1991, https://www2.eecs.berkeley.edu/Pubs/TechRpts/1991/5231.html (scanned PDF, read via OCR). The closest ancestor of our M5 [V]:
  - TeX as a deterministic machine, checkpointed after every shipped page. The edit is located by diffing the input files against the previous version, and formatting restarts at the last page checkpoint before it. A change in an `\input` file counts as a change at the line that inputs it.
  - **Quiescence:** reformatting stops when the state at a page break equals the previous run's state at the corresponding page. The comparison is binary over the globals, with an address list of variables to ignore or compare specially; node memory is parsed and compared structurally, so allocation order does not matter. Line-breaking workspace is not compared, because it is dead at a page break.
  - **Checkpoints** are differences against a reference state, since macros, fonts and parameters rarely change: 21–48 KB per page on their three test documents (10 KB at best) instead of TeX's 400 KB. On a SPARC 2, checkpointing cost 35% CPU and quiescence checks another 70% [C].
  - **Its limits are ours.** Quiescence succeeds when the edit leaves line counts and document structure unchanged; adding a subsection fails until an appendix resets the section counter. It concludes that "Quiescence should be detected by checking dependencies instead of comparing states", that fine-grained incrementality "must be based on input entities", not on pages, and that without identifying inserted and deleted input entities there is no way to recognise inserted pages except by comparing each checkpoint with every other.
- **Textures** (Blue Sky Research, Macintosh). "Lightning Textures" was advertised as "the first truly interactive TeX system", and Textures 2.0 (about 1998) added Synchronicity, two-way source/output linking [C, vendor advertisement: https://tug.org/TUGboat/tb21-1/bluesky.pdf].
  - Flash Mode re-typesets automatically as you type. A 1998 review reports 15–30 s on slower Macs and "a few seconds for longer documents" on a G3 (https://atpm.com/4.12/page12.shtml) [V]. No source found says whether it re-typeset the whole document or part of it.
  - Unmaintained since about 2013 [U].
- **Instant Preview and the TeX daemon**, Jonathan Fine, TUGboat 22:4, 2001, https://tug.org/TUGboat/tb22-4/tb72fine.pdf [V].
  - A resident TeX reads a stream of small jobs; `dvichop` cuts its DVI stream at marker pages into small DVI files that xdvi reloads. This removes start-up, which was 0.240 s of a 0.245 s run on two short paragraphs.
  - Only "whole buffer after every keystroke" was implemented. Fine notes the hazard of a shared resident state: `\global\let\def\undefined`, or LaTeX's `\maketitle` doing `\global\let\maketitle\relax`.
- **WhizzyTeX**, Didier Rémy, Emacs mode, https://gallium.inria.fr/~remy/whizzytex [V, manual].
  - Dumps a format of the document's own preamble (by redefining `\document` to `\dump`), then repeatedly typesets a **slice** around the cursor (section, subsection or paragraph) with the whole document's `.aux`. Counters are dumped at sectioning commands so slice numbers are right. Full recompilation happens on save.
  - Approximate by design: references are refreshed only on save in paragraph mode, and a broken slice is skipped until it parses.
- **BaKoMa TeX Word**, Basil Malyshev. A "True WYSIWYG" editor editing LaTeX source in the DVI view; the processor must "reprocess a page between two sequential keys", with a 2 GHz CPU recommended [V, product page: https://ctan.math.washington.edu/tex-archive/systems/win32/bakoma/programs/texword.html]. No description of its mechanism was found. The author has died and the system is not maintained [U].

**Lessons.**
- The one historical system whose mechanism is documented in detail, INCTEX, did what we plan for M5: page checkpoints and state comparison. It hit the failure modes we measured (counters, structure changes) 35 years ago and named the fix: dependencies, not state equality.
- The ones that felt instant (WhizzyTeX, rtex below) were approximate: they typeset a slice in a captured context and repaired it with a full run later.
- As far as the sources show, they stopped for reasons outside the technique: research code for Unix and X10 (VorTeX, INCTEX), single-platform commercial products (Textures, BaKoMa), editor-specific glue (WhizzyTeX, Instant Preview), and machines too slow to hide the gaps. No source records a technical dead end.

### Current incremental and live systems

- **TeXpresso**, https://github.com/let-def/texpresso
  - A modified XeTeX run as successive `fork()`s of a root process. The server answers every file read and records the input prefix each snapshot has seen, then resumes from the latest fork before an edit [V].
  - MuPDF renders the preview and SyncTeX gives click-to-source. Linux and macOS only, "early development".
- **Lode, "Real-Time LuaTeX", TUG 2026**, https://www.tug.org/tug2026/preprints/lode-realtime.pdf
  - Unmodified LuaTeX in a persistent process line-breaks only the edited paragraph. Glyph positions are pulled from the node lists and drawn on Canvas with opentype.js, skipping PDF entirely. A background full compile settles page layout [V].
  - About 0.7 ms per paragraph edit, constant in document length. Typst 0.14.2 takes 12.6–206 ms over 10–300 pages [C].
  - Fallbacks: footnotes, `\ref`/`\thepage`, and a `\parshape` set by surrounding code.
  - Open implementation: rtex; see "What the Rust engines and rtex actually do" below.
- **Selinger, pdftex list, January 2022**, https://tug.org/pipermail/pdftex/2022-January/009257.html
  - Proposed restarting from the latest snapshot that a changed input can affect, with read/write tracking [V].
- **Typst** (comemo, layout caching), https://laurmaedje.github.io/posts/comemo/, https://github.com/typst/comemo, https://github.com/typst/typst
  - **comemo** memoises a function together with the calls it made on its tracked arguments and a 128-bit hash of each result. A cache entry is valid for new arguments if replaying those calls gives the same hashes [V]. Entries live in a `CallTree`, a trie over the (call, result hash) sequence, so many entries per function are checked by walking it in call order. `evict(max_age)` ages every entry on each eviction and resets an entry's age on a hit [V, source].
  - Paragraphs, flows and pages are memoised layout functions (`layout_par_impl` and others take tracked `World`, `Introspector` and `Locator`) [V].
  - **Identity.** An element's `Location` is a hash built hierarchically from its source span plus a per-layer disambiguating counter. The `Locator` documentation rejects a global element counter because an edit in the middle shifts every later ID, and rejects plain spans because one span can yield several elements [V].
  - **Counters, page numbers, references** are introspection queries by location. The document is laid out again until comemo validates the introspector; after five iterations it warns "document did not converge within five attempts" [V].
  - Incremental recompiles still grow with document length: 12.6–206 ms (Lode) and 18–414 ms (rtex's measurement) over 10–300 pages [C].
  - Martin Haug's master's thesis, "Fast Typesetting with Incremental Compilation" (TU Berlin, 2022), covers Typst's incremental parser [U].
- **memoize** (LaTeX package, Sašo Živanović, 2023), https://github.com/sasozivanovic/memoize. Cross-run memoisation of TikZ pictures and other code: recompiles when the code or a user-adjustable "context" changes [V, README]. The context is a hand-written read set; an engine can record the real one.

### What the Rust engines and rtex actually do

Read from shallow clones at these commits, all November 2026. Nothing was built or run.

- **PhiTeX**, https://github.com/accl-kaust/PhiTeX (`688ccf8`, about 400 k lines). The most ambitious design: a fine-grained def-use graph rather than checkpoints [V, code and `docs/spec-*.md`].
  - **Pieces.** The source is cut into units with ids that survive edits (`crates/core/source`): a position is (unit, offset), and a line number is computed on demand, never stored. Each paragraph, display, table or picture is a node. Nodes sit on a line of order-maintenance labels (64-bit labels with gaps, relabelled locally when a gap closes), so an insertion gets a label without renumbering anything [V].
  - **Reads and equality.** Every TeX location is its own field: one catcode, one register, one control sequence. A node records each field it uses with the value seen; loading a table snapshot is not a read. A definition re-asks only the readers between it and the next definition of that field. Values are interned, so cut-off is by value equality [V].
  - **Counters.** `\advance` of a register the node never reads is a *relation* (+c), recomputed in place without re-running the node. Reads of page-layer registers (`\c@page`) yield a *symbol* that flows through `\edef`, `\write` lists and marks and is resolved at shipout; it becomes a real read only where the digits are needed (`\ifnum`, typesetting, `\message`) [V]. This was added because cleveref's `\label` and tcolorbox read `\c@page` into macros: 2,159 paragraph re-runs on one test book [C].
  - **Line numbers.** `\inputlineno` values are tainted by where they flow; a number that only reaches a macro nothing expands does not count as a read. A paragraph's `mode_line` was read at every paragraph start, so an insertion above re-ran every later paragraph; it is now a mark resolved only if a warning prints it [V].
  - **Speculation.** Nodes run in parallel on predicted inputs and are refuted when a definition changes [V]. Its own notes: before a rewrite of the state model, 81% of run time was wasted at one thread (3.3 runs per node); amsldoc's 44-page cold build takes 2.6 s at 1 thread and 2.5–2.7 s at 8, with 5.4–9 s of the 6.8–11 s of work wasted, mostly refuted by fields such as `skind`, `lines`, `cs:par` and the page profile [C].
  - **Claims against code.** The README's "a 60-page paper in ~5 ms" is a placeholder marked `TODO(number)`; the measured figure in the same comment is 46–80 ms per word edit on an 18-page paper at 16 threads [C]. "Built in parallel on every core" is true, but its notes show no cold-build speed-up on amsldoc. Byte-identity with pdfTeX is checked on amsldoc at 1, 8 and 16 threads; XeLaTeX matched on 83 of 131 corpus documents [C].
- **FlashTeX**, https://github.com/flash-tex/flashtex (`f9533a5`). A pdfTeX port translated mechanically from `tex.web` and `pdftex.ch`; passes the trip and etrip tests. A resident host keeps the state between edits [V, `docs/design/engine-v2/DESIGN.md` and code].
  - **Checkpoints:** software copy-on-write over one flat word space in 1 KB chunks with a dirty bitmap; a checkpoint seals an undo log (2.3–7.5 µs at 64–200 MB) and a restore records a redo log, so after convergence it jumps back to the old run's later state [C]. Retention is driven by a memory budget: dense near the cursor and viewport, log-spaced elsewhere, after TeXpresso [V].
  - **Convergence** is not a hash. At a later checkpoint it requires the same input position modulo the edit, no changed file read later, and the word space equal except a whitelist of dead words, each justified by a `pdftex.web` section, or else structurally isomorphic (`iso.rs`, 3,700 lines, 2–10 ms per test) [V]. They chose exact comparison so that nothing can collide.
  - **Line numbers** (`lineshift.rs`): lines after an edit move by δ and checkpoints are corrected by δ on restore. Every `\inputlineno` read and every printed line number is journalled, and one the old run makes after the convergence point is a barrier. `\the\inputlineno` inside an `\edef` (LaTeX's `\begin` stores `\on@line` in `\@currenvline`) marks the token list, and expanding or printing that list is the read [V]. With this, newline and paragraph-split edits converged on 19 of 19 test keystrokes; before, never [C].
  - **Page-count shifts** (`\c@page`) never converge; they are handled by viewport-first rendering and a background re-run to the end, at 0.6–0.8 ms per page for prose and 5.9 ms with hyperref and siunitx [C].
  - **Speculative parallel typesetting was dropped** (their L7): "when state converges, the old pages are reused anyway; when it doesn't, the speculative work is wrong" [V]. Shipout pipelining and parallel compression remain.
  - **Every convergence rule is a soundness risk:** two rules were found unsound by random-edit sweeps, so each rule now ships with a test that fails without it [V].
  - **Speed.** Hyperref's per-page `\pdfstringdef` became a guarded native intrinsic (1.1 ms to 45 µs per call); cold full-1000 went from 6.7 to 4.1 ms per page [C]. Generic replay of macros with arguments (MACRO-REPLAY) failed its gate: recording costs more than hits save when hit rates are low, and no budget separated winners from losers [C]. A box memo for calls such as framed.sty's `\fb@sizeofframe` works, but candidates are registered by macro name [V]. PGO saves 8–13% of cycles on macOS and 0% on Linux; array bounds checks cost 5–8% and stay on [C].
  - **Claims against code.** The README's keystroke figures (3–11 ms of engine time on an M5 Pro, 11.2–19.6 ms p50 on a hosted M1 VM) are time to the *edited page*; later pages are refreshed in the background, and a miss re-typesets to the end (full-1000 p95 2.7 s CPU) [C]. The 1.2–3.3× single-pass figures are against whole pdflatex runs, start-up included (see Consequences above).
- **retex**, https://gitlab.com/severin-lemaignan/retex (`6047092`). A clean-room Rust replacement for LuaLaTeX [V, `ARCHITECTURE.md`, `docs/design/incremental-rebuilds.md`, `fingerprint.rs`].
  - The pass driver runs passes until files read and written agree (cycle detection, at most 5). Preamble snapshot by `fork()` at `\begin{document}`; in `--watch`, a forked page checkpoint after each shipout, at least 150 ms apart, each costing 10–30 ms (Lua's collector touches its whole heap). The last valid checkpoint is found by bisection over validity, which only goes from valid to invalid along the document [V].
  - **Early cut-off:** a 64-bit FNV fingerprint (about 20 ms) of the remaining input, meanings, registers, save stack, nest, page builder, conditionals and PDF state. It deliberately leaves out line numbers and the Lua state, so a match is not proof: the PDF is spliced at the first matching page and shown at once, and the resumed pass keeps running to the end and replaces the file if they differ [V]. This is the two-tier idea applied to cut-off.
  - Linux only; edits that change the `.aux` restart from the preamble. 0.6–1.1 s to a spliced PDF on a 30-page proposal, against 1.9–2.7 s rebuilds [C].
  - "93% page-identical" means pixel-identical renders at 300 dpi on 574 of 617 documents; "median 2.6×" is a whole multi-pass build against lualatex [C].
- **rtex** (realtime-tex), https://github.com/HenryXiaoYang/realtime-tex (`61c8414`). Lode's approach around an unmodified LuaLaTeX [V, `docs/how-it-works.md`, `eligibility.rs`, `piccache.rs`].
  - Spans (paragraphs, environments, headings) keep their ids across edits. A background pass records each unit's context: paragraph parameters, font, colour, LaTeX counters, `\the<counter>` formats and every macro the body redefines.
  - A unit goes live only if it passes an **allow-list** of commands known to depend only on that context, or a **probe**: its old text is re-typeset in the captured context and compared glyph by glyph with the last pass. After each live compile a **leak check** compares the meanings of the macros it mentioned and a small state fingerprint. New paragraphs borrow a neighbour's context and are marked approximate.
  - **Picture cache:** a TikZ picture is replaced by a cut-out of the earlier PDF when the hash of the preamble, the text definitions before it and its own text match, and font, colour and line width are unchanged. Pictures whose text contains a deny-listed word (references, counters, `remember picture`, files) are always drawn. The key is `file:line`. This is a textual heuristic, not a recorded read set.
  - The README's "exactly what LuaLaTeX produces" holds for what passes the allow-list or probe; the probe checks the old text, not the edited one. 0.3–1.9 ms per paragraph edit; pictures cut a 111-page pass from 45 s to 18 s [C].
- **texres** (formerly ratex), https://github.com/leoliu0/texres (`8f310cd`). Rust, ported module by module; self-reported cold build 0.60× of TeX Live's latexmk [C]. No incremental engine machinery: `-pvc` rebuilds whole runs like latexmk [V].
  - A whole-run result cache records every input (sources, loaded files, aux state, environment, dates) and republishes the previous output when nothing changed; a driver cache declares an unchanged build converged [V].
  - Cache garbage collection: at most once an hour, entries inactive for 30 days are removed and the oldest inactive jobs evicted down to 512 MiB; the active job is never collected [V].
  - **Code layout matters more than micro-optimisation.** On a TikZ document a plain release build incurred 3.8 G L1 instruction-cache misses against pdflatex's 0.05 G and took 39.7 G cycles against 21.9 G; with PGO and fat LTO, 21.0 G [C]. Formats are stored as independent 1 MiB zstd frames decoded on four threads; page streams are compressed on a worker thread and Type 1 subsets prepared on up to four [V].

### Engines and ports

- **Tectonic**: Rust driver around XeTeX's reformatted C. Makes no speed claims [V].
- **Texcraft**: Rust libraries (Texlang, Boxworks). Implements a subset only; about 5% slower than pdfTeX on macro benchmarks in August 2023 (`performance/README.md`) [V].
- **RusTeX / tex_engine**: Rust engine producing reflowed HTML; uses only a rough paragraph breaker [V].
- **modernc.org/knuth** (Go transpilation) and **web2js** (tex.web to WebAssembly, passes trip) [V].

### Incremental-computation literature

- **Build systems à la carte**: Mokhov, Mitchell, Peyton Jones, ICFP 2018; extended in JFP 30 (2020) e11, https://www.microsoft.com/en-us/research/uploads/prod/2020/04/build-systems-jfp.pdf [V].
  - *Verifying traces* store, per key, the hashes of the dependencies it read and of its result; a key is up to date if they still match. *Constructive traces* also store the result, so a result can be fetched instead of rebuilt and shared through a server (cloud builds, keyed by the key plus its dependencies' hashes). *Deep constructive traces* record only terminal inputs: cheap to check, but they "cannot support early cutoff" and require deterministic tasks.
  - Keeping one trace per key bounds memory but loses reuse when a value flips back (an edit undone); keeping several restores it.
  - Shake's *verifying step traces* store only built and changed times per key and keep early cut-off.
- **rustc's red-green algorithm**, https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html [V].
  - A query from the previous session is green if all its recorded reads are green, and they must be checked "in same order as they occurred", since once one read is red the query may take another path. A red query is re-run, and it is green again if its result hashes equal (early cut-off). Only result hashes are kept for most queries.
- **salsa / rust-analyzer**, https://github.com/salsa-rs/salsa, https://rust-analyzer.github.io/blog/2023/07/24/durable-incrementality.html [V].
  - *Backdating*: a re-run query whose result is unchanged keeps its old changed-at revision, so dependants do not re-run.
  - *Durability*: each input is volatile, normal or durable; a derived value takes the minimum durability of its inputs, and the database keeps one revision counter per level. A volatile edit then skips whole subgraphs that depend only on durable inputs (rust-analyzer: the standard library) without walking them.
  - *Identity*: a tracked struct created inside a query is identified by the query, a hash of its identity fields and a disambiguator counting earlier structs with the same hash in that query. Fields marked `#[tracked]` are not part of the identity, so a changed body keeps the item's identity.
  - *Memory*: `lru = N` evicts the least recently used memoised values at the start of a revision, keeping keys and dependency metadata, so evicted values are recomputed on demand.
  - *Cancellation*: a write that is pending cancels running queries at their next query access by unwinding (`Cancelled::PendingWrite`); long loops call `unwind_if_revision_cancelled` themselves.
- **Self-adjusting computation** (Acar and others): dynamic dependence graphs and change propagation, combined with memoisation ("memoizing change propagation"); Acar, Blume, Donham, "A consistent semantics of self-adjusting computation", JFP 23(3), 2013, https://doi.org/10.1017/S0956796813000099 [V]. Ley-Wild's thesis, CMU-CS-10-146, https://software.imdea.org/~rleywild/publications/dissertation/CMU-CS-10-146.pdf [V]:
  - *Keyed allocation*: an allocation with a key matching one from the previous run reuses ("steals") that location; repeated keys "may degrade the efficiency of change-propagation, but not its correctness". An equality test on the contents decides whether readers re-run.
  - The trace's timeline is an order-maintenance structure (Dietz and Sleator, 1987), and memo matches are taken in order, discarding the work between the cursor and the match.
- **Adapton**: Hammer, Phang, Hicks, Foster, "Adapton: composable, demand-driven incremental computation", PLDI 2014, https://doi.org/10.1145/2594291.2594324 [U, abstract]. Computation is demand-driven: an input change only dirties the graph, and work happens when an output is demanded.
- **Nominal Adapton**: Hammer, Dunfield, Headley, Labich, Foster, Hicks, Van Horn, "Incremental computation with names", OOPSLA 2015, https://arxiv.org/abs/1503.07792 [V].
  - Structural matching (hash-consing) is "too conservative" under insertion: mapping over `[0,1,3]` and then inserting 2 reuses the suffix but recomputes `f 0` and `f 1`, because their outputs reach the new cell through tail pointers. Names derived from the input cells' names make the insertion invisible to the prefix.
  - Names are first-class and checked at run time for ambiguous use; namespaces allow reuse of a name in separate contexts.
- **Incremental parsing**: Wagner and Graham, "Efficient and flexible incremental parsing", TOPLAS 20(5), 1998 [U, not re-read]. tree-sitter (https://github.com/tree-sitter/tree-sitter, `lib/src/subtree.c`) stores per node how many bytes the lexer looked ahead past it (`lookahead_bytes`) and whether its result depends on its column (`depends_on_column`); an edit marks a node changed if it falls within the node plus its lookahead, and `depends_on_column` lets nodes whose result depends on their column be invalidated when an edit shifts them [V].
- **Speculation**: Lipasti, Wilkerson, Shen, "Value locality and load value prediction", ASPLOS 1996, https://doi.org/10.1145/237090.237173 [U, abstract]: values repeat, so a load's value can be predicted and checked later. Ding and others, "Software behavior oriented parallelization", PLDI 2007, https://www.cs.rochester.edu/~cding/Documents/Publications/pldi07.pdf [V]: speculative regions run in forked processes with page-level access tracking and **value-based** checking, so a dependence that leaves values equal does not abort the speculation; start-up, checking and commit costs bound what can be gained.
- **Tracing JITs and versioned guards**: Gal and others, "Trace-based just-in-time type specialization for dynamic languages" (TraceMonkey), PLDI 2009 [U]; Bolz, Cuni, Fijałkowski, Rigo, "Tracing the meta-level: PyPy's tracing JIT compiler", ICOOOLPS 2009, https://doi.org/10.1145/1565824.1565827 [U, abstract]. PyPy gives each class a version tag replaced on every change, and traces guard on the tag, so a redefinition invalidates compiled code without per-call checks (Bolz, "Controlling the tracing of an interpreter with hints, part 3", 2011, https://pypy.org/posts/2011/03/controlling-tracing-of-interpreter-with_21-6524148550848694588.html) [V]. LuaJIT is the other production tracing JIT; no design document was consulted.

### Performance measurements from the TeX lists

- **Kittenberger, luatex list, June 2023**: LuaTeX's hot spots are hyphenation and Unicode sparse-array lookup. LuaLaTeX time is dominated by luaotfload's Lua OpenType processing [V].
- **Hagen**: pdfTeX is fast mainly because of 8-bit base-mode fonts. Inefficient macro code outweighs engine differences [V].
- **Hoekwater**: sparse arrays exist because flat Unicode tables cost memory and cache misses. This is the trade-off our Unicode-wide core takes on [V].

### Preview and HTML

- **Display list from the box tree** (Lode, TeXpresso, pdf2htmlEX) is the only route that keeps TeX's exact layout. It shares a code path with the PDF writer. → our design.
- **Reflow from the box tree to CSS** (RusTeX) gives up TeX's line breaking. Not suited to a preview.
- **Macro-level conversion** (LaTeXML, tex4ht, lwarp) has to support packages one at a time. LaTeXML converts only about 75% of arXiv papers without errors [V].
- **Tectonic `spx2html`**: the engine emits structure hints as specials; needs OpenType fonts and unicode-math [V].
- **Source mapping:** SyncTeX records at line granularity during `hlist_out`/`vlist_out` [V]. Carrying spans on tokens and then nodes gives finer mapping, and also identifies which display items an edit invalidates.

## Design implications

- **Snapshot-and-rerun costs time in proportion to the rest of the document**, so an early cut-off is needed: after the edit, detect that engine state equals the previous run's state and reuse the old output. INCTEX (1991), retex and FlashTeX all do this by comparing states at page checkpoints; TeXpresso and Lode do not. It requires engine state that can be hashed or compared in O(changes), which `fork()` cannot provide.
- **State equality is a sufficient condition, not a necessary one.** INCTEX, FlashTeX and our own measurements fail on the same things: line numbers, counters and structure. INCTEX, FlashTeX and PhiTeX arrive at the same fix: compare only what the rest of the run reads (liveness, read sets), and give positional data (line numbers, page numbers) a representation that does not shift.
- **Page breaks may not reconverge until a forced break.** So there are two layers:
  - Memoized paragraphs: expansion plus line breaking, keyed on input tokens and the state actually read.
  - A cheap re-run of the page builder over cached boxes. LaTeX's output routine is macro code, so its cost per page needs measuring. FlashTeX measured 0.6–0.8 ms per page for prose and 5.9 ms with hyperref and siunitx.
- **Cross-references** become tracked dependencies on in-memory label values, instead of a fixed point reached by rerunning over the `.aux` file.
- **Two tiers of update** (Lode, retex's spliced PDF): an approximate update on each keystroke (re-break the edited paragraph in place), then an exact background recompute.
- **The main risk** is the cost of hashable or persistent state on the hot path, which runs about 3 M expansions/s in pdfTeX. Milestone 3 measured it: 1.1% on realistic workloads (`m3-benchmark-gate.md`).

## Implications for M5–M9

In priority order. Each item says what to change, where, what it should buy and what can go wrong. The numbers for our own convergence are from `core-design.md`, "Convergence after an edit".

### 1. Line numbers as anchored data, read lazily (M5)

- **Change.** Keep `line`, and the line fields of the input stack, condition stack (`if_line`), save stack and nest (`mode_line`), relative to edit anchors, as read positions already are (suffix identity counts bytes from the end; count lines the same way). Resolve an absolute number only when something reads it:
  - `\inputlineno`, and every line number printed (error context `l.123`, "in paragraph at lines 12--15", group and conditional warnings), goes in a per-segment line journal. A journalled read in the old run after the convergence point, whose value the edit moved, stops reuse there (FlashTeX's rule).
  - `mode_line` and `pack_begin_line` are read only by warnings; store the anchor, not the number (PhiTeX found that reading it at every paragraph start re-ran every later paragraph).
  - A number that `\the\inputlineno` puts into a token list (LaTeX's `\begin` does `\edef\@currenvline{\on@line}`, `latex.ltx` line 13731) marks the list; the read happens when the list is expanded, shown or compared, not when it is built.
- **Benefit.** On our generated document, adding a line would converge after 8 paragraph ends (10 with footnotes) instead of never, and adding a paragraph after 17 (5). FlashTeX's newline and split edits went from never converging to 19 of 19.
- **Risk.** Soundness: a missed line-number reader gives wrong output. Each rule needs a test that fails without it, and the random-edit identity check must include line-adding edits. Printed numbers also move the printer's column; check whether a later wrap can differ before excluding them.

### 2. One read-set recorder, used for cut-off now and memoisation next (M5, M6)

- **Change.** Record, per segment, the locations read before being written, with their values (an upward-exposed read set). Use it in M5 for liveness at checkpoints, and keep the same record as the M6 memo trace. Record reads in execution order: a trace is valid only if its reads, checked in that order, still see the same values (rustc's rule; comemo's `CallTree` is the data structure).
- **Benefit.** Turns INCTEX's "check dependencies instead of comparing states" into the single mechanism of M5 and M6, rather than two.
- **Risk.** Recording reads costs time on the hot path; M3 measured only writes. Measure read recording before committing to per-location granularity. PhiTeX shows the opposite risk too: whole-table fields (all catcodes as one field) refute almost everything, so the granularity must be per location, with loads from a snapshot not counted as reads.

### 3. Memo keys: content first, with reads deciding validity (M6)

- **Change.**
  - Key a paragraph or environment by the content hash of its input tokens, and file under that key a list of traces (reads with value hashes, write delta, outputs). Never key by position or ordinal: Typst rejects ordinal IDs because an edit shifts every later one. A content key is safe here because a paragraph's output does not point at its neighbours; Nominal Adapton's failure case for structural keys is outputs that do.
  - On a hit, **apply the stored write delta to the current state** rather than restoring the old checkpoint state, so a paragraph after an inserted section is reused even though `\c@section` differs, provided it did not read it.
  - Keep several traces per key (BSalC): typing a character and deleting it is the commonest flip-flop.
  - Use a disambiguated identity (salsa: content hash plus occurrence counter; Typst: span plus per-layer counter) only where outputs need identity across edits: display-list diffs and source sync.
- **Benefit.** "Add a paragraph" and "add a section" become cost proportional to the paragraphs that read what changed plus re-running the page builder, which is the target-table row "only the paragraphs that read the counter". Moved and duplicated text hits too.
- **Risk.** Correctness depends only on the reads being complete, never on the key, so the key choice is a hit-rate question. The write delta must hold values, not operations, except as in item 4.

### 4. Counters as dependencies, with relative writes (M6)

- **Change.** Record `\advance` (and `\stepcounter`) on an integer register that the segment does not otherwise read as a relative write (+c) in its trace, as PhiTeX's relations do, so a memo hit replays +1 on whatever value reaches it. Readers of the value are recorded as usual and re-run.
- **Benefit.** Segments that step a counter without reading it stay valid when an earlier insertion shifts the counter. The idea is value prediction (Lipasti) applied to counters: the delta is stable when the value is not. How much this buys in LaTeX is unclear, because most steps are followed by a read (`\refstepcounter` expands `\the<counter>` into `\@currentlabel`); measure the share of memo misses caused by counters before building it.
- **Risk.** A new trace entry kind; modest. Do not adopt PhiTeX's symbolic page numbers unless a profile shows `\c@page` reads into macros (cleveref, tcolorbox) dominate misses: TeX already defers `\write` expansion to shipout, and symbols change expansion semantics.

### 5. Cancellation and demand-driven scheduling (M5)

- **Change.**
  - Check a cancellation flag at the top of the command loop, the point where checkpoints are valid (salsa cancels at query boundaries by unwinding).
  - On a new edit, keep every checkpoint the cancelled run took before the new edit's position; restart from the latest of them, not from the original restart point.
  - Treat the visible pages and pending LSP queries as demands (Adapton): compute to the viewport first, then continue towards convergence at lower priority, cancellable.
  - Tag every result with the source revision it was computed from and drop stale ones (rtex's four counters).
- **Benefit.** Typing at 50–100 ms between keys does not queue work. FlashTeX reports that on a 592-page book keys 60 ms apart queue up, to 969 ms p50 [C].
- **Risk.** Low; the `interrupt` flag exists. FlashTeX also found that an idle Apple Silicon core runs the next keystroke at about a third of its clock, and spins for 2 s after each edit [C]; measure before copying that.

### 6. Durability, stable hashes and garbage collection for the cache (M7)

- **Change.**
  - **Durability.** Classify inputs: TeX Live's tree durable, project files normal, open buffers volatile. Keep one revision counter per class; a cached format or memo entry whose reads touch only durable files is revalidated by one counter comparison, not by re-hashing its files. A durable revision bump comes from the TeX Live database or a file watcher.
  - **Key.** Key the cross-run cache by the segment's input content plus its read trace, not by the full state hash at the checkpoint. A full-state key is the deep-trace failure in BSalC terms: any unrelated difference (a different document's preamble) misses. Use the state hash only as a fast path.
  - **Stable hashes.** Control-sequence ids come from a per-daemon interner, and `core-design.md` notes that hashes therefore compare only within one daemon. A cache on disk or shared between documents needs hashes of names, or a persisted interner.
  - **Format key.** Key the automatic format by its read set, including the date and job name that the preamble reads, as FlashTeX keys S₀.
  - **Memory.** In memory, decimate checkpoints by a byte budget, dense near the cursor and viewport and log-spaced elsewhere (FlashTeX measured fixed schemes at 0.68–3.69 GiB over 1,000 checkpoints). Age memo entries per edit generation and evict by age (comemo), keeping dependency metadata when values are evicted (salsa). On disk, collect by size target and age, never the active document's entries (texres: 512 MiB, 30 days).
- **Benefit.** M7's "cold start ≈ 0" and "same packages skip the preamble" become possible across daemons and documents.
- **Risk.** Name hashing costs time where ids are hashed today; do it when writing the cache, not on the hot path.

### 7. Re-scope speculative parallelism (M8)

- **Change.** Make speculative segments a gated experiment, not a milestone deliverable. The gate: on the corpus, measure from M6 traces the fraction of segments after an edit whose read sets meet the changed locations; speculate only if it is low and the remaining work is long. Validate with read sets and values (BOP's value-based checking), never with whole-state hashes. Keep the safe parallelism: display-list and PDF encoding, compression and font subsetting off the engine thread (FlashTeX's upper bound for shipout pipelining is 14–20% of cycles [C]).
- **Benefit.** Avoids a large investment that two independent projects found unprofitable: FlashTeX dropped it, and PhiTeX's cold builds do not get faster with threads and waste most of their runs.
- **Risk.** The preamble-edit target ("≤ one cold compile divided by the number of cores") depends on M8. For edits that change widely read state (`\parindent`, a font size) no prior system beats a serial re-run, and for edits that change rarely read state memoisation already wins without threads. The target should be restated.

### 8. Single-pass speed: layout before cleverness (M9)

- **Change.** Order M9 as: profile; PGO and code layout; the hot-path list in `m3-benchmark-gate.md`; guarded native accelerators; a tracing JIT last, if at all.
- **Benefit.** texres's PGO build cut cycles on a TikZ document from 39.7 G to 21.0 G, mostly by cutting instruction-cache misses (3.8 G to 1.0 G) [C]; FlashTeX's profile found a per-character font-state rebuild worth 20%. Both are larger than any reported micro-optimisation.
- **Risk.** PGO results vary by platform (FlashTeX: 8–13% on macOS, 0% on Linux). Our accelerator guard (mark the dependency closure's meaning cells, clear a flag on write, re-verify exactly) is PyPy's version-tag scheme and FlashTeX's intrinsics guard; keep it. FlashTeX's generic macro replay, the nearest thing to a TeX tracing JIT, failed its gate, so the JIT should stay research.

### 9. Edit triage and lookahead (M5)

- **Change.** Record at each checkpoint the furthest input consumed, as tree-sitter records lookahead per node: TeX reads whole lines into its buffer and `\futurelet` and space skipping look ahead, so the restart checkpoint must precede the first line the edit touches, not the first byte. `core-design.md` already restores at line ends; make the triage use the same rule when choosing the checkpoint.
- **Benefit.** Triage never picks a checkpoint that `restore` would refuse with `RestoreError::Anchor`.
- **Risk.** None beyond testing.

### What this changes in the current design

- **M8 as planned** contradicts the evidence from FlashTeX and PhiTeX (item 7).
- **M7's key** (state hash plus read hashes) is over-specific, and hashes based on interner ids cannot be shared across daemons (item 6).
- **The convergence comparison**: the plan to compare state hashes with liveness is right, but liveness alone does not fix line numbers, which are live in TeX; they need the anchored representation (item 1).
