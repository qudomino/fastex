# Timings

This page compares full runs of fastex and pdfLaTeX, and shows how soon the preview follows an edit. We measured in December 2026 on an Apple M1 with 16 GB of memory, with TeX Live 2025. Each figure is the mean of two medians, which differed by at most 7%.

One document is the manual of the package `enumitem`. The article and the book were generated for this purpose. They have sections, equations, lists and references, but use few packages.

## Full runs

One run through the whole document, in seconds:

| Document | fastex | pdfLaTeX | pdfLaTeX, no PDF |
|---|---:|---:|---:|
| Manual of `enumitem`, 24 pages | 0.42 | 0.70 | 0.67 |
| Article, 112 pages | 0.32 | 0.52 | 0.49 |
| Book, 341 pages | 1.28 | 1.37 | 1.30 |

fastex makes the pages of the preview and no PDF. The fairest comparison is therefore the last column, where pdfLaTeX runs with `-draftmode`.

## Edits

The time until the preview has the changed pages, in milliseconds. One edit in ten took longer than the figure in brackets.

| Document | A letter | A line | A section | References after a new section |
|---|---:|---:|---:|---:|
| Manual of `enumitem`, 24 pages | 7 (12) | 58 (130) | 71 (140) | 420 (490) |
| Article, 112 pages | 6 (21) | 55 (79) | 89 (150) | 240 (260) |
| Book, 341 pages | 14 (18) | 480 (790) | 540 (890) | 1280 (1720) |

A line or a section can move the page breaks after it, so more pages change. A new section also changes the numbers of later ones. The preview first shows it with the old references, and corrects them after the time in the last column.

Two things are left out: drawing the pages on the screen, and the 80 ms that fastex waits after you stop typing. You can change that pause in your editor's settings.

## Repeating the measurement

`tools/timings.py` prints both tables for your machine in about five minutes. It gives no result if other programs use the processor too much.
