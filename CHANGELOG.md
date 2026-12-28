# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
