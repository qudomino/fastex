#!/usr/bin/env python3
"""Asks `fastex lsp` everything an editor asks, on many real documents.

    tools/lsp-sweep.py fuzz FASTEX [-j N] [--seed S] [--positions N] [--edits N] [--work DIR] [--every N] [--only TEXT,...]
            [--output-directory DIR]
        Opens each document and, before the first build, after it, and during and after
        the builds that follow edits which leave the document broken, sends every request
        at positions a seeded generator picks. Reports panics, error replies, slow
        replies, positions outside the documents, edits that overlap or do not apply,
        renames that do not undo or that bring new errors, and answers that differ once
        an edit is undone.
    tools/lsp-sweep.py compare FASTEX TEXLAB [-j N] [--seed S] [--questions N] [--work DIR] [--only TEXT,...]
            [--output-directory DIR]
        Asks fastex and texlab the questions whose answer the source decides: the
        definitions of labels, citations and macros, completions of names the document
        has, the sections among the symbols; and counts the diagnostics of each.
    tools/lsp-sweep.py latency FASTEX [--seed S] [--work DIR] [--only TEXT,...]
        Times each kind of request on the largest documents, idle and during a build.
    tools/lsp-sweep.py answers FASTEX FASTEX [-j N] [--seed S] [--positions N] [--edits N] [--work DIR]
        Puts the same requests at the same positions to two builds of fastex, before and after
        the same edits, always once the build is done, and prints every answer that differs, the
        diagnostics included, and the most memory each took. Half of the documents, by the seed,
        have an output directory. A build given twice shows what is
        not the same from one run to the next.

The documents are those of tools/latex-sweep-corpus.txt and the multi-file and long
ones listed below, all from TeX Live's doc/latex tree. Each is copied to DIR and
opened there. Every failure is printed with the seed's position, and written to
DIR/fuzz.jsonl, DIR/compare.jsonl or DIR/answers.jsonl.
"""

import argparse
import atexit
import bisect
import collections
import concurrent.futures
import functools
import importlib.util
import json
import os
import random
import re
import shutil
import sys
import time
import traceback
import zlib
from pathlib import Path
from urllib.parse import unquote, urlparse

from lsp_client import Server, ServerDied

REPO = Path(__file__).resolve().parent.parent
MULTI_FILE = """
apprends-latex/Apprends_LaTeX.tex
beamertheme-gotham/gotham-example169transp.tex
biblatex-dw/biblatex-dw.tex
childdoc/cdocsamp.tex
cleanthesis/my-thesis.tex
cleveref-forward/demo/cleveref-forward-demo.tex
cnbwp/cnbwp-manual-en.tex
codedoc/CodeDoc-manual.tex
complexity/complexity.tex
confproc/example/example3optim.tex
dickimaw/src/novices/dickimaw-novices.tex
dickimaw/src/thesis/dickimaw-thesis.tex
disser/templates-utf8/bachelor/thesis.tex
disser/templates-utf8/candidate/thesis.tex
disser/templates-utf8/doctor/thesis.tex
ecothesis/main.tex
euclideangeometry/euclideangeometry-man.tex
fascicules/guide/guide.tex
feupphdteses/Template_EN.tex
forest/forest-doc.tex
ftc-notebook/example-notebook.tex
h2020proposal/template-fet/template-fet.tex
h2020proposal/template-ict/template-ict.tex
lshort-slovenian/src/lshort-base.tex
msc/msc.tex
nameauth/examples.tex
nxuthesis/nxuthesis-example.tex
onedown/Examples/onedown-examples.tex
pkuthss/example/thesis.tex
se2thesis/se2thesis.tex
semantex/semantex.tex
sepfootnotes/sepfootnotes.tex
simpler-wick/simpler-wick.tex
sr-vorl/hauptdatei_sr-vorl.tex
tikz-3dplot/tikz-3dplot_documentation.tex
tkz-base/TKZdoc-base-main.tex
tkz-euclide/TKZdoc-euclide-main.tex
tutodoc/tutodoc-en.tex
typog/typog-example.tex
unamthesis/UNAMThesisSWP.tex
xpicture/xpicture-doc.tex
xtuthesis/xtuthesis.tex
""".split()
LONG = """
biblatex-chicago/biblatex-chicago.tex
biblatex/biblatex.tex
circuitikz/circuitikzmanual.tex
datatool/datatool-user.tex
exam/examdoc.tex
floatrow/floatrow-rus.tex
glossaries-extra/glossaries-extra-manual.tex
glossaries/glossaries-user.tex
latex-via-exemplos/latex-via-exemplos.tex
memoir/memman.tex
nicematrix/nicematrix.tex
numerica/numerica.tex
""".split()

POSITION_REQUESTS = [
    "textDocument/hover",
    "textDocument/definition",
    "textDocument/references",
    "textDocument/documentHighlight",
    "textDocument/completion",
    "textDocument/signatureHelp",
    "textDocument/prepareRename",
]
DOCUMENT_REQUESTS = [
    "textDocument/documentSymbol",
    "textDocument/foldingRange",
    "textDocument/documentLink",
    "textDocument/semanticTokens/full",
    "textDocument/inlayHint",
    "workspace/symbol",
]
BREAKAGES = ["\\ref{", "\\begin{", "\\begin", "\\undefinedcommand", "\\cite{abc", "\\cite[", "\\", "{", "}", "$",
             "\\section{", "\\end{itemize}", "\\[", "\\newcommand{\\x", "\\input{", "\\usepackage{", "%", "\\verb|",
             "\\label{new:label}", "\\def\\x#1", "é\U0001F600", "\\makeatletter", "\\csname", "\\iffalse", "\\textbf{a"]


def load_sweep():
    spec = importlib.util.spec_from_file_location("latex_sweep", REPO / "tools" / "latex-sweep.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SWEEP = load_sweep()

# In kilobytes.
MOST_MEMORY = 2_000_000


def documents(args):
    corpus = SWEEP.CORPUS.read_text().split()
    return chosen(sorted(set(corpus) | set(MULTI_FILE) | set(LONG)), args)


def chosen(rels, args):
    return [d for d in rels if (not args.only or any(f in d for f in args.only))
            and not any(f in d for f in args.without)][args.first::args.every]


def staged(rel, work):
    source = SWEEP.doc_root() / rel
    directory = work / SWEEP.doc_id(rel)
    if directory.exists():
        shutil.rmtree(directory)
    SWEEP.copy_tree(source.parent, directory)
    return directory.resolve() / source.name


def path_of(uri):
    return Path(unquote(urlparse(uri).path))


def utf16(text):
    return len(text) if text.isascii() else len(text.encode("utf-16-le")) // 2


class Buffer:
    """A document as an editor holds it: lines split as the protocol splits them."""

    def __init__(self, text):
        self.text = text
        self.starts = [0] + [m.end() for m in re.finditer(r"\r\n|\n|\r", text)]

    def line(self, n):
        end = self.starts[n + 1] if n + 1 < len(self.starts) else len(self.text)
        return self.text[self.starts[n]:end].rstrip("\r\n")

    def lines(self):
        return len(self.starts)

    def position(self, offset):
        n = bisect.bisect_right(self.starts, offset) - 1
        line = self.line(n)
        return {"line": n, "character": utf16(line[: offset - self.starts[n]])}

    def offset(self, position):
        """The offset of a position, or `None` when it lies outside the text."""
        n, units = position["line"], position["character"]
        if not 0 <= n < len(self.starts):
            return None
        line = self.line(n)
        if line.isascii():
            return self.starts[n] + units if units <= len(line) else None
        for i in range(len(line) + 1):
            if units <= 0:
                return self.starts[n] + i if units == 0 else None
            if i < len(line):
                units -= utf16(line[i])
        return None

    def span(self, r):
        return self.offset(r["start"]), self.offset(r["end"])

    def slice(self, r):
        a, b = self.span(r)
        return self.text[a:b]

    def edited(self, edits):
        """The text after `edits`, or why they do not apply."""
        spans = sorted((*self.span(e["range"]), e["newText"]) for e in edits)
        out, at = [], 0
        for a, b, new in spans:
            if a is None or b is None or a > b:
                raise ValueError("an edit lies outside the document")
            if a < at:
                raise ValueError("edits overlap")
            out += [self.text[at:a], new]
            at = b
        out.append(self.text[at:])
        return "".join(out)


def decoded(path):
    try:
        with open(path, encoding="utf-8", newline="") as f:
            return f.read()
    except (UnicodeDecodeError, OSError):
        return None


class Editor:
    """One server on one document, with the buffers an editor would hold."""

    def __init__(self, server, main, text):
        self.server, self.main = server, main
        self.buffers = {}
        self.versions = {}
        self.waited = 0
        self.open(main, text)

    def open(self, path, text):
        self.buffers[path] = Buffer(text)
        self.versions[path] = 1
        self.server.notify("textDocument/didOpen", {"textDocument": {
            "uri": path.as_uri(), "languageId": "latex", "version": 1, "text": text}})

    def buffer(self, path):
        if path not in self.buffers:
            text = decoded(path)
            return Buffer(text) if text is not None else None
        return self.buffers[path]

    def replace(self, path, start, end, new):
        buffer = self.buffers[path]
        r = {"start": buffer.position(start), "end": buffer.position(end)}
        self.versions[path] += 1
        self.server.notify("textDocument/didChange", {
            "textDocument": {"uri": path.as_uri(), "version": self.versions[path]},
            "contentChanges": [{"range": r, "text": new}]})
        self.buffers[path] = Buffer(buffer.text[:start] + new + buffer.text[end:])

    def set_text(self, path, text):
        self.replace(path, 0, len(self.buffers[path].text), text)

    def builds(self):
        return self.server.count_logs("fastex: language index", "fastex: cannot build")

    def changed(self):
        """Call before a change whose build `settle` is to wait for."""
        self.waited = self.builds()

    def settle(self, timeout=90):
        """Waits for the build and for the diagnostics, which the server sends before it answers."""
        built = self.server.wait_until(lambda: self.builds() > self.waited, timeout)
        if any(text.startswith("fastex: tried") for _, text in self.server.logs):
            indexed = self.server.count_logs("fastex: language index")
            self.server.wait_until(lambda: self.server.count_logs("fastex: tried") >= indexed, timeout)
        self.server.reply_to("fastex/preview", None, timeout)
        return built

    def rebuild(self):
        """Builds the same text again, for the files TeX reads on its next run: the server builds
        only after an edit."""
        for start, end, new in ((0, 0, " "), (0, 1, "")):
            self.changed()
            self.replace(self.main, start, end, new)
            self.settle()

    def params(self, method, path, offset):
        document = {"textDocument": {"uri": path.as_uri()}}
        if method == "workspace/symbol":
            return {"query": ""}
        if method == "textDocument/inlayHint":
            last = self.buffers[path].position(len(self.buffers[path].text))
            return document | {"range": {"start": {"line": 0, "character": 0}, "end": last}}
        if method in DOCUMENT_REQUESTS:
            return document
        params = document | {"position": self.buffers[path].position(offset)}
        if method == "textDocument/references":
            params["context"] = {"includeDeclaration": True}
        if method == "textDocument/completion":
            params["context"] = {"triggerKind": 1}
        return params


def interesting(text, rng, count):
    """Offsets into `text`: some anywhere, most at control sequences and in arguments."""
    offsets = [rng.randint(0, len(text)) for _ in range(max(1, count // 4))]
    tokens = [m for m in re.finditer(r"\\[A-Za-z@]+|\{[^{}\n]{0,60}\}", text)]
    for m in rng.sample(tokens, min(len(tokens), max(0, count - len(offsets)))):
        offsets.append(rng.randint(m.start() + 1, m.end()))
    return offsets


def check_result(editor, method, path, offset, result, problem):
    """Reports through `problem` whatever a client could not use in `result`."""
    buffer = editor.buffers[path]

    def check_range(r, where, on=path):
        target = editor.buffer(on)
        if target is None:
            return
        a, b = target.span(r)
        if a is None or b is None:
            problem("outside", f"{where}: {r} outside {on.name}")
        elif a > b:
            problem("outside", f"{where}: {r} ends before it starts")

    if result is None:
        return
    if method == "textDocument/hover":
        if not result["contents"]["value"].strip():
            problem("empty", "an empty hover")
        if "range" in result and result["range"]:
            check_range(result["range"], "hover")
            a, b = buffer.span(result["range"])
            if a is not None and b is not None and not a <= offset <= b:
                problem("outside", f"the hover's range {result['range']} excludes the cursor")
    elif method in ("textDocument/definition", "textDocument/references"):
        for l in result:
            check_range(l["range"], method, path_of(l["uri"]))
        repeated = len(result) - len({json.dumps(l, sort_keys=True) for l in result})
        if repeated:
            problem("duplicate", f"{repeated} of {len(result)} locations are repeated")
    elif method == "textDocument/documentHighlight":
        for h in result:
            check_range(h["range"], "highlight")
    elif method == "textDocument/completion":
        items = result["items"] if isinstance(result, dict) else result
        labels = collections.Counter(i["label"] for i in items)
        repeated = [l for l, n in labels.items() if n > 1]
        if repeated:
            problem("duplicate", f"completion offers {repeated[:3]} more than once")
        for item in items:
            edit = item.get("textEdit")
            if not edit:
                continue
            r = edit["range"]
            a, b = buffer.span(r)
            if a is None or b is None or not a <= offset <= b or r["start"]["line"] != r["end"]["line"]:
                problem("completion range", f"{item['label']!r} replaces {r}")
                break
            typed = buffer.text[a:offset]
            if "\n" in typed or "," in typed or b - offset > 60 and "\\" in buffer.text[offset:b]:
                problem("completion range", f"{item['label']!r} replaces {buffer.text[a:b]!r}")
                break
    elif method == "textDocument/documentSymbol":
        stack = list(result)
        while stack:
            s = stack.pop()
            check_range(s["range"], "symbol")
            (a, b), (c, d) = buffer.span(s["range"]), buffer.span(s["selectionRange"])
            if None not in (a, b, c, d) and not (a <= c and d <= b):
                problem("symbol range", f"{s['name']!r}: selectionRange not in range")
            if not s["name"].strip():
                problem("empty", "a symbol without a name")
            stack.extend(s.get("children") or [])
    elif method == "workspace/symbol":
        for s in result:
            check_range(s["location"]["range"], "workspace symbol", path_of(s["location"]["uri"]))
    elif method == "textDocument/foldingRange":
        for f in result:
            if not 0 <= f["startLine"] <= f["endLine"] < buffer.lines():
                problem("outside", f"fold {f}")
    elif method == "textDocument/documentLink":
        for l in result:
            check_range(l["range"], "link")
    elif method == "textDocument/inlayHint":
        for h in result:
            if buffer.offset(h["position"]) is None:
                problem("outside", f"inlay hint at {h['position']}")
    elif method == "textDocument/semanticTokens/full":
        line = start = end = 0
        data = result["data"]
        for i in range(0, len(data), 5):
            dl, ds, length = data[i: i + 3]
            line, start = (line + dl, ds) if dl else (line, start + ds)
            if dl == 0 and i and start < end:
                problem("overlap", f"semantic tokens overlap at line {line}")
                break
            end = start + length
            if line >= buffer.lines() or end > utf16(buffer.line(line)):
                problem("outside", f"semantic token at {line}:{start}+{length}")
                break


def errors_of(server):
    return sum(1 for ds in server.diagnostics.values() for d in ds if d.get("severity") == 1)


class Fuzz:
    def __init__(self, args, rel):
        self.args, self.rel = args, rel
        self.rng = random.Random(f"{args.seed}:{rel}")
        self.problems = []
        self.times = collections.defaultdict(list)
        self.requests = 0
        self.positions = 0
        self.memory = 0

    def problem(self, kind, what, phase="", at=""):
        self.problems.append({"document": self.rel, "phase": phase, "at": at, "kind": kind, "what": what[:600]})

    def ask_all(self, editor, path, offsets, phase, limit):
        """Sends every request at every offset and checks the replies."""
        asked = [(m, 0) for m in DOCUMENT_REQUESTS] + [(m, o) for o in offsets for m in POSITION_REQUESTS]
        self.positions += len(offsets)
        for m, offset in asked:
            reply, ms = editor.server.reply_to(m, editor.params(m, path, offset), 120)
            self.requests += 1
            self.times[(m, phase)].append(ms)
            p = editor.buffers[path].position(offset)
            at = f"{path.name}:{p['line'] + 1}:{p['character']}"
            line = editor.buffers[path].line(p["line"])

            def problem(kind, what):
                self.problem(kind, f"{m}: {what}  [{line.strip()[:120]}]", phase, at)

            if ms > limit:
                problem("slow", f"{ms:.0f} ms")
            if "error" in reply:
                if m != "textDocument/prepareRename" or "failed" in reply["error"]["message"]:
                    problem("error reply", reply["error"]["message"])
                continue
            check_result(editor, m, path, offset, reply.get("result"), problem)

    def snapshot(self, editor, path):
        out = {}
        for m in DOCUMENT_REQUESTS:
            out[m] = editor.server.request(m, editor.params(m, path, 0), 120)[0]
        out["diagnostics"] = {u: d for u, d in editor.server.diagnostics.items() if d}
        return out

    def rename(self, editor, path, baseline_errors):
        text = editor.buffers[path].text
        candidates = [m for m in re.finditer(r"\\[A-Za-z]+|(?<=ref\{)[^{},\n]+(?=\})|(?<=label\{)[^{},\n]+(?=\})", text)]
        self.rng.shuffle(candidates)
        renamed = set()
        for m in candidates[:60]:
            if len(renamed) >= self.args.renames:
                break
            if m.group() in renamed:
                continue
            offset = m.start() + 1
            params = editor.params("textDocument/prepareRename", path, offset)
            reply, _ = editor.server.reply_to("textDocument/prepareRename", params, 120)
            self.requests += 1
            p = editor.buffers[path].position(offset)
            at = f"{path.name}:{p['line'] + 1}:{p['character']}"
            if "error" in reply:
                continue
            renamed.add(m.group())
            shown = editor.buffers[path].slice(reply["result"])
            letter = "abcdefgh"[len(renamed) % 8]
            at_sign = "@" if "@" in shown else ""
            new = f"zz{at_sign}{letter}renamed" if m.group().startswith("\\") else f"zz:{letter}renamed"
            reply, ms = editor.server.reply_to("textDocument/rename", params | {"newName": new}, 120)
            self.requests += 1
            self.times[("textDocument/rename", "idle")].append(ms)
            if "error" in reply:
                self.problem("error reply", f"rename of {m.group()!r}: {reply['error']['message']}", "rename", at)
                continue
            before = {}
            try:
                for uri, edits in reply["result"]["changes"].items():
                    target = path_of(uri)
                    if target not in editor.buffers:
                        text = decoded(target)
                        if text is None:
                            raise ValueError(f"{target.name} is not UTF-8")
                        editor.changed()
                        editor.open(target, text)
                        editor.settle()
                    buffer = editor.buffers[target]
                    olds = {buffer.slice(e["range"]).strip() for e in edits}
                    if olds != {shown.strip()}:
                        self.problem("rename", f"{shown!r}: the edits replace {sorted(olds)[:4]}", "rename", at)
                    before[target] = (buffer.text, buffer.edited(edits))
            except ValueError as e:
                self.problem("rename", f"{shown!r}: {e}", "rename", at)
                continue
            editor.changed()
            for target, (_, after) in before.items():
                editor.set_text(target, after)
            if not editor.settle():
                self.problem("no build", "after a rename", "rename", at)
                return
            editor.rebuild()
            errors = errors_of(editor.server)
            if errors > baseline_errors:
                messages = [d["message"].split("\n")[0] for ds in editor.server.diagnostics.values() for d in ds
                            if d.get("severity") == 1]
                self.problem("rename breaks", f"{shown!r}: {baseline_errors} errors became {errors}: {messages[:2]}",
                             "rename", at)
            was = Buffer(before[path][0]) if path in before else editor.buffers[path]
            moved = sum(len(e["newText"]) - len(was.slice(e["range"]))
                        for e in reply["result"]["changes"].get(path.as_uri(), [])
                        if was.offset(e["range"]["end"]) < offset)
            back_at = editor.params("textDocument/prepareRename", path, offset + moved)
            reply, _ = editor.server.reply_to("textDocument/rename", back_at | {"newName": shown.strip()}, 120)
            if "error" in reply:
                self.problem("rename back", f"{shown!r}: {reply['error']['message']}", "rename", at)
            else:
                back = {path_of(u): e for u, e in reply["result"]["changes"].items()}
                for target, (was, _) in before.items():
                    if editor.buffers[target].edited(back.get(target, [])) != was:
                        self.problem("rename back", f"{shown!r}: renaming back does not restore {target.name}",
                                     "rename", at)
            editor.changed()
            for target, (was, _) in before.items():
                editor.set_text(target, was)
            editor.settle()

    def run(self):
        main = staged(self.rel, Path(self.args.work) / "fuzz")
        text = decoded(main)
        if text is None:
            return self.result("not UTF-8")
        server = Server("fastex", [self.args.fastex, "lsp", "--stdio"], main.parent, options(self.args),
                        {"FASTEX_VERIFY_INCREMENTAL": "0"}, open(main.parent / "fastex.stderr", "wb"))
        try:
            return self.session(server, main, text)
        except (ServerDied, TimeoutError) as e:
            tail = (main.parent / "fastex.stderr").read_text(errors="replace")[-400:]
            self.problem("died", f"{e}: {tail}")
        except Exception:
            self.problem("tool", traceback.format_exc()[-600:])
        finally:
            server.stop()
            shutil.rmtree(main.parent, ignore_errors=True)
        return self.result("failed")

    def session(self, server, main, text):
        editor = Editor(server, main, text)
        self.ask_all(editor, main, interesting(text, self.rng, self.args.positions // 2), "before the first build", 1000)
        if not editor.settle(180):
            self.problem("no build", "no build within 180 s")
            return self.result("no build")
        editor.rebuild()
        for typ, message in server.logs:
            if message.startswith("fastex: cannot build"):
                self.problem("cannot build", message)
        paths = [main]
        parts = [p for p in sorted(main.parent.rglob("*.tex")) if p != main and p.stem in text and decoded(p)]
        for part in self.rng.sample(parts, min(2, len(parts))):
            editor.changed()
            editor.open(part, decoded(part))
            editor.settle()
            paths.append(part)
        for path in paths:
            self.ask_all(editor, path, interesting(editor.buffers[path].text, self.rng, self.args.positions),
                         "idle", self.args.limit)
        errors = errors_of(server)
        for k in range(self.args.edits):
            path = self.rng.choice(paths)
            buffer = editor.buffers[path]
            before = self.snapshot(editor, path) if k == 0 else before
            start = buffer.text.find("\\begin{document}")
            low = start if start >= 0 and self.rng.random() < 0.85 else 0
            where = self.rng.randint(low, len(buffer.text))
            kind = self.rng.random()
            ends = [m for m in re.finditer(r"\\end\{\w+\*?\}", buffer.text)]
            if kind < 0.2 and ends:
                m = self.rng.choice(ends)
                where, end, new = m.start(), m.end(), ""
            elif kind < 0.6:
                where = buffer.starts[bisect.bisect_right(buffer.starts, where) - 1]
                end, new = where, self.rng.choice(BREAKAGES) + "\n"
            else:
                end, new = where, self.rng.choice(BREAKAGES)
            old = buffer.text[where:end]
            editor.changed()
            editor.replace(path, where, end, new)
            here = [min(len(editor.buffers[path].text), where + d) for d in (0, len(new.rstrip()), len(new))]
            offsets = here + interesting(editor.buffers[path].text, self.rng, self.args.positions // 4)
            phase = f"after {(new.strip() or 'deleting ' + old)!r}"
            self.ask_all(editor, path, offsets, "during a build", self.args.limit)
            if not editor.settle():
                self.problem("no build", phase)
                break
            self.ask_all(editor, path, offsets, "after a breaking edit", self.args.limit)
            editor.changed()
            editor.replace(path, where, where + len(new), old)
            if not editor.settle():
                self.problem("no build", f"undoing {phase}")
                break
        editor.rebuild()
        if self.args.edits:
            self.compare_errors(server, errors)
        self.rename(editor, self.rng.choice(paths), errors_of(server))
        for message in server.shown:
            self.problem("shown", message)
        self.memory = server.memory()
        if self.memory > MOST_MEMORY:
            self.problem("memory", f"{self.memory / 1e6:.1f} GB")
        return self.result("ok")

    def compare_errors(self, server, errors):
        now = errors_of(server)
        if now != errors:
            messages = [f"{path_of(u).name}:{d['range']['start']['line'] + 1}: {d['message'].splitlines()[0]}"
                        for u, ds in server.diagnostics.items() for d in ds if d.get("severity") == 1]
            self.problem("errors remain", f"{errors} errors before the edits, {now} after undoing them: {messages[:3]}")

    def result(self, status):
        return {"document": self.rel, "status": status, "requests": self.requests, "positions": self.positions, "memory": self.memory,
                "problems": self.problems, "times": [[m, p, t] for (m, p), t in self.times.items()]}


class Answers:
    """What one build of fastex answers in a session that the seed alone decides."""

    def __init__(self, args, rel, fastex):
        self.args, self.rel, self.fastex = args, rel, fastex
        self.rng = random.Random(f"{args.seed}:{rel}")
        self.options = {"debounceMs": 20} | ({"outputDirectory": "out"} if self.rng.random() < 0.5 else {})
        self.answers = []
        self.memory = 0

    def keep(self, phase, question, answer):
        text = json.dumps(answer, sort_keys=True, ensure_ascii=False)
        self.answers.append((f"{phase}: {question}", zlib.compress(text.encode("utf-8", "surrogatepass"))))

    def ask_all(self, editor, paths, phase):
        for path in paths:
            buffer = editor.buffers[path]
            offsets = interesting(buffer.text, self.rng, self.args.positions)
            asked = [(m, 0) for m in DOCUMENT_REQUESTS] + [(m, o) for o in offsets for m in POSITION_REQUESTS]
            for m, offset in asked:
                params = editor.params(m, path, offset)
                reply, _ = editor.server.reply_to(m, params, 600)
                p = buffer.position(offset)
                where = f"{path.name}:{p['line'] + 1}:{p['character']}"
                self.keep(phase, f"{m} at {where}", reply.get("result", reply.get("error")))
                if m == "textDocument/prepareRename" and "error" not in reply and self.rng.random() < 0.3:
                    renamed, _ = editor.server.reply_to("textDocument/rename", params | {"newName": "zzrenamed"}, 600)
                    self.keep(phase, f"rename at {where}", renamed.get("result", renamed.get("error")))
        self.keep(phase, "diagnostics", {u: d for u, d in editor.server.diagnostics.items() if d})

    def run(self):
        main = staged(self.rel, Path(self.args.work) / "answers")
        text = decoded(main)
        if text is None:
            return self
        with open(main.parent / "fastex.stderr", "wb") as err:
            server = Server("fastex", [self.fastex, "lsp", "--stdio"], main.parent, self.options,
                            {"FASTEX_VERIFY_INCREMENTAL": "0", "SOURCE_DATE_EPOCH": "1700000000", "FORCE_SOURCE_DATE": "1"}, err)
            try:
                self.session(Editor(server, main, text), main)
                self.memory = server.memory()
            except (ServerDied, TimeoutError) as e:
                self.keep("", "the session", str(e))
            finally:
                server.stop()
                shutil.rmtree(main.parent, ignore_errors=True)
        return self

    def settle(self, editor):
        """Waits for the build and, where there may be a bibliography, for those that follow it."""
        built = editor.settle(900)
        while built and "bib" in editor.buffers[editor.main].text:
            seen = editor.builds()
            if not editor.server.wait_until(lambda: editor.builds() > seen, 12):
                break
        return built

    def session(self, editor, main):
        if not self.settle(editor):
            self.keep("", "the first build", "none")
            return
        editor.rebuild()
        self.settle(editor)
        paths = [main]
        parts = [p for p in sorted(main.parent.rglob("*.tex")) if p != main and p.stem in editor.buffers[main].text and decoded(p)]
        for part in self.rng.sample(parts, min(1, len(parts))):
            editor.changed()
            editor.open(part, decoded(part))
            self.settle(editor)
            paths.append(part)
        self.ask_all(editor, paths, "after the build")
        for _ in range(self.args.edits):
            path = self.rng.choice(paths)
            text = editor.buffers[path].text
            where = self.rng.randint(max(0, text.find("\\begin{document}")), len(text))
            new = self.rng.choice(BREAKAGES + ["word ", "\n\n", "\\par", "$x$"])
            editor.changed()
            editor.replace(path, where, where, new)
            self.settle(editor)
            self.ask_all(editor, [path], f"after {new!r}")
            editor.changed()
            editor.replace(path, where, where + len(new), "")
            self.settle(editor)
        self.ask_all(editor, paths, "after undoing the edits")


def shown(packed):
    return zlib.decompress(packed).decode("utf-8", "surrogatepass")


def first_difference(a, b):
    a, b = shown(a), shown(b)
    at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    return [t[max(0, at - 80):at + 160] for t in (a, b)]


def answers_one(args, rel):
    one, other = (Answers(args, rel, fastex).run() for fastex in (args.fastex, args.other))
    differences = [(q, *first_difference(a, b)) for (q, a), (r, b) in zip(one.answers, other.answers) if q == r and a != b]
    if [q for q, _ in one.answers] != [q for q, _ in other.answers]:
        differences.append(("the questions", str(len(one.answers)), str(len(other.answers))))
    return {"document": rel, "output": one.options.get("outputDirectory"), "answers": len(one.answers), "differences": differences, "memory": [one.memory, other.memory]}


def cmd_answers(args):
    results = []
    for r in sweep(answers_one, documents(args), args, "answers.jsonl"):
        results.append(r)
        before, after = (m / 1e6 for m in r["memory"])
        where = " (with an output directory)" if r["output"] else ""
        print(f"{r['document']}{where}: {r['answers']} answers, {len(r['differences'])} differ; "
              f"{before:.2f} GB and {after:.2f} GB", flush=True)
        for question, a, b in r["differences"]:
            print(f"  {question}\n    {a}\n    {b}", flush=True)
    print(f"\n{len(results)} documents, {sum(r['answers'] for r in results)} answers, "
          f"{sum(len(r['differences']) for r in results)} differ")


def percentile(values, p):
    values = sorted(values)
    return values[round((len(values) - 1) * p)]


def print_times(times):
    print(f"\n{'request':34} {'phase':24} {'n':>6} {'p50':>7} {'p95':>7} {'p99':>7} {'max':>7}  ms")
    for (m, p), t in sorted(times.items()):
        cells = " ".join(f"{percentile(t, q):7.1f}" for q in (0.5, 0.95, 0.99, 1))
        print(f"{m.removeprefix('textDocument/'):34} {p:24} {len(t):6} {cells}")


def sweep(one, rels, args, name):
    """Runs `one` on each document in processes of their own and writes the results as they come."""
    with open(Path(args.work, name), "w") as out, concurrent.futures.ProcessPoolExecutor(args.jobs) as pool:
        futures = [pool.submit(functools.partial(one, args), rel) for rel in rels]
        for i, f in enumerate(concurrent.futures.as_completed(futures), 1):
            r = f.result()
            out.write(json.dumps(r) + "\n")
            out.flush()
            if i % 25 == 0:
                print(f"-- {i}/{len(rels)}", flush=True)
            yield r


def fuzz_one(args, rel):
    return Fuzz(args, rel).run()


def cmd_fuzz(args):
    rels = documents(args)
    results, times = [], collections.defaultdict(list)
    for r in sweep(fuzz_one, rels, args, "fuzz.jsonl"):
        results.append(r)
        for m, p, t in r["times"]:
            times[(m, p)] += t
        for p in r["problems"]:
            print(f"{p['kind']}: {p['document']} {p['at']} {p['phase']}: {p['what']}", flush=True)
    print_times(times)
    print("\n" + str(dict(collections.Counter(r["status"] for r in results))))
    print(f"{len(results)} documents, {sum(r['positions'] for r in results)} positions, "
          f"{sum(r['requests'] for r in results)} requests")
    kinds = collections.Counter((p["kind"], p["what"].split(":")[0] if p["what"].startswith(("textDocument", "workspace")) else "")
                                for r in results for p in r["problems"])
    for (kind, method), n in kinds.most_common():
        print(f"{n:6} {kind} {method}")


VERBATIM = re.compile(r"\\begin\{((?:\w*verbatim|\w*Verbatim|lstlisting|minted|comment|filecontents|alltt|\w*code\w*)\*?)\}.*?\\end\{\1\}"
                      r"|\\verb\*?([^\w\s*]).*?\2|(?<!\\)%[^\n]*", re.S)
LABEL = re.compile(r"\\label\{([^{}#\\]+)\}")
BIBITEM = re.compile(r"\\bibitem\s*(?:\[[^\]]*\])?\{([^{}#\\]+)\}")
REFERENCE = re.compile(r"\\(?:eq|page|auto|name|c|C|v)?ref\*?\{([^{}#\\]+)\}")
CITATION = re.compile(r"\\(?:[a-z]*cite[a-z]*|citep|citet)\*?(?:\[[^\]]*\]){0,2}\{([^{}#\\]+)\}")
MACRO = re.compile(r"\\(?:(?:re|provide)?newcommand\*?\s*\{?\s*|(?:g|e|x)?def\s*|DeclareMathOperator\*?\s*\{)(\\[A-Za-z]+)")
SECTION = re.compile(r"\\(?:part|chapter|(?:sub){0,2}section|paragraph)\*?\s*(?:\[[^\]]*\])?\s*\{([^{}]*)\}")
ENVIRONMENT = re.compile(r"\\begin\{([A-Za-z]+\*?)\}")
INPUT = re.compile(r"\\(?:input|include)\{([^{}#\\]+)\}")
BIB_KEY = re.compile(r"^\s*@\w+\s*[{(]\s*([^\s,]+)\s*,", re.M)


def blanked(text):
    """`text` with comments and verbatim material replaced by spaces."""
    return VERBATIM.sub(lambda m: re.sub(r"[^\n]", " ", m.group()), text)


class Truth:
    """What the source of a document says about itself, where that is unambiguous."""

    def __init__(self, main):
        self.files = {main: decoded(main)}
        self.code = {}
        pending = [main]
        while pending:
            path = pending.pop()
            self.code[path] = blanked(self.files[path])
            for m in INPUT.finditer(self.code[path]):
                for name in (m.group(1), m.group(1) + ".tex"):
                    part = main.parent / name.strip()
                    if part.is_file() and part not in self.files and decoded(part) is not None:
                        self.files[part] = decoded(part)
                        pending.append(part)
        self.bibs = {p: decoded(p) or "" for p in main.parent.rglob("*.bib")}
        self.labels = self.unique(LABEL)
        self.keys = self.unique(BIBITEM)
        for path, text in self.bibs.items():
            for m in BIB_KEY.finditer(text):
                self.keys.setdefault(m.group(1), (path, text.count("\n", 0, m.start(1))))
        self.macros = self.unique(MACRO)

    def unique(self, pattern):
        """Each name `pattern` finds exactly once, with its file and line."""
        found = collections.defaultdict(list)
        for path, code in self.code.items():
            for m in pattern.finditer(code):
                found[m.group(1).strip()].append((path, code.count("\n", 0, m.start(1))))
        return {name: places[0] for name, places in found.items() if len(places) == 1}

    def uses(self, pattern, names):
        """The offsets of each use of one of `names` in the main file, with commas splitting lists."""
        code = self.code[next(iter(self.files))]
        for m in pattern.finditer(code):
            at = m.start(1)
            for part in m.group(1).split(","):
                name = part.strip()
                if name in names:
                    yield name, at + part.index(name), m
                at += len(part) + 1


def places(result):
    if result is None:
        return []
    result = [result] if isinstance(result, dict) else result
    return [(path_of(l.get("uri") or l["targetUri"]).name,
             (l.get("range") or l.get("targetSelectionRange"))["start"]["line"]) for l in result]


def offered(result):
    items = (result or []) if not isinstance(result, dict) else result["items"]
    return [i["label"] for i in items]


def section_lines(symbols):
    lines, stack = set(), list(symbols or [])
    while stack:
        s = stack.pop()
        r = s.get("range") or s["location"]["range"]
        lines.add(r["start"]["line"])
        if "selectionRange" in s:
            lines.add(s["selectionRange"]["start"]["line"])
            lines.add(s["selectionRange"]["end"]["line"])
        stack.extend(s.get("children") or [])
    return lines


TEXLAB = []


def texlab_server(args):
    """This process's texlab. It is not shown TeX Live, whose files make it answer nothing for a
    minute after each document it opens; its own table of packages does without."""
    if TEXLAB and TEXLAB[0].dead:
        TEXLAB.pop().stop()
    if not TEXLAB:
        root = Path(args.work)
        path = [d for d in os.environ["PATH"].split(":") if not (Path(d) / "kpsewhich").exists()]
        TEXLAB.append(Server("texlab", [args.texlab], root, env={"PATH": ":".join(path)}))
        atexit.register(TEXLAB[0].process.kill)
    TEXLAB[0].diagnostics.clear()
    return TEXLAB[0]


class Compare:
    def __init__(self, args, rel):
        self.args, self.rel = args, rel
        self.rng = random.Random(f"{args.seed}:{rel}")
        self.rows = []

    def ask(self, editors, kind, method, offset, correct, what):
        """Asks both servers at `offset` of the main file and records who was right."""
        row = {"document": self.rel, "kind": kind, "what": what}
        for name, editor in editors.items():
            main = editor.main
            reply, ms = editor.server.reply_to(method, editor.params(method, main, offset), 60)
            result = reply.get("result")
            row[name], row[name + " ms"] = correct(result), round(ms, 1)
            if not row[name]:
                shown = places(result) if "definition" in method else offered(result)
                row[name + " gave"] = str(shown[:6])[:300]
        p = editors["fastex"].buffers[editors["fastex"].main].position(offset)
        row["at"] = f"{p['line'] + 1}:{p['character']}"
        self.rows.append(row)

    def sample(self, items):
        items = list(items)
        return self.rng.sample(items, min(len(items), self.args.questions))

    def run(self):
        main = staged(self.rel, Path(self.args.work) / "compare")
        if decoded(main) is None:
            return {"document": self.rel, "status": "not UTF-8", "rows": [], "diagnostics": {}}
        (main.parent / ".texlabroot").touch()
        editors, truth, status = {}, Truth(main), "ok"
        counts = {}
        try:
            fastex = Server("fastex", [self.args.fastex, "lsp", "--stdio"], main.parent, options(self.args))
            texlab = texlab_server(self.args)
            editors = {"fastex": Editor(fastex, main, truth.files[main]), "texlab": Editor(texlab, main, truth.files[main])}
            editors["fastex"].settle(180)
            editors["fastex"].rebuild()
            time.sleep(1)
            self.questions(editors, truth, main)
            for name, editor in editors.items():
                here = {u: ds for u, ds in editor.server.diagnostics.items() if main.parent in path_of(u).parents}
                found = [d for ds in here.values() for d in ds]
                counts[name] = collections.Counter(str(d.get("severity")) for d in found)
                counts[name + " messages"] = [f"{path_of(u).name}:{d['range']['start']['line'] + 1}: {d.get('severity')}: "
                                              f"{d['message'][:160]}" for u, ds in here.items() for d in ds][:400]
        except (ServerDied, TimeoutError) as e:
            status = str(e)
        except Exception:
            status = traceback.format_exc()[-800:]
        finally:
            for name, editor in editors.items():
                if name == "fastex" or status != "ok":
                    editor.server.stop()
                    editor.server.dead = True
                else:
                    editor.server.notify("textDocument/didClose", {"textDocument": {"uri": main.as_uri()}})
            shutil.rmtree(main.parent, ignore_errors=True)
        return {"document": self.rel, "status": status, "rows": self.rows, "diagnostics": counts}

    def questions(self, editors, truth, main):
        define, complete = "textDocument/definition", "textDocument/completion"
        text = truth.files[main]
        for kind, pattern, targets in (("label", REFERENCE, truth.labels), ("citation", CITATION, truth.keys)):
            for name, at, m in self.sample(truth.uses(pattern, targets)):
                path, line = targets[name]
                self.ask(editors, f"definition of a {kind}", define, at + 1,
                         lambda r: (path.name, line) in places(r), name)
                self.ask(editors, f"completion of a {kind}", complete, at,
                         lambda r: name in offered(r), m.group())
        code = truth.code[main]
        uses = [m for m in re.finditer(r"\\[A-Za-z]+(?![A-Za-z@])", code) if m.group() in truth.macros
                and (main, code.count("\n", 0, m.start())) != truth.macros[m.group()]]
        for m in self.sample(uses):
            path, line = truth.macros[m.group()]
            self.ask(editors, "definition of a macro", define, m.start() + 2,
                     lambda r: (path.name, line) in places(r), m.group())
            self.ask(editors, "completion of a macro", complete, m.start() + 2,
                     lambda r: m.group() in offered(r) or m.group()[1:] in offered(r), m.group())
        body = code.find("\\begin{document}")
        anywhere = [m for m in re.finditer(r"(?<!\\string)\\[A-Za-z]{4,}(?![A-Za-z@])", code) if m.start() > body]
        for m in self.sample(anywhere):
            self.ask(editors, "completion of a command", complete, m.start() + 4,
                     lambda r: m.group() in offered(r) or m.group()[1:] in offered(r), m.group())
        for m in self.sample(ENVIRONMENT.finditer(code)):
            self.ask(editors, "completion of an environment", complete, m.start(1) + 1,
                     lambda r: m.group(1) in offered(r), m.group())
        for m in self.sample(INPUT.finditer(code)):
            stem = m.group(1).strip().removesuffix(".tex")
            if (main.parent / f"{stem}.tex").is_file():
                self.ask(editors, "completion of a file", complete, m.start(1),
                         lambda r: any(l.removesuffix(".tex") in (stem, stem.split("/")[0], stem.split("/")[-1])
                                       for l in offered(r)), m.group())
        self.ask_sections(editors, truth, main)
        self.typing(editors, truth, main, text, body)

    def ask_sections(self, editors, truth, main):
        code = truth.code[main]
        wanted = {}
        for m in SECTION.finditer(code):
            if m.start() > code.find("\\begin{document}"):
                first, last = (code.count("\n", 0, k) for k in (m.start(), m.end()))
                wanted[first] = (last, m.group())
        method = "textDocument/documentSymbol"
        lines = {n: section_lines(e.server.request(method, e.params(method, main, 0))[0]) for n, e in editors.items()}
        for first, (last, what) in sorted(wanted.items()):
            row = {"document": self.rel, "kind": "section among the symbols", "what": what, "at": f"{first + 1}:0"}
            for name in editors:
                row[name] = any(first <= l <= last for l in lines[name])
            self.rows.append(row)

    def typing(self, editors, truth, main, text, body):
        """Types an unfinished command on a line of its own, and asks at once and after the build."""
        verbatim = [m.span() for m in VERBATIM.finditer(text)]
        paragraphs = [m.end() for m in re.finditer(r"\n[ \t]*\n", truth.code[main])
                      if m.end() > max(body, 0) and not any(a < m.end() < b for a, b in verbatim)]
        if not paragraphs or body < 0:
            return
        wanted = {
            "\\ref{": sorted(truth.labels),
            "\\cite{": sorted(truth.keys),
            "\\begin{": sorted({m.group(1) for m in ENVIRONMENT.finditer(truth.code[main])}),
            "\\input{": sorted({p.stem for p in main.parent.glob("*.tex")} - {main.stem}),
            "\\includegraphics{": sorted({p.stem for p in main.parent.iterdir() if p.suffix in (".pdf", ".png", ".jpg")}
                                         - {main.stem}),
            "\\usepackage{": ["amsmath", "graphicx"],
            "\\sec": ["\\section"],
            "$\\al": ["\\alpha"],
        }
        for typed, names in wanted.items():
            if not names or typed == "\\sec" and "\\section{" not in text:
                continue
            at = body if typed == "\\usepackage{" else self.rng.choice(paragraphs)
            for when in ("at once", "after the build"):
                if when == "at once":
                    for editor in editors.values():
                        editor.changed()
                        editor.replace(main, at, at, typed + "\n")
                else:
                    editors["fastex"].settle()
                    editors["fastex"].rebuild()
                row = {"document": self.rel, "kind": f"typing {typed} ({when})", "what": f"{len(names)} names",
                       "at": str(editors["fastex"].buffers[main].position(at)["line"] + 1)}
                for name, editor in editors.items():
                    params = editor.params("textDocument/completion", main, at + len(typed))
                    result, _ = editor.server.request("textDocument/completion", params)
                    got = {l.lstrip("\\") for l in offered(result)}
                    found = sum(1 for n in names if n.lstrip("\\") in got) / len(names)
                    capped = isinstance(result, dict) and result.get("isIncomplete")
                    row[name] = found >= 0.99 or bool(capped) and found > 0
                    row[name + " gave"] = f"{found:.2f} of them, {len(got)} in all"
                self.rows.append(row)
            for editor in editors.values():
                editor.changed()
                editor.replace(main, at, at + len(typed) + 1, "")
            editors["fastex"].settle()


def compare_one(args, rel):
    return Compare(args, rel).run()


def cmd_compare(args):
    rels = documents(args)
    results = []
    for r in sweep(compare_one, rels, args, "compare.jsonl"):
        results.append(r)
        if r["status"] != "ok":
            print(f"{r['document']}: {r['status']}", flush=True)
    table = collections.defaultdict(collections.Counter)
    for r in results:
        for row in r["rows"]:
            table[row["kind"]][row["fastex"], row["texlab"]] += 1
    print(f"\n{'question':44} {'asked':>6} {'fastex':>7} {'texlab':>7} {'only fastex':>12} {'only texlab':>12} {'neither':>8}")
    for kind, c in sorted(table.items()):
        n = sum(c.values())
        print(f"{kind:44} {n:6} {c[True, True] + c[True, False]:7} {c[True, True] + c[False, True]:7} "
              f"{c[True, False]:12} {c[False, True]:12} {c[False, False]:8}")
    print("\ndiagnostics by severity (1 error, 2 warning, 3 information, 4 hint)")
    for name in ("fastex", "texlab"):
        total = collections.Counter()
        clean = 0
        for r in results:
            total.update(r["diagnostics"].get(name, {}))
            clean += not r["diagnostics"].get(name)
        print(f"{name}: {dict(sorted(total.items()))}; {clean} of {len(results)} documents have none")


def latency_one(args, rel):
    """Times every request on one document, alone and while a build runs."""
    main = staged(rel, Path(args.work) / "latency")
    text = decoded(main)
    if text is None:
        return None
    rng = random.Random(f"{args.seed}:{rel}")
    times = collections.defaultdict(list)
    started = time.monotonic()
    server = Server("fastex", [args.fastex, "lsp", "--stdio"], main.parent, options(args),
                    {"FASTEX_VERIFY_INCREMENTAL": "0"})
    try:
        editor = Editor(server, main, text)
        editor.settle(600)
        editor.rebuild()
        opened = time.monotonic() - started
        body = text.find("\\begin{document}")
        word = body + re.search(r"\n\s*\n(?=[A-Z][a-z]+ )", text[body:]).end()
        for phase in ("idle", "during a build"):
            for m in DOCUMENT_REQUESTS + POSITION_REQUESTS:
                for _ in range(3 if m in DOCUMENT_REQUESTS else args.positions):
                    if phase == "during a build":
                        editor.replace(main, word, word, "x ")
                        time.sleep(0.03)
                    offset = interesting(editor.buffers[main].text, rng, 4)[-1]
                    reply, ms = server.reply_to(m, editor.params(m, main, offset), 600)
                    times[(m, phase)].append(ms)
        builds = [m for _, m in server.logs if m.startswith(("fastex: built", "fastex: language index"))]
        memory = server.memory()
    finally:
        server.stop()
        shutil.rmtree(main.parent, ignore_errors=True)
    return {"document": rel, "lines": text.count("\n"), "opened": opened, "memory": memory, "builds": builds[-4:],
            "times": [[m, p, t] for (m, p), t in times.items()]}


def cmd_latency(args):
    for r in filter(None, sweep(latency_one, chosen(LONG, args), args, "latency.jsonl")):
        print(f"\n{r['document']}: {r['lines']} lines, first answers after {r['opened']:.1f} s, "
              f"at most {r['memory'] / 1e6:.1f} GB")
        print("  " + "\n  ".join(b[:300] for b in r["builds"]))
        print_times({(m, p): t for m, p, t in r["times"]})


def options(args):
    """The initialization options of the servers."""
    directory = {"outputDirectory": args.output_directory} if args.output_directory else {}
    return {"debounceMs": 20, **directory}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    fuzz = commands.add_parser("fuzz")
    fuzz.set_defaults(run=cmd_fuzz)
    fuzz.add_argument("fastex")
    fuzz.add_argument("--positions", type=int, default=24)
    fuzz.add_argument("--edits", type=int, default=6)
    fuzz.add_argument("--renames", type=int, default=3)
    fuzz.add_argument("--limit", type=float, default=300)
    compare = commands.add_parser("compare")
    compare.set_defaults(run=cmd_compare)
    compare.add_argument("fastex")
    compare.add_argument("texlab")
    compare.add_argument("--questions", type=int, default=8)
    latency = commands.add_parser("latency")
    latency.set_defaults(run=cmd_latency)
    latency.add_argument("fastex")
    latency.add_argument("--positions", type=int, default=20)
    answers = commands.add_parser("answers")
    answers.set_defaults(run=cmd_answers)
    answers.add_argument("fastex")
    answers.add_argument("other", metavar="fastex")
    answers.add_argument("--positions", type=int, default=20)
    answers.add_argument("--edits", type=int, default=4)
    for command in (fuzz, compare, latency, answers):
        command.add_argument("-j", "--jobs", type=int, default=6)
        command.add_argument("--seed", type=int, default=1)
        command.add_argument("--every", type=int, default=1, metavar="N", help="take one document in N")
        command.add_argument("--first", type=int, default=0, metavar="N", help="leave out the first N documents")
        command.add_argument("--work", default="/tmp/fastex-lsp-sweep")
        command.add_argument("--output-directory", metavar="DIR", help="have fastex write its files to DIR")
        for choice in ("--only", "--without"):
            command.add_argument(choice, type=lambda v: v.split(","), default=[], metavar="TEXT,...")
    args = parser.parse_args()
    for name in ("fastex", "other", "texlab"):
        if hasattr(args, name):
            setattr(args, name, str(Path(getattr(args, name)).resolve()))
    Path(args.work).mkdir(parents=True, exist_ok=True)
    run = args.run
    del args.run
    run(args)


if __name__ == "__main__":
    main()
