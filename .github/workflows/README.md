# Workflows

This directory holds the GitHub Actions workflows for the repository.

## Required checks

Before a PR can merge, branch protection must require these checks to pass:

- `cargo check --workspace --tests`
- `cargo build --target wasm32v1-none --release --workspace`

## Guard scripts

The `scripts/` directory contains guards that run on every PR to catch
"fix" PRs that rewrite whole files from stale bases and silently drop
functionality:

- `scripts/check-truncation.sh` — fails when any file under `contracts/`
  contains a truncation marker such as `/* … truncated 1234 chars */`.
- `scripts/check-api-surface.sh` — extracts `pub fn` names inside
  `#[contractimpl]` blocks from the base branch and the PR branch and
  fails when a public function is removed. A PR may bypass this by
  adding the `breaking-change` label.
- `scripts/check-test-count.sh` (CI job `Non-Zero Test Count Guard`) —
  lists workspace packages with `cargo metadata` (names are case-sensitive,
  e.g. the root crate is `Contracts`), runs `cargo test -p <package>` for
  every package with a `#[test]` under its `src/` or `tests/`, sums the
  passed count over all `test result:` lines, and fails on a compile
  failure, a failing test, or `0 passed`, reporting each case separately.

## PR template

Every PR must confirm the checkbox: "This PR changes only the code
needed for the referenced issue."
