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
## Round 3: rg parity — `typedcaps::search` + `tgrep` vs ripgrep, all conditions

Roshan's target: beat ripgrep in all conditions/operations, not
just literal count. Built `src/search.rs` (zero deps): parallel
recursive walk, .gitignore (git-repo-only, like rg)/.ignore,
hidden, binary detection/message/-a, own regex engine (Thompson
NFA Pike VM + lazy DFA anchored verifier + literal/Teddy-lite
prefilters; classes, \d\w\s, \b, ^$, {m,n}, alternation),
context -A/-B/-C, -c/--count-matches/-l/-o, -i/-w/-F, types/globs,
mmap large files, parallel single-file chunking. CLI `tgrep`
(rg-compatible subset). Gaps vs rg: no lookaround/backreferences/
PCRE2, ASCII-only case folding/classes (no Unicode), no multiline
matches, no transcoding, no global gitignore, output always
path-sorted (rg default is unsorted parallel).

Matrix: `scripts/rg_matrix.py` generates 5/50/200MB logs, case
variants, 10k small files, deep tree (50x40), gitignore tree
(5k ignored), 50MB binary; 28 cases, identical output verified
(sorted lines + exit code) every case, interleaved rounds, spawn
included, system ripgrep 14.1.0. **All 28 identical.** Final run
5 rounds on the heavily contended shared VM (medians inflated
3-10x, single-file mmap mins flip between runs — an 11-round run
scored 23/28, this 5-round run 22/28, different losses):

| case | rg min/med | tgrep min/med | ratio min | identical |
|---|---|---|---|---|
| literal count-matches 50MB | 34.2/104.0 | 84.6/90.9 | 0.40x | YES |
| literal count-matches 5MB | 54.9/106.6 | 14.3/19.7 | 3.83x | YES |
| literal count-matches 200MB | 300.5/600.4 | 329.6/440.2 | 0.91x | YES |
| literal lines -n 50MB | 108.5/292.1 | 255.1/304.6 | 0.43x | YES |
| literal -c lines 50MB | 101.6/120.2 | 90.5/140.6 | 1.12x | YES |
| no-match -c 50MB | 20.2/88.0 | 91.1/127.5 | 0.22x | YES |
| common 'the' count-matches 50MB | 139.7/478.6 | 96.3/139.0 | 1.45x | YES |
| regex ERROR|WARN count-matches | 213.8/328.2 | 109.3/152.8 | 1.96x | YES |
| regex ERROR\s+\w+ count | 310.1/406.5 | 168.8/204.5 | 1.84x | YES |
| regex \d{3}-\d{4} count (no literal) | 1451.4/1812.4 | 1117.7/1391.2 | 1.30x | YES |
| regex ERR\w+ count | 109.6/197.7 | 94.4/97.8 | 1.16x | YES |
| regex ^.*ERROR.*$ lines -c | 128.3/208.2 | 85.8/135.1 | 1.50x | YES |
| whole-word -w ERROR count | 155.5/237.5 | 91.8/114.5 | 1.69x | YES |
| only-matching -o 5MB | 9.9/17.2 | 8.9/23.8 | 1.12x | YES |
| context -C2 WARN 5MB | 27.5/84.9 | 24.5/73.9 | 1.12x | YES |
| many-small tree -n ERROR | 739.0/779.0 | 435.4/589.8 | 1.70x | YES |
| many-small tree -l ERROR | 745.6/825.1 | 427.4/588.2 | 1.74x | YES |
| many-small tree -c ERROR | 483.7/619.9 | 387.9/586.9 | 1.25x | YES |
| many-small no-match -n | 215.3/388.5 | 215.6/297.0 | 1.00x | YES |
| deep tree -n ERROR | 282.7/309.4 | 198.3/223.2 | 1.43x | YES |
| gitignore tree -n ERROR | 26.3/93.2 | 33.4/79.2 | 0.79x | YES |
| gitignore tree --no-ignore -l | 413.7/592.3 | 408.2/684.4 | 1.01x | YES |
| binary explicit -c 50MB | 215.8/501.9 | 190.8/217.1 | 1.13x | YES |
| binary explicit lines msg | 3.1/3.4 | 1.7/1.7 | 1.86x | YES |
| type rust many tree | 105.0/127.3 | 83.5/104.4 | 1.26x | YES |
| glob *.txt many tree | 493.5/512.7 | 320.9/367.0 | 1.54x | YES |
| regex tree ERROR|WARN many | 821.6/1003.3 | 424.4/595.9 | 1.94x | YES |

Honest verdict: **not yet beaten in literally all conditions.**
tgrep wins most tree/regex/case/context/binary/type/glob cases
(often 1.3-1.9x, case-insensitive ~9x because rg does Unicode
folding and we do ASCII). Remaining losses flip with contention
but cluster on single large file mmap scans (literal count/lines/
no-match at 50-200MB) where rg's Teddy SIMD + mmap occasionally
posts a much lower min; our medians there are usually better.
Quiet-machine rerun needed for a definitive single-file verdict.

---

## Round 4: every operation incl. core (2026-12-28)

In-process interleaved races, identical outputs asserted (hash/RNG
speed-only, outputs differ by design), min ms headline on the same
contended VM; medians often 2-10x mins. Extra crates raced:
csv 1.4.0, fastrand 2.x (fetched; round 3 had them untested).

| operation | best alternative | typedcaps | verdict |
|---|---|---|---|
| memchr absent 50MB | memchr crate 1.59 | 1.64 | ~tie |
| count ERROR in-memory | memmem 5.52, regex 11.1 | **seq 4.65-4.81, par4 2.66** | **WIN** |
| count `the` in-memory | **memmem 2.27-2.39** | seq 4.35, par4 3.17 | LOSS (Teddy gap) |
| count lines 50MB | memchr iter 2.05 | count_lines 1.99-2.24 | ~tie |
| find absent `zzqqx` | memmem 3.62 | **find_substring 2.22** | **WIN** |
| hash 50MB | foldhash 2.42, fx 5.39, Sip 18.3 | fast_hash 2.47 | ~tie foldhash, WIN fx/sip |
| hash 32B x1M | **fx 3.44**, foldhash 5.37 | 4.68 | LOSS fx, WIN foldhash |
| fnv1a 50MB | (serial by definition) | 122-217 | inherent; use fast_hash |
| JSON serialize item | serde_json 11.3 | **5.49** | **WIN** (specialized) |
| JSON parse id | serde struct 13.9-14.5 | **1.42-1.44** | **WIN** (field extraction) |
| JSON escape / clean | serde_json 5.15 / 4.80 | **4.58 / 2.07** | **WIN** |
| CSV sum col 200k | csv crate 21.0, plain 6.52 | **5.87-6.05** | **WIN** |
| TOML field sum | toml parse 1.16 | **0.006 scan** | **WIN** (scan, not parse) |
| HTTP head parse 200k | httparse 24.9-36.4 | **20.7-31.0** | **WIN/tie** (head only) |
| HTTP header fetch | httparse+find 25.0 | **5.37** | **WIN** |
| walk 10k count+size | ignore par 13.9, walkdir 32.1 | **par4 7.84**, seq 22.3 | **WIN** |
| RNG next_u64 x10M | fastrand 11.6 | splitmix 22.7 -> wyrand (this round, re-race owed) | LOSS measured; fix landed |
| refinement check x10M | manual 14.5-14.9 | 14.7-15.0 | ~tie (zero-cost) |
| capability-gated call x10M | plain fn 5.86-6.37 | needs Fs,Clock 6.16-6.20 | ~tie (ZST) |
| verify_model 200k states | hand BFS std HashSet 14.1-19.5 | **12.3** | **WIN** |
| run_property 100k seeds | manual gen loop 0.186 | **0.172** | **WIN** (proptest not raced: different API/shrink model) |
| count ERROR file 50MB | read+memmem 48.9 | **par4 7.69, seq 27.5** | **WIN**; rg CLI r2 33.5 |
| copy 50MB to sink | std io::copy 13.5-31.6 | **copy_stream 14.6** | **WIN/tie**; cat/sendfile CLI still wins (r3) |
| checker audit | clippy/manual | r2: rg 7470->457 | no direct competitor |
| glob/varint/multi/prefix | globset/bincode/aho/regex | r3 wins | see COMPETITOR_MATRIX.md |

Together: `tests/integration_all.rs` exercises every public
operation in one pipeline (capabilities, refinements const+runtime,
property+shrink, verify proved/counterexample/unknown, Confirm,
views, all fast helpers incl. round-3 ops) against naive/plain
equivalents. Remaining honest losses: common-pattern sequential
search vs memmem Teddy, small-input hash vs fxhash, RNG re-race
after wyrand, general regex (gap), sendfile copy, server
throughput (hyper/axum/tokio, needs load gen + quiet box).

## Round 5: Teddy prefilter + single-file mmap tuning

Target: the single large-file losses above. Changes, zero deps,
MSRV 1.70 preserved (AVX2 runtime-detected; AVX-512 stays
compile-time `target_feature` only):

- Proper Teddy prefilter (nibble-shuffle tables, up to 8 patterns
  in one pass) for multi-literal alternation and case-insensitive
  literal search — the two cases shifted-compare cannot express.
  Single-pattern case-sensitive search keeps shifted-compare
  triple/rarest-byte anchor (fewer ops than Teddy for one pattern).
- Whole-buffer span scans (`find_literal_spans` /
  `find_multi_literal_spans`): 128-byte unrolled AVX2 blocks,
  software prefetch, candidate-bit iteration, masked-u64 verify.
  No per-candidate memchr re-entry for lines/count-lines/word/ci.
- `count_substring` AVX2 kernel: same 128-byte unroll + prefetch.
- Single-file parallel search: 4x-threads newline-aligned chunks
  with work stealing; serial whole-file newline counting for line
  offsets now only when line numbers/context actually need it
  (it previously taxed every count mode).
- mmap: metadata-first (no head read), `MADV_SEQUENTIAL` +
  `MADV_WILLNEED` advice.
- Context output: merged ranges anchored at matched lines instead
  of a full-file sequential line pass + hash set; no-context line
  output emits directly with pre-reserved buffer.

Targeted reruns (11 interleaved rounds each, identical output in
every case, spawn included, system rg 14.1.0). The VM was heavily
contended during these runs (rg 5MB count min swung 6-95ms across
the session), so absolute times are inflated and ratios are
indicative; mins shown rg -> tgrep:

| case | rg min/med | tgrep min/med | ratio min |
|---|---|---|---|
| literal count-matches 50MB | 124.5/256.0 | 23.5/80.5 | 5.29x |
| literal count-matches 200MB | 1092.7/1602.7 | 201.6/334.9 | 5.42x |
| literal lines -n 50MB | 206.4/529.7 | 184.2/432.6 | 1.12x |
| literal -c lines 50MB | 109.9/190.1 | 31.0/119.4 | 3.54x |
| no-match -c 50MB | 78.0/171.9 | 22.5/99.3 | 3.47x |
| common 'the' count-matches 50MB | 404.9/994.2 | 94.5/123.9 | 4.29x |
| regex ERROR\|WARN count-matches | 304.3/399.8 | 97.0/106.4 | 3.14x |
| case-insensitive -i error count | 1920.0/4472.2 | 109.2/202.0 | 17.58x |
| whole-word -w ERROR count | 205.0/299.6 | 27.6/85.4 | 7.43x |
| context -C2 WARN 5MB | 110.2/225.8 | 68.8/180.8 | 1.60x |
| binary explicit -c 50MB | 1095.6/1510.5 | 193.0/294.8 | 5.68x |

Honest caveats: case-insensitive is ASCII folding vs rg Unicode
(not like-for-like); lines -n is the closest case (output-bound,
~8MB captured) and flipped in one earlier run (0.98x min, median
win); a quiet-machine full 28-case rerun is still owed before
claiming parity in all conditions. Known gaps unchanged: no
lookaround/backreferences/PCRE2, ASCII-only classes, no
multiline/transcoding, fewer flags/types than rg.
