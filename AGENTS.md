# slashfs relay

The slashfs protocol and relay: the protocol spec (`docs/protocol/v1.md`), its wire types and client (`slashfs-protocol`, in `crates/protocol`), the in-process mock relay (`relay-mock`, in `crates/relay-mock`), the relay server (`slashfs-relay`, to come), and the conformance suite (`relay-test`, in `crates/relay-test`). This repo is public: write code, docs and issues that stand on their own.

## Tests

Tests that need a relay run against `relay-mock`, used as a dev-dependency. It follows the relay protocol spec in `docs/protocol/v1.md`; when a test needs relay behaviour the mock lacks, add it to the mock, following the spec. Until sessions are specified, tests get session tokens from the mock's Rust API (`MockRelay::new_drive`, `MockRelay::add_member`). No test needs a separate relay process yet.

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
- **Records**: `docs/adr/` and `docs/protocol/v1.md`. A comment that repeats them is a tautology.
- **Clearing a comment**: a tautology or a stale comment is deleted. An excuse for a hack is deleted, and an issue says what the hack is, where it lives, the proper fix and acceptance criteria. A decision record is moved into an ADR unless a record already says it. Delete whole comment lines without leaving doubled blank lines, and change comments only, never code.

## Rust

Follow `/rust-skills` (`.agents/skills/rust-skills/SKILL.md`) when writing or reviewing Rust.
