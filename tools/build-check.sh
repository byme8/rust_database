#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

set -- src
if [ -d tests ]; then set -- "$@" tests; fi
if [ -d examples ]; then set -- "$@" examples; fi
find "$@" -type f -name '*.rs' -exec awk '
    FNR == 257 { print FILENAME ": exceeds 256 lines"; failed = 1 }
    END { exit failed }
' {} +
cargo fmt --check
cargo lint
cargo build
cargo test
cargo clippy --all-targets --no-default-features -- -D warnings
cargo build --no-default-features
cargo test --no-default-features
cargo build --release
