# Rustle

A fast desktop email client for Windows, written in Rust with [GPUI](https://www.gpui.rs/) (the UI framework behind the Zed editor).

Status: early foundation. It syncs folders and message headers from IMAP accounts and shows them in a three-pane window. Reading message bodies, composing and spam filtering come next.

## Try it

Needs Rust 1.100 or newer. The repo pins it in `rust-toolchain.toml`, so with rustup installed, the first `cargo` command downloads the right version by itself. If you see "rustc 1.9x is not supported", run `rustup update`.

```powershell
# UI with a fake mailbox, no account needed
cargo run -p rustle-app -- --demo

# Add a real account (Telenet/Gmail/Outlook settings are filled in from the address)
cargo run -p rustle-cli -- accounts add --email you@telenet.be
cargo run -p rustle-cli -- sync
cargo run -p rustle-app
```

In the window: click folders and messages, drag the thin lines between panes to resize them (sizes are remembered), and use the keyboard:

| Key | Does |
|---|---|
| ↑ / ↓ (or k / j) | previous / next message |
| Home / End | first / last message |
| Alt+↑ / Alt+↓ | previous / next folder |
| F5 | sync now |
| U | mark read / unread |
| F | flag / unflag |
| Ctrl+` | show or hide the activity log |
| Ctrl+Q | quit |

Gmail and Outlook need OAuth client ids first: see [docs/oauth-setup.md](docs/oauth-setup.md).

## Seeing what happens inside

- The app's **Activity** panel (toggle with Ctrl+` or the Activity button) shows live log lines. The status bar shows sync state and the last check time.
- Full logs, one JSON object per line: `%LOCALAPPDATA%\Rustle\logs\` (`rustle-cli paths` prints the exact folder).
- More detail: set `RUSTLE_LOG=debug`, or `RUSTLE_LOG=info,rustle_protocol=trace` for one area.
- `RUSTLE_HOME=C:\some\folder` keeps the database, logs and config together in one folder, handy for testing.

## Tests

```powershell
cargo test --workspace            # everything that needs no network
```

End-to-end tests run against a local [GreenMail](https://greenmail-mail-test.github.io/greenmail/) server (CI does this on every push):

```bash
docker run --rm -p 3025:3025 -p 3143:3143 \
  -e GREENMAIL_OPTS="-Dgreenmail.setup.test.smtp -Dgreenmail.setup.test.imap -Dgreenmail.hostname=0.0.0.0 -Dgreenmail.users=alice:secret@localhost" \
  greenmail/standalone:2.1.17
cargo test -p rustle-engine --test greenmail -- --ignored
```

See [docs/architecture.md](docs/architecture.md) for how the pieces fit.

## License

MIT
