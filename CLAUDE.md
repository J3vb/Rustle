# Rustle: notes for Claude

Personal Outlook-style email client for Windows. Rust + GPUI. Owner is a self-taught Python/SQL developer and dyslexic: keep explanations short and plain.

## Standing rules

- Testing first. Every change keeps `cargo test --workspace` green. Every bug fix adds a regression test. Sync bugs go in `crates/engine/tests/sync_regression.rs`.
- Observability: log meaningful steps with `tracing` (spans carry account/folder). Never log secrets or tokens.
- Ask before big rewrites or changing the approach.
- Full working code, no TODO placeholders.
- Files stay under 1000 lines and start with a `//!` line (`crates/repo-rules` checks both; see `docs/development.md`, "File size and code layout").
- Workspace lints are on (see `docs/development.md`, "Lints"): no `unwrap()` outside tests, `#[expect(.., reason = "..")]` instead of `#[allow]`, `// SAFETY:` on every `unsafe` block. Dependency versions live only in the root `Cargo.toml`.

## Layout

See `docs/architecture.md`. UI never does network I/O; it talks to `rustle-engine` via `Command`/`Event`.

## Commands

- `cargo test` — all crates except the GPUI app (fast, Linux-friendly)
- `cargo test --workspace` — includes the app (needs GPUI system libs)
- `cargo test -p rustle-engine --test greenmail -- --ignored` — needs GreenMail on 3025/3143
- `cargo test -p rustle-protocol --test radicale -- --ignored` — needs Radicale (CalDAV) on 127.0.0.1:5232
- `cargo test -p rustle-webpane -- --ignored` — needs Windows with WebView2 and a desktop (CI runs it)
- `cargo run -p rustle-app -- --demo` — UI with fake data
- `cargo fmt --all && cargo clippy --workspace --all-targets`
