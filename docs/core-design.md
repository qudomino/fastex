# fastex core design

The specification is `pdftex.web` with e-TeX merged in, plus TeX Live's `tex.ch` and the extra web2c change files (`tracingstacklevels.ch`, `partoken.ch`, `showstream.ch`, `unbalanced-braces.ch`, `char-warning-pdftex.ch`, `locnull-optimize.ch`).

The oracle is the installed pdfTeX, 1.40.27 from TeX Live 2025, so the specification must be the matching sources: TeX Live svn r74609 (`texk/web2c/pdftexdir/pdftex.web` and the change files above). Newer sources differ from the oracle; for example, TeX Live 2026's `tex.ch` adds a `\mkern` mu-error fix that 1.40.27 does not have. When the two disagree, the oracle wins. Command codes, primitive names and the meanings they print follow `pdftex.web` exactly, so that the output of `\meaning`, `\show` and the log can be compared with pdfTeX's line by line.

## State

All state that affects later behaviour lives in **locations**:

- control-sequence meanings
- registers
- parameters
- per-character code tables
- font parameters

Locations are stored in flat tables, so a lookup costs an index, as in pdfTeX. Every assignment goes through a single routine that does four things:

1. **Save stack.** It applies TeX's grouping rule (`eq_define`/`eq_save`): each cell stores its level, and a local assignment at a deeper level saves the old value.
2. **Journal.** It appends `(location, old value, old level)` the first time a location is written in the current checkpoint epoch. Each cell stores the epoch of its last journalled write. A checkpoint is therefore a journal position, and its size grows with the number of *distinct* locations written, not the number of writes. Nothing is journalled before the first checkpoint: the engine starts in epoch 0, which every cell already carries.

The state hash is the XOR over all locations of `term(loc, value, level)`, where `term` is 0 for a default value, so equal states hash equal whatever their history. It is not maintained on the write path. A checkpoint derives it from the previous checkpoint's hash and the journal segment between them: every location written in the segment appears there once, with its value at the segment's start, so `h ^= term(loc, old) ^ term(loc, current)` over the segment's entries gives the new hash. Before the first checkpoint the hash is computed by scanning every cell (about a millisecond). `State::hash` works the same way between checkpoints, in time proportional to the open segment.

Values hash by content, not by address. Token lists and macros carry an xxh3-128 hash of their tokens, computed when they are built. Boxes are hashed bottom-up as they are built.

The remaining state is snapshotted by cloning at checkpoints and hashed when a hash is asked for:
- the input stack
- the condition stack
- the save stack
- the semantic nest
- the current page

These structures are small at checkpoint positions.

Control-sequence ids come from an interner that lives as long as the engine and never reuses ids, so ids and hashes stay stable across re-runs inside the daemon.

## Tokens

A `Token` is a `u32`:

- **Control sequences:** `CS_FLAG | cs_id`.
- **Everything else:** `cmd << 21 | chr`, using tex.web's command codes for character tokens, plus `out_param` (5), `match` (13) and `end_match` (14) inside macro bodies.

Characters are 21-bit Unicode code points. In pdfTeX mode input is decoded byte by byte, so only 0–255 occur.

## Nodes and the semantic nest

A list under construction is a `Vec<Node>`; TeX's `head`/`tail` pointers become the vector and its last element. Nodes are small values. Everything that holds a sublist (boxes, insertions, adjustments, discretionaries, unset boxes) sits behind an `Rc`, so cloning a list is shallow. A finished box is an immutable `Rc<BoxNode>` whose content hash is computed once, when it is packaged, from its fields and the hashes of its nodes; nested boxes reuse their cached hash. Box registers share these `Rc`s. `\copy` makes a fresh `Rc` with a shallow copy of the top-level list, so that the pointer identity used by "reassigning" tracing behaves as in TeX. Changing a box after it has been built (`\wd`, or a shift from `\raise`) rebuilds only the top-level node.

The semantic nest is a `Vec<ListState>` below the current level. The current level's `mode`, `prev_depth`, `space_factor`, `prev_graf` and list live directly in the engine, as `cur_list` does in tex.web. A nest snapshot clones the levels; the list vectors hold only `Rc`s and scalars, so the clone costs one copy per node, not per subtree. The nest hash is computed on demand from the levels and the hashes of their nodes. At paragraph-end checkpoints the nest is a single vertical level whose contribution list is short, so both operations are cheap.

Token lists are immutable shared slices with a precomputed content hash. Macro arguments are slices too, kept on a parameter stack as in tex.web.

## Checkpoints

A checkpoint is taken at each paragraph end in vertical mode, with a minimum interval between them. It records:
- the journal position
- the state hash
- the cloned small structures
- the input position, expressed relative to edit anchors so that shifted text still compares equal
- the outputs produced since the previous checkpoint (shipped pages, `\write`s, log text)

### Engine API (`checkpoint.rs`)

- `Engine::checkpoint() -> EngineCheckpoint` and `Engine::restore(&EngineCheckpoint) -> Result<(), RestoreError>`. A checkpoint is valid where the Rust stack holds no engine state: at the top of `command_loop`, which is where `pause_at_step` stops the engine, or anywhere the caller guarantees that nothing remains of the current command. `start_run` and `resume` drive a run that pauses at `pause_at_step` and report `RunState::Paused` or `Finished`.
- Restoring a checkpoint discards its future. Checkpoints taken after it are refused afterwards (`RestoreError::Abandoned`); keeping them reusable needs the redo log of M5.
- `Engine::state_hash()` folds the component hashes of `Engine::state_hashes()`. `StateHashes::differing` names the components in which two states differ.
- `Engine::restart_with(&EngineCheckpoint, FileSystem)` restores a checkpoint that has no input file open, no `\openin` stream and no file written (`RestoreError::FilesOpen` otherwise), then installs a new file system. A host keeps one engine per format with a checkpoint taken before its first job, and starts each later job by restarting from it instead of copying the format into a fresh engine (`fastex-view`'s `engine_builder`). The result is the same as a fresh engine from the format; restarting costs what the previous job changed, about 0.1 ms after a LaTeX build against 3–7 ms for `from_format`.
- The journal starts at the first checkpoint: the engine runs in epoch 0, which writes no journal entries, and the first checkpoint hashes eqtb by a full scan. A format load therefore journals nothing.

### Edit anchors

`FileSystem::apply_edit(file, range, new_text)` replaces bytes of a file's current text (overlay or disk) with a new version in the overlay and records a `TextEdit` from the old text to the new one. Versions are identified by their `Rc<[u8]>`, which open input levels and `\openin` streams hold.

- **Restore.** `FileSystem::current_version` maps a read position through every later edit of its text. It succeeds when each edit starts at or after the position, which is the end of the line in the buffer; otherwise `restore` returns `RestoreError::Anchor` and changes nothing.
- **Hashing.** A read position hashes as its *suffix identity*: walk back through the edits while the suffix after the position lies after the edit, and take the content hash of the oldest such version and the distance from the end. The same suffix therefore hashes equal in the old run and in a re-run after an edit before it. A fresh engine reading the edited file directly hashes it differently, so this only ever misses equalities.
- `TextEdit::shift` maps an old position after the edit to the new text, for matching the old run's checkpoints with the re-run's.

### Checkpoint contents

Every field of `Engine` is classified in the exhaustive destructuring at the top of `Engine::checkpoint`, so a new field does not compile until it is classified there. A new subsystem's state is one more component: snapshot it in `EngineCheckpoint`, put it back in `restore`, and hash it in a `StateHashes` field, as the page builder, alignments and math do.

**(a) Journalled in `State`.** All of eqtb: meanings; integer, dimension, glue and token parameters; the count, dimen, skip, muskip, toks and box registers; the catcode, lccode, uccode, sfcode, mathcode and delcode tables; the current font and math fonts; `\parshape` and the e-TeX penalty arrays; per-font cells (font dimens, parameter count, `\hyphenchar`, `\skewchar`, identifier text, pdfTeX's expansion links and ratios, and the `\efcode` family of character codes); and font loads (count and content hash).

**(b) Snapshot by clone.** Small at checkpoints, with lists, token lists and boxes shared through `Rc`:

| component | fields |
|---|---|
| grouping | `save` (the entries), `cur_level`, `cur_group`, `cur_boundary`, `grp_stack` |
| conditions | `cond_stack`, `cur_if`, `if_limit`, `if_line`, `skip_line`, `if_stack` |
| input | `cur` and `input_stack` (token levels share their lists; file levels copy their line buffer and keep `Source::Text` as text plus offset, or the `\scantokens` lines), `param_stack`, `in_open`, `open_parens`, `line`, `force_eof`, `align_state`, `scanner_status`, `warning_index` |
| scanner | `cur_cmd`, `cur_chr`, `cur_cs`, `cur_tok`, `cur_val`, `cur_val_level`, `cur_glue`, `cur_toks`, `radix`, `cur_order`, `ar`, `mag_set`, `expand_depth`, `long_state`, `is_in_csname`, `name_in_progress`, `after_token`, `par_loc` (the `\partokenname` target), `write_loc`, `shown_mode`; `math` (`cur_style`, `cur_size`, `cur_mu`, `cur_f`, `cur_c`, `cur_i`) |
| diagnostics | `interaction`, `history`, `error_count`, `help_lines`, `use_err_help`, `deletions_allowed`, `diag_old_selector`, `long_help_seen` |
| files | `log_opened`, `job_name`, `log_name`, `first_line`, `read_files` (text plus offset), `write_names`, `write_generations` |
| nest | `lists.nest` and the current level (`mode`, `cur_list`, `prev_depth`, `space_factor`, `prev_graf`, `lists.mode_line`, `lists.clang`) through `nest_snapshot`; the rest of `Lists`: `cancel_boundary`, `adjust`, `pre_adjust`, `pack_begin_line`, `font_in_short_display`, `reswitch`, `page_discards`, `split_discards`, `main_loop_flags`, `auto_kern_tail`, `set_box_forbidden`, `just_box`, `lr_save`; `lists.align` (the alignment stack: each level's preamble with its templates and column widths, `cur_align`, `cur_span`, `cur_loop`, saved `align_state` and adjustment lists, and the `\omit` template) |
| page | `page` (current page, insertion records, best break, class marks, `output_can_end`), `cur_mark`, `dead_cycles`, `insert_penalties`, `page_so_far`, `output_active`, `last_badness`, `last_penalty`, `last_kern`, `last_glue`, `last_node_type` |
| dvi | every `DviWriter` field except the bytes: positions, movement stacks, `font_used`, page ranges, maxima, `last_bop`, `cur_s`, LR state |
| random | `random_seed`, `randoms` |
| pdf | `glyph_unicode`, the `\pdfglyphtounicode` map: global and overridable, so it is shared by `Rc`, copied on the first insert after a checkpoint, and hashed incrementally; `last_match`, what `\pdflastmatch` reports; `pdf`, the PDF backend's `PdfState` (object table, `\pdflast...` values, colour stacks, `\pdfsave` and matrix stacks, font use and map state, link and thread state, page marks), cloned with its object table and page marks shared by `Rc` until they change, and hashed in full; its caches of display fonts and virtual-font expansions are kept across a restore, minus fonts the restore unloads |
| other | `steps` and `start_time`, restored but not hashed |

**(c) Append-only, restored by truncating to a length.** These never reuse an index, so a mark is a length:
- `out.term` and `out.log`, with the printer's position (`selector`, `term_offset`, `file_offset`, `tally`, the pseudo-printing buffer, `out.string` and the `out.printable` table a `.tcx` file sets) restored alongside;
- open `\openout` buffers, as (generation, length); a stream closed after the checkpoint is recovered from `written`;
- `written` and `written_streams`, and the overlay entries `\closeout` added (`FileSystem::add_written` journals them; the host's `add_overlay` is input and is not journalled);
- `dvi.bytes`, which the writer keeps after `\bye` copies them into `dvi_file`, so its position and layout stay defined; `dvi_file`;
- display pages and their errors; the DVI converter's `PageStream` is snapshot, shared while no page is converted;
- `Engine::fonts` (`sync_fonts_with_state` truncates it to eqtb's font count, drops the cached interword glue, and re-derives the character tags that `\tagcode` and `\pdfnoligatures` removed from the journalled `TagRemoved` cells);
- the hyphenation trie and exceptions (`Hyphenation::checkpoint` and `restore`, with their own undo log);
- the interner, never truncated: ids are never reused, so a re-run gets the same ids for the same names;
- `FileSystem` edits, never undone: they are input.
- the source-span table (`Spans`: positions and file names), truncated to its length at the checkpoint; the call site is restored with it.

**(d) Not part of the state.** Constant after `Engine::new`: `prim_names`, `prim_lookup`, `date`, `start_date` (hashed as constants). Rebuilt before every read: `def_buf`, `arg_buf` and `hold_buf` are cleared at the start of each definition, macro call and preamble; `node_prefix` is balanced inside `show_box`; `lists.breaker` is `line_break`'s workspace. Caches: the PDF backend's display fonts, virtual-font expansions and map lookups, font glue, `FileSystem` lookups, read files and content hashes, kpathsea, the display converter and font store. Bookkeeping: `pause_at_step`, `paused`, `lineage`, the stats counters. `spans.shipped`, the span side channel of the page being shipped out, is cleared at every `bop`. Host control: `interrupt`, the cancellation flag.

### What the hash covers

`state_hashes()` has one hash per component above, plus `display` (the converter's colour stack and paper size) and `constants`. The alignment stack is hashed in `nest` and the math state in `scanner`. Deliberate exclusions:

- Output already produced: terminal, log, written-file and DVI contents. The printer's line positions are included, since they decide future line breaks.
- Values provably dead at the top of the command loop: `cur_cmd`, `cur_chr`, `cur_cs` and `cur_tok` unless `reswitch` is set, and `skip_line` unless skipping a conditional.
- Absolute DVI offsets (`dvi_layout`, kept as a separate hash): byte position, `last_bop` and the half-buffer phase. After convergence the old run's later DVI pages are therefore equal only after relocating their `bop` back-pointers and the postamble, and the movement-opcode choices near 8 KiB half-buffer boundaries may differ, so a cut-off must re-encode DVI rather than splice bytes. Display pages are unaffected.
- `steps`, `start_time`, write-stream generations and the journal itself.
- Source spans: the span ids in character, ligature, rule and math-character nodes, the span table, the call site and each file level's `span_file`. They decide no output but the display list's `Item::span`, so an edit that only moves text keeps hashes equal (see "Source spans").

Known cases where equal hashes do not imply an equal future: `\pdfelapsedtime` reads the clock; `\tracingassigns` prints "reassigning" by pointer identity of macros, boxes, token lists and glue specs, which the content hash does not see; glue specs carry that identity as a `SpecId` (copies share it, `zero_glue` has its own, and `State` numbers newly stored specs from a counter that restores never rewind), which also decides whether `short_display` prints a space and whether protrusion skips the glue. Hashes depend on control-sequence ids, so they compare only within one interner (one daemon). The hyphenation hash depends on the order patterns were added, which only misses equalities.

### Convergence after an edit

`benches/cutoff.rs` runs a generated 240-paragraph, 30-page plain document, checkpointing at every paragraph end in vertical mode with no group or conditional open. It then edits a paragraph in the middle, restores the checkpoint before it, re-runs, and compares each later paragraph end's hash with the old run's checkpoint at the shifted position. A checkpoint costs 8–10 µs and its `state_hashes` 10–14 µs.

| edit | converges after | blocked by, before converging |
|---|---|---|
| retype a word, same length | 8 paragraph ends (10 with footnotes), at a page boundary, 7–8% of the remaining steps, 1–2 ms | `page`, once `nest` |
| change one word | the same | the same |
| add words to a source line | 16 paragraph ends (10 with footnotes) | `eqtb`, `page`, `scanner`, `printer`, `dvi` |
| add a source line | never | `input` at every one, since every later line number is one higher, and `page` until the next page boundary. Ignoring line numbers it would converge after 8 (10) |
| add a paragraph | never | `input`; ignoring line numbers, after 17 (5 with footnotes) |
| add a section | never | `\count26`, the section counter, and with it `printer`, `page` and `input` |

Edits that keep the line count converge at a page boundary. What blocks the rest is the input line number, which is live because `\inputlineno`, error contexts (`l.123`) and overfull and underfull box warnings (`at lines 12--15`) print it. Using it without hashing it needs either a liveness argument (no future read of `line` before the next checkpoint that also reads it relative to an anchor) or storing line numbers as anchor-relative offsets. `dvi_layout` (left out of the comparison) differs after most edits, as expected: converged DVI pages must be relocated.

## Source spans

The preview maps between pages and source through a span id on each display item, which the engine records as it typesets (`spans.rs`).

### Which position material gets

Provenance is tracked per input level, never per token. `FileLevel::span_file` names the file a level reads (0 for the terminal, `\read` and `\scantokens` pseudo-files), interned when the file is opened by `\input`. When material is made, its position is:

- **The innermost level is a file:** that file, its current line, and the byte column of the token just read (`loc - 1`). Text read straight from a file therefore maps to its own line and column; text from `\input` sub-files maps to the sub-file, and an unsaved buffer, being an overlay, maps to the overlay's text.
- **Otherwise:** the *call site*: the position in the innermost file at the moment the expansion above it began. `macro_call` records it, before it scans arguments, when the macro was read from a file; `push_input` records it when any other token list (back-up, insertion, `\everypar`, `\the`, output routine) is pushed directly above a file. Nested expansions do not move it, so everything a macro typesets maps to where its outermost call starts.

A position is the file, its line, and a byte column. Characters take the position of the main loop's entry, so a word read from a file costs one span, at its first character; a ligature takes its first character's span. Rules from `\hrule` and `\vrule` take the position of the rule command; math characters the position of the character or `\mathchar` that made the noad, kept in `MathField::Char`. The overfull rule, fraction bars and the characters `mlist_to_hlist` builds into boxes itself (delimiters, radical signs and math accents) carry no span.

### Where spans live

`Node::Char` and `Node::Rule` carry a `Span` (a `u32`), which fits in the bytes the enum already has, as does `MathField::Char`; `LigatureNode` carries one too. Spans therefore survive line breaking, packaging, alignments, the page builder, `\vsplit` and TeXXeT's reversal at shipout (which turns a ligature into a character with the ligature's span) without bookkeeping; hyphenation reconstitutes a word's characters with the span of its first character. Node and box hashes leave spans out.

`Spans` is an append-only table: a span is one more than an index into it, and a position equal to the last one recorded reuses its entry. At shipout, `hlist_out` and `vlist_out` note `(DVI offset, span)` whenever the span of a character or rule they set differs from the last, and the DVI converter gives every item a command at or after that offset draws that span (`Converter::convert_page_with_spans`). In PDF mode, which paints display pages directly, `pdf_hlist_out` and `pdf_vlist_out` keep the span of the node being shipped and give it to the items `draw_char` and `pdf_set_rule` paint. The DVI and the display pages are otherwise unchanged; `Item::span` is left out of `Page::content_hash`. `Engine::span_table` turns the table into the display list's `SpanTable` with the same ids, which `engine_builder` returns as `Done::spans`.

Recording is on by default and costs one comparison per word and per shipped character; `Engine::spans.enabled = false` (the `-no-spans` flag of `fastex-tex`) turns it off. Formats are dumped without spans.

### Checkpoints and incremental builds

The table is append-only output like the display pages: a checkpoint holds its length, and restore truncates it, so a re-run from a checkpoint gives the same ids as a run from scratch. Spans are excluded from every state hash, so moving text without changing it does not block early cut-off. Pages reused from the abandoned run after cut-off refer to entries the restore dropped: `Spans::detach(mark)` keeps them before the restore, and after convergence `Spans::reattach` appends them again, moved through the edit (`spans::shift_through(&TextEdit, ..)` shifts the lines and columns of positions after the edit), and returns a `Rebase` that renumbers the reused items' span ids.

## Slices

1. Tokenizer, expansion (with e-TeX and the pdfTeX expansion primitives), grouping and assignments, `\input`, `\read`, `\write`, `\message`, TFM loading for `\font`, and error and context printing. **Benchmark gate**: the l3fp loop, pgfmath and macro micro-programs, run against pdfTeX with journalling and hashing both on and off.
2. Boxes, glue and kerns, characters and ligatures/kerning from TFM. TikZ runs fully from here.
3. Line breaking and hyphenation (`\patterns`, `\hyphenation`).
4. The page builder, inserts, marks and output routines.
5. Math.
6. Alignments.
7. pdfTeX extensions and the PDF backend.
8. The trip and etrip tests.

## Known differences from pdfTeX

These outputs of pdfTeX depend on its memory layout or on uninitialised memory, so fastex does not reproduce them:

- `\tracingstats>1` prints `Memory usage before: v&d; after: ...; still untouched: n` at each shipout. The numbers count words of `mem` (variable-size nodes, and one-word nodes including every token of every stored list), so matching them would mean simulating pdfTeX's allocator. fastex prints nothing there; the end-of-job statistics are likewise left out of comparisons.
- The DVI checksum of a font made by `\pdffontexpand ... autoexpand` or `\pdfcopyfont`: pdfTeX never sets `font_check` for these fonts and writes whatever its array held. fastex writes zeros, which is what pdfTeX writes in the differential harness's environment, but not in every environment.
- A paragraph line whose expansion ratio rounds to zero after `hpack` returned early for `cal_expand_ratio`: pdfTeX keeps the glue fields of a box node fresh from `get_node`, which are not initialised. fastex sets no glue there.
- `\pdfappendkern` and `\pdfprependkern` insert a kern before a trailing empty discretionary when `link(prev_tail)=tail`; fastex has no `prev_tail` and tests only that the tail is such a discretionary.

## Native accelerators

Not implemented. This records the design and the rules for when a macro may run as native code instead of being expanded by TeX.

### Rules

- **Prefer general mechanisms.** Special handling for particular macros or packages is a last resort, because any special case can silently diverge from real TeX. Exact primitives, memoisation and interpreter speed come first.
- **No forced drivers.** Never force package or driver choices to make something work; implement the primitives the package's normal code path uses.
- **The most primitive operations first.** For pgf, that means the pgfmath arithmetic and trigonometric operations, not its parser, `\pgfkeys`, paths or nodes.
- **A profile must show the macro matters.**
- **The accelerator must reproduce the real macros exactly.** That means identical results and side effects: the macros it defines, the registers it changes, and its rounding. This is verified by differential tests against the real macros.
- **It must be guarded.** It runs only while its guard holds, and otherwise the real macros run.

A macro does not have to be a leaf computation, provided the guard and the exactness check hold.

### What the guard covers

An accelerator for a macro `M` is valid only while expanding the real `M` would do exactly what the native code does. That depends on:

1. **`M`'s own definition:** its parameter text and body.
2. **The meaning of every control sequence `M` can reach, transitively.** This includes the macros it calls, the registers it names (for example a `\dimendef`'d `\pgfmath@x`), and the primitives it uses (`\advance`, `\relax` and the like can be rebound with `\let`).
3. **The state its expansion reads or that changes what it does observably:**
   - `\globaldefs`;
   - the tracing parameters, since the real macros would write log lines;
   - catcodes, if it tokenises anything;
   - registers it reads before writing them.

### How the guard is checked

**Expected meanings.** Each accelerator carries its dependency set: the control sequences in the closure, each with its expected meaning (definition tokens, or which primitive or register it is), plus the parameters in item 3.

**The fast check.** The meaning cells in a dependency set are marked. Any write to a marked cell through the journalled write path clears the accelerator's verified flag; such writes are a `\def`, a `\let`, or the package being reloaded. At expansion time the check is the flag plus a few integer comparisons of parameters.

**Re-verification.** When the flag is clear, the watched meanings are compared with the expected ones exactly, token by token rather than by hash, so a hash collision cannot validate a wrong definition. A match sets the flag again; a mismatch keeps the real macros running.

Nothing is hashed on each expansion.
