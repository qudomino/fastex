# fastex's language server

`fastex lsp` answers every language request from the run that builds the preview. TeX's syntax and meaning are defined only by running it: catcodes change, `\makeatletter` turns `@` into a letter, `\let` and `\csname` make names no text declares, and packages define environments and labels through macros. The engine runs the document anyway, so it records what it did, and the server takes its answers from that record. Static language servers such as texlab instead parse the source as if its syntax were fixed and look commands up in a table of package commands they ship with.

The record is the engine's `Provenance` (`docs/core-design.md`, "Provenance"). This document says how each language feature is derived from it. Nothing in it names a LaTeX or package command; LaTeX names appear only as examples.

## Layers

- **The record**, made by the engine while it builds the preview, with the same checkpoints, restores and cut-offs as the pages, so that an incremental build's record equals a build from scratch's.
- **The analysis** (`fastex_lsp::analysis::Analysis`): the record, whose entries it shares with the engine, with names, meanings and files spelt out, made on the engine thread after the build's pages have reached the preview, and indexed (`Index`) on a thread of its own. The text of a meaning is made once, after the first build that met it, so whether a space follows a single-character control sequence in it depends on the catcodes in force where that build stopped.
- **The syntactic layer** (`syntax`, `source`): TeX's tokeniser, run on the editor's current text under the catcode tables the record says were in force, with each line that is still as the build read it mapped to that line, wherever it has moved to, and the others placed after the nearest such line before them.

Requests are answered from the last build that finished, also while the next one runs. When a run stops at an error before the document's end, as it does after an unclosed brace, the last one that reached it goes on answering, and the new one gives only its diagnostics. Edits made since the build that answers are accounted for by the line map of the syntactic layer.

## How each feature is derived

**Positions.** Every entry of the record has a site: the file position of the command that caused it, or the call site of the expansion that did. A source position maps to a *run time*: the entry index at which the engine had loaded that line and read up to that column (`Index::time_at`). What was in force at a position is what was in force at that time. For a line typed since the build it is the time at which the calls on the lines before it were done, which can be after the engine loaded the line following them: a call that looks for an optional argument reads that line's first token before it does its work, as `\usepackage` does. A line that the run copied to a file and read back from there, as environments do that allow verbatim text inside, was executed where it was read back, and takes the state from there.

**Meanings at a position.** TeX's grouping rule replayed over the record: every assignment to a meaning with its level, every restore or retention at a group's end, exactly as `eq_define` and `unsave` did them, give for each control sequence the assignment in force at each time. The index keeps only the assignments that some position can observe: one replaced before the run time of the next position in any file, as most are inside a macro's groups, is left out (`observed_times`, `timelines`). The format's meanings are those in force at the start; the format's own run is recorded once, so their sites are known too.

**Tokenising the source.** A line is tokenised as TeX would, under the catcode table in force where the engine read it, split at every change part-way through the line (each change is recorded at the read position where it took effect: the first character tokenised under it). Text the engine never read takes the table in force at the end of the nearest line it did read.

| feature | derived from |
|---|---|
| Diagnostics | TeX's errors (with their help text), box warnings and the messages written to the terminal with `\message` or `\write` that call themselves warnings, each at its site in a document file, or at the deepest document file position on the input stack when it arose in a library file, which is then given as related information. Errors are errors, overfull boxes and terminal warnings are warnings, underfull boxes information; other terminal messages and log-only writes are not reported. A position in a file the build wrote (such as the `.aux`) is replaced by the site of the `\write` that wrote that line. Constructs fastex does not implement are errors. What BibTeX and biber say is reported as ["Bibliographies"](#bibliographies) describes. |
| Go to definition, control sequence | The site of the assignment in force at the cursor, at the name's token: read just before the site (`\def\name`), or the first token of the call the assignment was made in, or of that call's first brace group (`\newcommand{\name}`). |
| Go to definition, argument | The names the calls around the cursor's brace group built with `\csname` or `\ifcsname` from its text, and their assignments. One location is given, the first of these that exists: when an assignment was read from a file the build wrote, the argument of the call whose `\write` wrote that line (`\ref{x}` finds `\r@x`, assigned while reading the `.aux`, whose line `\label{x}` wrote); a key of a `.bib` file with that text; the place in the document's own source where a name was assigned; the file the call opened; a site in a library file. In a comma-separated list, the item at the cursor counts as the argument. An argument typed since the build is looked up by the pattern of its command's names, as for completion. |
| Hover | The meaning in force as `\meaning` gives it, where it was assigned, and what the call typeset: the characters on the pages whose source span lies in the call and its arguments. For a brace group argument, the meanings of the names built from it (a reference's number among them) and what its call typeset. Inside a formula (between recorded math-mode entry and exit), an SVG of the page region its material covers, for clients that say they render Markdown. On a `.bib` key, the entry's fields. |
| Completion of control sequences | Every name with a meaning other than undefined at the cursor's run time. Names longer than one character appear only where all their characters are letters under the catcodes at the cursor. Names TeX accepts only in math mode are sorted last outside it, and the others last inside it (by the last recorded entry or exit before the cursor): math characters, `\mathchardef` tokens, math-only primitives, and macros whose every call from the source began in math mode. A macro whose parameters are all undelimited inserts one `{}` per parameter, for clients that take snippets. |
| Completion of arguments | The brace group at the cursor, closed or still being typed, and the command before it (skipping other brace groups and bracketed runs of other characters). The record says which names calls built from which arguments, as `prefix + argument + suffix`, attributing each `\csname` lookup to the last macro read from a document file before it. The candidates are generated by the command's own pattern that was defined most often (`r@` + label for `\ref`); a command whose calls built none takes the pattern a trial of it built (see ["Trying commands out"](#trying-commands-out)) or, when no trial of it could be run to its end, the pattern its definition builds with `\csname` around a parameter, following the control sequences it names up to six levels down, and preferring a pattern by which the document defined names. Every other pattern that calls built, always defined, from all of the same arguments then filters the candidates, unless it would leave only the arguments already seen: `\end`'s `end` + name turns `\begin`'s candidates into the environments. When the names seen (or, with none seen, any candidate) were assigned only in the document's files, so must the candidates' be; when they were assigned by reading lines the build wrote, likewise. Names with an `@` that a library assigned are left out unless `@` is a letter at the cursor. Arguments of commands typed since the build are offered too, when the calls of such a command wrote the lines that define names of the pattern: a new `\label`. A command that begins what another ends with the same argument, by the recorded groups, inserts the ending as well (`\end{proof}`), unless the text already has it. Keys of `.bib` files when an argument seen was one, or for a command not called yet, when a called one whose definition names mostly the same control sequences was given one (`\textcite` beside `\parencite`), with the entry's authors, title and year, which the client also searches. Files of the document's directory with the extension of the files the command's calls opened and, where those lay in TeX's library, the files there with that extension: packages and classes. In a comma-separated list only the item at the cursor is replaced. |
| Signature help | The parameter text of the macro in force, with the brace group the cursor is in as the active parameter. |
| Semantic tokens | The real tokenisation, each control sequence typed by its meaning at the start of its line: macro, primitive, register, character code, font, or undefined; comments, math shifts and parameter characters by catcode. |
| References and highlights | Every token of the control sequence in the document's files under the real catcodes, and every call that built the name from text where the name is not written as a token. For an argument, every call whose lookup built one of its names, at the brace group holding the same text, and the call that wrote the line assigning it, which counts as the declaration. That call need not build the name itself: a name assigned by reading a written line belongs to the argument the line was written with, so a `\label` finds its references as they find it. |
| Rename | Control sequences whose first assignment is written in the document's own files: every token of them. Refused for a name some call built with `\csname` from text that does not contain the name, since such a rename cannot be done safely, for one whose defining call built and defined another name the document uses (`\newif\iffoo`, which makes `\footrue`), and for a new name that is already defined. For an argument: every brace group the references above find, only in source files, never in files the build wrote. Refused when a name was also built from other text, or when its definition is not written in the source. |
| Document symbols and outline | The outline `\pdfoutline` declares, when the document has one, nested by its counts, each entry at the call that wrote it to the file it was read from (`hyperref` reads it from the `.out` file). Otherwise the document's numbered structure: global count steps at document sites outside the output routine, of *numbering registers* (each step adds one, at most once per site, and otherwise they are only reset to zero or below) that take part in resetting one another, at the shallowest group level such steps occur. A register reset to zero by another's step nests under it; an entry is numbered by the values along its nesting and named by the last brace group of its call (`2.3 Results`). The other calls of the commands that make headings are entries without a number (see ["Trying commands out"](#trying-commands-out)). Then groups opened and closed in one file over several lines, named by their opening command (`\begin{proof}`): those of commands that another ends with the same argument, or all in a document without such. And the control sequences the document's files assign. Each symbol is a child of the smallest one that holds it. |
| Workspace symbols | The document symbols of every document file and `.bib` file. |
| Folding | Those groups, the outline entries, runs of comment lines, and `.bib` entries. |
| Document links | Files the engine opened at document sites whose name appears in the call, to the file it actually found. |
| Inlay hints | Steps of numbering registers at document sites, named by the control sequence `\countdef`'d to the register, with the page the step's call was typeset on. |

## Trying commands out

The record shows what the document's calls did. Where they leave open what a command does, because there are none yet or because they built, opened and wrote nothing, the engine tries it out: it goes back to a place in the last run where the command has the meaning in question, runs it there on a dummy argument (`\cite{qzxdummy}`), and discards everything but the record (`docs/core-design.md`, "Trials"). The record of a trial is read by the same rules as that of the document's calls:

| the trial | the argument is |
|---|---|
| built a name from the argument and did not define it | such a name: `\ref` built `r@` + argument. If there are several patterns, the first by which the document defined names counts, or else the first by which anything did |
| looked for files by the argument | a file with one of the extensions it looked for. A name without an extension stands for a `.tex` file, unless names with one were looked for too. Files of TeX's library are offered as well, except images and files with the root document's own extension |
| wrote it on a line that tells BibTeX or biber to cite an entry | a key of a `.bib` file |
| wrote it on a line that names a database | a `.bib` file |
| stepped a counter once and set others to zero with it | the title of a heading |

The first three are used only for the first brace group of a call. A command that reads on past its argument is tried with two and three groups.

**Headings.** What a command does belongs to the command, so if one call or a trial of it makes a heading, every call of it with an argument is one, at the depth of the command. This is how `\section*` comes to be in the outline: it is a call of `\section`, whose trial steps the section counter. It has no number, as that call steps none, and its title is its first brace group. In a document that declares a PDF outline, a command also counts when an entry's title is the first argument of its call. It does not count if a call of it stepped its counter and made no entry, as `\frame` in beamer. A call whose title an entry repeats within three lines, such as one made with `\addcontentsline`, is not listed twice. The command behind `\begin{…}`, as `\thebibliography`, is part of the environment and makes no heading of its own.

**Where.** The place must give the command the meaning it has at the cursor. The last paragraph end outside all groups is looked at first, then the first one, the places in the preamble from the last one back, and a few paragraph ends in between. `\usepackage` has its meaning only in the preamble.

**When.** Trials run on the engine's thread while it has nothing else to do. A build or an export that is asked for ends a running trial at once, and the trial is repeated later. A completion waits up to 40 ms for the trial it needs; if the engine is busy for longer, the next one has the result. After each build the commands to which the document gives arguments are tried too, for the outline. Results are kept with the meanings of all macros the trial called, so a command is tried again when it or a macro it uses is redefined.

## When a document is built

Every edit is built once the buffers have been quiet for the debounce interval, and an edit supersedes a build that is still running. A LaTeX document also reads files that its previous build wrote, such as the `.aux` and `.toc` files with its references and its table of contents. fastex keeps these files in memory, and builds the document again without an edit until they settle (`crates/fastex-view/src/settling.rs`, `carried.rs`).

- **When another build follows.** After a build, each file it wrote is compared with what the build read under that name. If they differ, or if the build looked for the file before it wrote it and found none, the next build would read something else, so it is started at once. Files that no build looks for do not count, and neither names nor packages play a part. A document opened with up-to-date files on disk is thus built once, and so is an edit that moves no reference.
- **What an edit does meanwhile.** It supersedes such a build as it does any other.
- **What is not repeated.** A build that an error ended before the document's end.
- **A limit.** After eight builds without an edit the document is taken never to settle, as when it counts its own runs in a file. The editor's log says so once. From then on each edit is followed by at most one more build, until the document settles after all; a new bibliography is still shown.
- **Which files are kept.** Every file a build wrote, also when a later build does not write it again, as on disk: the labels of a chapter that `\includeonly` leaves out stay known. The exception is a file that a build writes only where it does not find it, as LaTeX's `filecontents` environment does. It is not given to the next build, so that every build writes it from the source as it is now.
- **What the language features see.** The last of these builds. The ones before it publish no diagnostics, so no warning about an undefined reference appears that the next build removes. While a document is opened, the features become available after that last build.

With `--engine texlive` a document is built only after an edit.

## The preview in a browser

An editor that shows the preview in a browser window keeps the two together through the server, with or without the language features:

- The request `fastex/preview` answers with the preview's address, as `{"url": …}`.
- The notification `fastex/reveal` names the position the preview is to show, as `{"textDocument": {"uri": …}, "position": …}`. Every connected browser scrolls to it, and so does one that connects later. It is shown again after the next build, and after each later one until the pages hold the text the position points into. With `null` parameters the server forgets the position.
- A click in the browser sends the editor `window/showDocument` with the source position, if the editor's `window.showDocument.support` capability is true.

An editor that shows the preview in a webview of its own, as the VS Code extension does, exchanges these positions with the page directly.

## A PDF on request

fastex cannot write PDFs itself yet, so it runs TeX Live's `pdflatex`, or `pdftex` for plain TeX, when a PDF is asked for. Saving a file never makes one, and latexmk is not used.

The request `fastex/pdf` takes `{"textDocument": {"uri": …}}`, naming a file of the document, or `null` for the document being previewed. It works with or without the language features. When the PDF is made, the server answers `{"path": "/…/out/main.pdf", "runs": 1}`; if TeX reported errors but still made a PDF, `"errors"` lists the first ten, as `/…/main.tex:3: Undefined control sequence.` where TeX gives a file and a line. If there is no PDF, the request fails with a message that holds those errors on lines of their own. Other requests and the preview's builds go on in the meantime. Requests for a document whose PDF is being made share the result of that run, and the `shutdown` request stops it.

`fastex pdf FILE` does the same without a server. It prints the PDF's path to standard output and TeX's errors to standard error, and takes `--main`, `--format` and `--output-directory`.

How the PDF is made (`crates/fastex-view/src/pdf.rs`):

- TeX reads the files on disk, not the editor's buffers, so an editor saves them first. The root document, the format and the output directory are chosen as for the preview.
- TeX writes into a private temporary directory. It is first filled with the files fastex's engine keeps for its next build of the document, such as `.aux` and `.toc` files, and with the `.bbl` made for the preview or, without one, that in the project's output directory. On the command line there is no such build, so TeX usually runs two or three times.
- After each run, the bibliography is made from the files on disk if they differ from those the `.bbl` was made from, as when a buffer was not saved. The first errors of BibTeX and biber are listed in `errors` too.
- After each run, the files TeX wrote are compared with those it started from. If any differ, TeX runs again, at most five times in all. If they still differ then, the PDF is kept and `errors` says that the document does not settle.
- pdfTeX does not create directories. When a run ends because a file such as `chapters/one.aux` has no directory to go to, the directory is made and the run repeated. Such an incomplete run is not counted.
- The PDF and its SyncTeX file replace the old ones in the output directory, or beside the root document if none is set. If no PDF is made, the old one stays.
- `-shell-escape` is never passed, so the commands a document may run are those TeX Live's configuration allows. One of them, the conversion of EPS figures, writes the converted figure beside the original.

## Bibliographies

fastex makes the bibliography itself while the user types (`crates/fastex-view/src/bibliography.rs`).

- **What is wanted.** After a build, the files the engine wrote decide. `\bibdata`, `\bibstyle` and `\citation` lines in an `.aux` file, or in those it inputs, call for BibTeX; a `.bcf` file calls for biber. Each `.aux` file with `\bibdata` that no other one inputs gets a `.bbl` of its own. Package names play no part.
- **When it is made.** The inputs are, for BibTeX, those lines in order, the `.bst` file and the `.bib` files; for biber, the `.bcf` file, the data files it names and the project's `biber.conf`. A run starts when they differ from the inputs of the last run. It has a thread of its own, so builds do not wait for it, and a newer build whose inputs differ stops it.
- **Where files are found.** Styles and databases are looked up as `bibtex` does, with `BSTINPUTS` and `BIBINPUTS`; the editor's buffers come first.
- **BibTeX** is fastex's own (`fastex-bib`), run in process. **biber** is the installed program, run in a private directory on copies of its inputs, one run at a time. As it takes a second or more, it starts only after its inputs have stayed the same for half a second.
- **What happens then.** If the `.bbl` differs from the one the last build read, the document is built again with it, in place of a build that was started without an edit and is still running, and then until it settles (["When a document is built"](#when-a-document-is-built)).
- **Where the `.bbl` is.** In memory only. It takes precedence over one in the output directory or beside the document, which is read until the first one is made. An open buffer of that `.bbl` is ignored as well.
- **Errors.** After a run with errors the last good bibliography stays; where there is none, not even on disk, the result of the failed run is used. The logs of BibTeX and biber follow TeX's at `/log`, and the language features publish their messages as diagnostics (below).

`fastex render`, `fastex compare` and `fastex pdf` make bibliographies in the same way from the files on disk. The preview with `--engine texlive` does not: it reads a `.bbl` that is there.

### Diagnostics

With the language features on, the messages of the last run (`Analysis::bibliographies`) are published as diagnostics, errors as errors and warnings as warnings, with the source `bibtex` or `biber` (`crates/fastex-lsp/src/bibliography.rs`).

- **In a `.bib` file** a message is on the key of the entry it names. It is on the name of a field instead if it quotes the name or the whole value of exactly one field of the entry, or, when it quotes nothing but the key, if exactly one field name is among its words. A message that names no entry belongs to the one at its line, or marks the line if there is none. Only the databases the document names are considered, and only those open in the editor get diagnostics.
- **After an edit** the entry is found again by its key in the text as it is now, and among entries with the same key by its rank; a line outside entries is found by the line map. If that text is gone, so is the diagnostic. This bridges the time until the next run, whose messages replace these.
- **Syntax errors.** Each entry has at most one, on its key, and everything else said about that entry is left out. An entry that is never closed is noticed only where the next one begins or at the end of the file; the small reader of `fastex-bib` tells which it is. The entries behind it, which BibTeX did not reach, are not reported as missing.
- **A repeated key** is marked at each later entry, with the first as related information, over all databases of a bibliography in the order they are read. BibTeX is silent about a repeated key that is not cited; fastex then gives a warning of its own, with the source `fastex`.
- **A key without an entry** is a warning at the key wherever it is cited. What the document wrote for the program names the keys, a `\citation` line in an `.aux` file or a `citekey` element in a `.bcf` file, and the record says which call wrote each line. The key is looked for between the commas of the brace groups that the call had read; when it is not there, because a macro supplied it, the command is marked. The document's own message about that key at that place is then left out.
- **Other messages**, about the style, an `.aux` file or a missing file, are at the call that wrote the line they name. The rest, such as an error in carrying out the style, are at the command that names the databases, which is the call that wrote the `\bibdata` line or, for biber, the first that built a control sequence name ending in the file's name.
- **What has no such place** is only in the log: a missing key that only the `.bbl` or a cross-reference names, a message about an entry that cannot be found, and any about a database the document wrote itself or that is not open.

### Limits

Data files that a `.bcf` file names by a pattern (`glob=true`) are read by biber from disk, without unsaved buffers, and a change to them alone starts no run. Their messages have no diagnostics. A `.bib` or `.bst` file changed on disk by another program is noticed at the next build.

## Sharing the editor with texlab

The language features are on by default; the setting `fastex.languageFeatures` (`languageFeatures` in the initialization options) turns them off, leaving only document synchronisation for the preview. With texlab also active, every hover, completion and diagnostic appears twice, so texlab should be disabled for workspaces that use fastex; the VS Code extension says so once when it finds texlab installed.

## Checking it on other documents

`tools/lsp-sweep.py` opens the documents of the LaTeX sweep's corpus, some with several files, and some long manuals. `fuzz` sends every request at seeded positions, before the first build, after it, during builds and after edits that break the document, and checks each answer: no error or crash, ranges inside the document, edits that do not overlap, a time limit, and that a rename leaves the document building and can be undone. `compare` asks fastex and texlab the questions whose answer the source decides, and counts the diagnostics of each. `latency` times every request on the long documents, idle and during builds. `answers` puts the same questions to two builds of fastex, before and after the same edits, and prints every answer that differs, with the most memory each server took; half of the documents have an output directory. `tools/lsp-compare.py` prints both servers' answers on one document.

## Limits

- The features need fastex's engine. With `--engine texlive` the server synchronises documents for the preview only.
- A document that fastex has never run to the end has a record up to where it stopped. What the text after that defines is unknown, and before the first build finishes nothing is known.
- A trial shows only what a command does at once with its first argument. biblatex's `\addbibresource` writes the name of the database at `\begin{document}`, and `\bibliographystyle` names a file that TeX does not look for, so the first call of either offers nothing. `\caption` outside a float and `\item` outside a list only raise errors.
- A heading command that neither steps a counter nor is listed in a PDF outline is not recognised, such as `\paragraph` in the standard classes or KOMA-Script's `\addsec`.
- The record grows with everything the run does, with its index at about 20 to 60 MB for each second TeX runs. Most documents need 0.2 to 0.5 GB in all, but one that draws for minutes, such as the `circuitikz` or the `glossaries` manual, needs 5 to 7 GB, and the `datatool` manual 10 GB, of which the engine needs 3.5 GB without the record. `languageFeatures` turns the record off.
- For the language features, `.bib` files are read by a small reader of their own (entries, keys and fields), not by BibTeX.
- Formatting is out of scope.
