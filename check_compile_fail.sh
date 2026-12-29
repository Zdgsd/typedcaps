#!/usr/bin/env bash
# Prove the compile-time guarantees: each project under compile_fail/
# must FAIL to build, with the expected error. Exits 0 only if all
# fail for the right reason.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$(mktemp -d)/target"
trap 'rm -rf "$(dirname "$CARGO_TARGET_DIR")"' EXIT

fail=0
check() {
    local dir="$1" expect="$2"
    local out
    out="$(cargo build --offline --manifest-path "compile_fail/$dir/Cargo.toml" 2>&1)"
    local code=$?
    if [ "$code" -eq 0 ]; then
        echo "FAIL: compile_fail/$dir compiled but must not"
        fail=1
        return
    fi
    if ! printf '%s' "$out" | grep -q "$expect"; then
        echo "FAIL: compile_fail/$dir failed, but without expected error /$expect/:"
        printf '%s\n' "$out" | head -n 30
        fail=1
        return
    fi
    echo "OK: compile_fail/$dir rejected as expected:"
    printf '%s\n' "$out" | grep -E '^error' | head -n 3 | sed 's/^/    /'
}

check missing_fs  'this function takes 2 arguments but 1 argument was supplied'
check wrong_token 'mismatched types'
check bad_literal 'Percent refinement violated'
# Strict typestate mode (src/strict.rs)
check strict_undeclared_fs 'capability not granted'
check strict_undeclared_fs 'E0277'
check strict_forge_token 'E0451'
check strict_escape_brand 'lifetime may not live long enough'
check strict_safe_mint 'usage of an `unsafe` block'
check strict_mix_roots 'capability not granted'

if [ "$fail" -eq 0 ]; then
    echo "All compile-fail checks passed."
fi
exit "$fail"
