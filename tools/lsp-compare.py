#!/usr/bin/env python3
"""Runs fastex lsp and another TeX language server (texlab) on the same documents
and asks both the same questions: where a control sequence or a label is defined,
what hover says, what completion offers, and which diagnostics they publish.

Usage: tools/lsp-compare.py FASTEX TEXLAB [DOCUMENT...]

Without documents it uses the cases below (in a temporary directory) and the
public tests/corpus documents. Each case says what the correct answer is,
because the run decides it; the output lists, per question, whether each
server gave it.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

CASES = r"""\documentclass{article}
\usepackage{amsmath}
\newcommand{\vect}[1]{\mathbf{#1}}
\makeatletter
\def\my@helper{help}
\makeatother
\catcode`\!=0
!def!bang{exclaimed}
\catcode`\!=12
\let\alias=\vect
\expandafter\def\csname built\endcsname{made by csname}
\newenvironment{note}{\par\textbf{Note.}}{\par}
\newcommand{\remember}[1]{\label{mem:#1}}
\def\twoargs#1.#2;{(#1, #2)}
\begin{document}
\section{Intro}\label{sec:intro}
See Section~\ref{sec:intro} and $\vect{x} + \alias{y}$, \bang, \built, \my@helper.
\begin{note}
Text in a note. \twoargs a.b;
\end{note}
\remember{deep}As \ref{mem:deep} says.
\begin{verbatim}
\notacommand{inside verbatim}
\end{verbatim}
\undefinedthing
\end{document}
"""


def find(text, needle, offset=0, nth=0):
    at = -1
    for _ in range(nth + 1):
        at = text.index(needle, at + 1)
    line = text.count("\n", 0, at)
    column = at - (text.rfind("\n", 0, at) + 1)
    return line, column + offset


class Server:
    def __init__(self, name, command, root):
        self.name = name
        self.process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, cwd=root
        )
        self.next_id = 1
        self.replies = {}
        self.logs = []
        self.diagnostics = {}
        self.lock = threading.Condition()
        threading.Thread(target=self.read, daemon=True).start()
        self.request(
            "initialize",
            {
                "processId": os.getpid(),
                "rootUri": Path(root).as_uri(),
                "capabilities": {
                    "general": {"positionEncodings": ["utf-16"]},
                    "textDocument": {
                        "completion": {"completionItem": {"snippetSupport": True}},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        "publishDiagnostics": {},
                    },
                },
                "initializationOptions": {"debounceMs": 10},
            },
        )
        self.notify("initialized", {})

    def read(self):
        out = self.process.stdout
        while True:
            length = None
            while True:
                line = out.readline()
                if not line:
                    return
                line = line.decode().strip()
                if not line:
                    break
                if line.lower().startswith("content-length:"):
                    length = int(line.split(":")[1])
            message = json.loads(out.read(length))
            with self.lock:
                if "id" in message and "method" not in message:
                    self.replies[message["id"]] = message
                elif message.get("method") == "window/logMessage":
                    self.logs.append(message["params"]["message"])
                elif message.get("method") == "textDocument/publishDiagnostics":
                    self.diagnostics[message["params"]["uri"]] = message["params"]["diagnostics"]
                elif "id" in message:
                    self.send({"jsonrpc": "2.0", "id": message["id"], "result": None})
                self.lock.notify_all()

    def send(self, message):
        body = json.dumps(message).encode()
        self.process.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.process.stdin.flush()

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def request(self, method, params, timeout=60):
        i = self.next_id
        self.next_id += 1
        started = time.monotonic()
        self.send({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
        with self.lock:
            while i not in self.replies:
                if not self.lock.wait(timeout):
                    raise TimeoutError(f"{self.name}: no reply to {method}")
            reply = self.replies.pop(i)
        return reply.get("result"), (time.monotonic() - started) * 1000

    def wait_for_log(self, prefix, count, timeout=120):
        deadline = time.monotonic() + timeout
        with self.lock:
            while sum(1 for l in self.logs if l.startswith(prefix)) < count:
                if not self.lock.wait(max(0.1, deadline - time.monotonic())) and time.monotonic() > deadline:
                    return

    def stop(self):
        try:
            self.request("shutdown", None, timeout=10)
            self.notify("exit", None)
        except Exception:
            pass
        self.process.kill()


def position(path, at):
    return {"textDocument": {"uri": path.as_uri()}, "position": {"line": at[0], "character": at[1]}}


def locations(result):
    if result is None:
        return []
    if isinstance(result, dict):
        result = [result]
    out = []
    for l in result:
        uri = l.get("uri") or l.get("targetUri")
        r = l.get("range") or l.get("targetSelectionRange")
        out.append((Path(uri[len("file://"):]).name, r["start"]["line"]))
    return out


def hover_text(result):
    if not result:
        return ""
    contents = result["contents"]
    if isinstance(contents, dict):
        return contents.get("value", "")
    if isinstance(contents, list):
        return "\n".join(c if isinstance(c, str) else c.get("value", "") for c in contents)
    return contents


def labels(result):
    if result is None:
        return []
    items = result["items"] if isinstance(result, dict) else result
    return [i["label"] for i in items]


def questions(text, main):
    q = []
    def define(what, needle, offset, file, target):
        q.append((what, "textDocument/definition", find(text, needle, offset), lambda r: (file, find(text, target)[0]) in locations(r)))
    define("\\vect used in math goes to its \\newcommand", "\\vect{x}", 2, main.name, "\\newcommand{\\vect}")
    define("\\alias goes to the \\let", "\\alias{y}", 2, main.name, "\\let\\alias")
    define("\\bang, defined under ! as escape", "\\bang,", 2, main.name, "!def!bang")
    define("\\built, defined through \\csname", "\\built,", 2, main.name, "\\expandafter\\def\\csname built")
    q.append(("\\my@helper outside \\makeatletter is \\my followed by text: not the \\def of \\my@helper",
              "textDocument/definition", find(text, "\\my@helper.", 2),
              lambda r: (main.name, find(text, "\\def\\my@helper")[0]) not in locations(r)))
    define("\\ref{sec:intro} goes to its \\label", "\\ref{sec:intro}", 7, main.name, "\\label{sec:intro}")
    define("\\ref{mem:deep} goes to the macro call that made the label", "\\ref{mem:deep}", 8, main.name, "\\remember{deep}")
    q.append(("\\section goes to the class that defines it", "textDocument/definition", find(text, "\\section{Intro}", 2),
              lambda r: any(f == "article.cls" for f, _ in locations(r))))
    def hover(what, needle, offset, expect):
        q.append((what, "textDocument/hover", find(text, needle, offset), lambda r: expect in hover_text(r)))
    hover("hover on \\vect shows its meaning", "\\vect{x}", 2, "#1->\\mathbf {#1}")
    hover("hover on \\twoargs shows its delimited parameter text", "\\twoargs a", 2, "#1.#2;")
    hover("hover on \\ref{sec:intro} shows the number it typeset", "\\ref{sec:intro}", 7, "1")
    def complete(what, needle, offset, present, absent=()):
        q.append((what, "textDocument/completion", find(text, needle, offset),
                  lambda r: all(p in labels(r) for p in present) and not any(a in labels(r) for a in absent)))
    complete("completion in \\ref offers both labels, the one made by \\remember too", "\\ref{sec:intro}", 6, ["sec:intro", "mem:deep"])
    complete("completion in \\begin offers the document's environment", "\\begin{note}", 8, ["note"])
    complete("completion of \\bu offers \\built, made by \\csname", "\\built,", 3, ["\\built"])
    complete("completion of \\my outside \\makeatletter does not offer \\my@helper", "\\my@helper.", 3, [], ["\\my@helper", "my@helper"])
    return q


def diagnostic_lines(server, path):
    return sorted({d["range"]["start"]["line"] for d in server.diagnostics.get(path.as_uri(), []) if d.get("severity") == 1})


def run(fastex, texlab, root, main):
    text = main.read_text()
    servers = [Server("fastex", [fastex, "lsp", "--stdio"], root), Server("texlab", [texlab], root)]
    for s in servers:
        s.notify("textDocument/didOpen", {"textDocument": {"uri": main.as_uri(), "languageId": "latex", "version": 1, "text": text}})
    fastex_server = servers[0]
    fastex_server.wait_for_log("fastex: language index", 1)
    lines = text.split("\n")
    for version, edit in ((2, " "), (3, "")):
        change = {"range": {"start": {"line": len(lines) - 2, "character": 0}, "end": {"line": len(lines) - 2, "character": 0 if edit else 1}}, "text": edit}
        for s in servers:
            s.notify("textDocument/didChange", {"textDocument": {"uri": main.as_uri(), "version": version}, "contentChanges": [change]})
        fastex_server.wait_for_log("fastex: language index", version)
    time.sleep(2)
    results = []
    for what, method, at, correct in questions(text, main) if main.name == "cases.tex" else []:
        row = [what]
        for s in servers:
            params = position(main, at)
            if method == "textDocument/references":
                params["context"] = {"includeDeclaration": True}
            result, ms = s.request(method, params)
            row.append(("yes" if correct(result) else "no", ms))
        results.append(row)
    error_line = find(text, "\\undefinedthing")[0] if "\\undefinedthing" in text else None
    row = ["the undefined control sequence is an error at its line"]
    for s in servers:
        row.append(("yes" if error_line in diagnostic_lines(s, main) else "no", 0))
    if error_line is not None:
        results.append(row)
    for s in servers:
        s.stop()
    return results


def main():
    fastex, texlab = str(Path(sys.argv[1]).resolve()), str(Path(sys.argv[2]).expanduser().resolve())
    documents = [Path(d).resolve() for d in sys.argv[3:]]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        cases = root / "cases.tex"
        cases.write_text(CASES)
        rows = run(fastex, texlab, root, cases)
        print("| question | fastex | texlab |")
        print("|---|---|---|")
        for what, f, t in rows:
            print(f"| {what} | {f[0]} ({f[1]:.0f} ms) | {t[0]} ({t[1]:.0f} ms) |")
        for doc in documents or sorted((Path(__file__).parent.parent / "tests" / "corpus").glob("*.tex")):
            target = root / doc.name
            shutil.copy(doc, target)
            fx = Server("fastex", [fastex, "lsp", "--stdio"], root)
            tl = Server("texlab", [texlab], root)
            text = target.read_text()
            for s in (fx, tl):
                s.notify("textDocument/didOpen", {"textDocument": {"uri": target.as_uri(), "languageId": "latex", "version": 1, "text": text}})
            fx.wait_for_log("fastex: language index", 1)
            time.sleep(2)
            counts = []
            for s in (fx, tl):
                ds = s.diagnostics.get(target.as_uri(), [])
                symbols, _ = s.request("textDocument/documentSymbol", {"textDocument": {"uri": target.as_uri()}})
                counts.append((len([d for d in ds if d.get("severity") == 1]), len(ds), len(symbols or [])))
                s.stop()
            print(f"| {doc.name}: errors, diagnostics, top-level symbols | {counts[0]} | {counts[1]} |")


if __name__ == "__main__":
    main()
