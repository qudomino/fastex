# Engine design

This page describes how fastex's engine (`crates/fastex-core`) can go back to an earlier point of a run, run on from there after an edit, and stop as soon as the rest of the old result is known to be right. It covers what spans several files or is easy to break.

The language that the engine implements is that of pdfTeX 1.40.27, as distributed with TeX Live 2025. Its sources are `pdftex.web` and the web2c change files of TeX Live's revision r74609. Newer sources differ, and where sources and program disagree, the installed program is right. Command codes and the names of primitives follow `pdftex.web`, so that the log and the output of `\meaning` and `\show` can be compared with pdfTeX's line by line.

## State and the undo journal

What a TeX program can assign to is held in numbered *locations*: the meanings of control sequences, registers, parameters, character code tables and font parameters. They lie in flat tables, as in pdfTeX. Every assignment goes through one routine in `state.rs`, which applies TeX's grouping rule and keeps a journal.

**The journal.** The first time a location is written after a checkpoint, its old value is appended to the journal. A checkpoint is then only a position in the journal, and restoring it means putting back the values recorded after that position. Its size depends on how many locations were changed, not on how often. An assignment that bypassed the routine would not be undone.

**The state hash.** Whether two runs are in the same state is decided by a hash. Each location contributes a hash of its value and grouping level, and the contributions are combined with XOR, so the order of the assignments does not matter. The hash is not updated during assignments. A checkpoint derives it from the previous checkpoint's hash and the journal entries in between.

**Values are hashed by content.** Token lists, macros and boxes carry a hash of what they contain, computed when they are made. They are immutable and shared, so copying a list of nodes does not copy the boxes in it. Changing a box, for example with `\wd`, replaces its outermost node.

Control sequences are numbered in the order in which the engine first meets them, and a number is never given out again. The hashes depend on these numbers, so they can be compared only within one engine, not between processes or with a cache on disk.

## Checkpoints

A checkpoint (`checkpoint.rs`) is taken between two commands, where nothing of the engine's state is on the Rust stack. Restoring it discards the run after it, and checkpoints taken there are refused from then on.

Not all state is in locations. Each field of `Engine` is treated in one of four ways:

- **Journalled**: the locations above.
- **Copied**: the input, condition and save stacks, the lists under construction, the current page, the scanner's variables and the state of the PDF backend. They are small where checkpoints are taken, or shared.
- **Truncated**: output that only ever grows, such as the log, the pages and the written files. The checkpoint holds its length.
- **Left alone**: constants, caches and buffers that are cleared before each use.

`Engine::checkpoint` takes the engine apart field by field, so a new field does not compile until it is dealt with there. If it can affect later output, it must also be put back in `restore` and added to `StateHashes`.

### Read positions after an edit

An edit replaces part of a file's text and gives a new version of it (`FileSystem::apply_edit`). The engine keeps the newest version and a short record of each edit, but no older versions. A read position names the version it was made in, and the records say where that place is now (`text.rs`). Read positions in checkpoints are moved to the newest version when they are restored. This works as long as every edit starts at or after the read position, which is the end of the last line TeX has loaded. Otherwise the restore is refused and changes nothing.

For comparisons, a read position is identified by the text that is left to read. A position after an edit is thus equal to the same position in the old text, although its line number and offset have changed.

### State excluded from the hash

The hash must cover everything that can affect later output, but anything more would keep equal states apart. It leaves out:

- output already produced, except for the printer's position in the line, which decides where the next line breaks
- variables that no command reads before setting them
- offsets in the DVI file
- source positions of the typeset material
- line numbers, which are hashed separately (see [Line numbers](#line-numbers))

Equal hashes do not guarantee the same future in two cases: `\pdfelapsedtime` reads the clock, and `\tracingassigns` shows whether two values are the same object in memory. For glue, this identity also decides a detail of protrusion and one of box displays.

### Reusing the engine between documents

The host keeps one engine per format, and has a second one only while a document [settles](language-server.md#builds-and-auxiliary-files) in a run from the start. Each new job restores a checkpoint from before the first job instead of loading the format again, which takes about 0.1 ms after a LaTeX document instead of 3 to 7 ms. The clock stays that of the first job on purpose. `\time` is part of the state, so with a fresh clock no state would equal one of the previous build once a minute had passed.

## Incremental runs

The first build of a document is recorded (`incremental.rs`). A recorded run consists of its output, the list of files it read, and *marks*. A mark is a paragraph end with a checkpoint, the hashes of the state and the length of every output. After an edit, the engine

1. restores the last mark before the edit,
2. runs on, comparing its state with the recorded one at each mark, and
3. stops where the two are equal, and appends the rest of the recorded output to its own.

The third step is called a *cut-off*. The host, `incremental.rs` in `fastex-view`, starts from the beginning whenever a re-run is not possible. It gets each page as soon as it is shipped (`DisplayOutput::on_page`), and the pages that a cut-off takes over when the run has ended. With `FASTEX_VERIFY_INCREMENTAL=1` it also builds each result from scratch and reports any difference.

PDF objects are the one part of the state that may differ at a cut-off. An edit that moves a link to another page changes the order in which pdfTeX numbers objects, and the table of objects keeps that order to the end of the document, although hardly anything looks at the old entries again. Each mark therefore holds the table, of which it shares the unchanged blocks with its neighbours, and a list of how the run used objects since the mark before: which entries it read or changed, and which objects it looked up by name. Two forms also differ if their content comes from different places in the source (see [Source spans](#source-spans)). The engine stops where only entries differ that the recorded run never used afterwards, and puts its own into the marks that it takes over. Commands that show an object's number, such as `\pdfpageref`, count as uses, and so do the messages about missing destinations at the end.

### Placement of marks

Marks are taken after a paragraph in outer vertical mode, when the next token comes from a file. LaTeX's `\par` leaves hooks behind to be expanded, which are often empty. The engine therefore first expands what is left after a paragraph, and pauses if that leads back to the file without a command (`get_x_token_unless_quiescent`). A mark costs 10 to 20 µs in plain TeX and up to 70 µs in LaTeX, about as much as typesetting a short paragraph. A run therefore marks only some paragraph ends, one in 1, 2, 4 and so on up to 32, to keep the cost within 3% of its time. The time is the processor time of the engine's thread, which other programs hardly change. In a re-run it is scaled up to what the re-run would take without [reusing segments](#reuse-of-unaffected-segments), because a later edit may have to run these paragraphs. Marks therefore do not move apart when a re-run is fast. In 470 pages of LaTeX text without headings, a run has about 850 marks, which take about 20 MB. `FASTEX_MARK_SPACING=2` fixes the number, here to one in 2, for tests that count work.

Which ones it marks depends only on that number and on a hash of how much text is left to read. A mark for one in 8, say, is also one for one in 4. Once a re-run is past the edit, it therefore meets marks of the recorded run even if the number has risen or fallen since.

### Starting point of a re-run

It starts from the latest mark before which no changed text was read. The list of files read decides this. If a changed file was open at the mark, the edit must lie at or after the read position. If it had been read to its end, the mark cannot be used. Files written by the previous build, such as the `.aux` file, count as changed like any other. A re-run after an interrupted one can also start from that one's marks, unless they come after the reading of a text that has changed again since.

If there is no such mark, as when the first build has just written the `.aux` file, the host runs the document from the start in another engine. That run can stop between any two commands of the command loop and go on later (`Engine::go_on_recording`), so it does not hold up edits.

### Conditions for stopping early

A re-run may stop at a mark if all of the following hold:

- The text left to read is equal and no edit replaced any of it, not even the rest of the line being read. The state is equal too, apart from line numbers and the values in the table of equivalents.
- The recorded run reads none of the locations whose values differ before it writes them again (see [Values that nothing reads](#values-that-nothing-reads)).
- The line numbers are equal, or the recorded run used none after this mark other than by printing one in a box warning, and each of these keeps its number of digits.
- The recorded run opened no changed file after this mark.
- If the recorded run read a file later that it had written itself, both runs have written the same to it so far.
- The two runs made their fonts in the same order, or the recorded run did not use that order after this mark (see [Stretched fonts](#stretched-fonts)).
- What the two runs hold for later pages comes from the same places in the source (see [Source spans](#source-spans)).
- In DVI mode, the size of the file, which TeX prints in the log, keeps its number of digits.

From there on the recorded run takes the steps that this run would take, so its rest is what this run would have produced. The recorded marks after this point are kept for the next edit, but their checkpoints are not, since they belong to a run that has been undone. While the preview has nothing else to do, `Engine::catch_up` runs on from the cut-off and gives these marks new checkpoints. If it finds that the state or the output differs from the record, the record is dropped. `FASTEX_CATCH_UP=0` leaves this step out, so that a test can count the work of an edit alone.

pdfTeX's encoding of a DVI page depends on where the page lies in its output buffer. Recorded runs encode each page on its own instead (`DviWriter::relocatable`), so that pages can be moved. The file means the same but can differ from pdfTeX's in size.

### Values that nothing reads

Many edits change a value for good, for example a counter or a macro, that nothing later depends on. To tell, the re-run keeps a list of the locations whose values differ from those of the recorded run, and the record says what each later part of that run read before writing it (see [Reuse of unaffected segments](#reuse-of-unaffected-segments)). A location that is written first no longer matters after that. A value saved for the end of an open group belongs to the save stack, which has to be equal, and a location that a group puts back at its end counts as read there.

The record of a long document is too large to search after every edit. `LastReaders` therefore holds for each location the last segment that reads it, which answers the question for most locations at once. Only for one that is read somewhere later does the re-run walk through the segments to its next use, and it remembers the answer for its later marks.

The state's hash leaves the table of equivalents out, so a location missing from the list would go unnoticed. With `Engine::checks_differences`, which the tests and `FASTEX_VERIFY_INCREMENTAL=1` set, every comparison also checks that the list explains the whole difference between the hashes of the two tables.

### Line numbers

An inserted line changes every later line number, although hardly any output depends on them. Line numbers are therefore hashed apart from the rest of the state, and the engine counts each use of one (`Engine::line_number_read`): `\inputlineno`, error messages and some traces. Everywhere else they are only copied or incremented. Two runs that differ only in line numbers take the same steps until one is used, which is why a cut-off is sound if the recorded run used none later.

Box warnings also name lines, and most documents have a few, so they do not count as uses. The engine records instead where in the log and on the terminal it prints such a number, which file's line it is, and which message of the provenance record repeats it (`PrintedLine`). A cut-off writes the new number over the old one in all three places. All edits lie before the mark, so the numbers of lines read after it move by as much as those being read at the mark. TeX breaks long lines of the log after a fixed number of characters, so the new number must have as many digits as the old one. Otherwise the re-run goes on.

LaTeX's `\begin` stores the line number in a macro, with `\edef`. Such a macro is marked, its text is hashed with the line numbers, and only using it counts as using one. A line number stored in any other way, as by `\count1=\inputlineno`, is an ordinary value. It keeps the states apart while it is stored.

### Reuse of unaffected segments

Some edits never lead back to a recorded state. If a page break moves, all later ones may move too, and a new section changes a counter for the rest of the document. For these edits, the re-run takes over those parts of the recorded run that the edit does not affect (`segments.rs`, `reuse.rs`).

**What a segment is.** A recorded run is cut into segments after paragraphs, at marks, where a page is shipped out and, once a file has begun or ended, before the next command read from a file. The packages of a preamble are thus apart from the commands between them, whichever file loads them. For each segment the engine records

- which locations it read before writing them, where a local assignment of the value that a location already has counts as a read, since e-TeX leaves it out,
- which locations the page builder read in the calls that the segment made. These are kept apart, since a run that takes the segment over calls the page builder itself,
- which values it left behind,
- what it passed to the page builder, what it printed, and which files it opened, wrote to and closed at once (`\immediate`),
- how many links, which destinations and which raw objects it made,
- what was left of the line being read of each open file, if it read on in that line, and
- a hash of its surroundings: the input, save and condition stacks, the list under construction and the scanner's state.

**When it is taken over.** The re-run keeps a list of the locations whose values differ from those of the recorded run. A segment is taken over if it starts at the same place in the text with the same surroundings, no edit touched the text it read, and it read no location on the list. That text begins within a line if the segment does. An edit that puts equal text there counts too, since what is typeset from it has other places in the source. Where an open file goes on does not matter to a segment that read nothing more of it, as long as the line being read has been read equally far. If it ended groups that began earlier, the boxes it put back must also come from the same places in the source, which the hash of the save stack does not say. The number of lines of the paragraph before it (`\prevgraf`) counts only for a segment that uses it before setting it, as the start of a paragraph does. This is sound because a run takes the recorded steps until it first reads a value that differs, and that read would be in the record.

Taking a segment over writes the values it left and gives its material to the page builder again, since the page may break elsewhere now. If the page builder would ship a page or report an error earlier than it did in the recorded run, it is put back as it was and the segment runs.

**What always runs again.** These are the output routine, the last segment, which ends with the run, and every segment that used state for which reads are not recorded, such as marks, page totals, the random number generator or the time at which a file was changed, or that read or asked about a file after writing it itself. A `\vsplit` that leaves marks or discarded items is among them, but any other one is on record. The engine notes this with `Uses::OUTSIDE`. If you add a way to read state that is not a location, note it there too, or segments will be taken over wrongly. For the same reason, do not keep a result computed from locations outside the table: a segment that uses it would read them without a record. The engine therefore works out the interword space of a font, for example, whenever it is needed.

**Questions about files.** A segment records which files it looked for and what it found, and what it asked of a file: whether it is there, how long it is, or its text. A run takes the segment over if every answer is still the same, so a segment that only asks whether a file exists does not depend on its text. It also records the file of each read that it made, repeated ones included, and a run that takes it over logs the same reads, because every checkpoint counts the reads before it. For a stream of `\read`, the segment also records the file and position at which it found the stream, if it read from it or asked whether it had ended, and those at which it left it.

**Files that begin or end.** A segment may leave open a file that it began to read, or end one that was open. The first depends on the text of the file, like any segment that reads one. The second is taken over if no edit touched what was left of the file, and if the `\input` that the run returns to is still at the corresponding place.

**Fonts.** A segment is taken over only if the run has loaded the same fonts, in the same order, as the recorded one had where the segment starts. A `\font` that asks for one of them therefore finds the same one. A segment that loads a font records it as it was loaded, and a run that takes the segment over loads it under the same number, if pdfTeX would have room for it.

**Links, destinations and raw objects.** A link or a `\pdfobj` takes the next object number of the PDF file when it is read, and a destination asks whether one of its name has been made. A segment that did nothing else with objects is taken over if its links and raw objects get the same numbers and all its destinations are still new. It may give an object that it has reserved its contents, and ask for the number of the last object if it has made that one. Every other use of objects makes it run again. The rest of what pdfTeX does for a link or destination, such as setting its place and nesting, it does when the page is shipped, which always runs again.

A segment that uses or stores the number of a line of a text that was open when it started also runs again if that text is now at another line than when it was recorded, be it through this edit or an earlier one. In LaTeX this is every segment with a `\begin` after an added line. The lines of a text that the segment begins itself do not depend on where it starts: the messages of a package keep their line numbers when a line is added before its `\usepackage`. Groups and conditionals that a segment leaves open keep the lines on which they began, so it also records in which file each of them did.

**Fonts that a line stretches.** A segment records which stretched fonts it asked for. A run that takes it over makes those that it does not have yet.

**The same macro.** A document can find out whether two names have the very same macro, not only an equal one: assigning one to the other then changes nothing, and the record for the language server has no entry for it. Each macro therefore has an identity, and one made in a re-run takes that of the recorded macro it stands for. The identities of token lists and glue are not followed. Only traces of assignments show them, and a re-run that prints such a trace after taking a segment over is given up.

**Cost.** In generated documents of 109 and 133 pages, recording adds 5% (plain TeX) and 10% (LaTeX) to a run's instructions. An edit that adds lines and moves a page break, or adds a numbered item, costs 0.46 to 0.63 of what it costs without segments.

### Stretched fonts

With font expansion (`\pdfadjustspacing`), pdfTeX makes a new font whenever a line needs an amount of stretch that no line before it did, and numbers it after the fonts it has. An edit that breaks a paragraph into other lines would therefore give other numbers to all fonts made later, although the pages show the same.

In fastex a stretched font is an entry of a cache that lasts as long as the engine (`stretched.rs`). It is found by what it is made from, which is the font, the amount and what it copies from the font, and its number lies above all of pdfTeX's. Neither the number nor whether the run has made the font counts as a part of the state. The run keeps apart in which order it has made its fonts, because a few things show it:

- pdfTeX's number of a font, in the DVI file and as the result of `\pdffontname`,
- `\fontdimen`, which can add parameters only to the font made last,
- a warning that pdfTeX prints when `\pdfmovechars` is set and a font is drawn for the first time.

The engine counts these uses like those of line numbers, and segments with one always run again. pdfTeX's limits on the number of fonts and their size also depend on what the run has made. A run stops early or takes a segment over only if it stays within them.

Whether a stretched font exists already can matter in two other cases. It copies `\hyphenchar` and `\skewchar` when it is made, so a later change of these reaches only fonts made after it. And if two fonts have the same name and size, pdfTeX finds the stretched fonts of the one for the other, and passes the character codes of the one on to them. The engine then keeps pdfTeX's list of stretched fonts for these fonts, as ordinary values of the state (`FontExpansionField::Listed`). It does the same for fonts that are expanded without `autoexpand`, whose stretched forms are read from files.

## Source spans

The preview relates pages to the source through a number on each displayed item, its *span*. A span stands for a file, a line and a column in a table that the engine fills as it typesets (`spans.rs`).

- **Text read directly from a file** has the position of its first character. A word is one span.
- **Text made by a macro** has the position of the outermost call, the *call site*. Everything a macro typesets therefore leads to the place where the user called it, also after the macro has looked at the token behind its call.
- **Some material has no span**, such as fraction bars, radical signs and the mark for an overfull box.

Positions are tracked for each level of the input stack, not for each token, which keeps the cost at one comparison per word and per character on a page. A file opened by a macro has call sites of its own, and when it ends, the call site of that macro is put back.

Spans are part of no hash, so an edit that only moves text does not keep states apart. A re-run keeps the whole table, since pages taken from the recorded run refer to it, and moves the positions through the edit. Its spans may be numbered differently from those of a run from scratch, but they stand for the same positions. Equal states can therefore hold material from different places, for example after an edit that only breaks lines elsewhere, or that chooses the other branch of a conditional with the same text in both. A mark keeps what the state holds for later pages (`held.rs`): the current page and what waits for it, boxes, and the call sites. Forms are compared with the PDF objects. Before a re-run stops, it compares where this material comes from with where the recorded run's does. If the places differ, it runs on until the material has been shipped or replaced.

A position is either the beginning of a character or, for a call site, the end of what was read of the call. The table keeps the two apart, because text inserted exactly there moves the character but not the call site.

Equal positions of the same kind share an entry, so text that is read again, as after every cut-off, adds nothing to the table. When edits have nevertheless made the table more than 16 times its first size, the host builds from the start.

## Provenance record

The language server answers from a record that the engine keeps of the run (`provenance.rs`). [The language server's page](language-server.md) says how it is used. The record is off unless the host sets `Engine::prov.enabled`.

**Entries.** The record is a list of what the run did, in order: meanings assigned and restored, changes of category codes, lines loaded, macros called from a file, names built with `\csname`, files opened, read and written, messages, formulas, the classes of the atoms and the wide spaces that commands make in them, arguments, paragraphs, where their first material comes from and forced line breaks in them, the ends of the rows of alignments, counters, groups, PDF outline entries, destinations in the PDF, what was added to vertical lists, and changes of `\endlinechar`. The type `Event` in `fastex-record` documents each kind.

**Positions.** An entry can have two kinds of position. Its *site* is where the command that caused it stands: the read position if the command came directly from a file, and otherwise the call site. Its *read position* is how far TeX had read in the innermost file.

**Storage.** A run makes millions of entries, and most of them repeat something. Each meaning, category code table and text is therefore stored once and referred to by number. The entries are packed into blocks of at most 256, at 5 to 8 bytes each. The engine, the recorded run and the language server share these blocks instead of copying them.

**Incremental runs.** The record is output like the log: a checkpoint holds its length, and a cut-off appends the recorded entries with their positions moved through the edit. The result equals the record of a run from scratch, which the tests check with random edits. The one exception is the text of a macro that holds a line number, which can be out of date after a cut-off.

## Trials

The language server can ask what a command does if the document's own calls do not show it. The engine then runs the command on a dummy argument at an earlier place of the last run, keeps the record of it and discards everything else (`trial.rs`). [The language server's page](language-server.md#commands-the-document-has-not-used) says what is learnt from the record.

**Visits.** `Engine::visit` goes to a checkpoint and comes back. Unlike a restore, it does not abandon the later checkpoints. It undoes the journal back to the checkpoint and afterwards puts the values back, so its cost grows with the number of journal entries in between. All output produced so far is set aside during a visit. So is the record of the open [segment](#reuse-of-unaffected-segments), so that nothing the visit reads or writes counts as part of the run.

**Places to visit.** Marks alone are not enough, since no paragraph ends in a preamble. A recorded run with a provenance record therefore takes extra checkpoints: one after each file that the root document reads in the preamble, and later one after a paragraph whenever the journal has grown by 50,000 entries. Each lies at the start of a segment. A re-run that takes over a segment before such a checkpoint takes the checkpoint again. Re-runs do not start from them.

**Limits.** A trial (`Engine::run_trial`) runs on the engine's thread while that has nothing else to do.

- A build or an export that is asked for ends it at once, but still waits for the engine to come back. Going to a distant place and back took up to 26 ms in a book of 301 pages, and up to 52 ms in one of 302 pages with 300 drawings.
- It also ends after 200,000 macro calls and commands, after 50 ms, or when the arguments and the macro being called hold more than 500,000 tokens.
- It writes to memory only and opens no file. The record of the trial has the control sequences outside braces in the text of each `\write`, also of one that waits for its page to be shipped out. Files are looked up as usual, but read as if they were empty. A font that is not loaded yet is replaced by the current one.
- Errors are skipped as in `\nonstopmode`, and `\shipout` drops the page.

**Where to try a command.** The command must have the meaning asked about at the place. The engine finds this out without going there: the meaning at a checkpoint is the one that the first later change of it in the journal replaced, or the present one if there was no such change. A meaning at a checkpoint never changes, so it is kept as long as the checkpoint is. A command whose meaning is at none of the places is not tried.

**When a result still holds.** A trial starts on an empty page, without errors and as if no page had fixed the magnification, so that it does not depend on how far the pages have come. The marks and the other places to visit lie at different points after a paragraph, which makes no difference to a trial either. Its record says what else it depended on:

- the locations it read before writing them, with the hashes of their values. For a font, these are all locations of the font.
- a hash of the surroundings, which are those of a segment without the input stack, and of which files are open
- the files it looked for, and what was found

At any place where all this is the same, a trial would do the same, so an earlier result is used there. This also holds for a trial that was cut short by a limit. An interrupted trial has no result. The check needs a visit to the place, in which all known results are checked together. The export of a build does this for every result the language server was given for an earlier one.

A trial that used state for which reads are not recorded (see [What always runs again](#reuse-of-unaffected-segments)) holds only at the checkpoint where it was run. An error, a new font and most commands that write to the PDF file count as such. So does the text of a file, which a trial reads as empty. Opening and closing files does not, since the record of a trial has it (`Engine::uses_files`).

## Known differences from pdfTeX

pdfTeX's output depends on its memory layout, or on memory it never initialised, in a few places. fastex differs there:

- `\tracingstats` above 1 prints memory usage at each `\shipout`. fastex prints the line with zeros, since matching the numbers would mean imitating pdfTeX's allocator.
- A file that is still being written, such as the log, reads as empty. In pdfTeX it reads as the blocks that the C library has passed on by then, usually whole multiples of 4096 bytes, so a file shorter than that also reads as empty.
- pdfTeX never sets the checksum in the DVI file of a font made by `autoexpand` or `\pdfcopyfont`, and writes what happens to be in memory. fastex writes zeros.
- With font expansion, pdfTeX leaves the glue of a line uninitialised if the line's expansion ratio rounds to zero. fastex sets no glue.
- With font expansion and protrusion, pdfTeX reads the word of memory after a ligature node if the ligature stands at either end of a line and its font has the internal number 6. fastex treats such a font as any other.
- `\pdfappendkern` and `\pdfprependkern` insert a kern before an empty discretionary at the end of the list. pdfTeX does so only if the discretionary follows the node it calls `prev_tail`. fastex has no such pointer and tests only for the discretionary.

## Rules for native accelerators

A native accelerator would run a library macro, such as one of pgf's arithmetic operations, as Rust code instead of expanding it. There are none yet. These are the rules for adding one:

- **It is a last resort.** Faster primitives and more reuse come first, since they help every document and cannot drift away from the real macros.
- **A profile must show that the macro matters.** Begin with the most primitive operations: for pgf these are arithmetic and trigonometry, not its parser, keys, paths or nodes.
- **It must do exactly what the macro does**, including the macros it defines, the registers it changes and its rounding. Tests compare it with the real macro.
- **It must be guarded.** It runs only while everything the real macro depends on is unchanged, and otherwise the real macro runs.
- **Never force a package or driver choice** to make something work. Implement the primitives that the package normally uses.

The guard has to cover the definition of the macro, the meaning of every control sequence it can reach, and the state that its expansion reads or that changes what can be observed: `\globaldefs`, the tracing parameters, category codes if it tokenises anything, and registers it reads before writing them.

Checking all this at every call would cost too much. Instead, a write to any of these meanings clears a flag, and a call checks only the flag and a few parameters. When the flag is clear, the meanings are compared with the expected ones token by token, not by hash, so that a collision cannot approve a wrong definition.
