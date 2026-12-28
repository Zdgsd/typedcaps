# Benchmarking typedcaps — the standard way

We want numbers from **your** programs on **your** hardware, measured
the same way everywhere so results are comparable. This page is that
standard: one command for the built-in suite, plus how to test your
own project with/without typedcaps and report it.

## 1. Built-in suite (one command)

```sh
git clone https://github.com/crabbyfiles/typedcaps
cd typedcaps
cargo run --release --example bench            # standard run
cargo run --release --example bench -- --quick # smoke run (~seconds)
```

Workloads: **search** (count `ERROR` in a log), **walk** (count+size
a file tree), **JSON** (write+parse 100k items), **hash** (FNV-1a),
**startup** (spawn), **binary size**. Each workload races three
variants where applicable:

| variant | meaning |
|---|---|
| `plain` | idiomatic std-only Rust, no typedcaps |
| `typedcaps` | same body gated by capability tokens (`needs Fs …`) |
| `fast` | `typedcaps::fast` helpers (streaming search, parallel walk, buffer-reuse JSON) |

Methodology, enforced by the runner:

- **Deterministic datasets** generated fresh each run (same bytes
  every machine).
- **Identical-output verification**: every variant must produce the
  exact same output, asserted in warm-up and every round. A mismatch
  aborts the run — no silent apples-to-oranges.
- **Interleaved rotating order** across rounds (drift/thermal bias
  cancels instead of favoring whoever ran first).
- **min / median / p95** reported; median ratio vs `plain` is the
  headline, min is the contention-robust floor.

### Settings matrix

```sh
cargo run --release --example bench -- --matrix \
    --threads 1,2,4,0 --chunks 64KiB,256KiB,1MiB \
    --size-mb 50 --files 10000 --rounds 15 \
    --json bench.json --md bench.md
```

Knobs: `--threads` (walk parallelism, `0` = all cores),
`--chunks` (streaming search chunk size), `--size-mb` / `--files`
(dataset size), `--rounds`, `--profile LABEL` (record your opt
profile, e.g. `release+lto` or `opt-z`; always build `--release` —
debug numbers are not comparable and the runner says so).
Output: markdown table on stdout, plus JSON + markdown report files
with machine info (OS/arch/CPU/RAM) when `--json`/`--md` are given.

## 2. Test your own program

Three levels, cheapest first:

### a) Checker audit (5 minutes, zero code change)

```sh
cargo install typedcaps   # provides typedcaps-check
typedcaps-check src/      # what IO does your code actually do?
```

Report: findings count, false positives, runtime. This measures the
"declare what it does" value on real code.

### b) Token overhead on your hot path

Wrap one hot function with `needs!`, keep the body identical, and
race plain vs gated exactly like `examples/bench.rs` does
(interleaved, identical outputs asserted). Expect ratio ≈ 1.000 —
tokens are zero-sized and erased by codegen; if you measure
otherwise, that's a bug report we want.

### c) Fast helpers where they fit

If your program searches files, walks trees, or writes JSON items,
swap in `fast::count_substring_file` / `count_substring_reader`,
`fast::walk_count_size_parallel`, or `fast::write_item_json` behind
the same token, and race against your current implementation at
several thread counts / chunk sizes. Note honestly where the helper
doesn't fit (e.g. `write_item_json` is a specialized item writer,
`fast_hash` output differs from FNV by design and is therefore
excluded from identical-output races).

Rules for a reportable comparison:

1. Same input bytes, **outputs verified identical** (assert, don't eyeball).
2. Interleaved rounds, ≥ 9 (15+ if the machine is busy); report
   min/median/p95, not a single run.
3. `--release` both sides; state profile, rustc version, OS/arch/CPU.
4. State dataset size and settings (threads, chunk size).
5. Caveats up front: specialized vs general code, cache effects,
   filesystem, contention. Honest limits beat big numbers.

## 3. Report it

Open a **Benchmark results** issue (template provided) and paste:

```markdown
**Program/workload:** <what you ran, link if public>
**Machine:** <OS/arch/CPU/RAM> · rustc <version> · profile <release/...>
**Settings:** rounds=… size=… threads=… chunk=…
**Outputs verified identical:** yes/no

| workload | variant | settings | min ms | median ms | p95 ms | vs plain |
|---|---|---|---|---|---|---|
| … | plain / typedcaps / fast | … | … | … | … | … |

**Checker audit (optional):** findings=… false-positives=… runtime=…
**Caveats:** …
```

The built-in runner's `--md` output already matches this table —
paste it as-is. Results (good or bad) get linked from
[BENCHMARKS.md](BENCHMARKS.md).
