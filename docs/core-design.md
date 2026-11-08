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
