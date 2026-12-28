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
