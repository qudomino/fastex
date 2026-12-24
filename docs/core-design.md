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

A checkpoint is taken at paragraph ends in outer vertical mode, spaced out to keep their cost within 3% of a run (see "Incremental runs"). It records:
- the journal position
- the state hash, with line numbers in a component of their own
- the cloned small structures
- the input position, which hashes as its suffix identity (see "Edit anchors") so that shifted text still compares equal
- the length of every output so far (terminal, log, pages, links, written files, DVI, read log, span table)

### Engine API (`checkpoint.rs`)

- `Engine::checkpoint() -> EngineCheckpoint` and `Engine::restore(&EngineCheckpoint) -> Result<(), RestoreError>`. A checkpoint is valid where the Rust stack holds no engine state: at the top of `command_loop`, which is where `pause_at_step` stops the engine, or anywhere the caller guarantees that nothing remains of the current command. `start_run` and `resume` drive a run that pauses at `pause_at_step` and report `RunState::Paused` or `Finished`.
- Restoring a checkpoint discards its future. Checkpoints taken after it are refused afterwards (`RestoreError::Abandoned`). Incremental runs never restore into an abandoned future: they splice its outputs instead, and keep its paragraph ends' hashes and output lengths to compare and splice against again (see "Incremental runs").
- `Engine::state_hash()` folds the component hashes of `Engine::state_hashes()`. `StateHashes::differing` names the components in which two states differ.
- `Engine::restart_with(&EngineCheckpoint, FileSystem)` restores a checkpoint that has no input file open, no `\openin` stream and no file written (`RestoreError::FilesOpen` otherwise), then installs a new file system. A host keeps one engine per format with a checkpoint taken before its first job, and starts each later job by restarting from it instead of copying the format into a fresh engine (`fastex-view`'s `fastex` module). The result is the same as a fresh engine from the format, except for the clock, which stays that of the first job: `\time`, `\day`, `\month` and `\year` (written into eqtb before the checkpoint), `\pdfcreationdate` and the random seed `\pdfrandomseed` are those of the engine's first job (`fastex-view` keeps that date and seed for the from-scratch runs that verify incremental ones), and `\pdfelapsedtime` counts from that job's start until `\pdfresettimer`. This is deliberate. `\time` is part of the hashed eqtb, so a clock refreshed for every build would make each build's state differ from the previous build's once a minute has passed, and incremental runs would find no cut-off. Restarting costs what the previous job changed, about 0.1 ms after a LaTeX build against 3–7 ms for `from_format`.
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
| diagnostics | `interaction`, `history`, `error_count`, `help_lines`, `use_err_help`, `deletions_allowed`, `diag_old_selector`, `long_help_seen`; the length of `unsupported`, the constructs fastex met that it does not implement |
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
- the provenance record (`Provenance`, see "Provenance"), truncated to its lengths at the checkpoint.

**(d) Not part of the state.** Constant after `Engine::new`: `prim_names`, `prim_lookup`, `date`, `start_date` (hashed as constants). Rebuilt before every read: `def_buf`, `arg_buf` and `hold_buf` are cleared at the start of each definition, macro call and preamble; `node_prefix` is balanced inside `show_box`; `lists.breaker` is `line_break`'s workspace. Caches: the PDF backend's display fonts, virtual-font expansions and map lookups, font glue, `FileSystem` lookups, read files and content hashes, kpathsea, the display converter and font store. Bookkeeping: `pause_at_step`, `paused`, `lineage`, the stats counters. `spans.shipped`, the span side channel of the page being shipped out, is cleared at every `bop`. Host control: `interrupt`, the cancellation flag.

### What the hash covers

`state_hashes()` has one hash per component above, plus `display` (the converter's colour stack and paper size) and `constants`. The alignment stack is hashed in `nest` and the math state in `scanner`. Deliberate exclusions:

- Output already produced: terminal, log, written-file and DVI contents. The printer's line positions are included, since they decide future line breaks.
- Values provably dead at the top of the command loop: `cur_cmd`, `cur_chr`, `cur_cs` and `cur_tok` unless `reswitch` is set, and `skip_line` unless skipping a conditional.
- Absolute DVI offsets (`dvi_layout`, kept as a separate hash): byte position, `last_bop` and the half-buffer phase. After convergence the old run's later DVI pages are therefore equal only after relocating their `bop` back-pointers and the postamble, and the movement-opcode choices near 8 KiB half-buffer boundaries may differ, so with pdfTeX's buffer a cut-off would have to re-encode DVI; incremental runs write relocatable DVI instead (see "Incremental runs"). Display pages are unaffected.
- Line numbers are hashed, but in a `lines` component of their own, which `StateHashes::without_lines` leaves out (see "Line numbers").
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

Edits that keep the line count converge at a page boundary. What blocks the rest is the input line number, which is live because `\inputlineno`, error contexts (`l.123`) and overfull and underfull box warnings (`at lines 12--15`) print it. "Line numbers" below gives the rule that now lets such edits converge. `dvi_layout` (left out of the comparison) differs after most edits, as expected: converged DVI pages must be relocated.

## Incremental runs

`incremental.rs` turns checkpoints into incremental builds. `Engine::run_recorded` runs a job and returns a `Recorded`: its paragraph-end *marks* (each with a position key, the state hash without line numbers, the line-number hash, the count of line-number reads so far, the length of every output, and the checkpoint), its final outputs (terminal, log, display pages and their errors, PDF link marks, written files, DVI), its read log and its span table. `Engine::rerun_recorded(&mut rec, changed)` brings it up to date after the host has changed files. `fastex-view`'s `incremental.rs` keeps one per format and document.

### Where checkpoints go

With `pause_at_paragraph_ends` the command loop pauses at the first point after horizontal mode where the engine is in outer vertical mode (vertical mode, nest empty, no output routine) and the next token comes from a text file, exhausted token lists above it aside. Groups, conditionals and token lists below the file may be open, and the contribution list need not be empty: LaTeX leaves a node there after most paragraphs, and the nest snapshot carries it.

A checkpoint and its hashes cost 10–20 µs in plain TeX and up to 70 µs in LaTeX, about as much as a short paragraph, so a run checkpoints only one in `paragraph_pause_spacing` paragraph ends, a power of two. After each checkpoint the run raises the spacing to keep checkpoints within 3% of the run, from the cost per checkpoint and the time per paragraph end measured so far (the first checkpoint, which hashes all of eqtb, left out). Which paragraph ends a spacing picks depends only on how many bytes are left in the file being read (a multiplicative hash of that count, modulo the spacing), so a re-run picks the same ones as the recorded run once it is past the edit, and a spacing's picks include those of every larger one. The spacing is part of the checkpoint, so a re-run keeps the recorded run's.

### Triage

`FileSystem::read` logs every file a run opens, in order, with the text it got; a checkpoint holds the log's length. The host applies its changes first: an edited buffer as one `apply_edit` (the view keeps the common prefix and suffix of the old and new text), and a file the previous build wrote and this one reads (the `.aux`) with `replace_base`, which also corrects what undoing a write would put back. `rerun_recorded` then restores the latest checkpoint for which every opening of a changed file in the read log before it is accounted for by a file level or `\openin` stream still open at the checkpoint, holding that text or a later version of it. Restoring checks through `current_version` that each open file's read position lies at or before every edit to it; the read position is the end of the last whole line TeX has read, which is all it has consumed. A file read completely before the checkpoint, or opened twice, rules the checkpoint out. Without a usable checkpoint the host builds from the start.

A re-run the host interrupts keeps the checkpoints it took and its read log (`Recorded::interrupted`); the next re-run tries those first, then the recorded run's own. An interrupted run leaves the recorded outputs alone.

### Early cut-off

The re-run pauses at the same kind of paragraph ends. Each whose input hash (its position key: every input level, file positions hashing as suffix identities) equals that of a recorded mark after the restored one is compared with it, and the re-run stops at the first where

1. the state hashes without line numbers are equal;
2. the line-number hashes are equal, or the recorded run read no line number after that mark (see "Line numbers");
3. the recorded run opened none of the changed files after that mark, since a later `\input` of an edited file would read the new text;
4. every `\openout` stream open there whose file the recorded run read back later holds the same bytes in both runs; and
5. in DVI mode, the spliced DVI file's size has as many digits as the recorded one (see below).

Equal hashes imply an equal future (apart from the exceptions in "What the hash covers"), and conditions 3 and 4 and the suffix identities make that future read the same text, so the rest of the recorded run's output is the rest of this run's. The result is this run's terminal and log followed by the recorded run's after the mark; this run's pages, page errors and PDF link marks followed by the recorded ones; written files, where a stream open at the mark becomes this run's buffer followed by the rest of the recorded file; the read log and line-number count likewise. The recorded marks after the matched one are kept, their output lengths shifted (stream lengths too while the stream stays open), so the next edit can cut off against them. They hold no checkpoint; only the marks before the restored one and those this run took do.

**Catching up.** An edit after the cut-off point would otherwise re-run from the cut-off, however far back that is. While no build is waiting, the preview lends the engine thread its font store and calls `Engine::catch_up`, which runs on from the cut-off one paragraph end at a time and gives each recorded mark it reaches its checkpoint, after checking that the state and the output lengths are the recorded ones. At the end it compares its own log, pages and written files with the spliced ones; any disagreement drops the record, so the next build starts from the beginning. A new build interrupts catching up at the next paragraph end. The macros made while catching up take the identities of the recorded ones (see "Segments").

**DVI.** pdfTeX writes DVI through a buffer of two halves and cannot turn a movement already flushed with the first half into `w`, `x`, `y` or `z`, so its encoding of a page depends on the page's offset. Recorded runs set `DviWriter::relocatable`, which never flushes and so encodes each page from its content alone: valid DVI with the same meaning, possibly smaller than pdfTeX's. A splice moves the recorded pages' bytes and corrects their `bop` back pointers, the postamble's pointers and the trailer's padding. The size in `Output written on … bytes).` is the only part of the transcript that depends on absolute offsets: its place is recorded (`dvi_size_printed`) and the splice rewrites its digits, and refuses to cut off where the number of digits would change, which could move a line break. PDF mode writes no file here and prints no size.

**Source spans.** The span table is kept across the restore and its positions follow the edits, so reused pages keep their span ids (see "Source spans").

**Shared macros.** Where segments are taken over (see "Segments"), a cut-off also needs the two runs to agree on which names have the very same macro, since a later re-run would otherwise mix the macros of both.

### Segments

An edit that moves a page break or changes a counter never brings the state back to a recorded one. Such a re-run takes over the parts of the recorded run that the edit does not affect (`segments.rs`, `reuse.rs`).

**Cutting.** A recorded run is cut into segments at the tops of the command loop in outer vertical mode that follow a paragraph, at every mark, after each file read in the preamble (see "Places"), and where the page builder calls the output routine. The output routine is a segment of its own and always runs again.

**What a segment records.** Its `Effect` holds:
- the locations it read before writing them. Every accessor of the table of equivalents stamps the cell it reads, so only a location's first read in a segment is logged;
- the values it left in the locations it changed;
- a hash of its surroundings when it started, without positions and line numbers: the input, save and condition stacks, the nest and the scanner's state;
- what it gave the page builder at each call, what it printed, its provenance entries, and the surroundings it left;
- flags for the rest of what it used: the last item of the page, `\badness`, the column of the terminal and the log, line numbers. State that nothing records in detail (marks, page totals, files, fonts being loaded, the random generator, PDF objects, error messages) sets `Uses::OUTSIDE`, and such a segment always runs again.

**Taking over.** The re-run keeps a map of the locations whose value differs from the recorded run's (`Differing`), which it updates from its own writes and from the recorded ones it passes. At the start of a segment it looks for the recorded segment that started at the same place in the text, followed through the edits. It takes that segment over if no edit touched the text it read, the surroundings, waiting nodes, fonts, patterns and open output files are the same, and it read no location that differs. This is sound because the segment would take the recorded steps up to the first read of a differing location, and that read would be in its record. Taking over writes the recorded values, output and surroundings, moves positions and line numbers through the edits, and gives the recorded material to the page builder call by call. If a call other than the last would ship a page or report an error, the page builder is put back as it was and the segment runs.

**Line numbers.** After an edit that changes the number of lines, segments that read a line number, or stored one in a macro, run again. In LaTeX that is every segment with a `\begin`.

**The same macro.** A document can tell whether two names have the very same macro: assigning one to the other is then no change, and the provenance record leaves it out. Each macro therefore has an identity, a number given when it is first stored. A macro made in a re-run takes the identity of the recorded one it stands for, if both were made since the restored mark, have the same text, and neither is already paired. Traces of assignments (`\tracingassigns`, `\tracingrestores`) also show the identity of token lists and glue, which is not followed, so a re-run that prints one after taking a segment over gives up, and the host builds from the start.

**Cost.** On two generated documents of 109 and 133 pages, recording costs 7% (plain TeX) and 9% (LaTeX) of a pass, in instructions, and noting reads makes a pass that records nothing 5–6% slower. A page-shift edit or a new numbered item, both of which add lines, costs 0.45–0.62 of what it does without taking segments over. In LaTeX about 0.4 of the remaining commands then run again; when a page-shift edit adds no line, 0.15–0.23 do, and the edit costs 0.40–0.47.

### Line numbers

The line numbers in the state are the current and saved line of each input file, the line of each open `\if` and of each open group (in the save stack), the nest's mode lines and the paragraph's first line (`pack_begin_line`). Inserting a line shifts all of them after the edit, so states after it never matched. They are hashed in a component of their own, `lines`, and the other components keep only their signs, which decide nothing but the wording of messages.

The engine counts every place that reads a line number into its output or its state (`Engine::line_number_read`): `\inputlineno`; the `l.N` of an error context; `on line N` and `entered at line N` in `\showgroups`, `\showifs`, `\showlists`, `\tracingifs`, `\tracinggroups` and nesting warnings; `all text was ignored after line N`; the incomplete-`\if` report at `\end`; and the lines in overfull and underfull box warnings. Everywhere else line numbers are only copied among those fields, incremented, or reset to constants.

Two runs whose states agree but for line numbers therefore take the same steps, in everything the hash covers, until one of them reads a line number: no other step branches on a line number or outputs one. If the recorded run read none after a mark (its count at the end equals its count at the mark), its whole future is the re-run's, line numbers aside, and no line number reaches its output, so cutting off there is sound. If it read one, the cut-off waits for a later mark after which the recorded run read none, or for the line numbers to agree again. A line number that a read stores (`\count1=\inputlineno`, or LaTeX's `\edef\@currenvline{\on@line}` at every `\begin`) is a value in eqtb, hashed absolutely, so states stay apart while it is stored. That is sound, but in LaTeX a shifted line rarely converges, since every environment stores a number the two runs disagree on. FlashTeX's remedy, marking token lists that hold a line number and counting their later use as the read, is not implemented.

Marks adopted after a cut-off keep the recorded run's line-number hashes, which may be stale; the rule stays sound because, when they were adopted across a shift, nothing after them read a line number.

### What does not converge

A new section, equation or anything else that changes a counter changes eqtb for the rest of the document, and an edit that moves a page break moves every later one, so the page builder never matches again; such re-runs go on to the end, as do LaTeX line insertions followed by environments, but take over the segments that the change does not affect (see "Segments"). Memoised paragraphs and tracked counters (M6) address the rest.

## Source spans

The preview maps between pages and source through a span id on each display item, which the engine records as it typesets (`spans.rs`).

### Which position material gets

Provenance is tracked per input level, never per token. `FileLevel::span_file` names the file a level reads (0 for the terminal, `\read` and `\scantokens` pseudo-files), interned when the file is opened by `\input`. When material is made, its position is:

- **The innermost level is a file:** that file, its current line, and the byte column of the token just read (`loc - 1`). Text read straight from a file therefore maps to its own line and column; text from `\input` sub-files maps to the sub-file, and an unsaved buffer, being an overlay, maps to the overlay's text.
- **Otherwise:** the *call site*: the position in the innermost file at the moment the expansion above it began. `macro_call` records it, before it scans arguments, when the macro was read from a file; `push_input` records it when any other token list (back-up, insertion, `\everypar`, `\the`, output routine) is pushed directly above a file. Nested expansions do not move it, so everything a macro typesets maps to where its outermost call starts. A file opened during an expansion moves it while the file is read; when the file ends, the call site goes back to what it was when the file was opened, since the expansion that opened it is again the one above the file below (a math alphabet used for the first time loads its font definitions in the middle of a call, for example).

A position is the file, its line, and a byte column. Characters take the position of the main loop's entry, so a word read from a file costs one span, at its first character; a ligature takes its first character's span. Rules from `\hrule` and `\vrule` take the position of the rule command; math characters the position of the character or `\mathchar` that made the noad, kept in `MathField::Char`. The overfull rule, fraction bars and the characters `mlist_to_hlist` builds into boxes itself (delimiters, radical signs and math accents) carry no span.

### Where spans live

`Node::Char` and `Node::Rule` carry a `Span` (a `u32`), which fits in the bytes the enum already has, as does `MathField::Char`; `LigatureNode` carries one too. Spans therefore survive line breaking, packaging, alignments, the page builder, `\vsplit` and TeXXeT's reversal at shipout (which turns a ligature into a character with the ligature's span) without bookkeeping; hyphenation reconstitutes a word's characters with the span of its first character. Node and box hashes leave spans out.

`Spans` is an append-only table: a span is one more than an index into it, and a position equal to the last one recorded reuses its entry. At shipout, `hlist_out` and `vlist_out` note `(DVI offset, span)` whenever the span of a character or rule they set differs from the last, and the DVI converter gives every item a command at or after that offset draws that span (`Converter::convert_page_with_spans`). In PDF mode, which paints display pages directly, `pdf_hlist_out` and `pdf_vlist_out` keep the span of the node being shipped and give it to the items `draw_char` and `pdf_set_rule` paint. The DVI and the display pages are otherwise unchanged; `Item::span` is left out of `Page::content_hash`. `Engine::span_table` turns the table into the display list's `SpanTable` with the same ids, which `fastex-view`'s `fastex` module returns as `Done::spans`.

Recording is on by default and costs one comparison per word and per shipped character; `Engine::spans.enabled = false` (the `-no-spans` flag of `fastex-tex`) turns it off. Formats are dumped without spans.

### Checkpoints and incremental builds

The table is append-only output like the display pages: a checkpoint holds its length, and an ordinary restore truncates it. A re-run keeps the whole table across its restore (`Spans::take`, `Spans::put_back`), because pages and segments of the recorded run refer to it, and moves the positions through each edit once (`Spans::follow_edits`). Its span ids can therefore differ from those of a run from scratch, though the positions they stand for do not. The table grows with every re-run; when it is more than 16 times as long as the recorded run's, the re-run declines and the host builds from the start. Spans are excluded from every state hash, so moving text without changing it does not block early cut-off.

## Provenance

The language server answers from a record the engine keeps of the run that builds the preview (`provenance.rs`, and the crate `fastex-record` for how it is stored). It is off unless the host sets `Engine::prov.enabled`, and every hook is behind that flag.

### What is recorded

Each entry carries a *site* or a *read position*, both a file, line and byte column. A site is where the command that caused the entry comes from: the innermost file's read position when that file is the innermost input level, or lies directly below a single token TeX backed up after looking ahead (a token read ahead and expanded later, after the call site has moved on); otherwise the call site of "Source spans". A read position is that of the innermost level that reads a file: the next character it will tokenise. Files are numbered as in the span table, and the record keeps their names.

| entry | recorded in | holds |
|---|---|---|
| `Define` | `Engine::define` for a meaning, and the derived-font assignments that bypass it | the control sequence; the site right after its name's token, which `get_r_token` notes when the name was read from a file; the level (1 when global); the meaning; whether it is the `\relax` that `\csname` gives an undefined name |
| `Restore` | `restore_saved` for a meaning | whether the saved meaning was restored or retained |
| `Catcodes` | `define` and `restore_saved` for the catcodes of characters 0–255 | the whole table, at the read position; consecutive changes at one position share an entry |
| `Line` | `next_line` and `start_input` | the file and line loaded into the buffer |
| `Call` | `macro_call`, for macros read straight from a file | the macro, its site, whether in math mode |
| `Lookup` | `\csname`, `\ifcsname` | the name built (interned, which nothing observes), whether it was defined, the site, and the read position after the call's arguments |
| `Open` | `\input`, `\openin` | the name found, site and read position |
| `Write` | `write_out` to an open stream | the file, a hash of the line, and the site of the `\write`: immediate writes take the current site, whatsits carry the span of the site where they were made |
| `Message` | `error`, the box warnings of `hpack` and `vpack`, `\message`, `\write` to the terminal, constructs fastex does not implement | TeX's classification, the text (an error's message and help), the site, an end (for box warnings the source of the box's first and last characters), and every file level's read position |
| `Math` | `init_math`, `after_math` | the read position where a formula starts and ends |
| `Count` | `define` for a global `\count` assignment outside the output routine | the register, its value, the group level, the site and the read position |
| `Group` | `new_save_level`, `unsave`, while the innermost file read lies in the job's directory | whether it began or ended, its level, site and read position |
| `Outline` | `\pdfoutline` | its `count`, its title and the site |

Meanings are kept as they were assigned; a font's meaning is kept as its text, since a restore may unload the font. Assignments to the engine's own control sequences, which no source can name (`Frozen`, font identifiers), are not recorded.

### How it is stored

A run makes millions of entries, and most of them say little that is new: a TikZ picture assigns the same few thousand meanings again and again from one place in the source.

- **Meanings, catcode tables and texts** are kept once each (`provenance::Shared`), and entries refer to them by number. Two macros are the same meaning when their parameter text, body, flags and `holds_line_number` are equal, whichever assignments made them. A number stays valid across restores and splices. When the host finds that the table has doubled, `Provenance::forget_unused` drops the values that no entry refers to any more, and their numbers are given out again.
- **Entries** are packed into blocks of at most 256 (`fastex_record::Record`): a byte for the kind and flags, and the numbers with seven bits to a byte, 5 to 8 bytes in all instead of 40. A block lists its places separately, and an entry made at the same place as the one before it adds none. Reading entry *n* unpacks at most one block.
- **Blocks are shared**, not copied, by the engine's own record, the recorded run and the language server's analyses of the last two builds. A splice replaces the places of the blocks after the edit, where they move, and shares the rest.

### Checkpoints and incremental builds

The record is append-only output like the span table: a checkpoint holds its length (`ProvenanceMark`), a restore truncates it, and `RunOutputs::provenance` holds a run's whole record. At a cut-off the recorded run's entries after the matched mark are appended to this run's, their positions moved through the edits with the spans' `LineShift`, and this run's file numbers mapped to the recorded ones by name; the engine's own record is then truncated back to the mark, so that catching up appends to it as before. A recorded run's record therefore equals a run from scratch's, entry for entry with names and meanings spelt out (`Engine::describe_provenance`), which the random-edit identity tests check. The one exception is a macro whose body was expanded from a line number ("Line numbers"): states that differ only in such a body compare equal, so after a cut-off the record keeps the recorded run's body, and the comparison leaves those bodies out. Nothing in the record is part of any state hash.

## Trials

The language server learns what a command does by running it on a dummy argument (`trial.rs`, and `language-server.md`, "Trying commands out"). A trial needs an earlier state of the run, and the run must then go on as if nothing had happened.

### Visits

`Engine::visit(cp, there)` takes the state to that of a checkpoint, calls `there` and comes back. A restore abandons the checkpoints after the one restored; a visit does not, so all of them stay valid. It takes a checkpoint of the present state, undoes the journal back to `cp` while keeping the values it replaces, and puts them back afterwards, so its cost grows with the number of journal entries between the two states. The outputs that a restore truncates (terminal, log, written files, DVI, pages, PDF state, spans, the record, the file system's log of lookups) are set aside whole and put back. The hyphenation tables stay those of the present state during a visit.

The engine may stand in the middle of a segment (see "Segments"), whose record must then go on as if there had been no visit. The visit takes the record out, with the list of locations read, and works with a stamp and an epoch of its own. Afterwards both numbers go up again, so that nothing read or written during the visit counts as part of the segment, and the locations that the segment itself had read or written are marked with the new ones. The macros and glue made during the visit do not use up numbers of the run, and the run's macros keep their identities, since a macro gets one only when it is first stored.

### Places

A visit goes to one of the checkpoints that marks hold. There may be none between the commands of a LaTeX preamble, where no paragraph ends, and none between the paragraphs of its body: LaTeX's `\par` leaves hooks to expand after the paragraph, and these are expanded only on the way to the next one's first token. A recorded run therefore takes a few more checkpoints (`Engine::places_to_visit`): one after each file the root document read, until something is typeset, and then one after a paragraph whenever the journal has grown by 50,000 entries since the last, so that one is near wherever the engine stands. A checkpoint begins a new stretch of the journal, which the record of a segment is read from, so they are taken only where a segment begins: the first kind cuts the run there, the second waits for the next cut. The first kind is taken at the first command after which nothing is left on the input stack above the root document but tokens already read from it, the second kind also when token lists are left: a trial never reads them. Re-runs do not use these checkpoints.

### What a trial may do

`Engine::run_trial` reads a text as if it were a file that is part of the document, with the record on.

- **It ends** when the text is used up; when that happens inside an argument, the result says so. Before each command and macro call it checks its limits (200,000 calls, 50 ms, and 500,000 tokens in arguments and the macro called) and the interrupt flag. For this the flag is replaced by one that is always set, so runs outside a trial pay nothing.
- **It writes to memory only**, as every run does; what it wrote is part of the result and is then dropped. `\shipout` drops the page, with the `\write`s on it, so these are not seen.
- **It opens no file.** A file is looked up as in a run, and the names looked for are part of the result, but it reads as if it were empty. A font that is not loaded yet is replaced by the current one.
- **It keeps to itself**: errors are recorded and skipped as in `\nonstopmode`, and a panic is caught.

The result lists the macros called whose meanings the trial did not assign itself, with the hashes of these meanings. While they are the same, a trial of the same text need not be repeated.

The tests compare the state hash and everything the engine has put out before and after trials, and the segments of a run that has a trial before every command with those of a run without (`tests/trials.rs`). The random-edit tests run trials between edits and while the engine catches up: the builds equal those from scratch, and they take over the same segments as without trials (`tests/incremental.rs`).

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
