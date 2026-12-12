# Architecture

```
            ┌─────────────── rustle-app (GPUI window) ───────────────┐
            │  reads the Store, sends Commands, receives Events       │
            └──────────────┬──────────────────────────▲──────────────┘
                 Command   │                          │  Event
            ┌──────────────▼──────────────────────────┴──────────────┐
            │  rustle-engine: own thread + Tokio runtime              │
            │  sync loop, one task per account, timer every 5 min     │
            └───────┬───────────────────┬──────────────────┬─────────┘
                    │                   │                  │
         rustle-protocol        rustle-accounts      rustle-storage
         IMAP + SMTP            presets, keychain,   SQLite cache
         (TLS via OS certs)     OAuth2 sign-in       (accounts, folders,
                                                      message headers)
                    └──────── rustle-domain: plain shared types ────┘
            rustle-telemetry: logging to console, JSON file, in-app panel
```

## Crates

| Crate | What it does | Talks to network? |
|---|---|---|
| `rustle-domain` | Account, Folder, Message types. No I/O. | no |
| `rustle-telemetry` | `tracing` setup: console, rotating JSON log files, ring buffer for the Activity panel, panic logging. | no |
| `rustle-storage` | SQLite store with numbered migrations. Paths for data/config/logs. | no |
| `rustle-accounts` | Provider presets (Gmail, Microsoft, known IMAP providers), secrets in Windows Credential Manager, OAuth2 browser sign-in and token refresh. | OAuth only |
| `rustle-protocol` | IMAP (`async-imap`) and SMTP (`lettre`), password and XOAUTH2 login. | yes |
| `rustle-engine` | Sync logic and the background runtime. `MailBackend` trait so tests use an in-memory fake server. | through protocol |
| `rustle-cli` | Command-line front end: add accounts, sync, list mail, send a test message. | yes |
| `rustle-app` | The GPUI desktop app. | through engine |

## Rules that keep it maintainable

- The UI never touches the network. It sends a `Command` and redraws on an `Event`.
- Secrets never go in SQLite or logs. `Credentials` hides its value in `Debug`.
- Schema changes are new entries in `crates/storage/src/migrations.rs`; shipped migrations are never edited.
- Every sync bug gets a regression test in `crates/engine/tests/sync_regression.rs` (fake server, runs in milliseconds).
- UI state lives in `crates/app/src/state.rs` without GPUI types, so it is tested with plain unit tests.

## Sync, in short

Per folder: EXAMINE, reset the folder if UIDVALIDITY changed, compare server UIDs with local ones, delete what's gone, fetch headers for what's new (newest 2000 on first sync), refresh flags for the rest. One failing folder is logged and skipped. A login failure marks the account "sign in needed".

## Next milestones

1. Message bodies (fetch on open, cache, HTML rendering in a safe way).
2. Add-account dialog in the app (today: `rustle-cli accounts add`).
3. Compose, reply, forward; flag/move/delete back to the server.
4. IMAP IDLE for instant new mail.
5. Spam filter with tunable rules, then optional AI features.
