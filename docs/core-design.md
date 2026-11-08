# fastex core design

The specification is `pdftex.web` from TeX Live (pdfTeX 1.40, with e-TeX merged in), checked against `tex.web`. Command codes, primitive names and the meanings they print follow `pdftex.web` exactly, so that the output of `\meaning`, `\show` and the log can be compared with pdfTeX's line by line.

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
