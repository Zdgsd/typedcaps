# Benchmarks — Blood vs plain Rust vs Rust+typedcaps

Measured 2026-12-28 on a contended shared VM (1.5 CPU); absolute
numbers will differ on your hardware, ratios are the point.
Methodology: identical inputs and verified-identical outputs,
interleaved rotating order, 15 rounds, min/median reported (min is
robust under contention). Blood 0.0.25 `blood build --release`;
Rust rustc 1.100.1 `-O` std-only; typedcaps same Rust code plus
capability tokens, and `caps-fast` = typedcaps `fast` helpers
(AVX2/SWAR memchr, buffer-reuse JSON) gated by the same tokens.

## Three-way workloads (first run, 2026-12-28 — superseded)

**Superseded:** this first table and its "Honest reading" below
are kept as the first-run record. The search/walk/JSON/hash
figures were replaced the same day by "Update 2026-12-28
(later)" below, and the binary figures (270/359/359KB here) by
"Binary size: where the gap is" below — quote those, not these.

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

## typedcaps overhead vs plain Rust (in-process, 2026-12-28)

`cargo run --release --example bench_all` — interleaved AB/BA,
median of 9, identical work, results asserted equal
(measured 2026-12-28 on the contended VM above):

| workload | plain Rust | with typedcaps | ratio |
|---|---|---|---|
| FNV-1a 64B x200k (compute) | 27.5ms | 27.9ms | 1.015x |
| 5M small calls, 2 tokens | 13.2ms | 11.6ms | 0.877x |
| 5M calls, provide! per call | 10.8ms | 10.7ms | 0.989x |
| refinement check 51.2M vs manual if | 43.6ms | 45.1ms | 1.034x |

Ratios bounce around 1.0 between runs on this VM — that is the
point: tokens are zero-sized types, erased by codegen
(`size_of::<Fs>() == 0`, const-asserted).

## Other numbers (2026-12-28, contended VM above)

- Property tests: 1M seeds in 3.8ms; shrink demo finds exact
  threshold (original 26100 → shrunk 10, 13 steps).
- Verify model checking: 100,001 states proved in ~17ms
  (~5,700 states/ms).
- Checker `typedcaps-check`: 33,527-line CrabbyFiles crate
  (20 files) scanned in ~225ms; typedcaps' own src in ~8ms.
- Mutation testing has run (external harness, reported by
  Zdgsd, issue #3): survivors in the `agent_api` example stubs
  were fixed on `main` (unreleased) with real bodies/callers,
  and the checker gained a declared-but-unexercised-caps
  warning; a harness re-run is still pending.
- Tests (counted on `main`, 2026-12-30): 54 unit tests in
  `src/` + 23 integration tests in `tests/` (16 checker, 6
  strict, 1 all-operations) + 8 compile-fail proof projects
  in `compile_fail/` (`./check_compile_fail.sh`).

## Reproduce

```sh
cargo run --release --example bench_all
cargo run --release --example bench_three_way -- search <log>
cargo run --release --example bench_three_way -- search_fast <log>
cargo run --release --example bench_three_way -- json_fast
```

## Update 2026-12-28 (later): streaming search + parallel walk

Same methodology (identical inputs/outputs verified, interleaved
rotating order, 15 rounds, min/median). VM load was high (load avg
~8), so medians bounce; mins are the comparison. Blood walk uses
the `Fs.stat` variant binary.

| workload | Blood | plain Rust | typedcaps | typedcaps fast |
|---|---|---|---|---|
| search 50MB | 45.9/74.5ms | 83.2/121.2 | 100.0/115.0 | **18.7/20.0ms streaming** (46.3/68.0 in-memory) |
| walk 10k | 30.4/36.1 | 23.8/26.8 | 22.8/25.6 | 22.5/25.7, **8.6/10.6 parallel** |
| JSON 100k | 15.9/17.5 | 21.0/26.4 | 19.9/23.5 | **10.6/13.3** |
| hash 100MB FNV | 286.7/433.4 | 284.9/466.7 | 287.5/522.6 | tie (serial chain) |
| startup | 1.2/1.3 | 1.1/1.4 | 1.2/1.2 | tie |

Why streaming wins search: `fs::read` materializes 50MB (allocation
+ page faults + a second pass), while `count_substring_file` reads
1MiB chunks into a reused buffer and searches each while cache-hot.
Blood's stdlib search is fast, but it also reads-then-searches.
Parallel walk uses a shared directory stack across threads (4 CPUs
visible here); single-threaded walk is already ahead of Blood.
`fast::fast_hash` (different hash, output not comparable to FNV)
hashes the same 100MB in 91.3/95.3ms — ~3x FNV — for callers who
need a hash rather than FNV specifically.

## Binary size: where the gap is (2026-12-28)

Blood full bench binary: 275KB. Plain Rust bench (strip+lto):
313KB. typedcaps hello (strip+lto+opt-z+panic-abort): 282KB;
full typedcaps bench example with every fast helper linked: 352KB
(opt-z) / 378KB (opt-3). The gap is Rust std (formatting, panic,
threading machinery statically linked), not typedcaps: plain Rust
and Rust+typedcaps were the same 359KB in the first run, and unused
`fast` helpers are dead-code eliminated. Options to shrink a Rust
binary: `strip`, `lto`, `codegen-units=1` (set in this crate's
release profile for its own binaries), plus downstream
`opt-level="z"` and `panic="abort"` if the app accepts them.

## Update 2026-12-28 (round 2)

Search optimized past ripgrep on the identical 50MB count
workload: sequential 20.7ms min vs ripgrep 33.5-36.2ms,
parallel x4 16.0ms (spawn included, identical `110089` output).
See OSS_BENCHMARKS.md round 2 for sizes/patterns, framework
workloads (serde_json/regex/ignore/walkdir/toml/httparse), and
the checker qualified-path fix (ripgrep audit 7,470 → 457).

## Update 2026-12-29: regex Tier 0+1 (SIMD16, bytecode backtracker, anchoring)

SIMD prefilters now exist for wasm `simd128` and aarch64 NEON
as well as AVX2; backreference patterns run a flat bytecode
backtracker with zero allocation per attempt and
required-literal anchored candidate generation. 10MB logs,
count, identical counts/spans asserted; shared VM heavily
contended, min ms over 7 rounds. Native: `(\w+) \1`
649.9 → **27.3ms**, `(\w+) (\w+) \1` 1094.1 → **275.7**,
`worker` 3.56 → **1.12**; vs fancy-regex on the deterministic
10MiB bench log, `(\w+) \1` **34.4** vs 1277.0ms
(`bench/src/bin/bench_tier01.rs`). WASM in Node/V8:
`(\w+) \1` 1315 → **34.2** scalar / **34.3** simd128
(JS RegExp 88.2), `ERROR|WARN` 13.2 → 4.9 / **3.9** (JS 4.4),
`worker` 38.2 → 6.9 / **2.6** (JS 13.1),
`(?<=status=)\d+` 12.6 → 9.1 / **6.3** (JS 33.5). Still
losing to JS in WASM: `(\w+)=(\w+) \1` 201.2 scalar /
202.0 simd128 vs JS 133.6 and the
`.*repeat=\1` shape 34.8 (simd128) vs 20.7. Full tables and
caveats: COMPETITOR_MATRIX.md round 16.

Phone WASM re-race (2026-12-29, 10MB log generated
in-browser, identical match counts): 3 wins / 3 losses vs
JS RegExp — `status=\d+` **8.7** vs 15.0ms,
`(?<=status=)\d+` **18.3** vs 30.1ms, `(\w+) \1`
**74.9** vs 102.9ms; losing `ERROR|WARN|FATAL` 7.6 vs
**3.4**ms, `worker-\d+` 13.4 vs **12.0**ms,
`INFO(?! user=alice)` 7.5 vs **3.8**ms.

## Update 2026-12-29 (later): phone re-race, pair-mask alternation, prefix tails

The site demo was re-raced on a phone browser (simd128,
generated 10MB log, count, identical counts vs JS RegExp,
single run per pattern): `ERROR|WARN|FATAL` 7.6 vs **3.4**
LOSS, `worker-\d+` 13.4 vs **12.0** LOSS, `status=\d+`
**8.7** vs 15.0 WIN, `INFO(?! user=alice)` 7.5 vs **3.8**
LOSS, `(?<=status=)\d+` **18.3** vs 30.1 WIN, `(\w+) \1`
**74.9** vs 102.9 WIN. First run after reload the same
alternation was WASM 7.6 vs JS 25.3ms — JS compile/JIT
warmup; steady-state JS wins that pattern, WASM is stable.
The site race now headlines steady-state (warmup + median)
and labels the first run separately. Fixes: two-byte
pair-mask alternation scan for 3+ alternatives (16-byte SIMD
+ SWAR), first-byte-dispatched verify, and a precomputed
prefix-tail descriptor for `[Lit][Run]` / `[Lit][Look]`
plans. Node/V8 simd128, same log, identical counts asserted,
min ms over 15 interleaved rounds, best of two sessions,
contended VM:
`ERROR|WARN|FATAL` 5.19 → **2.84** (JS 4.35, was LOSS),
`INFO(?! user=alice)` 4.48 → **2.79** (JS 3.50, was LOSS),
`worker-\d+` 5.78 → **3.89** (JS 7.01), `status=\d+` 6.18 →
**4.28** (JS 6.97); lookbehind/backreference wins held.
Scalar WASM still loses several patterns to JS. The
steady-state phone re-race of this build was still owed when
this section was written; it was later run and is reported as
the round-17 baseline in round 18 below (alternation 4.2 vs
JS 3.35, worker 4.5 vs 4.3, status 5.3 vs 4.2, lookahead 3.6
vs 3.0, lookbehind 10.1 vs 19.55, backreference 53.7 vs
76.1) — those steady-state baselines, not the single-run
phone numbers at the top of this section, are what round 18
compares against. Full tables and caveats:
COMPETITOR_MATRIX.md round 17.

## Update 2026-12-29 (round 18): sampled anchor, phone re-race

Sampled single-byte literal anchor, 3-pair alternation
unroll, HashMap-free compile. Razr Chrome, 72 races
(4 refresh x cold+2 warm, six patterns), median of race
medians, identical counts: alternation 3.2 vs JS 2.9 LOSS
(was 4.2 vs 3.35), worker 4.45 vs 4.5 TIE, status 5.6 vs
4.3 LOSS (not fixed), lookahead 3.0 vs 3.0 TIE (was 3.6 vs
3.0), lookbehind 10.9 vs 20.25 WIN, backreference 53.6 vs
75.65 WIN. Methodology, explicitly: the cold races are
included in that pool, not excluded — but cold and warm
medians were identical per pattern, so including them did
not move these headline (steady-state) figures; no cold-JS
number is headlined. The "was" figures are the round-17
steady-state phone baseline (see round 17 note above).
Node before/after and rejected approaches:
COMPETITOR_MATRIX.md round 18.

## Update 2026-12-29 (round 19): lazy DFA

`count`/`find_from` no longer build the lazy DFA on
prefix-tail or required-literal+plan paths that never use
it. Node simd128 interleaved A/B in one process, identical
counts, min ms over 21 rounds, contended VM:
`status=\d+` 4.50 -> 4.44, `(?<=status=)\d+` 9.55 ->
8.84, `worker-\d+` 3.48 -> 3.42, `INFO(?! user=alice)`
2.10 -> 2.08. **Same-session A/B only:** these baselines
are this session's and are not comparable to the round-17
session numbers above (status 4.28, lookbehind 8.14 there
vs 4.50 / 9.55 baselines here) — different session and VM
load, so the round-19 improvement is the within-session
delta, not a new absolute; quoting absolutes across rounds
needs a single-session re-measure. Factored
alternation pair mask measured ~4x slower and was
reverted. Phone re-race owed (not run); round-18 phone
losses (alternation, status) stand. Details:
COMPETITOR_MATRIX.md round 19.

## Update 2026-12-30 (round 20): Razr re-race

Round 20 (skip DFA byte-class build on prefix-tail/
alternation/exact paths, lazy Pike `seen`) rebuilt as
simd128 + scalar WASM from main `55c39bc`, raced in
Razr Chrome (motorola razr plus 2023, Chrome 159) on
the same 10MiB site corpus, six patterns, identical
counts asserted (36483 / 109450 / 109450 / 36484 /
109450 / 109450). 4 cycles x cold+2 warm per kind;
headline = median of the 8 warm race medians per
pattern (each race median of 7 after 2 warmups,
backreference 5 after 1); cold numbers not headlined.
simd128: alternation 3.30 vs JS 2.90 LOSS, worker
4.40 vs 4.30 LOSS (within 2.3%, was TIE), status
5.50 vs 4.30 LOSS, lookahead 2.90 vs 3.05 WIN (was
TIE), lookbehind 10.50 vs 19.60 WIN, backreference
53.10 vs 75.50 WIN — 3W/0T/3L (round 18: 2W/2T/2L).
Alternation and status losses stand; round-20
compile-path savings did not move phone medians.
Scalar WASM secondary: alternation 9.20, worker 5.80,
status 8.80, lookahead 4.90, lookbehind 13.50,
backreference 50.40 (JS as above, same session).
