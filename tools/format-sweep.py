#!/usr/bin/env python3
"""Formats real LaTeX documents and requires that nothing but the source changes.

    tools/format-sweep.py FASTEX WORKER [-j N] [--work DIR] [--every N] [--only TEXT,...] [--skip TEXT,...]
            [--extra] [--width N]
        Opens each document of tools/latex-sweep-corpus.txt (with --extra also the multi-file
        and long ones of tools/lsp-sweep.py) in `fastex lsp` and formats every file of it,
        those of its bibliography included.
        Then it requires that
          - only white space changed, and formatting a second time changes nothing;
          - the server gave no warning that a page of the preview changed;
          - no panic and no wrong incremental build was reported on standard error;
          - WORKER, the example latex-sweep-worker of fastex-core, makes the same DVI file
            from the formatted copy as from the original.
        With --width the lines get as long as `line-width = N` in fastex.toml says.

Each document is copied to DIR/<id>/original and DIR/<id>/formatted. Failures are printed and
written to DIR/failures.jsonl; `diff -r` of the two copies shows what formatting did.
"""

import argparse
import concurrent.futures
import importlib.util
import json
import shutil
import statistics
import subprocess
import threading
import traceback
from pathlib import Path

from lsp_client import Server, ServerDied

HERE = Path(__file__).resolve().parent
SOURCES = {".tex", ".ltx", ".sty", ".cls", ".bib"}
SETTLES_WITHIN = 900


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


LSP = load("lsp-sweep")
SWEEP = LSP.SWEEP


class Worker:
    """Builds documents to DVI files with fastex, twice each."""

    def __init__(self, command, scratch):
        scratch.mkdir(parents=True, exist_ok=True)
        self.process = subprocess.Popen([command, scratch], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, text=True, env=SWEEP.ENV)
        self.process.stdout.readline()

    def dvi(self, main):
        self.process.stdin.write(f"{main.parent}\t{main.name}\n")
        self.process.stdin.flush()
        reply = self.process.stdout.readline().strip()
        made = main.with_suffix(".dvi")
        return reply, made.read_bytes() if made.exists() else None


def staged(rel, directory):
    source = SWEEP.doc_root() / rel
    if directory.exists():
        shutil.rmtree(directory)
    SWEEP.copy_tree(source.parent, directory)
    return directory.resolve() / source.name


class Formatting:
    def __init__(self, args, rel, worker):
        self.args, self.rel, self.worker = args, rel, worker
        self.problems = []
        self.times = []
        self.files = self.changed = self.refused = 0

    def problem(self, kind, what, file=None):
        self.problems.append({"document": self.rel, "file": file and file.name, "kind": kind, "what": what[:800]})

    def request(self, editor, path):
        params = {"textDocument": {"uri": path.as_uri()}, "options": {"tabSize": 2, "insertSpaces": True}}
        return editor.server.reply_to("textDocument/formatting", params, 120)

    def format(self, editor, path):
        before = editor.buffers[path].text
        reply, _ = self.request(editor, path)
        if "error" in reply:
            message = reply["error"]["message"]
            if path.suffix == ".bib" and "has an error" in message:
                self.refused += 1
            elif "does not read it" not in message:
                self.problem("error reply", message, path)
            return
        _, ms = self.request(editor, path)
        self.times.append((ms, len(before.splitlines()), f"{self.rel}: {path.name}"))
        self.files += 1
        edits = reply["result"]
        if not edits:
            return
        after = editor.buffers[path].edited(edits)
        if "".join(before.split()) != "".join(after.split()):
            self.problem("text", "more than white space changed", path)
        self.changed += 1
        shown = len(editor.server.shown)
        editor.changed()
        changes = [{"range": e["range"], "text": e["newText"]} for e in reversed(edits)]
        editor.versions[path] += 1
        editor.server.notify("textDocument/didChange", {
            "textDocument": {"uri": path.as_uri(), "version": editor.versions[path]}, "contentChanges": changes})
        editor.buffers[path] = LSP.Buffer(after)
        path.write_text(after, encoding="utf-8", newline="")
        if not editor.settle(SETTLES_WITHIN):
            self.problem("timeout", "no build after formatting", path)
            return
        again, _ = self.request(editor, path)
        for message in editor.server.shown[shown:]:
            self.problem("warning", message, path)
        if "error" in again:
            self.problem("error reply", f"the second time: {again['error']['message']}", path)
        elif again["result"]:
            twice = editor.buffers[path].edited(again["result"])
            lines = [f"{a!r} -> {b!r}" for a, b in zip(after.splitlines(), twice.splitlines()) if a != b]
            self.problem("not stable", f"{len(again['result'])} edits the second time: {lines[:2]}", path)

    def run(self):
        directory = self.args.work / SWEEP.doc_id(self.rel)
        original = staged(self.rel, directory / "original")
        main = staged(self.rel, directory / "formatted")
        text = LSP.decoded(main)
        if text is None:
            self.problem("skipped", "the main file is not UTF-8")
            return
        if self.args.width:
            (main.parent / "fastex.toml").write_text(f"line-width = {self.args.width}\n")
        with (directory / "stderr.txt").open("w") as stderr:
            server = Server("fastex", [self.args.fastex, "lsp", "--main", str(main)], main.parent,
                            {"debounceMs": 10}, SWEEP.ENV, stderr)
        try:
            editor = LSP.Editor(server, main, text)
            if not editor.settle(SETTLES_WITHIN):
                self.problem("timeout", "no first build")
                return
            others = [p for p in sorted(main.parent.rglob("*")) if p.suffix in SOURCES and p != main and p.is_file()]
            others = [p for p in others[:self.args.files] if LSP.decoded(p) is not None]
            for path in others:
                editor.changed()
                editor.open(path, LSP.decoded(path))
            if others:
                editor.settle(SETTLES_WITHIN)
            for path in [main, *others]:
                self.format(editor, path)
        except (ServerDied, TimeoutError, ValueError) as error:
            self.problem("failure", f"{type(error).__name__}: {error}")
            return
        finally:
            server.stop()
            for line in (directory / "stderr.txt").read_text(errors="replace").splitlines():
                if "panicked" in line or "build wrong" in line:
                    self.problem("standard error", line)
        (reply, before), (again, after) = self.worker.dvi(original), self.worker.dvi(main)
        if reply != again:
            self.problem("outcome", f"{reply} before, {again} after")
        elif before != after:
            self.problem("pages", "the DVI files differ")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("fastex")
    parser.add_argument("worker")
    parser.add_argument("-j", type=int, default=4)
    parser.add_argument("--work", type=Path, default=Path.home() / "scratch" / "fastex-format-sweep")
    parser.add_argument("--every", type=int, default=1)
    parser.add_argument("--files", type=int, default=40, help="the most files besides the main one to format")
    parser.add_argument("--only", type=lambda s: s.split(","))
    parser.add_argument("--skip", type=lambda s: s.split(","), default=[], help="as --only, such as documents that need much memory")
    parser.add_argument("--extra", action="store_true")
    parser.add_argument("--width", type=int, help="the longest lines, 80 columns by default")
    args = parser.parse_args()
    args.fastex, args.worker = (str(Path(p).resolve()) for p in (args.fastex, args.worker))
    args.work.mkdir(parents=True, exist_ok=True)
    rels = set(SWEEP.CORPUS.read_text().split()) | (set(LSP.MULTI_FILE) | set(LSP.LONG) if args.extra else set())
    rels = [r for r in sorted(rels) if (not args.only or any(f in r for f in args.only)) and not any(f in r for f in args.skip)][::args.every]
    own = threading.local()
    runs = []

    def run(rel):
        if not hasattr(own, "worker"):
            own.worker = Worker(args.worker, args.work / f"worker-{threading.get_ident()}")
        formatting = Formatting(args, rel, own.worker)
        try:
            formatting.run()
        except Exception:
            formatting.problem("failure", traceback.format_exc()[-700:])
        return formatting

    with (args.work / "failures.jsonl").open("w") as out:
        with concurrent.futures.ThreadPoolExecutor(args.j) as pool:
            for formatting in pool.map(run, rels):
                runs.append(formatting)
                for problem in formatting.problems:
                    print(json.dumps(problem), flush=True)
                    out.write(json.dumps(problem) + "\n")
                    out.flush()
    failed = [r for r in runs if any(p["kind"] != "skipped" for p in r.problems)]
    skipped = [r for r in runs if any(p["kind"] == "skipped" for p in r.problems)]
    print(f"{len(runs)} documents, {len(skipped)} skipped, {len(failed)} failed; "
          f"{sum(r.changed for r in runs)} of {sum(r.files for r in runs)} files changed, "
          f"{sum(r.refused for r in runs)} .bib files with an error refused")
    times = sorted((t for r in runs for t in r.times), reverse=True)
    if times:
        print(f"a request took {statistics.median(t[0] for t in times):.0f} ms in the median; the longest:")
        for ms, lines, name in times[:8]:
            print(f"  {ms:.0f} ms for {lines} lines  {name}")


if __name__ == "__main__":
    main()
