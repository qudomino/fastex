#!/bin/sh
# Measures what caching costs (docs/research.md, "What caching costs"): builds fastex-tex three ways and prints tables.
# Usage: tools/bench-caching.sh [interp|checkpoint|all] [program-name-filter ...]
# Environment: FASTEX_BENCH_RUNS (repetitions, min is reported), FASTEX_BENCH_SCALE (work multiplier),
# FASTEX_BENCH_SET (micro, the default, or texlive for the etex.src, expl3 and TikZ workloads).
set -eu
cd "$(dirname "$0")/.."
which=${1:-all}
[ $# -gt 0 ] && shift

cargo build --release -q -p fastex-core --bin fastex-tex
cargo build --release -q -p fastex-core --bin fastex-tex --features no-journal --target-dir target/no-journal
cargo build --release -q -p fastex-core --bin fastex-tex --features stats --target-dir target/stats

if [ "$which" = interp ] || [ "$which" = all ]; then
    FASTEX_TEX="$PWD"/target/release/fastex-tex \
    FASTEX_TEX_NO_JOURNAL="$PWD"/target/no-journal/release/fastex-tex \
    FASTEX_TEX_STATS="$PWD"/target/stats/release/fastex-tex \
        cargo bench -q -p fastex-core --bench interp -- "$@"
fi
if [ "$which" = checkpoint ] || [ "$which" = all ]; then
    cargo bench -q -p fastex-core --bench checkpoint -- "$@"
fi
