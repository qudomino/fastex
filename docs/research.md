# Related work

After every edit, fastex has to show the pages that a run from the start of the document would produce, without doing such a run. This page describes earlier systems with a similar aim and what fastex takes from them. The design itself is in [`core-design.md`](core-design.md), and the plans are in [`roadmap.md`](roadmap.md).

Statements about how a system works come from its paper, code or design documents, unless the text names another source. Speeds of other systems are the authors' own figures, which nobody has reproduced independently as far as we know. We read the following projects in November 2026, at the commits given, and did not build or run them. Most of them are from 2026 and largely written by AI agents.

| Project | Commit read | What it is |
|---|---|---|
| [PhiTeX](https://github.com/accl-kaust/PhiTeX) | `688ccf8` | an engine that records the dependencies between the parts of a document |
| [FlashTeX](https://github.com/flash-tex/flashtex) | `f9533a5` | a port of pdfTeX that keeps its state between edits |
| [retex](https://gitlab.com/severin-lemaignan/retex) | `6047092` | a replacement for LuaLaTeX, written in Rust |
| [rtex](https://github.com/HenryXiaoYang/realtime-tex) | `61c8414` | a live preview around an unmodified LuaLaTeX |
| [texres](https://github.com/leoliu0/texres) | `8f310cd` | a TeX engine ported to Rust, without incremental runs |

## Incremental runs from checkpoints

[TeXpresso](https://github.com/let-def/texpresso) runs a modified XeTeX as a chain of forked processes and records how much of the input each of them has read. After an edit it continues from the latest process that has not yet read the changed text. Everything after that point runs again, so an edit takes longer the more text follows it.

[INCTEX](https://www2.eecs.berkeley.edu/Pubs/TechRpts/1991/5231.html) (Harrison and Pan, 1991) also stopped early, and is the closest ancestor of fastex. It saved TeX's state after every page and restarted from the last page before the edit. It stopped as soon as the state at a page break equalled the state that the previous run had there, because the rest of the output is then the same. This failed when an edit changed the number of lines or the structure of the document: after a new subsection, the states differed until an appendix reset the section counter. The authors concluded that "Quiescence should be detected by checking dependencies instead of comparing states".

Two newer engines compare states in different ways:

- **retex** compares 64-bit hashes that leave out line numbers and the state of Lua. Equal hashes are therefore no proof, so it shows the combined PDF at once, lets the run continue to the end, and replaces the PDF if the two differ.
- **FlashTeX** compares its memory exactly, apart from a list of words that `pdftex.web` shows to be unused at that point, or else checks that the two states have the same structure. Tests with random edits still found two unsound rules, and each rule now has a test that fails without it.

fastex follows INCTEX, but takes its checkpoints at the ends of paragraphs. TeXpresso and retex get theirs from `fork()`, which offers no way to compare two states in time proportional to what changed. fastex instead keeps an undo journal of assignments, from which it derives a hash of everything assigned. Tests with random edits compare the result with a run from the start.

If you type again during a re-run, fastex finishes it first, unless that would take longer than a complete run. It then stops the re-run and keeps the checkpoints it took. [salsa](https://github.com/salsa-rs/salsa), the library behind rust-analyzer, cancels running queries whenever an input changes.

### Line numbers

An inserted line changes the number of every later line, and TeX keeps line numbers in its state for warnings and `\inputlineno`. FlashTeX shifts the stored numbers and records each place where the run reads or prints one. LaTeX's `\begin` stores the current line number in a macro, so FlashTeX marks such macros and counts their use as the read. With this, inserted newlines and split paragraphs converged in all 19 of its test keystrokes, and in none without it.

PhiTeX met the same problem with the line on which a paragraph starts. Reading it at every paragraph made an insertion re-run all later ones, so PhiTeX now looks the number up only if a warning prints it.

fastex uses both ideas. It hashes line numbers apart from the rest of the state, marks macros that hold one, and ignores a difference in line numbers if the rest of the recorded run read none, other than to print them in box warnings, where it corrects them.

## Dependency tracking

An edit that moves a page break or changes a counter may never lead back to a recorded state, although most later paragraphs read nothing that changed. INCTEX's authors named the remedy, and [Selinger](https://tug.org/pipermail/pdftex/2022-January/009257.html) proposed tracking reads and writes for pdfTeX in 2022.

PhiTeX is built on this idea. Each paragraph, display, table or picture records every location it read, with the value it saw. A location is a single category code, register or control sequence, and never a whole table. Outside TeX, [comemo](https://github.com/typst/comemo), the library behind Typst, and the [Rust compiler](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html) reuse a stored result if what it read is unchanged. The Rust compiler has to check the reads in the order in which they occurred, since a computation may take another path after the first one that differs.

fastex records, for each segment of a run, the locations it read before writing them. A re-run knows which locations differ from the recorded run, and takes over a segment that read none of them. It therefore needs neither the values nor the order of the reads. A cache that outlives the run will need both.

To reuse a result, the engine also has to find the one that belongs to a piece of text:

- A running number does not work, because an insertion changes all later numbers. [Typst](https://github.com/typst/typst) rejects one for this reason. fastex looks a segment up by its place in the text, which it follows through the edits.
- The content of the input can serve as a key, which suits the planned reuse of single paragraphs. [Nominal Adapton](https://arxiv.org/abs/1503.07792) shows where this fails: in a linked list, an insertion changes the results before it too, because they point to what follows. A paragraph's output does not point to its neighbours.
- [Build systems à la carte](https://www.microsoft.com/en-us/research/uploads/prod/2020/04/build-systems-jfp.pdf) shows why a key should have several results. With only one, nothing can be reused when a value changes back, as when you undo an edit.

### Counters and page numbers

PhiTeX records a step of a counter as "add 1" if the paragraph does not otherwise read the counter, so the step can be repeated on any value. It also keeps page numbers symbolic until the page is shipped out. It added this because cleveref and tcolorbox read the page number into macros, which caused 2,159 re-runs of paragraphs in one test book. FlashTeX accepts that the states never agree after the number of pages changes. It shows the visible page first and runs the rest in the background.

fastex does neither: a segment that steps a counter runs again if the counter differs. It is unclear how much PhiTeX's rule would save in LaTeX, where `\refstepcounter` reads the counter immediately after stepping it.

## Approximate previews

Several previews are fast because they typeset only the part being edited and correct the result later:

- [WhizzyTeX](https://gallium.inria.fr/~remy/whizzytex) (Rémy) saves a format of the document's own preamble and typesets the section or paragraph around the cursor.
- [Lode's Real-Time LuaTeX](https://www.tug.org/tug2026/preprints/lode-realtime.pdf) (2026) breaks only the edited paragraph into lines, in a LuaTeX process that keeps running. A full run in the background settles the pages. The reported time is about 0.7 ms per edit, whatever the length of the document.
- **rtex** does the same around LuaLaTeX. It accepts a paragraph if all its commands are on a list of safe ones, or if typesetting the old text again reproduces the old glyphs.

fastex has no second way of making pages, which could show some that differ from pdfTeX's. After a changed word, the exact re-run usually takes the engine a few milliseconds. When it takes longer, the preview shows each page as soon as the re-run has made it, next to later pages that are still those of the run before.

The idea of keeping TeX running is older. [Fine's Instant Preview](https://tug.org/TUGboat/tb22-4/tb72fine.pdf) (2001) did so because start-up took 0.240 s of a 0.245 s run on two short paragraphs. He also warned that a document can change the shared state, for example with `\global\let\def\undefined`. fastex restores a checkpoint before each build, which undoes such assignments.

## Caching between runs

Between runs, fastex keeps only formats so far. The [roadmap](roadmap.md) plans a cache of results, for which other systems offer these ideas:

- **Results as well as reads.** Build systems à la carte calls a record of both a constructive trace. It allows a result to be fetched without running anything, also from another machine.
- **Classes of input.** salsa marks inputs by how often they change. An edit then need not check anything that depends only on [durable inputs](https://rust-analyzer.github.io/blog/2023/07/24/durable-incrementality.html), which for fastex would be the files of TeX Live.
- **Limits.** comemo removes entries by age. texres limits its cache to 512 MiB, removes entries unused for 30 days and never touches the active document. FlashTeX keeps checkpoints within a memory budget, most of them near the cursor and the visible page.

The LaTeX package [memoize](https://github.com/sasozivanovic/memoize) already keeps TikZ pictures between runs. Its users have to describe what a picture depends on, whereas an engine can record it.

## Parallel typesetting

FlashTeX dropped the idea of typesetting later parts of a document in parallel from predicted states: "when state converges, the old pages are reused anyway; when it doesn't, the speculative work is wrong". PhiTeX does this, but its notes report 2.6 s for the 44 pages of `amsldoc` on one thread and 2.5–2.7 s on eight, with most of the work discarded. fastex typesets on one thread. Before building anything of this kind, we would measure how often the predictions are wrong.

## Speed of a full run

We measured pdfTeX 1.40.27 from TeX Live 2025 on an Apple M1 before writing the engine, taking the best of 3–5 runs:

| Part of a run | Time |
|---|---:|
| `pdflatex '\stop'`: start-up and loading the format | 0.12 s |
| reading the font map `pdftex.map`, once in each run that writes a PDF | 0.2 s |
| 300 small TikZ pictures, written as PDF | 6.30 s |
| the same pictures, written as DVI | 6.13 s |

A process that keeps running pays the first two only once. The pictures are almost entirely macro expansion, at about 3 million expansions per second. For such documents, a faster engine has to expand macros faster or less often.

- **Code layout.** On a TikZ document, texres reports 39.7 G cycles for a plain release build, 21.0 G with profile-guided and link-time optimisation, and 21.9 G for pdfLaTeX. Most of the difference is instruction-cache misses. FlashTeX reports a gain of 8–13% on macOS and none on Linux. fastex has [such a build](pgo.md) too.
- **Replaying macros.** FlashTeX tried to record and replay macro calls in general, and dropped it because recording often cost more than the replays saved. This is one reason why a just-in-time compiler for macros is not planned.
- **Native versions of macros.** FlashTeX replaced hyperref's `\pdfstringdef` with native code, which cut a call from 1.1 ms to 45 µs. The code runs only while the macros it replaces are unchanged. The [rules for doing this in fastex](core-design.md) use the same guard, which also resembles the [version tags of PyPy's compiler](https://pypy.org/posts/2011/03/controlling-tracing-of-interpreter-with_21-6524148550848694588.html).

### Cost of caching

Updating the hash of the state at every assignment is expensive. In November 2026 we compared an engine that did so with a build without journal and hashes. In processor time, caching cost a geometric mean of 1.1% on six workloads from TeX Live, which load or use its hyphenation patterns, expl3 and TikZ. On 18 small macro programs it cost 6.5%, and on the one that defines long macros with `\edef` 21%. In the worst cases the cost came from hashing, not from the journal.

The engine therefore derives the hash from the journal at each checkpoint. It also hashes the save stack only then, hashes token lists in bulk, and writes no journal before the first checkpoint. On the small programs, this reduced the cost from 7.4% to 1.6%. These programs take no checkpoints, so the second figure leaves out the journal. It also predates the record of reads. [The engine's design notes](core-design.md) give the costs of checkpoints and of recording reads.

`tools/bench-caching.sh` repeats the comparison, except for the cost of recording reads, which both of its builds have.

## HTML output

The preview draws every glyph where TeX put it, as Lode, TeXpresso and pdf2htmlEX do. Reflowing TeX's boxes as HTML, as RusTeX does, gives up TeX's line breaks. Converters such as LaTeXML, tex4ht and lwarp work on the level of macros and have to support packages one at a time. Neither can show the pages that pdfTeX would make, so fastex does not export HTML that reflows.
