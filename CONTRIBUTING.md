# Contributing

Thanks for helping. Rustle is a small personal project in alpha, so things move fast and may change.

## Before you start

- For bigger changes, open an issue first so we can agree on the approach.
- Bugs and ideas: use the issue templates.
- Security problems: see [SECURITY.md](SECURITY.md), not a public issue.

## Build and run

Needs Rust 1.100 or newer (`rust-toolchain.toml` pins it; rustup picks it up by itself).

```powershell
cargo run -p rustle-app -- --demo   # UI with fake data
cargo test --workspace              # all tests that need no network
```

The Android app is in `android/`; [docs/development.md](docs/development.md#android-app) says how to build it.

See [docs/architecture.md](docs/architecture.md) for how the crates fit together. The UI never does network work itself: it sends `Command`s to `rustle-engine` and gets `Event`s back.

## Rules for changes

- Keep `cargo test --workspace` green. CI runs it on Linux and Windows, plus end-to-end tests against a GreenMail server.
- Every bug fix comes with a regression test. Sync bugs go in `crates/engine/tests/sync_regression.rs`.
- Run `cargo fmt --all && cargo clippy --workspace --all-targets` before you push.
- Log meaningful steps with `tracing`. Never log passwords, tokens or mail content.
- Never commit real accounts, passwords, tokens or private emails, also not in tests or sample files.

## Pull requests

Keep a PR to one topic. Fill in the PR template. A PR is merged once CI is green and it has been reviewed.
