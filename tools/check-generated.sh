#!/bin/sh
# Usage: tools/check-generated.sh [path/to/pdftex.web]
# Without a path, fetches the pdftex.web of the oracle, TeX Live svn r74609 (pdfTeX 1.40.27).
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
web=${1:-}
if [ -z "$web" ]; then
  web="$tmp/pdftex.web"
  curl -sSfL -o "$web" https://raw.githubusercontent.com/TeX-Live/texlive-source/svn74609/texk/web2c/pdftexdir/pdftex.web
fi
mkdir "$tmp/out"
python3 -I "$root/tools/gen_primitives.py" "$web" "$tmp/out"
status=0
for f in cmd.rs codes.rs primitives.rs; do
  if ! diff -u "$root/crates/fastex-core/src/$f" "$tmp/out/$f"; then
    echo "crates/fastex-core/src/$f differs from tools/gen_primitives.py's output" >&2
    status=1
  fi
done
exit $status
