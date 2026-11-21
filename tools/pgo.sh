#!/bin/sh
# Usage: tools/pgo.sh
#
# Builds fastex and fastex-tex with profile-guided optimisation, as docs/pgo.md
# describes: an instrumented build runs the training documents of
# tools/pgo-training.txt, and the release build is then made again with the
# profile it wrote. The binaries land in target/pgo/release.
set -eu
cd "$(dirname "$0")/.."

host=$(rustc -vV | sed -n 's/^host: //p')
profdata="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"
if [ ! -x "$profdata" ]; then
    echo "tools/pgo.sh: $profdata is missing; rustup installs it with: rustup component add llvm-tools" >&2
    exit 1
fi

pgo="$PWD/target/pgo"
rm -rf "$pgo/profiles"
mkdir -p "$pgo/profiles"
packages="-p fastex-view -p fastex-core -p fastex-pgo"

RUSTFLAGS="${RUSTFLAGS:-} -Cprofile-generate=$pgo/profiles" \
    cargo build --release --bins $packages --target-dir "$pgo/instrumented"
"$pgo/instrumented/release/fastex-pgo-train" tools/pgo-training.txt
"$profdata" merge -o "$pgo/fastex.profdata" "$pgo/profiles"

RUSTFLAGS="${RUSTFLAGS:-} -Cprofile-use=$pgo/fastex.profdata" \
    cargo build --release --bins $packages --target-dir "$pgo"
echo "tools/pgo.sh: built $pgo/release/fastex and $pgo/release/fastex-tex"
