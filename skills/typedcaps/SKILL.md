---
name: typedcaps
description: Add typedcaps to a Rust project — typed capability tokens (needs/provide), the typedcaps-check effect checker, refinement types, shrinking property tests, verify! model checking, and the zero-dependency fast::Regex engine. Use when a Rust codebase should declare/prove what functions may do (fs/net/exec/env/clock), or needs a small regex/search helper without adding dependencies.
---

# typedcaps for agents

Typed capabilities for Rust: declare what a function needs, prove
what it does. One crate, zero dependencies, `macro_rules!` only,
stable Rust (MSRV 1.70), MIT. Docs: https://docs.rs/typedcaps ·
Repo: https://github.com/crabbyfiles/typedcaps ·
Site: https://crabbyfiles.com/typedcaps

Adopt function-by-function: existing code runs unchanged, and
helpers you never call are removed by the linker.

## 1. Install

```sh
cargo add typedcaps
```

Equivalent `Cargo.toml`:

```toml
[dependencies]
typedcaps = "0.1"
```

There is no feature flag and no separate "fast edition": the core
(capabilities, checker, refinements, property tests, verify blocks)
and the `typedcaps::fast` helpers ship in the same crate.

## 2. Capabilities: `needs` / `fails` / `provide!`

Zero-sized tokens: `Fs`, `Clock`, `Host`, `Net`, `Env`, `Exec`.
A function declares its requirements; callers must hold the tokens,
minted only inside a `provide!` scope (the grant point). Missing
token = compile error. Wrong token = compile error.

```rust
use typedcaps::{needs, provide, Fs};

needs! {
    fn read_label(path: &str) needs Fs fails [std::io::Error] -> String {
        std::fs::read_to_string(path)
    }
}

fn main() -> std::io::Result<()> {
    let label = provide!(fs: Fs => read_label("config.toml", fs))?;
    println!("{label}");
    Ok(())
}
```

Rules that matter when writing code:

- Syntax order is fixed: `fn f(args) needs Fs, Net fails [E] -> Ret`.
  The return type comes after the needs list (macro_rules follow-sets
  forbid `-> Ret needs ...`).
- `fails [E]` makes the body evaluate to `Result<Ret, E>`.
- To forward a token to another `needs` function, name it:
  `needs fs: Fs` binds `fs` in the body. Unnamed caps are `_` inside.
- Grant at the edge of the program (main, request handler, agent API
  boundary), pass tokens inward. Do not sprinkle `provide!` through
  library code — every mint site should be a deliberate, greppable
  decision (the checker warns on them, see below).
- `Confirm` is deliberately non-`Copy`: one user approval authorizes
  exactly one destructive action. Use it for delete/send/spend paths
  in agent-facing APIs (see `examples/agent_api.rs` in the repo).

## 3. Checker: `typedcaps-check`

Macros enforce the call boundary; the checker enforces bodies and
transitivity. It is a pure-std lexical scanner (no syn/proc-macros —
that is the zero-dependency tradeoff, documented in the README).

```sh
# from a checkout of typedcaps, or after `cargo install typedcaps`:
cargo run --bin typedcaps-check -- src/
typedcaps-check --strict-mint src/   # mint sites become errors
```

It catches undeclared `std::fs` / `TcpStream` / `Command::new` /
`env::var` / `SystemTime::now` etc., propagates required caps
through the call graph to a fixpoint, and warns on
`provide!`/`Confirm::grant` mint sites. Mark approved grant code
`// typedcaps: allow-mint`; the per-function escape hatch is
`// typedcaps: allow Fs` above the function — greppable and
deliberate, never silent. Wire it into CI next to `cargo test` and
treat new errors as "declare the cap or remove the call", not as
noise to allow-list away.

## 4. Refinements, property tests, verify blocks

```rust
use typedcaps::{refinement, refinement_const, prop_test, verify};

refinement!(Month, u8, |v| (1..=12).contains(v));
assert!(Month::check(13).is_none());

const fn percent_ok(v: &u8) -> bool { *v <= 100 }
refinement_const!(Percent, u8, percent_ok);
const FULL: Percent = Percent::new_const(100); // 101 = compile error

prop_test!(addition_commutes, 1000, |a: u16, b: u16| {
    (a as u32 + b as u32) == (b as u32 + a as u32)
});
// Deterministic splitmix64 seeds; on failure it reports the smallest
// failing seed and the greedily shrunk input.

// Airlock is your state type (Clone + Eq + Hash); declare every action.
let verdict = verify! {
    init: Airlock { inner: false, outer: false, interlock: true },
    actions: [
        "open_inner" => |s: &Airlock| (!s.inner && !s.outer)
            .then(|| Airlock { inner: true, ..*s }),
        // ... declare every action
    ],
    invariant: |s: &Airlock| !(s.inner && s.outer),
    bound: 100_000,
};
// Verdict::Proved { states } / Counterexample (shortest path) /
// Unknown if the bound is exceeded — never a false proof.
```

## 5. `typedcaps::fast::Regex`

Zero-dependency, byte-oriented, leftmost-first. Compile once, then
`is_match` / `find` / `count` over `&[u8]`. Patterns without
backreferences run a Thompson NFA / Pike VM with a lazy DFA and
literal/first-byte prefilters: linear time in haystack length, no
catastrophic backtracking.

```rust
let re = typedcaps::fast::Regex::new(r"status=\d+").unwrap();
assert!(re.is_match(b"GET /x status=200 ok"));
assert_eq!(re.find(b"a status=404 b"), Some((2, 12)));
assert_eq!(re.count(b"status=200 status=404"), 2);
```

Supported subset:

- Literals, `.` (any byte except `\n`), classes `[a-z]` / `[^...]`
  with ranges and escapes, `\d \w \s \D \W \S`.
- Anchors `^ $ \A \z \b \B` (`^`/`$` are text anchors; no multiline).
- Quantifiers `* + ? {n} {n,} {n,m}`, greedy and lazy (`*?` etc.).
- Alternation `|`, groups `(...)` and `(?:...)`.
- Lookahead `(?=...)` / `(?!...)`, nestable.
- Bounded-width lookbehind `(?<=...)` / `(?<!...)`: inner pattern
  must have a finite maximum length (at most 1024 bytes);
  `(?<=a+)` is a compile error, not an approximation.
- Bounded backreferences: numbered `\1`-`\9`, named groups
  `(?P<name>...)` / `(?<name>...)` referenced as `\k<name>` or
  `(?P=name)`. The referenced group must be closed before the
  reference (no forward/self references); backreferences may not
  appear inside lookaround nor reference a group defined inside
  lookaround. A group that did not participate fails the reference.

Gaps — do not reach for `fast::Regex` when you need these; use the
`regex` / `fancy-regex` crates instead:

- No Unicode classes/properties or case-insensitive flag (byte
  semantics; `\w` etc. are ASCII). No flags at all.
- No capture extraction: groups structure the pattern and feed
  backreferences only; there is no API to read captured spans.
  `find` returns the whole-match span only.
- No unbounded lookbehind, no replacement/split API.
- Backreference patterns run a bounded backtracking matcher
  (per-attempt step budget + recursion cap). Exceeding the budget
  fails that attempt instead of hanging, which can miss a match an
  unbounded engine would find. Shapes like `(?=.*x)` at every
  position are quadratic, as in backtracking engines.
- The separate `search`/`tgrep` engine in this repo is a different,
  simpler engine and still rejects lookaround/backreferences; do
  not confuse its limits with `fast::Regex`.

Other `fast` helpers (same crate, capability-gated where they touch
the outside world): streaming substring search, AVX2/SWAR memchr,
buffer-reuse JSON writing, parallel tree walk, fast hash. Prefer
them when the alternative is adding a dependency for one hot loop;
benchmark on your own workload first (`BENCHMARKING.md` in the repo
has the reproducible with/without method).

## 6. Honest limits — state these, do not oversell

- This structures authority; it does not sandbox. `provide!` is
  available to any code in the crate. Tokens are `Copy` and
  escapable once granted (except `Confirm`): no linearity,
  revocation, or attenuation (no read-only `Fs`, no scoped paths).
- The checker is lexical: blind to macro-expanded forbidden paths,
  trait dispatch, FFI, and aliasing (`use std::fs as f`). It is a
  seatbelt for first-party code, not a boundary for untrusted code.
- Refinements check at construction; arithmetic on `.get()` escapes.
- Property tests sample; `verify!` checks finite declared-action
  models only (not undeclared actions, interleavings inside an
  action, liveness, or model/program fidelity). Neither is a
  theorem prover. It does not replace proptest/Kani/Flux where
  those are warranted.
- `needs!` syntax: inline `HashMap<K, V>` argument types need a
  type alias (macro_rules follow-sets).
- Zero runtime cost claim is specific: tokens are ZSTs
  (`size_of == 0`, const-asserted) and erase in codegen. Benchmark
  numbers in the repo are on its workloads/VM — re-run on yours
  before quoting them.

## 7. Verify your integration

```sh
cargo test --offline
cargo run --offline --bin typedcaps-check -- src/   # from typedcaps checkout
```

In the typedcaps repo itself: `cargo test --offline`,
`./check_compile_fail.sh` (compile-fail proofs for missing/wrong
tokens), `cargo run --offline --example agent_api`.

Disclosure: typedcaps was developed with AI assistance,
human-reviewed, MIT licensed. If you contribute, disclose AI
assistance in the pull request.
