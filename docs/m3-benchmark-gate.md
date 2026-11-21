# M3 — Benchmark gate

Status as of 2026-11-08. This answers whether the caching design costs too much on the interpreter's hot path, and how much checkpoints and restores cost. The design in question is the undo journal, the incremental 128-bit state hash on every assignment, content hashes on token lists, macros, boxes and the save stack, immutable shared token lists, the interner and `Rc`'d macros. This is measurement only; nothing on the hot path was optimised.

## Result

**The caching overhead on the hot path is 1.1% on realistic workloads and 6.5% on the macro micro-programs (geometric means), against a 10% threshold.** The gate passes, and the architecture stays: the journal, the epochs and checkpoints as journal positions.

The overhead is not spread evenly, though. Four micro-patterns exceed 10%:

| pattern | overhead |
|---|---:|
| `\edef`/`\def` of long bodies | +21% |
| forty nested groups of local assignments | +19% |
| building `\toks` | +12–14% |
| assignment storms | +9–13% |

In each case the cost comes from **hashing**, not from the journal. Three cheap, local changes remove most of it. They should be made before M4 adds box hashing to every `\hbox`; see "Recommended changes to the caching design".

1. Content hashes of macros and token lists use a serial mix, one step per token. That is 17% of `\edef`-heavy time. Hash in bulk (xxh3 is already a workspace dependency) or lazily.
2. The save stack is hashed on every push and pop, which is about 6% of grouping-heavy time. Hash it only at checkpoints, as `core-design.md` already does for the other snapshotted structures.
3. Every write computes two hash terms of three `fmix64`s each, a 4–8% cost. Derive the state-hash update at the checkpoint instead, from the journal segment, which already lists every location written in the epoch. A write then costs only the epoch check.

**Interpreter speed against pdfTeX:**

- fastex is at 1.02× pdfTeX on the micro-programs and 0.95× on the TeX Live workloads (geometric means of net CPU time).
- Six programs miss the 1.3× target:

  | program | fastex / pdfTeX |
  |---|---:|
  | `groups` | 1.66 |
  | `assign-local` | 1.42 |
  | `assign-group` | 1.40 |
  | `csname` | 1.37 |
  | `registers` | 1.35 |
  | `assign-global` | 1.33 |

- The l3fp loop on its own is about 1.4×, an uncertain figure (see "Results: TeX Live workloads").
- None of these misses comes from the caching design. They are ordinary interpreter overhead, mostly allocation and input-stack traffic, and are the M10 list below.

**Checkpoints are cheap:**

- Taking one costs 0.2–0.4 µs.
- Taking one at every step of a program slows the run by 0–2% (5.9% with 10,000 checkpoints in 73 ms).
- Restoring costs 5–9 ns per journal entry for integer cells and 20–60 ns per entry that drops a macro body.
- Restoring the full `expl3-generic` preamble takes 0.7 ms.
- Re-running from a restored checkpoint reproduced every later state hash on all 24 programs.

## Setup

- **Machine and toolchain.** Apple M1 (4 performance and 4 efficiency cores), 16 GB, macOS 27.2, rustc 1.98.0. Release profile with thin LTO, `codegen-units = 1` and line tables. pdfTeX 3.141592653-2.6-1.40.27 (TeX Live 2025), always run as `pdftex -ini -etex -interaction=batchmode`.
- **Commits.**
  - Micro-program tables, profiles, TeX Live tables and checkpoint tables: main at `65a073b` (hyphenation tables, in-process kpathsea) plus this branch.
  - The first micro run, used only to confirm the second: main at `8e115fb`.
  - fastex's startup grew from 3 ms to 11 ms between those commits (the in-process kpathsea database). It is subtracted below.
- **Shared machine.** Other builds were running in parallel, with a load average of about 10. Every number is therefore the **minimum of N interleaved runs** of user+sys CPU time, measured with `getrusage(RUSAGE_CHILDREN)` for processes and `CLOCK_THREAD_CPUTIME_ID` in-process. Wall time is printed alongside and agrees. The coefficient of variation is reported per cell; where it is above 10% the cell is noisy and the text says so.
- **Net times.** The `\end`-only startup is subtracted: pdfTeX 85 ms, fastex 11 ms.

### Variants

| variant | what is off |
|---|---|
| `fastex` | nothing (the default) |
| `fastex -no-journal` | the run-time switch `State::journaling = false`, which was previously used only while installing primitives. It skips the journal push and both hash terms in `State::write`, but **a branch remains**, and the save-stack hash and all value hashes still run. |
| `fastex --features no-journal` | compiled out: the journal, the state hash, the save-stack hash, `TokList`/`Macro` content hashes, and box and node-list hashes. Not covered: the hyphenation trie's own journal and hash (`trie.rs`, active only during `\patterns`), the `CsName` hash (once per new name) and `NestSnapshot::hash` (only on a snapshot). |

On `65a073b` the default `fastex-tex` is 1,193,112 bytes and the feature build 1,172,760 bytes, so compiling the design out saves 1.7% of code size.

### Identical output

- Every run compares the `.log` from the `**` line onwards against pdfTeX's, for all three fastex variants.
- `cargo test -p fastex-core --test journal_modes` asserts the same at small scale, in-process, with journalling on and off. Run it with `--features no-journal` for the compiled-out build.
- Every micro-program is identical to pdfTeX in all three variants.
- Of the TeX Live workloads, the expl3 ones differ only on their last line: pdfTeX ships a page (`[1]`), and fastex has no page builder yet.

### Reproducing

```
tools/bench-m3.sh                      # micro set: interp (processes) and checkpoint (in-process)
FASTEX_BENCH_SET=texlive tools/bench-m3.sh
FASTEX_BENCH_RUNS=9 FASTEX_BENCH_SCALE=1 tools/bench-m3.sh interp loop groups
```

### Programs

**Micro-programs** (`crates/fastex-core/benches/tex/*.tex`) run in ini mode with no fonts. Each is a preamble plus N *steps*, with a `\checkpointhere` marker after each step; the marker is `\relax` in process runs.

| program | what it exercises |
|---|---|
| `loop` | plain's `\loop`/`\repeat` |
| `expand-loop` | purely expandable tail recursion over 1000 tokens |
| `params` | nine-parameter delimited and undelimited macros, backtracking delimiters, long delimited arguments |
| `edef` | nested `\edef` and `\g@addto@macro`-style appending with `\unexpanded` |
| `csname` | `\csname` define and look up, plus 10 new names per step |
| `ifs` | nested `\ifx`/`\ifnum`/`\ifodd`/`\ifdim`/`\ifcase`/`\ifdefined`/`\unless` and skipped branches |
| `registers` | `\advance`, `\multiply` and `\divide` on count, dimen and skip registers |
| `numexpr` | `\numexpr`, `\dimexpr` and `\glueexpr` |
| `groups` | 40 nested groups × 10 local assignments |
| `assign-local` | 1000 assignments at level one |
| `assign-group` | the same 1000 assignments inside one group |
| `assign-global` | the same 1000 assignments made `\global` inside a group |
| `toks` | `\toks` append, copy and `\the` |
| `scantokens` | `\detokenize` and `\scantokens` |
| `pi` | port of Texcraft's `digits_of_pi.tex` |
| `primes` | port of Texcraft's `primes.tex` |
| `lexer` | port of Texcraft's lexer-throughput generator: 8 MB of random `\def`s, same weights, different PRNG |
| `document` | 10,000 paragraph-equivalents: counters, `\csname` labels, scratch macros, a group of local settings, and 60–120 words of prose read as a delimited argument |

The Texcraft ports (`pi`, `primes`) have their outer loop unrolled into steps so that checkpoints have quiescent points, and print with `\message` instead of typesetting.

**TeX Live workloads** (`benches/tex-texlive/`):

| workload | content |
|---|---|
| `etex-load` | `\input etex.src`: plain, e-TeX and every language in `language.def` with its patterns |
| `expl3-load` | etex.src, then `expl3-generic` |
| `l3fp-loop` | etex.src and expl3, then 1000 `\fp_set:Nn` and `\fp_add:Nn` calls with sin, sqrt and exp |
| `pgf-load` | etex.src, then plain `tikz.tex` |
| `pgfmath-loop` | the same, then 2000 iterations of `\pgfmathparse` and `\pgfmathsetmacro` |
| `tikz-pictures` | the same, then 100 TikZ pictures in `\setbox0\hbox{...}` with lines, a circle, a fill, a Bézier curve and a node |

## Results: micro-programs

Net CPU time, minimum of 9 runs, on `65a073b`. "On vs feature-off" is the full cost of the caching design; "on vs runtime-off" is what the run-time switch removes. The last column repeats the full-cost figure from the earlier run on `8e115fb`.

| program | pdfTeX ms | fastex ms | fastex / pdfTeX | on vs feature-off | on vs runtime-off | CV % pdf/on/rt/feat | full cost on `8e115fb` |
|---|---:|---:|---:|---:|---:|---|---:|
| assign-global | 463.7 | 614.5 | 1.33 | +9.6% | +8.9% | 3/1/1/1 | +10.1% |
| assign-group | 489.1 | 685.9 | 1.40 | +9.9% | +9.4% | 2/1/1/1 | +12.7% |
| assign-local | 413.4 | 586.4 | 1.42 | +9.3% | +8.4% | 4/1/1/1 | +11.2% |
| csname | 302.1 | 414.7 | 1.37 | +3.0% | +2.0% | 0/0/1/0 | +1.8% |
| edef | 544.6 | 575.3 | 1.06 | **+20.7%** | +0.3% | 1/1/1/0 | +21.7% |
| expand-loop | 475.5 | 598.8 | 1.26 | −0.3% | −0.1% | 1/0/0/0 | +3.2% |
| groups | 487.4 | 811.4 | 1.66 | **+19.4%** | +7.2% | 12/4/2/15 | +19.5% |
| ifs | 412.2 | 360.7 | 0.88 | −0.1% | +0.1% | 1/0/1/2 | +1.1% |
| loop | 403.4 | 481.5 | 1.19 | +2.8% | +3.3% | 2/1/0/1 | +4.4% |
| numexpr | 441.9 | 511.6 | 1.16 | +0.0% | +0.0% | 2/1/1/1 | −0.9% |
| params | 509.2 | 624.8 | 1.23 | +14.0% (noise) | +6.9% | 21/22/25/27 | −1.5% |
| pi | 627.4 | 759.0 | 1.21 | +5.9% | +6.1% | 21/20/20/20 | +6.2% |
| primes | 534.2 | 627.5 | 1.17 | +2.5% | +0.7% | 5/3/6/5 | +4.4% |
| registers | 221.7 | 299.1 | 1.35 | +4.0% | +2.9% | 4/8/5/5 | +3.7% |
| scantokens | 70.7 | 72.8 | 1.03 | −0.6% | +1.9% | 6/5/7/4 | +6.3% |
| toks | 170.7 | 165.5 | 0.97 | **+11.7%** | +2.0% | 22/21/23/20 | +14.2% |
| lexer | 404.8 | 77.0 | 0.19 | +5.4% | −4.0% | 11/11/7/11 | +7.6% |
| document | 298.2 | 90.9 | 0.30 | +3.0% | +7.0% | 6/4/6/4 | +4.8% |
| **geometric mean** | | | **1.02** | **+6.5%** | +3.4% | | +7.1% |

`params` makes no assignments and defines no macros, and in the earlier run its cost was −1.5%. Its +14% is noise, as its CV of 21–27% shows. Leaving it out, the geometric mean is +6.1%. The other rows reproduce between the two runs to within 3.5 points, except `scantokens` (7 points; its CVs in the earlier run were around 90%).

### Operation rates

Rates use counts from the `stats` build and net CPU time.

| program | macro calls | assignments | fastex M macro calls/s | pdfTeX M macro calls/s | fastex M assignments/s | pdfTeX M assignments/s |
|---|---:|---:|---:|---:|---:|---:|
| expand-loop | 5.0 M | 0 | 8.37 | 10.54 | — | — |
| loop | 4.0 M | 2.0 M | 8.32 | 9.93 | 4.17 | 4.98 |
| edef | 3.5 M | 0.17 M | 6.03 | 6.37 | — | — |
| pi | 2.4 M | 4.5 M | 3.17 | 3.83 | 5.92 | 7.16 |
| primes | 1.2 M | 2.4 M | 1.94 | 2.27 | 3.89 | 4.56 |
| assign-local | 66 k | 6.0 M | — | — | 10.2 | 14.5 |
| groups | 0.36 M | 7.1 M | — | — | 8.8 | 14.6 |

The pdfTeX rates are computed from fastex's counts, since the programs do the same work. fastex runs 45–135 M `get_next` calls per second.

### Peak memory

| program | pdfTeX MiB | fastex MiB | no-journal feature MiB |
|---|---:|---:|---:|
| empty | 30.7 | 26.5 | 26.5 |
| csname | 31.6 | 38.0 | 35.9 |
| lexer | 31.4 | 42.1 | 42.3 |
| document | 31.3 | 41.6 | 40.2 |

About 20 MiB of fastex's baseline is the kpathsea database. The journal adds up to 2 MiB in these runs, where no checkpoints are taken.

## Results: TeX Live workloads

Net CPU time, minimum of 5 runs, on `65a073b`. `expl3-load` and `l3fp-loop` read the Unicode data with `\read` at load time and are noisy, with CVs of 8–24%.

| program | pdfTeX ms | fastex ms | fastex / pdfTeX | on vs feature-off | on vs runtime-off | log = pdfTeX |
|---|---:|---:|---:|---:|---:|---|
| etex-load | 601.4 | 451.6 | 0.75 | −0.7% | −0.2% | yes |
| expl3-load | 4461.0 | 5334.6 | 1.20 | +1.1% | +0.6% | last line only (no page builder) |
| l3fp-loop | 5314.8 | 6566.6 | 1.24 | +1.8% | +1.9% | last line only (no page builder) |
| pgf-load | 675.0 | 489.8 | 0.73 | −0.6% | −0.1% | yes |
| pgfmath-loop | 1924.6 | 1942.6 | 1.01 | +3.0% | +1.4% | yes |
| tikz-pictures | 1043.9 | 931.4 | 0.89 | +2.1% | +0.3% | yes |
| **geometric mean** | | | **0.95** | **+1.1%** | +0.7% | |

Subtracting the matching load leaves the loops on their own:

| loop | fastex / pdfTeX | caching cost |
|---|---:|---:|
| pgfmath (2000 iterations) | 1453 / 1250 ms = **1.16** | +4.2% |
| TikZ pictures (100) | 442 / 369 ms = **1.20** | +5.3% |
| l3fp (1000 iterations) | 1232 / 854 ms = **1.44** | +5.3% |

The l3fp figure is a difference of two noisy totals, so it is uncertain to within roughly ±0.3.

fastex loads `etex.src` and `tikz.tex` about 25% faster than pdfTeX. The coordinator reports that `\patterns` are now processed into the trie, so this is probably real; I did not check which part of pdfTeX's load is slower.

## Checkpoints and restore

`benches/checkpoint.rs` drives the engine through its API. `\checkpointhere` is given the meaning of `\end`, so `main_control` returns at each marker. The driver then:

1. asserts that the engine is quiescent: no open group, conditional or macro, and only the benchmark file open;
2. takes `State::checkpoint`, a hyphenation-trie checkpoint and a copy of the file level;
3. resumes.

To restore, it calls `State::restore`, then `sync_fonts_with_state`, then `Hyphenation::restore`, and puts back the file level.

The times below are CPU time, the minimum of 5 runs:

| program | checkpoints | run without / with checkpoints ms | mark µs | entries per segment p50/p95/max | bytes per segment | journal at end | restore to middle: entries, ms, ns/entry | restore to start: entries, ms, ns/entry |
|---|---:|---|---:|---|---:|---|---|---|
| assign-local | 6001 | 598.0 / 600.2 (+0.4%) | 0.26 | 5/5/13 | 280 | 30 k entries, 1.75 MiB | 15000, 0.13, 8.4 | 30008, 0.25, 8.3 |
| groups | 9001 | 810.9 / 821.8 (+1.3%) | 0.28 | 84/84/96 | 4704 | 756 k, 56 MiB | 378000, 2.12, 5.6 | 756012, 4.05, 5.4 |
| csname | 3001 | 419.4 / 419.5 (+0.0%) | 0.27 | 113/113/121 | 6326 | 339 k, 28 MiB | 169500, 3.75, 22.1 | 339008, 7.50, 22.1 |
| edef | 1501 | 594.9 / 594.9 (0.0%) | 0.23 | 2/2/12 | 112 | 3 k, 0.2 MiB, retains 1.25 M tokens | 1500, 0.06, 37.9 | 3010, 0.19, 62.1 |
| pi | 301 | 757.2 / 760.6 (+0.5%) | 0.39 | 1009/1011/1031 | 56311 | 303 k, 28 MiB | 151326, 0.82, 5.4 | 302671, 1.52, 5.0 |
| primes | 201 | 664.4 / 663.8 (−0.1%) | 0.31 | 26/36/41 | 1454 | 5 k, 0.4 MiB | 2828, 0.02, 6.8 | 5220, 0.04, 6.7 |
| lexer | 2338 | 59.9 / 61.4 (+2.4%) | 0.19 | 1/1/6 | 56 | 2.3 k, retains 1.94 M tokens | 1168, 0.05, 38.7 | 2342, 0.13, 53.4 |
| document | 10001 | 72.5 / 76.8 (+5.9%) | 0.24 | 9/9/24 | 506 | 90 k, 7 MiB | 45200, 0.40, 8.7 | 90414, 0.79, 8.8 |

The other micro-programs write almost nothing that a checkpoint would need to undo: 0–3 entries per segment, and a restore under 0.1 ms. The full table is the output of `cargo bench --bench checkpoint`.

TeX Live workloads, each taking one checkpoint before `\input etex.src`:

| program | journal entries at end | journal MiB | restore to start ms | ns/entry |
|---|---:|---:|---:|---:|
| etex-load | 1705 | 0.11 | 0.08 | 47 |
| expl3-load | 105,917 (90,707 integer cells, mostly code tables) | 7.0 | 0.68 | 6.4 |
| pgf-load | 10,584 | 0.88 | 0.42 | 40 |
| pgfmath-loop | 16,708 | 1.75 | 0.44 | 27 |
| tikz-pictures | 10,838 | 0.88 | 0.40 | 37 |

### What this says

- **Taking a checkpoint is O(1).** It is an epoch bump plus a copy of the file level's line buffer, 0.2–0.4 µs. The cost is paid later, as one journal push per *distinct* location written in the next segment.
- **The forward cost is under 2%** with a checkpoint at every step. The `document` program is the exception: one checkpoint every 7 µs of work costs 5.9%. At paragraph granularity in a real document, at least 100 µs per paragraph, it would cost well under 1%.
- **Journal growth is proportional to the distinct locations written per segment:**

  | program | per segment |
  |---|---:|
  | `document` | 506 B per paragraph |
  | `groups` | 4.7 KB per step (forty groups) |
  | `pi` | 56 KB per digit (1000 distinct registers) |

  A 300-page book of about 3000 paragraphs at `document`'s rate is about 1.5 MB.
- **Restore is linear in the entries undone.** It is 5–9 ns per entry for integers and glue, and 20–60 ns per entry when it drops the last reference to a macro body.

### Memory

- **The journal keeps old values alive.** Every value it holds for an overwritten location keeps that `Rc` body alive. `lexer` ends with 1.94 M tokens (7.8 MB) that nothing but the journal holds, and `edef` with 1.25 M. On the live path, segments far behind the viewport will need a compaction policy, such as merging old segments.
- **The journal also grows without any checkpoint.** It starts in epoch 1, so the first write to every location is journalled even if no checkpoint is ever taken. For `expl3-load` that is 106 k entries, 7 MiB, and peak RSS of 69 MiB against 60 MiB for the no-journal build. Starting at an epoch that journals nothing until the first checkpoint would save this for batch runs.
- **Each cell pays for its epoch.** A journal entry is 56 bytes. Every eqtb cell carries a 4-byte epoch: `Cell<i32>` is 12 bytes and `Cell<Glue>` 24. Computed from the cell sizes, not measured, that is about 0.5 MiB across the count, dimen, skip and muskip arrays; token-list, box and meaning cells absorb it in padding. Not a hot-path cost.

## Determinism

The hash is deterministic. On all 18 micro-programs and all 6 TeX Live workloads:

- restoring to the middle checkpoint and re-running reproduced the state hash at every later checkpoint and at `\end`;
- restoring to the first checkpoint and re-running did the same;
- a second, independent engine running the same document reproduced every checkpoint hash.

`journal_modes::replaying_from_a_checkpoint_reproduces_the_state_hash` asserts this at small scale.

**The driver had to restore three kinds of state outside `State`:**

- the loaded fonts (`Engine::sync_fonts_with_state`);
- the hyphenation tables (`Hyphenation::checkpoint`/`restore`);
- the input position.

Without the first, a replay that loads a font again panics, with an index out of bounds in `Slot<Rc<str>>` (`state.rs`), because `Engine::fonts` and `Eqtb::fonts` disagree.

**State that is still not checkpointed** has no effect on these programs, but M6 must cover it:

- `\openin`/`\openout` streams and `Engine::written`;
- `interaction`;
- marks;
- the semantic nest;
- `cur_list`;
- `rng_state`.

## Profiles

All profiles used `xctrace record --template 'Time Profiler'`, from the command line only, on the default release build at `65a073b`, with samples every 1 ms. Inlined frames were symbolised from the line tables. Each sample is attributed to the first category found walking from the leaf up, so time inside an inlined helper is charged to the function it was inlined into.

The micro-programs were scaled up for the profiles: 4× for `loop`, `groups`, `edef` and `assign-local`, 2× for `pi`.

Two caveats on the attribution:

- `macro_call`'s argument scanning calls `get_next`, so that time lands under get_next.
- The hashing row undercounts what the feature build removes. On `groups` it shows 12% against a measured 19%, because inlined write-path code shows up under other categories.

| category (% of samples) | loop | groups | edef | pi | assign-local | pgfmath-loop | l3fp-loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| get_next from token lists and the input stack | 37.1 | 31.8 | 38.4 | 37.7 | 28.0 | 41.9 | 37.0 |
| allocation (malloc, free, `Vec` growth, memmove) | 9.8 | 19.1 | 22.9 | 15.5 | 22.6 | 26.1 | 34.4 |
| expansion and dispatch (`get_x_token`, `expand`, `prefixed_command`) | 22.9 | 14.3 | 10.1 | 16.3 | 20.1 | 12.8 | 9.0 |
| scanning (numbers, keywords, `scan_toks`) | 10.6 | 10.2 | 3.1 | 8.3 | 11.8 | 2.2 | 4.0 |
| **hashing: state terms, value hashes, save-stack hash** | 3.2 | **11.9** | **17.6** | 4.8 | 7.9 | 1.9 | 0.4 |
| `Rc` clone and drop | 4.7 | 1.8 | 5.4 | 4.0 | 1.3 | 5.9 | 5.4 |
| `macro_call` argument matching (its own code) | 2.2 | 0.3 | 1.8 | 5.8 | 0.8 | 1.9 | 6.8 |
| **journal push and write path** | 2.6 | 3.6 | 0.0 | 2.5 | 3.2 | 0.4 | 0.1 |
| meaning lookup | 2.2 | 2.6 | 0.0 | 2.0 | 2.2 | 0.7 | 0.3 |
| conditionals (`conditional`, `pass_text`) | 3.0 | 0.2 | 0.0 | 0.4 | 0.0 | 4.3 | 1.3 |
| save stack and grouping | 1.1 | 3.6 | 0.0 | 2.4 | 1.1 | 0.2 | 0.0 |
| tokenizer (file input, interning) | 0.1 | 0.1 | 0.1 | 0.0 | 0.4 | 1.1 | 0.6 |
| printing | 0.0 | 0.1 | 0.0 | 0.0 | 0.0 | 0.1 | 0.6 |

Inclusive time of specific functions, from the same profiles:

| function | loop | groups | edef | pi | assign-local | pgfmath | l3fp |
|---|---:|---:|---:|---:|---:|---:|---:|
| `state::term` (the two hash terms per write) | 3.9 | 5.9 | 0.2 | 5.0 | 7.8 | 1.1 | 0.1 |
| `SaveEntry::hash` | — | 5.7 | — | — | — | 0.4 | — |
| `Macro::new`, nearly all of it the content hash | — | 0.8 | **18.2** | — | 2.9 | 0.6 | 0.4 |
| `State::write` | 5.6 | 5.5 | — | 7.4 | 7.6 | 0.3 | 0.0 |
| `scan_keyword` | 10.6 | 16.8 | — | 9.4 | 23.8 | 1.0 | 0.0 |
| `macro_call`, including argument scanning | 7.9 | 3.4 | 6.8 | 28.0 | 3.7 | 9.5 | 46.7 |
| `get_next` | 38.5 | 28.8 | 40.9 | 43.0 | 24.1 | 47.5 | 41.3 |
| `end_token_list` | 1.8 | 6.4 | 2.0 | 2.7 | 4.5 | 3.9 | 9.2 |
| `Interner::from_chars` | 0.2 | 0.2 | 0.1 | — | 0.4 | 3.6 | 1.1 |

`scan_keyword`'s inclusive time includes the tokens it legitimately reads. Its allocation share is given in the M10 list below.

### Ranked lists for three representative programs

**`loop`** (plain `\loop`; macro calls, `\let` and `\advance`):

| share | where |
|---:|---|
| 37% | `get_next`/`token_from_list`, including `Rc` loads of the token slice and the inlined meaning lookup |
| 23% | dispatch: `get_x_token`, `expand`, `assignment`, `do_register_command` |
| 10.6% | scanning (`scan_int`, `scan_sign`, `scan_keyword("by")`) |
| 9.8% | allocation, of which about 6 points are the `Vec` that `scan_keyword` allocates for every `by` and its free |
| 4.7% | `Rc` clone and drop |
| 3.2% + 2.6% | state hash and journal write path |
| 2.2% | meaning lookup |

**`groups`** (deep grouping with local assignments):

| share | where |
|---:|---|
| 32% | `get_next` and input-stack push and pop |
| 19% | allocation, mostly `scan_keyword`'s backup `Vec` and `back_list`'s one-token `Rc` when `pt` is checked against other keywords, `Rc<[Token]>` for every macro argument, and `scan_toks` |
| 12% | **hashing**: `state::term` 5.9% (inside `define` and again inside `unsave`'s restores) and `SaveEntry::hash` 5.7% |
| 10% | scanning |
| 3.6% + 3.6% | save stack and journal write path; `read_value` clones the old value for the save entry |

**`edef`** (`\edef` and `\g@addto@macro`-style appending):

| share | where |
|---:|---|
| 38% | `get_next` |
| 23% | allocation: `Vec` growth in `scan_general_text` and `scan_toks`, `realloc`, the final `Vec` to `Rc<[Token]>` copy in `Macro::new`, and frees |
| 17.6% | **the content hash in `Macro::new`**: `Stream::push`, a dependent multiply-rotate chain per token, is 17.4% on its own |
| 10% | dispatch |
| 5.4% | `Rc` |

**The TeX Live loops** (`pgfmath`, `l3fp`) look different. Hashing is under 2% and allocation 26–34%, most of it in `macro_call`: one `Rc<[Token]>` per argument, plus the `args` `Vec`. Then come `\the`, `\number` and `\csname`, which go through `ins_list` and `conv_toks`, and the `String` that `Interner::from_chars` builds for each `\csname`.

## Recommended changes to the caching design

These are cheap and local. They should be made while M4 is young, because box hashing will add to the write path.

| change | estimated gain |
|---|---|
| Content hashes of macros and token lists with a bulk hash (xxh3-128 over the token bytes) instead of the serial per-token `Stream`, or computed lazily, only for values that reach a checkpoint | ≈ 17% on `\edef`-heavy code, ≈ 10% on `\toks` building; under 1% on the TeX Live loops |
| No incremental save-stack hash. Hash the save stack when a checkpoint is taken: checkpoints are at paragraph ends in vertical mode, where the save stack is short | ≈ 6% on deep grouping |
| Derive the state-hash update at checkpoints from the journal segment, as the XOR of `term(old) ^ term(current)` over its entries, so a write costs only the epoch check. It also stops a group's restores from re-hashing. Should the hash ever be needed between checkpoints, compute it the same way on demand | ≈ 6–8% on assignment storms and grouping, ≈ 5% on `pi`; 1% on TikZ and pgfmath |
| Do not journal before the first checkpoint | memory only: 7 MiB on `expl3-load` |

Taken together, these should bring the full caching overhead to about 1–2% on every micro-program measured here. That is an estimate from the profiles, not a measurement.

### Measured after the changes (M5)

All four were made in M5. `tools/bench-m3.sh interp`, 7 runs, minimum CPU time, on `origin/main` (`7987879`) and on the M5 branch, at a load average of 12–25:

| program | journal on vs `no-journal`, before | after |
|---|---:|---:|
| assign-global | +11.5% | +2.7% |
| assign-group | +12.3% | +3.0% |
| assign-local | +11.7% | +3.1% |
| edef | +20.3% | +2.4% |
| groups | +20.5% | +5.2% |
| toks | +11.7% | +2.9% |
| geometric mean | +7.4% | +1.6% |

A 15-run recheck of five programs gave `assign-global` −0.2%, `edef` +7.9%, `groups` +1.1%, `registers` +6.5% and `toks` −3.0%, geometric mean +2.4%: single cells move by up to 8 points under this load, the geometric mean by about one. Head to head, with journalling on in both, 9 runs, `origin/main` was slower than the branch by a geometric mean of 3.7%: assignments 8.5–9.5%, `edef` 11.8%, `groups` 13.1%.

`State::checkpoint` costs more, since it now derives the hash from the segment: 0.7–1.9 µs per checkpoint against 0.4–0.8 µs, 4.2 µs on `csname` (113 entries per segment). The first checkpoint scans eqtb in full, which costs milliseconds after a large format load. Restore costs are unchanged.

## Hot-path problems for M10

These are ordinary interpreter overhead, ranked by expected gain on realistic code:

1. **Allocation per macro argument.** `macro_call` copies each argument into a fresh `Rc<[Token]>` and collects them in a fresh `Vec`. Allocation is 26–34% of the pgfmath and l3fp loops and 15–23% of the micro-programs. The fix is what the roadmap already plans: arguments as slices of one shared buffer, released by truncating it when the macro ends. **Estimate: 10–20%** on expl3, pgf and TikZ code.
2. **The input stack.** `get_next` and `token_from_list` are 24–47% everywhere:
   - `push_input` and `pop_input` move a 48-byte `InputLevel` through `mem::replace` on every macro, `\the` and back-up level;
   - every token-list level holds an `Rc` that is cloned and dropped;
   - `end_token_list` runs `param_stack.truncate`, and the slice and `Rc` are reached through two pointers on each token.

   Keep the input stack in place with a top index, fold `Backed` into a small inline buffer, and keep a raw pointer and length for the current level. **Estimate: 5–15%.**
3. **`scan_keyword` allocates.** Every partly matched keyword allocates a backup `Vec`, and a failed match allocates an `Rc<[Token]>` through `back_list` (`by`, `pt`, `plus`, `minus`, `true`, `em`). That costs 4–6% on assignment-heavy code (`loop`, `groups`, `assign-local`). Use a fixed inline backup of at most 8 tokens, or push the tokens back individually. **Estimate: 4–6%** there, about 1% on TeX Live code.
4. **The three caching-design changes above.** **Estimate: 5–17%** on the affected micro-patterns, 1–3% on TeX Live loops.
5. **Interning allocates.** `Interner::from_chars` builds a `String` for every multi-letter control sequence scanned from a file and for every `\csname`, and `scan_cs_name_chars` collects a `Vec` first. That is 3.6% of `pgfmath-loop` and more during package loading. Look up the `&[u32]` with a borrowed-key hash map. **Estimate: 2–4%.**
6. **Token-list construction.** `scan_toks` and `scan_general_text` grow a `Vec` that `TokList::new` and `Macro::new` then copy into an `Rc<[Token]>`. Building in place, with `Rc::from` of a `Vec` whose capacity was reserved up front, or building straight into an arena, avoids the second copy. **Estimate: 3–5%** on `\edef`- and `\toks`-heavy code.
7. **Per-write overhead in `define` and `State::write`.** `define` looks up the cell up to three times: once for `same`, once in `read_value`, which clones the old value for the save stack, and once in `write`. `write` also calls `default_of`, which for character-code tables goes through a function pointer. **Estimate: 2–3%** on assignment storms.

pdfTeX was not profiled; symbolising it needs a source build, which was blocked earlier (`research.md`).

## Part B status

Done on `65a073b`, as listed in the coordinator's message: `etex.src` with all languages, `expl3-generic` with an l3fp loop, a pgfmath loop, and 100 plain TikZ pictures in `\setbox`. Not done, because they need pieces that do not exist yet:

- **page output:** no page builder or shipout;
- **realistic paragraphs:** `line_break` is still a stand-in;
- **a LaTeX document.**

The page builder and line breaking have landed since; the measurements in this report have not been repeated with them. Repeating them means rerunning `FASTEX_BENCH_SET=texlive tools/bench-m3.sh` with a document of real paragraphs added, to measure checkpoints at true paragraph ends.

## Caveats and unverified points

- **Noise.** The machine was shared with other work, at a load average of about 10, with mixed performance and efficiency cores. Minimum CPU time is robust to most of this, but cells with a CV above 10% are noisy: `params`, `pi`, `toks`, `lexer`, `expl3-load` and `l3fp-loop`. The repeated rows (`8e115fb` against `65a073b`) agree to within 3.5 points except `params` and `scantokens`.
- **Approximate profiles.** The profile categories come from leaf-first attribution of inlined frames, and the M10 gains are estimates from those profiles, not measurements.
- **Expected test failures under `--features no-journal`.** Two unit tests fail by design, because they exercise restore or box hashing: `font::tests::engine_restore_unloads_fonts_and_their_cells` and `node::tests::shifting_a_box_changes_its_hash_without_rehashing_the_list`. Use `--test journal_modes` with that feature.
- **The hyphenation trie** keeps its own journal and hash in `trie.rs`, which the feature does not switch off. On `etex-load`, the only workload that runs `\patterns`, the measured cost difference was −0.7%, which is noise.

## Source changes for this milestone

Apart from the benchmarks, tests and this document:

| file | change |
|---|---|
| `crates/fastex-core/Cargo.toml` | features `no-journal` and `stats`; `libc` as a dev-dependency; two `harness = false` bench targets |
| `src/state.rs` | `no-journal` gate in `State::write`; `restore` refuses without the journal; `JournalEntry` and its fields are public; `State::journal()`, `journal_capacity_bytes()`, `Checkpoint::journal_len()` and `hash()`; stats counters; unit tests gated on the journal |
| `src/token.rs` | content hashes of `TokList` and `Macro` gated on `no-journal` |
| `src/group.rs` | save-stack hash gated on `no-journal`; one stats counter |
| `src/node.rs` | `list_hash` and `BoxNode::rehash` gated on `no-journal` |
| `src/input.rs`, `src/expand.rs` | one feature-gated stats counter each (`get_next`, `macro_call`, primitive expansion) |
| `src/stats.rs` (new), `src/lib.rs` | the counter module |
| `src/bin/fastex-tex.rs` | `-no-journal` option; prints counters in the stats build |
| `tools/bench-m3.sh` (new) | builds the three variants and runs both benchmarks |
