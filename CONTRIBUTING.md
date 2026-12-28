# Contributing to typedcaps

Thanks for your interest. typedcaps is a small, zero-dependency crate;
contributions that keep it that way are most welcome.

## Ground rules

- **Zero dependencies.** New functionality must use only `std` and
  `macro_rules!`. A dependency needs a written justification, a pinned
  version, and a security audit note in the PR.
- **Honest limits.** If a feature cannot prove something, document that
  plainly. No marketing claims the code cannot back.
- **Tests prove it.** New behavior needs tests; compile-time guarantees
  need a `compile_fail/` case wired into `check_compile_fail.sh`.
- **AI disclosure.** AI-assisted contributions are welcome; disclose
  them in the PR description. A human must review and stand behind the
  change.

## Development

```sh
cargo test
./check_compile_fail.sh
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

MSRV is Rust 1.70 (edition 2021). CI runs fmt, clippy, tests, and the
compile-fail proofs on stable and MSRV.

## Versioning

Semantic versioning. Breaking API changes bump the major version
(0.x: minor). Every release gets a CHANGELOG entry.

## Reporting security issues

See [SECURITY.md](SECURITY.md). Please do not open public issues for
vulnerabilities.
