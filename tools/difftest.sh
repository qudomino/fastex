#!/bin/sh
# Usage: tools/difftest.sh [-v] [--full] [--no-cache] [FILTER...]
set -e
cd "$(dirname "$0")/.."
exec cargo test --release -q -p fastex-core --test diff -- "$@"
