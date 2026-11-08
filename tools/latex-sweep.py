#!/usr/bin/env python3
"""Differential sweep of real LaTeX documents: pdfLaTeX (the oracle) against fastex.

    tools/latex-sweep.py select [-j N] [--per-package K]
        Picks documents from TeX Live's doc/latex tree that pdflatex builds cleanly in
        DVI mode, and writes them to tools/latex-sweep-corpus.txt.
    tools/latex-sweep.py run [-j N] [--timeout S] [--work DIR] [--save NAME] [--before NAME] [FILTER ...]
        Builds every corpus document twice with each engine (the second run reads the
        first run's .aux) and compares the DVI files and the logs.

Each document is copied into DIR/docs/<id>/run and built there, so both engines see
the same paths; the results are kept in .../pdftex and .../fastex. pdflatex's results
are reused across sweeps. fastex runs in tools' worker (examples/latex-sweep-worker.rs),
which makes the LaTeX format from pdflatex.ini once, in memory.
"""

import argparse
import concurrent.futures
import difflib
import json
import os
import re
import select
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CORPUS = REPO / "tools" / "latex-sweep-corpus.txt"
ENV = dict(os.environ, SOURCE_DATE_EPOCH="1700000000", FORCE_SOURCE_DATE="1")
PDFLATEX_TIMEOUT = 20
MAX_COPY_BYTES = 40 << 20
MAX_FILE_BYTES = 4 << 20
PREFERRED = re.compile(r"(example|sample|demo|test|doc|manual|guide|beispiel|exemple|ejemplo|tutorial|user)", re.I)
EXCLUDED = {
    "duckuments": "random drawings: pdfTeX seeds \\pdfrandomseed from the clock even with SOURCE_DATE_EPOCH",
    "thematicpuzzle": "random drawings, as duckuments",
    "zugferd": "embeds the \\pdffilemoddate of a file the run writes",
    "mcmthesis": "runs extractbb through restricted shell escape",
    "musikui": "runs extractbb through restricted shell escape",
    "feynmf": "needs METAFONT to make fonts during the run",
}
UNSUPPORTED = ("fastex does not ", "not supported yet", "not implemented yet", "This can't happen")


def doc_root():
    out = subprocess.run(["kpsewhich", "-var-value", "TEXMFDIST"], capture_output=True, text=True, check=True)
    return Path(out.stdout.strip()) / "doc" / "latex"


def doc_id(rel):
    if rel.startswith("/"):
        rel = "/".join(Path(rel).parts[-2:])
    return rel.replace("/", "__").removesuffix(".tex")


def copy_tree(src, dst):
    total = 0
    for dirpath, dirnames, filenames in os.walk(src):
        rel = Path(dirpath).relative_to(src)
        (dst / rel).mkdir(parents=True, exist_ok=True)
        for name in filenames:
            p = Path(dirpath) / name
            try:
                size = p.stat().st_size
            except OSError:
                continue
            if size > MAX_FILE_BYTES or not p.is_file():
                continue
            total += size
            if total > MAX_COPY_BYTES:
                raise RuntimeError(f"the directory {src} holds more than {MAX_COPY_BYTES >> 20} MB")
            shutil.copyfile(p, dst / rel / name)


def stage(src_dir, run_dir):
    if run_dir.exists():
        shutil.rmtree(run_dir)
    copy_tree(src_dir, run_dir)


def run_pdflatex(run_dir, main):
    started = time.time()
    for _ in range(2):
        try:
            p = subprocess.run(
                ["pdflatex", "-output-format=dvi", "-interaction=nonstopmode", main],
                cwd=run_dir, env=ENV, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=PDFLATEX_TIMEOUT,
            )
        except subprocess.TimeoutExpired:
            return "timeout", time.time() - started
        code = p.returncode
    return str(code), time.time() - started


def clean_build(run_dir, main):
    stem = Path(main).stem
    log = run_dir / f"{stem}.log"
    if not (run_dir / f"{stem}.dvi").exists() or not log.exists():
        return "no DVI or log"
    text = log.read_text(errors="replace")
    for line in text.splitlines():
        if line.startswith("! "):
            return f"error: {line}"
    if "runsystem(" in text:
        return "uses \\write18"
    return None


def select_one(root, rel, work):
    src = root / rel
    run_dir = work / "select" / doc_id(rel)
    try:
        stage(src.parent, run_dir)
    except (RuntimeError, OSError) as e:
        return rel, str(e), 0
    code, took = run_pdflatex(run_dir, src.name)
    reason = None
    if code != "0":
        reason = f"pdflatex exit {code}"
    else:
        reason = clean_build(run_dir, src.name)
    if reason is None and took > PDFLATEX_TIMEOUT:
        reason = "slow"
    shutil.rmtree(run_dir, ignore_errors=True)
    return rel, reason, took


def candidates(root, per_package, packages):
    by_package = {}
    for dirpath, _, filenames in os.walk(root):
        for name in sorted(filenames):
            if not name.endswith(".tex"):
                continue
            p = Path(dirpath) / name
            try:
                head = p.read_bytes()[:200000].decode("latin-1")
            except OSError:
                continue
            if "\\documentclass" not in head or "\\begin{document}" not in head:
                continue
            rel = str(p.relative_to(root))
            if rel.split("/")[0] in EXCLUDED or (packages and rel.split("/")[0] not in packages):
                continue
            by_package.setdefault(rel.split("/")[0], []).append(rel)
    chosen = []
    for package in sorted(by_package):
        files = sorted(by_package[package], key=lambda r: (not PREFERRED.search(Path(r).name), r.count("/"), r))
        chosen.extend(files[:per_package])
    return chosen


def cmd_select(args):
    root = doc_root()
    work = Path(args.work)
    packages = set(args.packages.split(",")) if args.packages else set()
    keep = []
    if args.add and CORPUS.exists():
        keep = [l.strip() for l in CORPUS.read_text().splitlines() if l.strip()]
    cands = [c for c in candidates(root, args.per_package, packages) if c not in keep]
    print(f"{len(cands)} candidates", flush=True)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for i, (rel, reason, took) in enumerate(pool.map(lambda r: select_one(root, r, work), cands)):
            if reason is None:
                keep.append(rel)
            if i % 50 == 0:
                print(f"  {i}/{len(cands)} checked, {len(keep)} kept", flush=True)
    keep = sorted(set(keep))
    CORPUS.write_text("".join(f"{r}\n" for r in keep))
    print(f"{len(keep)} documents written to {CORPUS}")


class Worker:
    def __init__(self, exe, scratch):
        self.exe, self.scratch, self.proc = exe, scratch, None

    def start(self):
        self.scratch.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen(
            [str(self.exe), str(self.scratch)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=open(self.scratch / "stderr", "ab"), env=ENV, text=True, bufsize=1,
        )
        line = self.proc.stdout.readline()
        if line.strip() != "ready":
            raise RuntimeError(f"the fastex worker did not start; see {self.scratch}")

    def stop(self):
        if self.proc:
            self.proc.kill()
            self.proc.wait()
            self.proc = None

    def job(self, run_dir, main, timeout):
        if self.proc is None:
            self.start()
        self.proc.stdin.write(f"{run_dir}\t{main}\n")
        self.proc.stdin.flush()
        ready, _, _ = select.select([self.proc.stdout], [], [], timeout)
        if not ready:
            self.stop()
            return "timeout", f"no answer within {timeout} s"
        line = self.proc.stdout.readline()
        if not line:
            code = self.proc.wait()
            self.proc = None
            tail = (self.scratch / "stderr").read_text(errors="replace").strip().splitlines()[-3:]
            return "crash", f"the worker died (exit {code}): {' | '.join(tail)}"
        kind, _, rest = line.strip().partition(" ")
        return ("crash", rest) if kind == "panic" else ("ok", rest)


def normalise_log(text):
    lines = text.split("\n")
    start = next((i for i, l in enumerate(lines) if l.startswith("(")), 0)
    text = "\n".join(lines[start:])
    head = " \nHere is how much of TeX's memory you used:\n"
    i = text.find(head)
    if i >= 0:
        j = text.find("stack positions out of ", i)
        if j >= 0:
            k = text.find("\n", j)
            text = text[:i] + text[k + 1 if k >= 0 else len(text):]
    return text


def bop_offsets(dvi):
    if len(dvi) < 16:
        return []
    k = len(dvi) - 1
    while k > 0 and dvi[k] == 223:
        k -= 1
    q = int.from_bytes(dvi[k - 4:k], "big")
    if q + 5 > len(dvi) or dvi[q] != 248:
        return []
    p = int.from_bytes(dvi[q + 1:q + 5], "big", signed=True)
    bops = []
    while 0 <= p < len(dvi) and dvi[p] == 139 and len(bops) < 100000:
        bops.append(p)
        p = int.from_bytes(dvi[p + 41:p + 45], "big", signed=True)
    return bops[::-1]


def dvitype(path):
    try:
        out = subprocess.run(["dvitype", str(path)], capture_output=True, timeout=60, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        return None
    lines = out.stdout.decode("latin-1").splitlines()
    start = next((i for i, l in enumerate(lines) if "beginning of page" in l), len(lines))
    return lines[start:]


def first_hunk(a, b, name_a, name_b, limit=40):
    diff = list(difflib.unified_diff(a, b, name_a, name_b, n=3, lineterm=""))
    if not diff:
        return ""
    out, hunks = [], 0
    for line in diff:
        if line.startswith("@@"):
            hunks += 1
            if hunks > 1:
                break
        out.append(line)
    return "\n".join(out[:limit])


def compare_dvi(pdf_dvi, fx_dvi):
    e, a = pdf_dvi.read_bytes(), fx_dvi.read_bytes()
    if e == a:
        return None
    if len(e) > 15 and len(a) > 15 and e[:14] == a[:14] and e[14] == a[14]:
        k = e[14]
        if e[15 + k:] == a[15 + k:]:
            return None
    first = next((i for i, (x, y) in enumerate(zip(e, a)) if x != y), min(len(e), len(a)))
    bops = bop_offsets(e)
    page = sum(1 for b in bops if b <= first)
    where = f"page {page} of {len(bops)}" if page else "preamble or font definitions"
    excerpt = first_hunk(dvitype(pdf_dvi) or [], dvitype(fx_dvi) or [], "pdftex dvitype", "fastex dvitype")
    return f"DVI differs at byte {first} ({where}; pdftex {len(e)} bytes, fastex {len(a)} bytes)", excerpt


def classify(doc_dir, main, outcome):
    stem = Path(main).stem
    pdf, fx = doc_dir / "pdftex", doc_dir / "fastex"
    pdf_log = (pdf / f"{stem}.log").read_text(errors="replace")
    microtype = "microtype.sty" in pdf_log
    kind, detail = outcome
    if kind != "ok":
        return kind, detail, "", microtype
    fx_log_path = fx / f"{stem}.log"
    fx_log = fx_log_path.read_text(errors="replace") if fx_log_path.exists() else ""
    el, al = normalise_log(pdf_log), normalise_log(fx_log)
    log_hunk = first_hunk(el.split("\n"), al.split("\n"), "pdftex log", "fastex log")
    pdf_errors = {l for l in pdf_log.splitlines() if l.startswith("! ")}
    fx_errors = [l for l in fx_log.splitlines() if l.startswith("! ") and l not in pdf_errors]
    if fx_errors:
        tag = "unsupported" if any(m in fx_errors[0] for m in UNSUPPORTED) else "error"
        return "fastex error", f"{tag}: {fx_errors[0]}", log_hunk, microtype
    dvi_name = f"{stem}.dvi"
    if not (fx / dvi_name).exists():
        return "fastex error", "no DVI written", log_hunk, microtype
    dvi = compare_dvi(pdf / dvi_name, fx / dvi_name)
    if dvi:
        summary, excerpt = dvi
        if log_hunk:
            excerpt += "\n\n" + log_hunk
        return "DVI differs", summary, excerpt, microtype
    if log_hunk:
        first = next((l for l in log_hunk.splitlines()[2:] if l[:1] in "+-"), "")
        return "log differs", first[:200], log_hunk, microtype
    return "identical", "", "", microtype


def sweep_one(root, rel, work, worker, timeout):
    src = root / rel
    doc_dir = work / "docs" / doc_id(rel)
    run_dir = doc_dir / "run"
    pdf_dir, fx_dir = doc_dir / "pdftex", doc_dir / "fastex"
    stamp = doc_dir / "pdftex.stamp"
    if not (pdf_dir.exists() and stamp.exists() and stamp.read_text() == rel):
        stage(src.parent, run_dir)
        code, _ = run_pdflatex(run_dir, src.name)
        if pdf_dir.exists():
            shutil.rmtree(pdf_dir)
        run_dir.rename(pdf_dir)
        if code != "0":
            stamp.unlink(missing_ok=True)
            summary = f"pdflatex exit {code}; it is run again on the next sweep"
            return {"status": "pdflatex failed", "summary": summary, "microtype": False, "seconds": 0}
        stamp.write_text(rel)
    stage(src.parent, run_dir)
    started = time.time()
    outcome = worker.job(run_dir, src.name, timeout)
    took = time.time() - started
    if fx_dir.exists():
        shutil.rmtree(fx_dir)
    run_dir.rename(fx_dir)
    status, summary, excerpt, microtype = classify(doc_dir, src.name, outcome)
    (doc_dir / "report.txt").write_text(f"{rel}: {status}\n{summary}\n\n{excerpt}\n")
    return {"status": status, "summary": summary, "microtype": microtype, "seconds": round(took, 2)}


ORDER = ["identical", "log differs", "DVI differs", "fastex error", "crash", "timeout", "pdflatex failed"]


def table(results):
    counts = {k: 0 for k in ORDER}
    for r in results.values():
        counts[r["status"]] = counts.get(r["status"], 0) + 1
    return counts


def cmd_run(args):
    root = doc_root()
    work = Path(args.work).resolve()
    corpus = [l.strip() for l in Path(args.corpus).read_text().splitlines() if l.strip() and not l.startswith("#")]
    if args.filters:
        corpus = [r for r in corpus if any(f in r for f in args.filters)]
    if not args.no_build:
        subprocess.run(["cargo", "build", "--release", "-q", "-p", "fastex-core", "--example", "latex-sweep-worker"],
                       cwd=REPO, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target"))
    exe = target / "release" / "examples" / "latex-sweep-worker"
    local = threading.local()
    workers = []
    lock = threading.Lock()

    def job(rel):
        if not hasattr(local, "worker"):
            local.worker = Worker(exe, work / "workers" / f"w{threading.get_ident()}")
            with lock:
                workers.append(local.worker)
        try:
            return rel, sweep_one(root, rel, work, local.worker, args.timeout)
        except Exception as e:
            return rel, {"status": "crash", "summary": f"sweep error: {e}", "microtype": False, "seconds": 0}

    results = {}
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for i, (rel, r) in enumerate(pool.map(job, corpus)):
            results[rel] = r
            mark = "" if r["status"] == "identical" else f"  {r['summary'][:150]}"
            print(f"[{i + 1}/{len(corpus)}] {r['status']:<13} {rel}{mark}", flush=True)
    for w in workers:
        w.stop()
    (work / "results").mkdir(parents=True, exist_ok=True)
    (work / "results" / f"{args.save}.json").write_text(json.dumps(results, indent=1, sort_keys=True))
    report(results, args, work)


def report(results, args, work):
    print("\nstatus           count")
    counts = table(results)
    before = None
    if args.before:
        before = json.loads((work / "results" / f"{args.before}.json").read_text())
        before = {k: v for k, v in before.items() if k in results}
        old = table(before)
        print(f"{'':<16} {'before':>6} {'after':>6}")
        for k in ORDER:
            print(f"{k:<16} {old.get(k, 0):>6} {counts.get(k, 0):>6}")
    else:
        for k in ORDER:
            print(f"{k:<16} {counts.get(k, 0):>6}")
    print(f"{'total':<16} {len(results):>6}")
    print("\nremaining failures:")
    for rel, r in sorted(results.items(), key=lambda kv: (ORDER.index(kv[1]["status"]), kv[0])):
        if r["status"] == "identical":
            continue
        tag = " [microtype]" if r["microtype"] else ""
        print(f"  {r['status']:<13} {rel}{tag}: {r['summary'][:160]}")
    print(f"\ndetails: {work}/docs/<id>/report.txt")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sel = sub.add_parser("select")
    sel.add_argument("-j", "--jobs", type=int, default=4)
    sel.add_argument("--per-package", type=int, default=1)
    sel.add_argument("--packages", help="comma-separated package directories to draw from")
    sel.add_argument("--add", action="store_true", help="add to the corpus instead of replacing it")
    sel.add_argument("--work", default=str(REPO / "target" / "latex-sweep"))
    run = sub.add_parser("run")
    run.add_argument("-j", "--jobs", type=int, default=4)
    run.add_argument("--timeout", type=int, default=90)
    run.add_argument("--work", default=str(REPO / "target" / "latex-sweep"))
    run.add_argument("--save", default="latest", help="name the results are saved under")
    run.add_argument("--before", help="earlier results to compare against")
    run.add_argument("--no-build", action="store_true")
    run.add_argument("--corpus", default=str(CORPUS))
    run.add_argument("filters", nargs="*")
    args = ap.parse_args()
    {"select": cmd_select, "run": cmd_run}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
