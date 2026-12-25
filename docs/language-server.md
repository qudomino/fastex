# Language server

`fastex lsp` answers an editor's questions from what TeX did when it built the preview. A TeX document has no fixed syntax that a parser could rely on: category codes change while it runs, `\csname` makes names that no text declares, and packages define environments and labels through macros. Servers such as texlab parse the source all the same and look commands up in a table. fastex runs the document anyway, so its engine keeps a record of the run, and the server derives its answers from that. It has no list of LaTeX or package commands. Those named below are examples.

## Architecture

An answer draws on three layers: the record, the index and the text layer.

```mermaid
flowchart TD
    editor[Editor] -->|unsaved text| engine[Engine]
    engine -->|pages| preview[Preview]
    engine --> record[Record]
    record --> index[Index]
    index -->|text and category codes<br>of the build| text[Text layer]
    editor -->|current text| text
    index --> answer[Answer]
    text --> answer
```

1. **The record** says what happened during the build: which meaning was assigned where, which macros were called, which names were built, which files were read and written, and so on. [The engine design](core-design.md#provenance-record) describes it. After an incremental build it equals the record of a build from scratch.
2. **The index** (`analysis.rs` in `fastex-lsp`) makes the record searchable. It is built on a thread of its own, after the pages have reached the preview. If builds are faster than that, the records that a newer one has made out of date are left out.
3. **The text layer** (`source.rs`, `syntax.rs`) matches the lines that have not changed since the build, wherever they have moved to, and places each changed line after the nearest unchanged one before it.

Requests are answered from the last finished build, also while the next one runs. A build that stops at an error before the end of the document, for example at an unclosed brace, supplies only its diagnostics. The last build that reached the end goes on answering everything else.

Requests and edits are taken in the order in which the editor sent them, so each request is answered from the text it was sent for. The server reads ahead only to learn of cancellations (`requests.rs`). A request that the editor has cancelled before its turn is not worked out, so in fast typing the answers for outdated texts do not hold up the edits after them.

### Finding a macro's meaning at the cursor

Every entry of the record has a number, its *run time*. The server translates a position in the source into the run time at which TeX had read the text up to there. Replaying TeX's grouping rules over the recorded assignments then gives the meaning each control sequence had at that point.

Two cases are easy to get wrong:

- For a line typed since the build, the server takes the time at which the calls on the lines before it were finished. This can be later than the time at which TeX read the following line, because a command that looks for an optional argument, such as `\usepackage`, reads ahead before it does its work.
- Some environments copy their body to a file and read it back. Such a line takes its state from the moment when the copy was read.

The index drops every assignment that no source position can observe. Most of those made inside a macro's groups are of this kind.

### Tokenising edited lines

The text layer tokenises each line as TeX would, with the category codes in force where the engine read it, including changes part-way through the line. Text that TeX has not read takes the category codes in force after the nearest line before it that TeX did read.

A line keeps its tokens from one edit or build to the next as long as its text and its category codes are the same. The codes are compared each time, since they can change without the text, for example after a new `\catcode` further up.

## Commands the document has not used

If the document's own calls do not show what a command does with its argument, the engine tries the command out. It runs it on a dummy argument, as in `\cite{qzxdummy}`, at a place of the last run where the command has the meaning in question, and discards the result ([how this works](core-design.md#trials)). The server reads the record of the trial by the same rules as the document's own calls. The argument is

- part of a name, if the trial built a name from it and did not define that name, as `\ref` does
- a file, if the trial looked for files of that name. The extensions it tried say which kind
- a key of a `.bib` file, or the name of a database, if the trial wrote it on a line that asks BibTeX or biber for one
- the title of a heading, if the trial added one to a counter and set others to zero, or made an entry of the PDF outline ([Outline and symbols](#outline-and-symbols))

A trial needs the engine, so it has to wait while a build runs. A request that depends on one stays open until the trial has ended (`pending.rs`), and the server answers everything else in the meantime. A request about an argument that is already written, such as a hover, waits only if the text of the argument is part of a defined name, since the trial could not add anything otherwise. If the text changes first, the request is answered with what is known without the trial. For a completion that is an empty list marked as incomplete, which tells the editor to ask again when more is typed. After each build, the commands to which the document gives an argument are tried as well, for the outline. A result is kept as long as [everything the trial read](core-design.md#trials) is unchanged. The engine checks this after each build, and the results that still hold become part of the new index, so that a request needs no trial. The others are tried again when a request needs them, for example if the page number was read and the trial would now run on another page.

## Language features

### Definitions and hover

The definition of a control sequence is the assignment in force at the cursor. Hover shows its meaning, as `\meaning` prints it, and the text that the call typeset.

An argument can have a definition too. `\ref{intro}` builds the control sequence `\r@intro` with `\csname`, and the record says which call built which name from which argument. The assignment of `\r@intro` was read from the `.aux` file, so the server looks up the `\write` that wrote this line and arrives at `\label{intro}`. The same method covers the document's own commands. If an argument stands for several things, one location is given, and those the user wrote come before those in a library.

Inside a formula, hover also shows a picture of it, cut from the page.

### Completion

After a backslash the server offers every control sequence that is defined at the cursor and can be typed there under the current category codes. Outside math mode, those that belong in math are listed last. These are the ones TeX accepts only in math, and macros that the document calls only in math.

In an argument, the server looks at the names that earlier calls of the same command built. For `\ref` they have the form `r@` followed by the argument, so every defined name of this form is a candidate. Three rules refine this:

- If a command has not been called yet, or its calls built no such names, the form is taken from [a trial of it](#commands-the-document-has-not-used). The trial also decides if all calls had the same argument and the document defined no name of their form, since a short argument can be part of a name by chance, as the `s` of `\ref{s}` is of `bfseries`. If the command cannot be tried, or its trial was cut short and showed nothing, it is taken from a `\csname` in the command's definition, or in that of a macro it uses.
- Names that other commands build from the same arguments narrow the candidates. `\begin{proof}` builds `\proof`, and `\end{proof}` builds `\endproof`, so only names with both forms are offered as environments.
- If the document itself defined all the names seen so far, only names it defined are offered.

If one of a command's arguments was a key of a `.bib` file, the server offers such keys. If its calls opened files, it offers files of the same kind. A trial can show both as well. A `\label` typed since the last build is offered as well, since calls of `\label` are known to write the lines that define such names.

### References and renaming

The references to a control sequence are its tokens in the document's files, together with the calls that built the name from text. The references to an argument are the arguments of all calls that built the same name, and of the call that wrote the line defining it. They are therefore the same from a `\label` as from a `\ref`.

Renaming changes these places, and only in source files. It is refused where it could break the document:

- if the document does not define the name itself
- if a call builds the name from other text
- if the new name is already defined
- if the definition also makes a second name that the document uses, as `\newif\iffoo` makes `\footrue`

### Outline and symbols

If the document declares a PDF outline, as it does with `hyperref`, that is its outline. Otherwise the outline comes from the counters. The server looks for count registers that only ever go up by one or back to zero, and that reset one another: a chapter resets the section counter, so sections belong under chapters. Each step of such a register is an entry, named by the last argument of the call that made it.

Making headings is a property of the command. If a trial shows that a command makes headings, its other calls with an argument are entries too, without a number. This is how `\section*` comes to be in the outline: it is a call of `\section`. A trial shows this in one of two ways:

- The command steps such a counter.
- The command makes an entry of the declared outline. It does so with `\pdfoutline`, or with a `\write` that names a macro which made entries when the document's own files were read back, such as `\BOOKMARK` with `hyperref`. The depth is that of the entries that other calls of the command made.

An entry can also be made by hand, as in `\section*{Preface}` followed by `\addcontentsline{toc}{section}{Preface}`. It then stands for the heading, which gets no entry of its own, if

- the entry leads to a destination in the PDF that the call of the heading command made, and
- nothing was added to a vertical list between the two: no paragraph, box, rule, image or alignment.

The titles are not compared, so they may differ.

The other symbols are environments, or groups of several lines in a document without environments, and the control sequences that the document defines.

### Formatting

[Formatting](formatting.md) describes what a formatted file looks like. The layout (`formatting/layout.rs` in `fastex-lsp`) sees lines cut into words and white space, and what begins and ends something. It knows no names. `formatting/facts.rs` takes the following from the record:

- **White space that may change.** Under ordinary category codes and with an `\endlinechar` of 13, a stretch of spaces inside a line gives TeX one space token, and so does a line end. Spaces at the beginning of a line give none. One of the first two may therefore replace the other. White space is added only before a brace that TeX was seen to read as the beginning of an undelimited argument, where it skips spaces. A line stays as it is if TeX read it under other codes, read it twice in different ways, never read it, or copied it to a file and read it back, and also if it contains ignored characters or `^^`. If `\read` took lines of a file, the whole file stays as it is.
- **Paragraphs.** The record says where TeX was making a paragraph, and only there are lines refilled. The lines of a preamble, an argument or an alignment are not.
- **Environments** are begun by commands that another command ends with the same argument. One that keeps no group open, such as `document`, indents nothing.
- **Displayed equations** are the formulas that TeX displayed. A command such as `\[` counts as their delimiter only if each of its calls begins or ends a formula.
- **Formulas.** The classes of atoms decide where a formula is split: those of characters and primitives come from their codes, and those of macros from the first atom that they were seen to make. A command that made white space of at least an em in a formula, and no atom, separates what is around it. An environment or an argument is a formula if it was begun in one, or if TeX put it into one, as `align` does with its cells.
- **Items.** A command between paragraphs begins an item if the first material in the next paragraph comes from it, as the label does that `\item` makes. Every call of such a command that did not run inside a paragraph counts, since an empty label leaves nothing to see.
- **Rows** end with the commands that led TeX to a `\cr`, and `\noalign` tells which commands stand between rows. `\\` also ends lines of paragraphs. A call that TeX read from the file itself ended a row only if the record says so. For one inside an argument the record cannot say it, so it counts only in a formula or beside `&` signs.
- **Forced line breaks** are calls that added a penalty of −10000 to a paragraph. The line end after them stays.

`layout/columns.rs` chooses the widths of columns that do not all fit. For each column it tries the widths of its cells and keeps, for each place where the next one may begin, the choice with the fewest lines. A cell wider than its column counts as two lines.

A request is answered from a build of exactly the text that is open, and waits for that build if necessary. It fails if the text changes first, if the document cannot be built, or if the document in the preview does not read the file.

When the editor has made the changes and the preview has settled, `reformatted.rs` in `fastex-view` compares the pages with those of the build before. It does not if another edit came in between, or a new bibliography that was made for another reason than the formatting.

`formatting/databases.rs` formats `.bib` files, which needs no build. The tokens come from the reader in `fastex-bib` that also makes bibliographies. BibTeX and biber both take white space in a value for one space, before a style or a field such as `url` gets to see it. White space may therefore change there, but none is added or removed. biber has a reader of its own, which differs from BibTeX's in ways that matter here:

- **Tabs.** biber keeps the tabs in the first line of a value, so a value with such a tab stays as it is.
- **Comments.** Outside entries, a `%` at the beginning of a word begins a comment for biber. BibTeX reads entries in it as well. They stay as they are.
- **`@comment`** hides the text in its braces from biber, but not from BibTeX. Entries in it stay too.
- **Lines that begin like a field or an entry**, such as `year = `, make biber warn of a missing delimiter if they are in a value. No line is made to begin like that.

Nothing is formatted after a place where BibTeX would report an error, or where the two could read different entries.

### Diagnostics

Diagnostics are TeX's errors, its box warnings, and messages on the terminal that contain the word "warning". Errors include constructs that fastex does not implement. A message that arises inside a package is shown at the place in the document that led there, and one that arises in a file the build wrote is shown at the command that wrote the line.

[Bibliographies](#diagnostics-from-bibtex-and-biber) have diagnostics of their own.

### Other features

| Feature | Derived from |
|---|---|
| Signature help | the parameter text of the macro in force, matched against the text before the cursor as TeX does. For a robust command such as `\frac`, that of the macro behind it |
| Semantic tokens | the tokens of the line, with each control sequence coloured by its meaning |
| Folding | groups of several lines, outline entries, comments and `.bib` entries |
| Links | the files TeX opened, at the arguments that name them |
| Inlay hints | steps of the counters used for numbering, with their value and page |

## Builds and auxiliary files

A build starts once the buffers have been quiet for the debounce interval, and takes in all edits made until then. If a newer edit arrives during the build, one rule holds: **the page being typed on comes first, and every edit is shown.**

- As soon as the build has shown a changed page, it stops for the newer edit (`Requests` in `incremental.rs`). A letter therefore does not wait for the rest of the document.
- Until then it goes on, so an edit is shown even if its page takes longer to make than the next letter to arrive. It may do at most as much more work as the last complete run took, counted in commands and macro calls. A half-typed loop thus does not hold up the edits after it.
- While no run has reached the end of the document yet, a newer edit stops the build at once.

The preview shows each page as soon as the running build has shipped it, if it differs from the page shown at that place (`show_early` in `server.rs`).

- **Every page shown comes from a run.** The pages after the last one made stay as they are until the build reaches them or ends. The preview can thus briefly show pages of two runs, for example a line at the end of one page and again at the start of the next.
- **A build may add a page after the last one shown, but pages are only removed when it ends.** This is also how the pages of the first build arrive.
- **If a build is cancelled, its pages stay** until another one replaces them. A new page is compared with the one that is shown, and a build that ends replaces all pages, so none can stay wrong.
- **What is written at the end of the document comes from the last run that reached it.** TikZ and hyperref write opacities, patterns, fadings and the visibility of layers after the pages that use them, so a page shown early has those of that run. Until the build ends, an opacity or fading that the document has not used before is drawn opaque, a new pattern is left out, and a new layer is shown.
- **Everything else waits for the end of the build:** the source positions, the diagnostics, the log and the language features. Until then, a click on a page shown early finds no source, and a jump from the source goes to where the text was before. It is repeated when the build has ended.
- **After an edit that changes the rest of a long document, that end can wait for a pause in the typing**, since every newer edit stops the build before it. References keep their old numbers until then, and an error that has been corrected stays marked. An edit that changes only its own page is not affected.
- **A run from the start in an engine of its own** (see below) shows its pages only when it has ended, since it may not have the latest edits.

A LaTeX document also reads files that its previous build wrote, such as the `.aux` file with its references. fastex keeps these in memory and repeats the build until they *settle*, that is, until the next build would read what the last one read (`settling.rs` and `carried.rs` in `fastex-view`).

- **The files decide, not their names.** Another build follows only if a file that builds read has changed, or if one that was looked for and missing has now been written. An edit that moves no reference is therefore built once.
- **An edit does not wait for a run from the start.** After the first build of a document, the next one has to begin at the start to read the files that the first has written. It has an engine of its own, which is freed afterwards. An edit made meanwhile is built on the first run, so its references still show question marks. The other run pauses for every edit and goes on with the sources as they were when it began. The edits made since are applied to it once it has ended. Typing thus slows it down, but does not make it begin again, unless an edit needs a run from the start itself, as in the preamble.
- **A file that changes later is read by an ordinary re-run**, for example when a new section moves the numbers of others. It stops for a newer edit like any other build.
- **Some documents never settle**, for example those that count their own runs. fastex gives up after eight builds and says so in the editor's log. After that, each edit is followed by at most one more build until the document settles.
- **Files are kept even if a later build does not write them**, so the labels of a chapter left out by `\includeonly` stay known. A file that is written only if it does not exist, as by `filecontents`, is not kept. Otherwise a change to its source would have no effect.
- **The language features see only the last of these builds**, so an undefined reference that the next build resolves is never reported.

With `--engine texlive`, TeX Live builds the preview, only after an edit, and there are no language features.

## Extensions to the Language Server Protocol

The server understands three messages that the Language Server Protocol does not define. They also work with the language features turned off.

| Message | Parameters | Effect |
|---|---|---|
| request `fastex/preview` | none | answers with the preview's address, `{"url": …}` |
| notification `fastex/reveal` | a text document and a position, or `null` | scrolls every connected browser to that position. It is shown again after a build that may have moved it, and `null` forgets it |
| request `fastex/pdf` | `{"textDocument": {"uri": …}}`, or `null` for the document in the preview | makes a PDF and answers `{"path": …, "runs": …}`, with the first errors under `errors` |

A click in the browser reaches the editor as `window/showDocument`, if the editor supports it. The VS Code extension shows the preview in a webview and exchanges positions with that directly.

## PDF output

fastex cannot write PDFs yet, so `fastex/pdf` and `fastex pdf FILE` run TeX Live's `pdflatex`, or `pdftex` for plain TeX (`pdf.rs` in `fastex-view`). This happens only when a PDF is asked for. Saving never makes one, and latexmk is not used.

- TeX reads the files on disk, so an editor has to save its buffers first.
- TeX writes to a private temporary directory. The files kept from the preview's last build are put there first, and the bibliography with them, so one run is usually enough. The command line has no preview to start from and usually needs two or three.
- TeX runs again as long as the files it writes change, at most five times. The bibliography is made again if the saved files differ from what it was made from.
- The PDF and its SyncTeX file go to the project's output directory, or beside the root document. If no PDF was made, the old one stays.
- `-shell-escape` is never passed, so a document can run only the commands that TeX Live's configuration allows.

## Bibliographies

The preview makes the bibliography itself while you type (`bibliography.rs` in `fastex-view`). The files that a build wrote say what is needed: an `.aux` file with a `\bibdata` line asks for BibTeX, and a `.bcf` file asks for biber.

- **BibTeX** is part of fastex (`fastex-bib`) and runs in the same process. **biber** is the installed program. It takes a second or more, so it starts only when its inputs have not changed for half a second.
- A run starts only if its inputs have changed: the citations, the style and the databases, with unsaved buffers taken first. It has a thread of its own, so builds do not wait for it.
- A new `.bbl` leads to a new build. It stays in memory and takes precedence over any on disk.
- After a run with errors, the last good bibliography stays.

`fastex render`, `fastex compare` and `fastex pdf` make bibliographies in the same way, from the files on disk. The preview with `--engine texlive` reads the `.bbl` that is there.

### Diagnostics from BibTeX and biber

What BibTeX and biber report is shown where the user can correct it (`bibliography.rs` in `fastex-lsp`):

- **A message about an entry** is shown at its key in the `.bib` file, or at a field if it is clearly about that one. Only `.bib` files that are open in the editor get diagnostics. After an edit, the entry is found again by its key.
- **A syntax error** is shown once for each entry. Further messages about that entry are left out.
- **A repeated key** is shown at the later entry. BibTeX does not report one that is never cited, so fastex adds a warning of its own.
- **A key without an entry** is shown where it is cited, or at the command if a macro supplied the key. The document's own warning about it is then left out.
- **Anything else** is shown at the command that wrote the line in question or that names the databases. A message that fits none of these places is only in the log.

## Testing

`tools/lsp-sweep.py` runs the server on several hundred documents from TeX Live. It sends requests at random positions while documents are edited and broken, compares the answers with texlab's or with those of another build of fastex, and measures response times. `tools/lsp-compare.py` prints the answers of both servers for one document.

`tools/format-sweep.py` formats every file of a similar set of documents. It requires that only white space changes, that formatting a second time changes nothing, that no page changes, and that the DVI file stays the same byte for byte.

## Limitations

- Nothing is known before the first build has finished, nor about text after the point where a document that has never been built to its end stops.
- Labels are known once TeX has written them to the `.aux` file, which it does when it ships out their page. If a document is opened with an unclosed argument in it, as in `\cite{`, the argument can take in the rest of the text, and TeX stops before the first page. `\ref{` then offers nothing until the document has been built.
- A trial shows only what a command does at once with its first brace group. The first `\addbibresource{` or `\bibliographystyle{` of a document therefore offers nothing, and nothing is learnt about `\caption` outside a float or `\item` outside a list.
- A heading command that steps no counter, such as `\paragraph` in the standard classes or KOMA-Script's `\addsec`, is in the outline only if the document declares a PDF outline that lists it. The unnumbered `\paragraph*` is missing even then, since `\paragraph` makes its entry only when the text after it begins.
- There is no signature help for a macro that looks ahead for an optional argument or a star, such as `\section` or one that `\newcommand` gives an optional argument. Its parameter text does not show its arguments.
- Neovim's own completion asks again for an incomplete list only while its menu is open, so not after an empty one. Completion plugins such as blink.cmp and nvim-cmp do ask again.
- If `\phantomsection` stands between a heading and its `\addcontentsline`, or the `\addcontentsline` comes before the heading, both are in the outline.
- After a build, headings without a number can be missing from the outline until the trials are done.
- Most documents need 0.2 to 0.5 GB of memory. The record grows with everything that TeX does, so a manual that draws for minutes, such as that of `circuitikz`, needs 5 to 7 GB, and that of `datatool` needs 10 GB. The setting `languageFeatures` turns off the language features and the record.
- biber reads databases that are named by a pattern from the disk, without unsaved changes, and a change to them does not start a new run.
- Text in arguments that are typeset later, such as a long `\caption` or the body of a `beamer` frame, is indented but not refilled, because the record does not say which of its spaces TeX used in a paragraph.
- Columns are lined up only by widening spaces that are there, so a table without spaces around its `&` stays as it is.
