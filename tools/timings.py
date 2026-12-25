#!/usr/bin/env python3
"""Times full runs of fastex and pdfLaTeX, and how soon the preview shows an edit.

Usage: tools/timings.py [--fastex PROGRAM] [--rounds N] [--places] [DOCUMENT...]

Runs `fastex lsp` without a debounce interval, edits a document as an editor would, and
measures until a WebSocket client has received the whole update. The documents are the
manual of the package enumitem from TeX Live, and a generated article and book. Every
edit is made at the beginning, in the middle and at the end, each time in another
paragraph, and undone before the next one, which starts once fastex is idle.

The first table gives full runs on the edited texts:
  fastex             from starting fastex until its pages arrive, with the format saved
  pdfLaTeX           one run
  pdfLaTeX, no PDF   one run with -draftmode, which typesets without writing the PDF
They all read the .aux files of the text before the edit. The second table gives edits:
  Shown              the first update after the edit
  References         the last of the updates that follow while references change

No table is printed if other programs kept the processor busy during the run.
"""

import argparse
import base64
import collections
import ctypes
import json
import math
import os
import random
import re
import resource
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
from pathlib import Path

from lsp_client import Server

PLACES = {"beginning": 0.1, "middle": 0.5, "end": 0.9}
PARAGRAPHS_PER_ROUND = 3
MOST_CORES_USED_BY_OTHERS = 1.0
NEW_LINE = "This sentence is new, and long enough to add a line to the paragraph around it.\n"
NEW_SECTION = "\\section{A new section}\n\nThis section changes the numbers of those after it.\n\n"
WORDS = """the a of to and in that every one page line text number reader paragraph formula
measure result value section method simple general follows shows depends changes remains
between before after small large ordinary common example argument order given""".split()


def generated(document_class, sections):
    """A document with labels, references, numbered equations, lists and contents."""
    rng = random.Random(1)

    def paragraph():
        sentences = (" ".join(rng.choices(WORDS, k=rng.randint(6, 18))) for _ in range(rng.randint(3, 8)))
        return textwrap.fill(" ".join(s.capitalize() + "." for s in sentences), 80)

    parts = [f"\\documentclass{{{document_class}}}\n\\usepackage{{amsmath}}\n\\begin{{document}}\n\\tableofcontents"]
    for s in range(1, sections + 1):
        if document_class == "book" and s % 10 == 1:
            parts.append(f"\\chapter{{Chapter number {s // 10 + 1}}}")
        parts.append(f"\\section{{Section number {s}}}\\label{{sec:{s}}}")
        parts.append(paragraph())
        parts.append(
            f"By Section~\\ref{{sec:{rng.randint(1, sections)}}} and~\\eqref{{eq:{rng.randint(1, sections)}}} we have\n"
            f"\\begin{{equation}}\\label{{eq:{s}}}\n  \\sum_{{k=1}}^{{n}} \\frac{{x_k^2}}{{{s}}} \\le \\sqrt{{y}}\n"
            "\\end{equation}"
        )
        parts += [paragraph() for _ in range(3)]
        items = "\n".join(f"  \\item {paragraph()}" for _ in range(3))
        parts.append(f"\\begin{{enumerate}}\n{items}\n\\end{{enumerate}}")
        parts += [paragraph() for _ in range(2)]
    return "\n\n".join(parts + ["\\end{document}\n"])


def enumitem_manual():
    found = subprocess.run(["kpsewhich", "-var-value=TEXMFDIST"], capture_output=True, text=True, check=True)
    return Path(found.stdout.strip(), "doc/latex/enumitem/enumitem.tex").read_text()


DOCUMENTS = {
    "enumitem": enumitem_manual,
    "article": lambda: generated("article", 75),
    "book": lambda: generated("book", 210),
}


def paragraphs_of(text):
    """The offsets of the paragraphs outside every environment but the document."""
    found = []
    depth = 0
    verbatim = r"(?s)\\begin\{verbatim\}.*?\\end\{verbatim\}"
    masked = re.sub(verbatim, lambda match: re.sub(".", "%", match.group()), text)
    for match in re.finditer(r"(?:.+\n)+", masked):
        block = match.group()
        if depth == 1 and re.match(r"[A-Z]", block) and not re.search(r"\\(begin|end|verb|item)|%", block):
            if any(places_in_prose(text, match.start(), r"\b[a-z]{4,} ")) and any(
                places_in_prose(text, match.start(), r"\n(?!\n)")
            ):
                found.append(match.start())
        depth += sum(1 if kind == "begin" else -1 for kind in re.findall(r"(?m)^ *\\(begin|end)\{", block))
    return found


def places_in_prose(text, start, pattern):
    """The ends of the pattern's matches in a paragraph, outside formulas and arguments."""
    paragraph = text[start : text.index("\n\n", start) + 1]
    for match in re.finditer(pattern, paragraph[:-1]):
        before = paragraph[: match.end()]
        if before.count("$") % 2 == 0 and before.count("{") == before.count("}"):
            yield start + match.end()


def letter(text, start):
    return next(places_in_prose(text, start, r"\b[a-z]{4,} ")) - 1, "x"


def line(text, start):
    return next(places_in_prose(text, start, r"\n(?!\n)")), NEW_LINE


def section(text, start):
    return start, NEW_SECTION


EDITS = {"a letter": letter, "a line": line, "a section": section}
FULL_RUNS = ["fastex", "pdfLaTeX", "pdfLaTeX, no PDF"]
UPDATES = ["Shown", "References"]


class Viewer:
    """A WebSocket client that notes when each update of the preview is complete."""

    def __init__(self, url):
        host, port = url.split("/")[2].split(":")
        self.stream = socket.create_connection((host, int(port))).makefile("rwb")
        key = base64.b64encode(os.urandom(16)).decode()
        self.stream.write(
            f"GET /ws HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
            f"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n".encode()
        )
        self.stream.flush()
        while self.stream.readline() != b"\r\n":
            pass
        self.updates = []
        self.arrived = threading.Condition()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        while len(header := self.stream.read(2)) == 2:
            length = header[1] & 127
            if length > 125:
                length = int.from_bytes(self.stream.read(2 if length == 126 else 8), "big")
            message = self.stream.read(length)
            now = time.monotonic()
            if message.startswith(b'{"t":"page"'):
                continue
            message = json.loads(message)
            if message["t"] == "doc" and not message.get("partial"):
                with self.arrived:
                    self.updates.append((now, message))
                    self.arrived.notify_all()

    def update(self, index):
        with self.arrived:
            if not self.arrived.wait_for(lambda: len(self.updates) > index, 120):
                sys.exit("the preview sent no update within two minutes")
            return self.updates[index]


class Session:
    """`fastex lsp` with one document open and a viewer connected."""

    def __init__(self, program, path, text):
        self.started = time.monotonic()
        self.server = Server("fastex", [program, "lsp", "--debounce-ms", "0"], path.parent)
        self.uri = path.as_uri()
        self.version = 1
        document = {"uri": self.uri, "languageId": "latex", "version": 1, "text": text}
        self.server.notify("textDocument/didOpen", {"textDocument": document})
        url, _ = self.server.request("fastex/preview", None)
        self.viewer = Viewer(url["url"])

    def opened(self):
        arrived, document = self.viewer.update(0)
        if document["errors"]:
            sys.exit(f"fastex reports errors: {document['errors'][:3]}")
        return arrived - self.started, len(document["pages"])

    def replace(self, text, offset, old, new):
        """Replaces `old` in `text` and returns the seconds to the first and last update."""

        def position(at):
            return {"line": text.count("\n", 0, at), "character": at - text.rfind("\n", 0, at) - 1}

        span = {"start": position(offset), "end": position(offset + len(old))}
        updates, indexes = len(self.viewer.updates), self.server.count_logs("fastex: language index")
        self.version += 1
        document = {"uri": self.uri, "version": self.version}
        change = {"textDocument": document, "contentChanges": [{"range": span, "text": new}]}
        sent = time.monotonic()
        self.server.notify("textDocument/didChange", change)
        shown, _ = self.viewer.update(updates)
        self.server.wait_for_log("fastex: language index", indexes + 1)
        settled, _ = self.viewer.updates[-1]
        self.wait_until_idle()
        return shown - sent, settled - sent

    def wait_until_idle(self):
        used = None
        while used != (used := self.processor_time()):
            time.sleep(0.05)

    def processor_time(self):
        pid = self.server.process.pid
        if sys.platform == "linux":
            return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[11:13]
        return subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True, check=True).stdout


class PdfLatex:
    def __init__(self, directory, name):
        self.directory = directory
        self.main = directory / f"{name}.tex"
        self.auxiliary = {}

    def run(self, text, *options):
        """The seconds one run takes and the number of pages it makes, if it writes them."""
        self.main.write_text(text)
        for path, content in self.auxiliary.items():
            path.write_bytes(content)
        started = time.monotonic()
        command = ["pdflatex", "-no-shell-escape", "-interaction=batchmode", *options, self.main.name]
        subprocess.run(command, cwd=self.directory, stdout=subprocess.DEVNULL, check=True)
        took = time.monotonic() - started
        log = self.main.with_suffix(".log").read_text(errors="replace")
        written = re.search(r"\((\d+) pages?,", log)
        return took, int(written.group(1)) if written else None

    def settle(self, text):
        while True:
            self.run(text)
            written = {p: p.read_bytes() for p in self.directory.iterdir() if p.suffix not in (".tex", ".log", ".pdf")}
            if written == self.auxiliary:
                return
            self.auxiliary = written


def open_anew(program, path, text):
    session = Session(program, path, text)
    result = session.opened()
    session.server.stop()
    return result


def paragraph_near(paragraphs, place, n):
    """One of the paragraphs within a tenth of the document from `place`."""
    near = paragraphs[int((place - 0.1) * len(paragraphs)) : int((place + 0.1) * len(paragraphs))]
    return near[n % len(near)]


def measure(program, name, rounds, directory):
    text = DOCUMENTS[name]()
    paragraphs = paragraphs_of(text)
    pdflatex = PdfLatex(directory, name)
    pdflatex.settle(text)
    project = Path(shutil.copytree(directory, directory.with_name(f"{name}-preview")))
    path = project / f"{name}.tex"

    open_anew(program, path, text)
    session = Session(program, path, text)
    _, pages = session.opened()
    session.server.wait_for_log("fastex: language index", 1)
    session.wait_until_idle()

    samples = {(kind, place): collections.defaultdict(list) for kind in EDITS for place in PLACES}
    for r in range(rounds):
        for (kind, place), sample in samples.items():
            for k in range(PARAGRAPHS_PER_ROUND):
                start = paragraph_near(paragraphs, PLACES[place], r * PARAGRAPHS_PER_ROUND + k)
                offset, new = EDITS[kind](text, start)
                edited = text[:offset] + new + text[offset:]
                shown, settled = session.replace(text, offset, "", new)
                sample["Shown"].append(shown)
                sample["References"].append(settled)
                session.replace(edited, offset, new, "")
            engines = [
                ("fastex", lambda: open_anew(program, path, edited)),
                ("pdfLaTeX", lambda: pdflatex.run(edited)),
                ("pdfLaTeX, no PDF", lambda: pdflatex.run(edited, "-draftmode")),
            ]
            counts = set()
            for column, run in engines if r % 2 else reversed(engines):
                took, count = run()
                sample[column].append(took)
                if count:
                    counts.add(count)
            if len(counts) > 1:
                sys.exit(f"{name}, {kind} at the {place}: fastex and pdfLaTeX make {counts} pages")
    session.server.stop()
    return pages, samples


def processor_time_of_all():
    """The processor time in seconds that all programs have used since the machine started."""
    if sys.platform == "darwin":
        libc = ctypes.CDLL(None)
        ticks = (ctypes.c_uint32 * 4)()
        HOST_CPU_LOAD_INFO = 3
        if libc.host_statistics(libc.mach_host_self(), HOST_CPU_LOAD_INFO, ticks, ctypes.byref(ctypes.c_uint32(4))):
            sys.exit("cannot read how busy the processor is")
        user, system, idle, nice = ticks
    else:
        user, nice, system = map(int, Path("/proc/stat").read_text().split()[1:4])
    return (user + system + nice) / os.sysconf("SC_CLK_TCK")


def processor_time_of_this_run():
    own, children = resource.getrusage(resource.RUSAGE_SELF), resource.getrusage(resource.RUSAGE_CHILDREN)
    return own.ru_utime + own.ru_stime + children.ru_utime + children.ru_stime


def summary(seconds):
    ordered = sorted(seconds)
    percentile = ordered[math.ceil(0.9 * len(ordered)) - 1]
    return f"{statistics.median(ordered) * 1000:.0f} ({percentile * 1000:.0f})"


def table(heading, columns, rows):
    """A table with a row for each label in `rows`, which gives the seconds by column."""
    lines = [f"| {' | '.join(heading + columns)} |", "|" + "---|" * len(heading) + "---:|" * len(columns)]
    for label, seconds in rows.items():
        lines.append(f"| {' | '.join([*label, *(summary(seconds[column]) for column in columns)])} |")
    return "\n".join(lines)


def pooled(samples, label):
    """The seconds of all samples with the same label, by column."""
    rows = collections.defaultdict(lambda: collections.defaultdict(list))
    for case, sample in samples.items():
        for column, seconds in sample.items():
            rows[label(*case)][column] += seconds
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("documents", nargs="*", default=list(DOCUMENTS), metavar="DOCUMENT", help=", ".join(DOCUMENTS))
    parser.add_argument("--fastex", default="fastex", metavar="PROGRAM")
    parser.add_argument("--rounds", type=int, default=2, metavar="N")
    parser.add_argument("--places", action="store_true", help="a row for each place of an edit")
    args = parser.parse_args()
    if unknown := set(args.documents) - set(DOCUMENTS):
        parser.error(f"no such document: {', '.join(unknown)}")
    if not (program := shutil.which(args.fastex)):
        parser.error(f"cannot run `{args.fastex}`: name a fastex program with --fastex")

    results = {}
    print(f"Load average before: {os.getloadavg()[0]:.1f}", flush=True)
    with tempfile.TemporaryDirectory() as root:
        for name in args.documents:
            directory = Path(root).resolve() / name
            directory.mkdir()
            started, by_all, by_us = time.monotonic(), processor_time_of_all(), processor_time_of_this_run()
            pages, samples = measure(os.path.abspath(program), name, args.rounds, directory)
            used = processor_time_of_all() - by_all - (processor_time_of_this_run() - by_us)
            others = used / (time.monotonic() - started)
            print(f"{name}: other programs used {others:.1f} processor cores on average", flush=True)
            if others > MOST_CORES_USED_BY_OTHERS:
                sys.exit(f"The machine is too busy to time anything: the most allowed is {MOST_CORES_USED_BY_OTHERS}.")
            results |= {(f"{name}, {pages} pages", *case): sample for case, sample in samples.items()}
    print(f"Load average after: {os.getloadavg()[0]:.1f}\n\nMilliseconds: median (90th percentile)\n")
    print(table(["Document"], FULL_RUNS, pooled(results, lambda document, kind, place: (document,))), end="\n\n")
    edits = pooled(results, lambda document, kind, place: (document, f"{kind}, {place}" if args.places else kind))
    print(table(["Document", "Edit"], UPDATES, edits))


if __name__ == "__main__":
    main()
