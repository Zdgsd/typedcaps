# OSS benchmarks: popular Rust projects vs plain Rust vs typedcaps vs Blood

2026-12-28. Four popular open-source Rust tools, built from source
(shallow clone, `--release`), raced on the same datasets as
[BENCHMARKS.md](BENCHMARKS.md) against: an idiomatic std-only Rust
equivalent, the same equivalent using `typedcaps::fast` helpers /
capability tokens, and a Blood 0.0.25 equivalent.

**Headline, honestly:** typedcaps does not magically speed up
already-optimized tools. ripgrep's search kernel is faster than our
fast helper; fd's parallel walk is competitive with ours. What
typedcaps adds is (a) zero-cost capability declarations and
(b) fast helpers that beat *naive* plain Rust and Blood equivalents
on these workloads. The checker audit (below) also exposed a real
typedcaps weakness on large codebases.

## Projects

| project | version (built) | workload | identical output |
|---|---|---|---|
| ripgrep | 16.0.0 (496a9db) | count `ERROR` matches, 50MB log | `110089` all variants |
| fd | 10.5.2 (d5e5384, no jemalloc: build env) | list 10k-file tree | 10,000 files (fd prints paths, 650KB; equivalents print count+size — fd does more output work, no size stat) |
| tokei | 15.0.0 (c14f744) | count lines, 50MB log | `715466` (tokei JSON total; equivalents count `\n`) |
| bat | 0.27.0 (902b7eb) | `bat --plain` cat 50MB log | SHA-256 identical to input, all variants |

## Methodology

- Datasets: same 50MB log / 10k-file tree as BENCHMARKS.md.
- 11 interleaved rounds, rotating order, warmup discarded,
  process spawn included, output captured and verified identical
  (count or SHA-256) every variant.
- **Contended shared VM** (other agents building concurrently):
  medians are noisy and inflated; **min is the headline floor**,
  and even mins moved between reruns (search rerun mins:
  ripgrep 187.9, typedcaps-fast 108.2, blood 88.5 — ranking of
  ripgrep vs typedcaps flipped vs the table below). Treat ratios
  as indicative, not precise. Reproduce on a quiet machine with
  [BENCHMARKING.md](BENCHMARKING.md).
- Equivalents are single-purpose programs (363KB stripped+LTO);
  the real tools carry CLI parsing, config, regex engines,
  syntax highlighting assets etc. Binary sizes: rg 29MB (symbols
  included), bat 7.6MB, tokei 5.3MB, fd 3.6MB, equivalent 363KB,
  Blood 272KB.

## Results (min / median ms, 11 rounds)

### Search — count `ERROR` in 50MB log

| variant | min | median |
|---|---|---|
| **ripgrep `--count-matches`** | **38.5** | 274.7 |
| typedcaps fast (streaming) | 71.3 | 113.2 |
| typedcaps token-gated | 75.6 | 176.0 |
| Blood `find_from` | 94.9 | 112.2 |
| plain Rust `windows()` | 128.7 | 377.7 |

ripgrep wins the kernel (memchr + regex literal extraction,
years of tuning). typedcaps-fast beats plain Rust and Blood here,
and token-gating costs nothing measurable vs fast (same code).

### Walk — 10k files

| variant | min | median |
|---|---|---|
| plain Rust sequential | **26.4** | 187.5 |
| fd (prints 10k paths) | 87.3 | 117.8 |
| typedcaps parallel | 90.7 | 105.5 |
| typedcaps sequential | 111.7 | 186.7 |
| Blood recursive | 116.5 | 205.0 |

Noisy: plain sequential's 26.4 min vs 187 median shows
contention/cache effects dominating. fd and typedcaps-parallel
are in the same band; Blood slowest.

### Lines — count lines in 50MB log

| variant | min | median |
|---|---|---|
| Blood `find_from("\n")` | **90.2** | 269.9 |
| typedcaps memchr | 98.2 | 191.0 |
| plain Rust byte filter | 157.4 | 229.7 |
| tokei (JSON, language detect) | 1129.2 | 2979.3 |

tokei does far more (per-language classification, comment/code
split) — not a like-for-like kernel; included to show a real
tool's overhead vs a single-purpose counter, not as a criticism.

### Cat — emit 50MB log byte-identical

| variant | min | median |
|---|---|---|
| typedcaps streaming copy | **283.9** | 502.2 |
| Blood read+write | 399.0 | 592.0 |
| plain Rust read+write | 410.4 | 528.9 |
| bat `--plain` | 8611.6 | 11380.1 |

bat processes line-by-line even in plain mode (its job is
highlighting/decoration); a raw copy is ~20-30x faster. Again:
different job, shown for scale.

## typedcaps-check audit of each codebase

`typedcaps-check crates/ src/` (no code changes, audit only).
None of these projects declare capabilities, so every direct IO
site is "undeclared" by construction — the useful signal is
direct-site count and checker behavior at scale.

| project | .rs files | LOC | direct IO findings | transitive findings | total |
|---|---|---|---|---|---|
| ripgrep | 91 | 51,905 | 72 | 7,397 | 7,470 |
| fd | 23 | 5,747 | 9 | 559 | 569 |
| tokei | 19 | 4,647 | 19 | 6 | 26 |
| bat | 40 | 14,390 | 55 | 1,868 | 1,924 |

**Checker weakness found:** transitive propagation matches
callees by bare function name, so generic names (`new`,
`default`, `build`, `join`, `is_empty`) collide across modules
and explode into thousands of false transitive findings
(e.g. ripgrep: ~3,700 each of Clock/Env/Exec/Fs). Direct
findings are precise (tokei: 19 direct, sensible sites like
`Command::new`, `fs::read`, `env::current_dir`); transitive
findings on multi-crate codebases are currently noise until the
checker resolves qualified paths / module scope. This is the
top checker fix on the roadmap — seatbelt, not sandbox, and
today also not yet a quiet audit tool for large workspaces.

## Caveats

- Contended VM, spawn+capture included, single dataset per
  workload, fd built without jemalloc, rg binary unstripped.
- Equivalents are not feature-equivalent tools; they isolate
  the kernel each tool is known for.
- Blood equivalents use `find_from`/`Fs.list`+`Fs.stat`
  idiomatically; Blood is pre-alpha 0.0.25.
- No project was modified to use typedcaps; "with typedcaps"
  means the equivalent workload using fast helpers/tokens, plus
  the checker audit. Integrating tokens into ripgrep/fd
  themselves would be zero-runtime-cost by construction (ZSTs)
  but is untested here.

---

## Round 2 (2026-12-28, later): checker fix + framework workloads + ripgrep beaten

### Checker qualified-path fix

Transitive propagation no longer matches bare names globally.
Callees resolve by qualified scope (`mod`/`impl`/`trait` segments +
file path): qualified `a::b::name(` must match the candidate's
scope/file tail; bare calls resolve only to a unique same-file (or
globally unique non-generic) definition; method calls never resolve
through generic names (`new`, `join`, `default`, ...). Ambiguous =
no edge (precision over recall; possible false negatives, documented).

Re-audit, same codebases, direct counts **identical** to round 1
(validation), transitive noise collapsed:

| project | direct | transitive before | transitive after | total before → after |
|---|---|---|---|---|
| ripgrep | 72 | 7,397 | 385 | 7,470 → **457** |
| fd | 9 | 559 | 31 | 569 → **40** |
| tokei | 19 | 6 | 5 | 26 → **24** |
| bat | 55 | 1,868 | 101 | 1,924 → **156** |

### Why ripgrep won round 1, and the fix

Round 1: ripgrep 38.5ms vs typedcaps-fast 71.3ms (min, process
spawn included). Causes: (1) memchr anchored on `E`, re-entering
memchr per candidate; (2) 1MiB streaming chunks with a BufReader
double-copy; (3) no parallel file search; (4) ripgrep mmaps and
uses a Teddy literal prefilter. Fixes, all zero-dependency:
rarest-byte anchor / 3-byte Teddy-lite AVX2 shifted-compare
prefilter, whole-buffer AVX2 mask scan (iterate candidate bits,
no per-candidate memchr call), direct file reads in 256KiB
cache-hot chunks, parallel `pread` range search with boundary
reconciliation, bytes only (no UTF-8 validation), count-only.

### ripgrep head-to-head (identical count output, spawn included)

`rg --count-matches ERROR log50.txt` vs `examples/count` (21
interleaved rounds, min/median ms; contended 4-core VM, 1.5-core
CPU quota — medians noisy, mins are the floor):

| variant | min | median |
|---|---|---|
| ripgrep default | 36.2 | 39.7 |
| ripgrep --threads 1 | 33.5 | 37.7 |
| ripgrep --threads 4 | 33.6 | 36.2 |
| **typedcaps sequential** | **20.7** | **22.4** |
| typedcaps parallel x4 | **16.0** | **20.3** |

Sizes/patterns (`rg -F`, 11 rounds, min/median; typedcaps
sequential vs best ripgrep): 5MB ERROR 3.6/5.7 vs 6.0/8.3;
50MB ERROR 20.0/20.9 vs 34.8/35.8; 200MB ERROR 80.5/82.9 vs
129.2/166.9; 50MB `the` (0 matches) 11.4/12.3 vs 16.7/18.1;
50MB `zzqqx` (0 matches) 10.9/11.9 vs 11.5/12.1 (near tie —
mmap zero-copy helps ripgrep most when nothing matches);
200MB `zzqqx` 43.6/51.9 vs 42.6/51.5 (tie). Parallel typedcaps
wins on ERROR at 50-200MB but loses on no-match patterns under
this VM's CPU quota (thread spawn/contention); sequential is the
robust default here. Honest scope: single-file literal count,
not ripgrep's full feature set (regex, ignore rules, printing,
multi-file). System ripgrep 14.1.0 for this round.

### Framework workloads (in-process, 15 interleaved rounds, min/median ms, identical outputs asserted)

| workload | framework | plain | typedcaps | verdict |
|---|---|---|---|---|
| search in-memory 50MB | memchr memmem 6.48/6.58, regex 7.48/7.58 | windows 34.30/42.41 | seq 7.02/7.17, **par x0 3.78/5.12** | parallel wins; seq ~memmem |
| search file 50MB | — | read+windows 87.68/102.90 | stream 19.87/21.72, **par x0 8.89/10.51** | win |
| walk 10k count+size | ignore parallel 17.68/42.58, walkdir 30.98/41.93 | — | seq 22.08/25.94, **par 8.67/14.30** | win vs ignore/walkdir/fd |
| JSON serialize 100k | serde_json writer-reuse 6.13/7.22 | format! 10.40/11.23 | **5.53/5.95** | win (specialized writer) |
| JSON parse sum id 100k | serde_json struct 17.56/18.72 | — | **4.89/5.05** | win (field extraction, not full parse) |
| CSV sum col 200k | (csv crate unavailable offline) | split 6.46/6.81 | **5.96/6.40** | win vs plain; csv crate untested |
| TOML sum count 500 tables | toml crate 0.81/0.85 | line scan 0.02/0.02 | **memchr scan 0.00/0.01** | win (scan, not full parse) |
| HTTP head parse 200k | httparse 21.31/46.03 | — | **17.84/18.37** | win (head only, no body/framing) |

Not tested: tokio/axum/hyper server throughput (httparse is
hyper's parser; a server benchmark needs a quiet machine and
load generator), csv crate (not in offline registry cache),
Blood equivalents for the new framework workloads (no
serde/toml/http equivalents in Blood stdlib as of 0.0.25;
round-1 Blood numbers above stand for search/walk/lines/cat).


---

## Round 3: full competitor matrix

See [COMPETITOR_MATRIX.md](COMPETITOR_MATRIX.md) — every operation
vs every alternative, wins/losses/gaps. Headlines: multi-pattern
22.5 vs aho 41-87, prefix-digits 16.6 vs regex 32.5, glob 1.7 vs
globset 6.9, varint serialize 1.0 vs bincode 1.6, small-key hash
0.27 vs foldhash 0.38; losses: memmem 2.7 vs seq 4.5-8.2,
memchr-iter 1.3 vs count_byte 3.1-3.7, foldhash 2.3 vs hash 3.0.
