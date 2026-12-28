# Benchmarks — Blood vs plain Rust vs Rust+typedcaps

Measured 2026-12-28 on a contended shared VM (1.5 CPU); absolute
numbers will differ on your hardware, ratios are the point.
Methodology: identical inputs and verified-identical outputs,
interleaved rotating order, 15 rounds, min/median reported (min is
robust under contention). Blood 0.0.25 `blood build --release`;
Rust rustc 1.100.1 `-O` std-only; typedcaps same Rust code plus
capability tokens, and `caps-fast` = typedcaps `fast` helpers
(AVX2/SWAR memchr, buffer-reuse JSON) gated by the same tokens.

## Three-way workloads

| workload | Blood | plain Rust | Rust+typedcaps | Rust+typedcaps fast |
|---|---|---|---|---|
| search "ERROR", 50MB log | **46.0/49.1ms** | 93.2/99.9ms | 77.8/80.6ms | 46.6/51.6ms |
| tree walk 10k files | 34.1/36.8ms | 25.7/28.9ms | **25.7/28.3ms** | — |
| JSON roundtrip 100k | 16.1/16.7ms | 20.1/20.5ms | 19.8/20.6ms | **10.2/10.8ms** |
| FNV-1a hash 100MB | 289.3/299.4ms | 283.1/301.1ms | **284.5/293.9ms** | — |
| startup (hello) | 1.1/1.5ms | 1.2/1.5ms | 1.2/1.4ms | — |
| binary size (stripped) | **270KB** | 359KB | 359KB | (same binary) |
| compile incremental | 2.23s | 0.46s | **0.43s** | — |

Outputs identical in every mode (search 110089; walk
10000/10027995; json 5004490740; hash 9154625935463366687).

Honest reading:

- **Search**: Blood's stdlib `find_from` beats naive Rust 2x.
  typedcaps-fast AVX2 memchr ties Blood (46.6 vs 46.0ms min);
  file read (~35ms of the total) dominates both.
- **JSON**: Blood's `@derive(std.Json)` beats hand-rolled Rust.
  typedcaps-fast buffer-reuse writer/parser beats Blood ~1.6x
  (10.2 vs 16.1ms) — no allocation after warm-up. It is a
  specialized item writer, not a general JSON library; Blood's
  derive is far less code for arbitrary types.
- **Walk/hash/startup**: Rust+typedcaps fastest or tied; tokens
  cost nothing measurable.
- **Binary size**: Blood wins (270KB vs 359KB stripped).
- **Compile**: Rust incremental ~5x faster than Blood on this
  small program.

## typedcaps overhead vs plain Rust (in-process)

`cargo run --release --example bench_all` — interleaved AB/BA,
median of 9, identical work, results asserted equal:

| workload | plain Rust | with typedcaps | ratio |
|---|---|---|---|
| FNV-1a 64B x200k (compute) | 27.5ms | 27.9ms | 1.015x |
| 5M small calls, 2 tokens | 13.2ms | 11.6ms | 0.877x |
| 5M calls, provide! per call | 10.8ms | 10.7ms | 0.989x |
| refinement check 51.2M vs manual if | 43.6ms | 45.1ms | 1.034x |

Ratios bounce around 1.0 between runs on this VM — that is the
point: tokens are zero-sized types, erased by codegen
(`size_of::<Fs>() == 0`, const-asserted).

## Other numbers

- Property tests: 1M seeds in 3.8ms; shrink demo finds exact
  threshold (original 26100 → shrunk 10, 13 steps).
- Verify model checking: 100,001 states proved in ~17ms
  (~5,700 states/ms).
- Checker `typedcaps-check`: 33,527-line CrabbyFiles crate
  (20 files) scanned in ~225ms; typedcaps' own src in ~8ms.
- Tests: 12 lib + 4 checker + 3 compile-fail proofs
  (missing token, wrong token, bad refinement literal).

## Reproduce

```sh
cargo run --release --example bench_all
cargo run --release --example bench_three_way -- search <log>
cargo run --release --example bench_three_way -- search_fast <log>
cargo run --release --example bench_three_way -- json_fast
```
