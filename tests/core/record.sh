#!/bin/sh
# Usage: tests/core/record.sh [CASE ...]
#
# Records pdfTeX's terminal and log output for the cases of
# crates/fastex-core/tests/pdftex_parity.rs, by default for all of them.
set -eu
cd "$(dirname "$0")"
here=$PWD
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
cp "$(kpsewhich plain.tex)" "$(kpsewhich hyphen.tex)" "$work"
[ $# -gt 0 ] || set -- $(ls ./*.tex | sed 's|^\./||; s|\.tex$||')
for name; do
    cp "$name.tex" "$work"
    (cd "$work" && pdftex -ini -etex -interaction=nonstopmode "$name.tex" >"$name.out" || true)
    sed -n "/(\.\/$name\.tex/,\$p" "$work/$name.out" >"$here/expected/$name.term"
    sed -n "/(\.\/$name\.tex/,\$p" "$work/$name.log" >"$here/expected/$name.log"
done
