# Developing Rustle

## Command-line tool

There is also a command-line tool, `rustle-cli`, for scripting and debugging (`cargo run -p rustle-cli -- --help`).

## Seeing what happens inside

- The app's **Activity** panel (toggle with Ctrl+` or the Activity button) shows live log lines. The status bar shows sync state and the last check time.
- Full logs, one JSON object per line: `%LOCALAPPDATA%\Rustle\data\logs\` (`rustle-cli paths` prints the exact folder).
- Mail addresses are masked in every log output (file, console, Activity panel): `j***@example.com`. The text of a server greeting (it can hold your IP address) is only logged at trace level.
- More detail: set `RUSTLE_LOG=debug`, or `RUSTLE_LOG=info,rustle_protocol=trace` for one area. The libraries that log raw IMAP/SMTP/HTTP traffic (`async_imap`, `imap_proto`, `lettre`, `hyper`, `h2`, `reqwest`, `rustls`) stay off or at info whatever you set: their trace logs hold passwords, tokens and whole mails.
- `RUSTLE_FULL_SYNC=1` makes every sync compare every folder with the server again. Normally a folder the server reports as unchanged is skipped.
- `RUSTLE_NO_WATCH=1` turns off the open connection per Inbox. New mail then comes with the sync every 5 minutes.
- `RUSTLE_DRAW_ALL_LINES=1` draws every line of a long mail again, instead of only the lines near the screen. Try it if a long mail shows empty space or jumps while scrolling.
- `RUSTLE_NO_WEBVIEW=1` turns the original look of mail off. No web view (WebView2) is started and every mail is shown in the clean view. Try it if Rustle crashes or hangs when you open a mail. If the card of a mail stays empty instead, try `GPUI_DISABLE_DIRECT_COMPOSITION=1` (another way for the window to draw itself) and report which of the two helped.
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

See [architecture.md](architecture.md) for how the pieces fit.
