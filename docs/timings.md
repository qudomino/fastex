# Timings

These timings compare full runs of fastex and pdfLaTeX, and show how soon the preview follows an edit. They were taken in December 2026 on an Apple M1 with 16 GB of memory, with TeX Live 2025. Each figure is the median of a series, averaged over two series whose medians differed by at most 7%.

The documents are the manual of the package `enumitem`, and an article and a book generated for this purpose. The generated ones have sections, equations, lists, labels and references, but use few packages.

## Full runs

One run through the whole document, in seconds:

| Document | fastex | pdfLaTeX | pdfLaTeX, no PDF |
|---|---:|---:|---:|
| Manual of `enumitem`, 24 pages | 0.42 | 0.70 | 0.67 |
| Article, 112 pages | 0.32 | 0.52 | 0.49 |
| Book, 341 pages | 1.28 | 1.37 | 1.30 |

fastex is timed from starting the program until the preview has the pages. It writes no PDF, so the fairest comparison is with the last column, where pdfLaTeX runs with `-draftmode`.

fastex takes about a third less time for the two shorter documents, and about as long as pdfLaTeX for the book.

## Edits

The time until the preview has the changed pages, in milliseconds. The figure in brackets is the 90th percentile: one edit in ten took longer.

| Document | A letter | A line | A section | References after a new section | Full run of fastex |
|---|---:|---:|---:|---:|---:|
| Manual of `enumitem`, 24 pages | 7 (12) | 58 (130) | 71 (140) | 420 (490) | 420 |
| Article, 112 pages | 6 (21) | 55 (79) | 89 (150) | 240 (260) | 320 |
| Book, 341 pages | 14 (18) | 480 (790) | 540 (890) | 1280 (1720) | 1280 |

- **A letter** usually changes one paragraph, and fastex reuses the rest of the document.
- **A line** or a section can move the page breaks after it, so more pages have to be made again.
- **A new section** also changes the numbers of later ones. The preview first shows the new pages with the old references, and then corrects them. In the manual and the book, that takes as long as a full run.

The timings leave out drawing the pages on the screen, and the pause before each build, which is 80 ms unless you change it in your editor's settings.

## Repeating the measurement

`tools/timings.py` prints both tables for your machine, in about five minutes. It gives no result if other programs are using the processor too much.
