# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-28

### Added
- Named capability tokens in `needs!` (`needs fs: Fs`) so bodies can
  forward tokens to other `needs` functions.
- `typedcaps::fast`: zero-dependency AVX2/SWAR memchr substring
  search and buffer-reuse JSON item writer/parser.
- BENCHMARKS.md: three-way Blood vs plain Rust vs Rust+typedcaps
  comparison with methodology.

### Fixed
- README badges (downloads/license added, CI badge pinned to main)
  and status section; stale crate-level docs.

## [0.1.0] - 2026-12-28

### Added
- Capability tokens (`Fs`, `Clock`, `Host`, `Net`, `Env`, `Exec`) with
  `needs!` / `fails` / `provide!` — missing or wrong token is a compile error.
- `typedcaps-check` lexical checker: catches undeclared IO in function
  bodies and transitive capability requirements through the call graph.
- Refinement types (`refinement!`, `refinement_const!`) with runtime and
  const-eval validation.
- Property tests (`prop_test!`) with deterministic seeds and shrinking.
- Verify blocks (`verify!`): explicit-state model checking with shortest
  counterexample paths.
- Confirmation tokens (`Confirm`, non-`Copy`) and view type aliases.
- Zero dependencies, zero runtime cost (tokens are zero-sized types).
