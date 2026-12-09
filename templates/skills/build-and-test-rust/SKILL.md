---
name: build-and-test-rust
description: Build, test, and verify a Rust project with cargo. Use when editing Rust code or checking whether a change compiles.
---

# Build and test Rust

## Steps

1. Find the workspace root by looking for `Cargo.toml`.
2. Run `cargo build` first for fast compile errors.
3. Run `cargo test` and read failures from the bottom up.
4. Use `cargo build --release` before shipping a binary.
5. If formatting and linting are available, run `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.
6. Report the exact commands and results. Do not claim a build passed unless it was run.

## Notes

- On aerynOS the default `ar` may be missing. Use the project's shim if one exists, or set `AR=llvm-ar`.
- Tests that use temp dirs and mock providers should not need network access.
- Remove build artifacts with `cargo clean` only when needed.
