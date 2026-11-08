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
2. **Journal.** It appends `(location, old value, old level)` the first time a location is written in the current checkpoint epoch. Each cell stores the epoch of its last journalled write. A checkpoint is therefore a journal position, and its size grows with the number of *distinct* locations written, not the number of writes.
3. **State hash.** It updates a running 128-bit hash: `h ^= term(loc, old) ^ term(loc, new)`, where `term` is 0 for a default value. The hash is always current, so checking whether a re-run has converged with the previous run is one comparison at each checkpoint.
4. **Value hashes.** Values hash by content, not by address. Token lists carry a content hash computed once when they are built. Boxes are hashed bottom-up as they are built.

The remaining state is snapshotted by cloning at checkpoints, and its hashes are maintained incrementally:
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

## Slices

1. Tokenizer, expansion (with e-TeX and the pdfTeX expansion primitives), grouping and assignments, `\input`, `\read`, `\write`, `\message`, TFM loading for `\font`, and error and context printing. **Benchmark gate**: the l3fp loop, pgfmath and macro micro-programs, run against pdfTeX with journalling and hashing both on and off.
2. Boxes, glue and kerns, characters and ligatures/kerning from TFM. TikZ runs fully from here.
3. Line breaking and hyphenation (`\patterns`, `\hyphenation`).
4. The page builder, inserts, marks and output routines.
5. Math.
6. Alignments.
7. pdfTeX extensions and the PDF backend.
8. The trip and etrip tests.
