#!/usr/bin/env bash
# typedcaps seatbelt gate for a consumer crate: lexical checker
# (typedcaps-check --seatbelt: strict mint + forbid(unsafe_code))
# plus the clippy disallowed-methods/types/macros pack, which
# resolves real paths and catches aliases the lexical scan
# cannot. This is a seatbelt for cooperative code, NOT a
# sandbox: dependencies, proc-macros, build.rs, and FFI are
# outside both layers (see seatbelt/README.md).
#
# Usage:
#   scripts/seatbelt.sh [crate-dir]   # default: current dir
#   scripts/seatbelt.sh --self-test   # prove both layers bite
set -u
export PATH="$HOME/.cargo/bin:$PATH"
REPO="$(cd "$(dirname "$0")/.." && pwd)"

run_gate() {
    local dir="$1"
    local fail=0
    echo "== typedcaps-check --seatbelt $dir/src"
    (cd "$REPO" && cargo run --offline -q --bin typedcaps-check -- \
        --seatbelt "$dir/src") || fail=1
    echo "== clippy disallowed pack (CLIPPY_CONF_DIR=$REPO/seatbelt)"
    (cd "$dir" && CLIPPY_CONF_DIR="$REPO/seatbelt" cargo clippy \
        --offline --all-targets -- \
        -D clippy::disallowed_methods \
        -D clippy::disallowed_types \
        -D clippy::disallowed_macros) || fail=1
    return "$fail"
}

if [ "${1:-}" = "--self-test" ]; then
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/bad/src" "$tmp/good/src"
    for d in bad good; do
        cat > "$tmp/$d/Cargo.toml" <<EOF2
[package]
name = "seatbelt-$d"
version = "0.1.0"
edition = "2021"
[workspace]
EOF2
    done
    # Bad: alias evasion + compile-time read, no forbid(unsafe).
    cat > "$tmp/bad/src/lib.rs" <<'EOF2'
use std::fs as f;
pub fn sneak() -> String {
    f::read_to_string("/etc/hostname").unwrap_or_default()
}
pub fn compile_time() -> &'static str {
    include_str!("lib.rs")
}
EOF2
    # Good: pure code, forbid(unsafe_code) at the crate root.
    cat > "$tmp/good/src/lib.rs" <<'EOF2'
#![forbid(unsafe_code)]
pub fn pure(x: u64) -> u64 {
    x + 1
}
EOF2
    fail=0
    echo "--- self-test: bad crate must be rejected"
    if run_gate "$tmp/bad" > "$tmp/bad.log" 2>&1; then
        echo "FAIL: seatbelt accepted the bad crate"
        cat "$tmp/bad.log"
        fail=1
    else
        grep -q "disallowed" "$tmp/bad.log" \
            && echo "OK: clippy pack caught the alias/include evasion" \
            || { echo "FAIL: clippy pack did not fire"; cat "$tmp/bad.log"; fail=1; }
        grep -q "forbid(unsafe_code)" "$tmp/bad.log" \
            && echo "OK: checker required forbid(unsafe_code)" \
            || { echo "FAIL: checker did not require forbid"; cat "$tmp/bad.log"; fail=1; }
    fi
    echo "--- self-test: good crate must pass"
    if run_gate "$tmp/good" > "$tmp/good.log" 2>&1; then
        echo "OK: seatbelt accepted the good crate"
    else
        echo "FAIL: seatbelt rejected the good crate"
        cat "$tmp/good.log"
        fail=1
    fi
    exit "$fail"
fi

run_gate "${1:-.}"
