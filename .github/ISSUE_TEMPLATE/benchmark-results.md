---
name: Benchmark results
about: With/without typedcaps numbers from your machine or program (see BENCHMARKING.md)
labels: benchmark
---

**Program/workload:** <!-- built-in suite, or your program + link if public -->
**Machine:** <!-- OS/arch/CPU/RAM --> · rustc <!-- version --> · profile <!-- release/... -->
**Settings:** rounds= size= threads= chunk=
**Command:** <!-- e.g. cargo run --release --example bench -- --matrix ... -->
**Outputs verified identical:** yes/no

| workload | variant | settings | min ms | median ms | p95 ms | vs plain |
|---|---|---|---|---|---|---|
|  | plain |  |  |  |  |  |
|  | typedcaps |  |  |  |  |  |
|  | fast |  |  |  |  |  |

**Checker audit (optional):** findings= false-positives= runtime=
**Caveats:** <!-- specialized vs general code, cache/filesystem, contention -->
