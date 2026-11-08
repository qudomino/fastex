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
- **Single-pass headroom is small.** pdfTeX's interpreter already runs about 3 M expansions/s, so a faithful rewrite can expect perhaps 1.2–3×. FlashTeX claims 1.2–3.3× from micro-optimisations such as a 64-bit `divide_scaled` and an out-of-line `get_next`.
- **Large wins must come from not re-expanding.** Memoize paragraphs and environments keyed on input tokens plus the state they read. Then re-run page building over cached boxes.

Not done: a symbolized C profile of pdfTeX. Building it from source was blocked in this session.

## Prior art

Labels: **[V]** verified in a primary source; **[C]** the project's own claim; **[U]** unverified. Most of the Rust engines below are from 2026, largely written by AI agents, and their benchmarks are self-run. None has been independently reproduced.

### Incremental and live systems

- **TeXpresso**, https://github.com/let-def/texpresso
  - A modified XeTeX run as successive `fork()`s of a root process. The server answers every file read and records the input prefix each snapshot has seen, then resumes from the latest fork before an edit [V].
  - MuPDF renders the preview and SyncTeX gives click-to-source. Linux and macOS only, "early development".
- **Lode, "Real-Time LuaTeX", TUG 2026**, https://www.tug.org/tug2026/preprints/lode-realtime.pdf
  - Unmodified LuaTeX in a persistent process line-breaks only the edited paragraph. Glyph positions are pulled from the node lists and drawn on Canvas with opentype.js, skipping PDF entirely. A background full compile settles page layout [V].
  - About 0.7 ms per paragraph edit, constant in document length. Typst 0.14.2 takes 12.6–206 ms over 10–300 pages [C].
  - Fallbacks: footnotes, `\ref`/`\thepage`, and a `\parshape` set by surrounding code.
  - Open implementation: rtex, https://github.com/HenryXiaoYang/realtime-tex.
- **retex**, https://gitlab.com/severin-lemaignan/retex
  - Clean-room Rust replacement for LuaLaTeX. Forks at `\begin{document}` so later passes skip the preamble; watch mode checkpoints every page [V].
  - 93% page-identical over 617 documents; median 2.6× full-build speedup [C].
- **FlashTeX**, https://github.com/flash-tex/flashtex
  - Rust, translated mechanically from tex.web and pdftex.ch. Passes the trip and etrip tests [V].
  - Single pass 1.2–3.3× faster than pdfTeX; live edit-to-page 11–20 ms p50 [C].
- **PhiTeX**, https://github.com/accl-kaust/PhiTeX
  - Cuts the document at paragraph ends into a def-use graph; only pieces whose recorded reads changed are re-run [C].
  - Has no published benchmarks.
- **Selinger, pdftex list, January 2022**, https://tug.org/pipermail/pdftex/2022-January/009257.html
  - Proposed restarting from the latest snapshot that a changed input can affect, with read/write tracking [V].
- **Typst comemo**, https://laurmaedje.github.io/posts/comemo/
  - Constrained memoization: records which tracked inputs a call used and reuses the result when they are unchanged [V].
  - Its incremental recompiles still grow with document length.

### Engines and ports

- **Tectonic**: Rust driver around XeTeX's reformatted C. Makes no speed claims [V].
- **texres** (formerly ratex): Rust ports module by module; parallel compression and font subsetting [V]. Self-reported cold build 0.60× of TeX Live latexmk [C].
- **Texcraft**: Rust libraries (Texlang, Boxworks). Implements a subset only; about 5% slower than pdfTeX on macro benchmarks in 2023 [V].
- **RusTeX / tex_engine**: Rust engine producing reflowed HTML; uses only a rough paragraph breaker [V].
- **modernc.org/knuth** (Go transpilation) and **web2js** (tex.web to WebAssembly, passes trip) [V].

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

- **Snapshot-and-rerun costs time in proportion to the rest of the document.** Every system above stops there. An early cut-off is needed: after the edit, detect that engine state equals the previous run's state and reuse the old output. That requires engine state that can be hashed or compared in O(changes), which `fork()` cannot provide.
- **Page breaks may not reconverge until a forced break.** So there are two layers:
  - Memoized paragraphs: expansion plus line breaking, keyed on input tokens and the state actually read.
  - A cheap re-run of the page builder over cached boxes. LaTeX's output routine is macro code, so its cost per page needs measuring.
- **Cross-references** become tracked dependencies on in-memory label values, instead of a fixed point reached by rerunning over the `.aux` file.
- **Two tiers of update** (Lode): an approximate update on each keystroke (re-break the edited paragraph in place), then an exact background recompute.
- **The main risk** is the cost of hashable or persistent state on the hot path, which runs about 3 M expansions/s in pdfTeX. Milestone 2 measures it.
