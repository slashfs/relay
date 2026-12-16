# slashfs relay

The slashfs protocol and relay: the protocol spec, its wire types and client (`crates/api`, to become `slashfs-protocol`), the relay server, and the conformance suite (`crates/provider-test`). This repo is public: write code, docs and issues that stand on their own.

The code was imported from the earlier Provider API work. `docs/provider-api/v1.md` and the in-process mock (`crates/provider-mock`) are the starting point for the relay protocol and for `slashfs-relay`. Until they are reshaped, the names below are the imported ones.

## Tests

Tests that need a provider run against the in-process mock provider, `crates/provider-mock`, used as a dev-dependency. It follows the Provider API v1 spec in `docs/provider-api/v1.md`; when a test needs provider behaviour the mock lacks, add it to the mock, following the spec. No test needs a separate provider process yet.

## Checks

Before committing, run:

```sh
cargo fmt --all
CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets
cargo test --workspace
cargo xtask comments
```

## Comments

Code comments are banned. The ratchet `cargo xtask comments` (in CI) fails when a file has more comment lines than `xtask/comment-baseline.txt` allows, and also when it has fewer, so a clean-up lowers the baseline in the same commit. `cargo xtask comments --list` prints every comment line left; `cargo xtask comments --update` lowers the baseline and never raises it.

- **Exempt**: doc comments (`///`, `//!`, `/** */`, `/*! */`) are API documentation and stay; `missing_docs` requires them.
- **Where things go**: the *what* in names, types and tests; the *why* in an ADR, `docs/adr/NNNN-slug.md` with the next number, a `#` title and one paragraph, plus `## Considered Options` only when the rejected path is worth remembering; open problems in an issue on `slashfs/relay` labelled `needs-triage`.
- **Records**: `docs/adr/` and `docs/provider-api/v1.md`. A comment that repeats them is a tautology.
- **Clearing a comment**: a tautology or a stale comment is deleted. An excuse for a hack is deleted, and an issue says what the hack is, where it lives, the proper fix and acceptance criteria. A decision record is moved into an ADR unless a record already says it. Delete whole comment lines without leaving doubled blank lines, and change comments only, never code.

## Rust

Follow `/rust-skills` (`.agents/skills/rust-skills/SKILL.md`) when writing or reviewing Rust.
