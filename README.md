# typedcaps

[![crates.io](https://img.shields.io/crates/v/typedcaps.svg?style=flat&cacheSeconds=300)](https://crates.io/crates/typedcaps) [![downloads](https://img.shields.io/crates/d/typedcaps.svg?style=flat&cacheSeconds=300)](https://crates.io/crates/typedcaps) [![docs.rs](https://docs.rs/typedcaps/badge.svg?style=flat)](https://docs.rs/typedcaps) [![CI](https://github.com/crabbyfiles/typedcaps/actions/workflows/ci.yml/badge.svg?branch=main&style=flat)](https://github.com/crabbyfiles/typedcaps/actions/workflows/ci.yml) [![license](https://img.shields.io/crates/l/typedcaps.svg?style=flat&cacheSeconds=86400)](LICENSE)

**Typed capabilities for Rust: declare what a function needs, prove what it does.**

MIT licensed. Zero dependencies, `macro_rules!` only, works offline in
any Cargo project. Inspired by the Blood language's effects/verification
ideas, implemented as a layer on stable Rust — no Blood installed, no
runtime cost, rustc soundness underneath.

```toml
[dependencies]
typedcaps = "0.1"
```

**Status:** v0.1.2 published on crates.io (2026-12-28), CI green
(stable + MSRV 1.70 + fmt/clippy + docs), MIT, zero dependencies.
Docs live at https://docs.rs/typedcaps.

## One crate, not two versions

typedcaps is a **single crate**. There is no separate "fast
edition", no feature flag to enable, and no second package:

- **Core** — capability tokens, checker, refinements, property
  tests, verify blocks (sections 1-6 below).
- **`typedcaps::fast` module** — optional-to-call fast helpers
  (streaming substring search, AVX2/SWAR memchr, buffer-reuse JSON,
  parallel tree walk, fast hash) in the same crate, always included.

Existing Rust programs run unchanged; adopt guarantees
function-by-function. Helpers you never call are removed by the
linker, so the `fast` module costs nothing when unused.

## Features

### 1. Capabilities: `needs` / `fails` / `provide!`

Zero-sized tokens `Fs`, `Clock`, `Host`, `Net`, `Env`, `Exec`. A
function declares requirements; callers must hold the tokens, minted
only inside a `provide!` scope (the grant point).

```rust
needs! {
    fn read_label(path: &str) needs Fs fails [std::io::Error] -> String {
        std::fs::read_to_string(path)
    }
}
let label = provide!(fs: Fs => read_label("config.toml", fs));
```

Missing token = compile error. Wrong token = compile error.
(`compile_fail/` + `./check_compile_fail.sh` prove both.)

### 2. Checker: `typedcaps-check`

Macros enforce the call boundary; the checker enforces bodies and
transitivity. Pure-std lexical scanner (no syn — see tradeoff below):

```sh
cargo run --bin typedcaps-check -- src/
# src/lib.rs:42: error: fn `sneaky` uses Fs (`std::fs`) but does not declare `needs Fs`
# src/lib.rs:57: error: fn `top` transitively needs Fs via `middle` but does not declare `needs Fs`
```

Catches undeclared `std::fs` / `TcpStream` / `Command::new` /
`env::var` / `SystemTime::now` etc., propagates required caps through
the call graph to a fixpoint, and warns on `provide!`/`Confirm::grant`
mint sites (`--strict-mint` makes them errors; mark approval code
`// typedcaps: allow-mint`). Escape hatch: `// typedcaps: allow Fs`
above a function — greppable, deliberate.

### 3. Refinement types

```rust
refinement!(Month, u8, |v| (1..=12).contains(v));
Month::check(13) // None
const fn percent_ok(v: &u8) -> bool { *v <= 100 }
refinement_const!(Percent, u8, percent_ok);
const FULL: Percent = Percent::new_const(100); // 101 = compile error
```

### 4. Property tests with shrinking

```rust
prop_test!(addition_commutes, 1000, |a: u16, b: u16| {
    (a as u32 + b as u32) == (b as u32 + a as u32)
});
```

Deterministic splitmix64 seeds; failure reports smallest failing seed
and shrunk input (greedy shrink; exact threshold found in tests).

### 5. Verify blocks (model checking)

```rust
let verdict = verify! {
    init: Airlock { inner: false, outer: false, interlock: true },
    actions: [
        "open_inner" => |s: &Airlock| (!s.inner && !s.outer)
            .then(|| Airlock { inner: true, ..*s }),
        // ...
    ],
    invariant: |s: &Airlock| !(s.inner && s.outer),
    bound: 100_000,
};
// Verdict::Proved { states: 3 } — or Counterexample with shortest path,
// or Unknown if the bound is exceeded (no false proof).
```

Explicit-state BFS. Proves the invariant on all states reachable via
declared atomic actions. Does not prove undeclared actions,
interleavings inside an action, liveness, or model/program fidelity.

### 6. Confirmation tokens + view aliases

`Confirm` is deliberately non-`Copy`: one user approval authorizes
exactly one destructive action (see `examples/agent_api.rs`).
`View<'a, T>`, `ViewStr<'a>` etc. hide `&` at call sites.

## Benchmarks vs Blood and plain Rust

Three-way, identical inputs/outputs, interleaved (full methodology
and honest losses in [BENCHMARKS.md](BENCHMARKS.md)):

| workload | Blood 0.0.25 | plain Rust | Rust+typedcaps (fast helpers) |
|---|---|---|---|
| search 50MB | 45.9ms | 83.2ms | **18.7ms** (streaming) |
| tree walk 10k | 30.4ms | 23.8ms | **8.6ms** (parallel) |
| JSON 100k | 15.9ms | 21.0ms | **10.6ms** |
| hash 100MB (FNV) | 286.7ms | 284.9ms | 287.5ms (tie) |
| binary (stripped) | **275KB** | 313KB | 282KB (hello, opt-z) |

`typedcaps::fast` ships zero-dependency streaming substring search
(read+search in 1MiB chunks, never materializes the file - 2.5x
Blood here), AVX2/SWAR memchr, buffer-reuse JSON, parallel walk,
and a fast hash, gated behind the same capability tokens. Blood
still wins binary size (smaller runtime than Rust std; typedcaps
itself adds ~0 - see BENCHMARKS.md) and JSON ergonomics (one-line
derive vs specialized writer).

## Zero runtime cost

Tokens are ZSTs (`size_of == 0`, const-asserted). In the release bench
binary the token-taking and plain hash functions are identical-code
folded into one function — the token parameter is erased entirely.
Timing (`cargo run --release --example bench`, interleaved rounds):
median ratio caps/plain ≈ 0.91–1.03 across runs on a contended VM —
no measurable difference; the codegen identity is the real proof.

## Benchmark it yourself

Standard reproducible with/without comparison — search/walk/JSON/hash/
startup/binary, plain vs typedcaps vs fast, identical outputs verified,
interleaved rounds, settings matrix (threads/chunk/dataset), JSON+markdown
reports: see [BENCHMARKING.md](BENCHMARKING.md). Run it on your program
and report via the Benchmark results issue template.

## Checker tradeoff: why no syn/proc-macros

| Option | Pros | Cons |
|---|---|---|
| **Chosen: macro_rules + pure-std lexical checker** | Zero deps (Crabby audited-deps rule: nothing to audit/pin), offline, fast, simple | Lexical: blind to macro-expanded forbidden paths, trait dispatch, FFI, aliasing (`use std::fs as f`) |
| syn/quote/proc-macro2 attribute | Real AST, better spans, body rewriting | 3 deps to justify/pin/audit, proc-macro compile cost, still blind to cross-crate/trait dispatch without rustc internals |
| rustc driver / lint pass | True name resolution | Nightly-only, brittle, months of maintenance |

The lexical checker is a seatbelt for first-party code, not a sandbox
for untrusted code. If typedcaps ever needs to police untrusted code,
that is a rustc-driver project, not a macro project.

## Honest limits

- Tokens are `Copy` and escapable once granted (except `Confirm`);
  no linearity/revocation/attenuation (no read-only `Fs`, scoped paths).
- `provide!` is available to any code: this structures authority, it
  does not sandbox. Mint-site warnings + `--strict-mint` keep grants
  visible and greppable.
- Refinements check at construction; arithmetic on `.get()` escapes.
- Property tests sample; verify blocks check finite models. Neither
  is a theorem prover.
- `needs!` syntax: caps before `-> Ret`, `fails [E]`, inline
  `HashMap<K, V>` arg types need an alias (macro_rules follow-sets).

## Run

```sh
cargo test --offline                 # 15 lib + 6 checker + doctests
./check_compile_fail.sh              # 3 compile-fail proofs
cargo run --offline --example agent_api
cargo run --release --offline --example bench          # standard benchmark suite
cargo run --release --example bench -- --quick         # smoke run
cargo run --offline --bin typedcaps-check -- examples/agent_api.rs
```

License: MIT.

## Comparison

| | typedcaps | proptest | Kani | Flux |
|---|---|---|---|---|
| Capabilities/effects (`needs`/`fails`) | Yes | No | No | No |
| Refinement types | Yes | No | Partial | Yes (research checker) |
| Property tests + shrinking | Yes | Yes (mature) | No | No |
| Model checking | Finite explicit-state | No | Yes (heavy) | No |
| Dependencies | **Zero** | Several | External toolchain | rustc fork |

typedcaps does not replace the mature tools; it unifies the everyday
80% in one zero-dependency crate. Honest limits are documented above.

## Disclosure

typedcaps was developed with AI assistance, human-reviewed, and is
maintained as open source under the MIT license. Inspired by the
[Blood language](https://blood-lang.org)'s effects/verification ideas;
not affiliated with Anomaly or Blood.
