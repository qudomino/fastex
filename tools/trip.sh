#!/bin/sh
# Usage: tools/trip.sh [xtrip|etrip...]
set -e
cd "$(dirname "$0")/.."
exec cargo test --release -q -p fastex-core --test trip -- "$@"
