# typedcaps seatbelt

The seatbelt is the tooling layer that closes the gap between
"functions declare capabilities" and "code cannot just call
`std::fs` anyway". It has two layers, meant to run together in
CI via [`../scripts/seatbelt.sh`](../scripts/seatbelt.sh):

1. **`typedcaps-check --seatbelt`** — the lexical checker:
   undeclared ambient use (`std::fs`, `TcpStream`,
   `Command::new`, `env::var`, `SystemTime::now`,
   `include_str!`/`env!` compile-time reads, …), transitive
   requirements through the resolved call graph, `use`-tree
   alias resolution (renames, grouped/plain leaf imports,
   globs), same-file `macro_rules!` bodies propagating to
   invocation sites, mint sites (`provide!`, `Confirm::grant`,
   `Root::ambient`) as errors, and a requirement that some
   scanned crate root carry `#![forbid(unsafe_code)]`.
   `--json` for machine-readable diagnostics.
2. **Clippy pack** ([`clippy.toml`](clippy.toml)) —
   `disallowed-methods` / `disallowed-types` /
   `disallowed-macros` for the ambient `std` entry points.
   Clippy resolves real paths (HIR), so it catches aliases and
   qualified forms a lexical scan cannot, including inside
   macro expansions in your own crate.

```sh
scripts/seatbelt.sh path/to/your-crate   # both layers
scripts/seatbelt.sh --self-test          # prove both layers bite
```

Consumer-crate setup:

- `#![forbid(unsafe_code)]` in every consumer crate, so strict
  minting (`unsafe { Root::ambient() }`) is confined to the
  audited entry point.
- Copy `clippy.toml` to your workspace root (or set
  `CLIPPY_CONF_DIR`), deny the three lints in CI.
- Run `typedcaps-check --seatbelt src/` in CI.
- Escape hatches are greppable on purpose:
  `// typedcaps: allow Fs` above a function,
  `// typedcaps: allow-mint` at a mint site,
  `#[allow(clippy::disallowed_methods)]` on an audited module.

## Honest limits — never a sandbox

This is **compile-time capability discipline for cooperative
code, seatbelt-closed**. It is not, and cannot be, a sandbox
for adversarial in-process code: ambient safe `std` exists,
and no library or lint removes it. Specifically, neither layer
sees:

- **Dependencies.** A dependency's safe API can do IO on your
  behalf (config loaders, logging, telemetry). Audit the graph
  (cargo-vet/crev-style) or isolate the process. Clippy and
  the checker only scan first-party code you point them at.
- **Proc-macros and build scripts.** Both execute arbitrary
  code at build time with full host authority. Hermetic builds
  are a separate layer.
- **FFI / unsafe.** `extern "C"` and direct syscalls bypass
  everything; hence `forbid(unsafe_code)` must cover the whole
  consumer graph.
- **Re-export alias chains** (`use crate::f as g`) and macros
  defined in other crates — the lexical checker cannot resolve
  them; clippy catches the resulting ambient call only if the
  expansion lands in your crate.
- **Denylist rot.** `std` grows new ambient entry points; both
  lists (checker patterns, `clippy.toml`) must be maintained.
  A true HIR allowlist checker (rustc driver / dylint over the
  whole crate graph) remains future work — the clippy pack is
  the feasible HIR layer today, and it is a denylist.
- **Unmodeled effects.** Allocation, panic, timing side
  channels, stdout/stderr, global statics. The capability list
  is a policy choice, not a completeness proof.

For adversarial code, put typedcaps strict caps at the
*interface* of an OS/WASM/process boundary and let the boundary
do the enforcing. Claims stay separate.
