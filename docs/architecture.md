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
| `rustle-domain` | Account, Folder, Message, Calendar types. No I/O. | no |
| `rustle-calendar` | Reads iCalendar (`.ics`) events and works out when repeating events happen (`rrule`, time zones via `chrono-tz`). No I/O. | no |
| `rustle-telemetry` | `tracing` setup: console, rotating JSON log files, ring buffer for the Activity panel, panic logging. | no |
| `rustle-storage` | SQLite store with numbered migrations. Paths for data/config/logs. | no |
| `rustle-accounts` | Provider presets (Gmail, Microsoft, known IMAP providers), secrets in Windows Credential Manager, OAuth2 browser sign-in and token refresh. | OAuth only |
| `rustle-protocol` | IMAP (`async-imap`), SMTP (`lettre`) and CalDAV (`reqwest` + `roxmltree`), password and OAuth login. | yes |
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

Mail older than the first window stays on the server. Each sync stores how many such messages a folder has (`folders.older_on_server`); the `LoadOlder` command fetches the next batch, newest first, and later syncs keep everything that was loaded.

## Calendars, in short

After each mail sync the engine syncs the account's calendars over CalDAV. It finds the server once (`/.well-known/caldav` on the mail domain, or Google's CalDAV address for Gmail) and remembers it; when there is none it looks again after a week. Per calendar it skips everything when the server's ctag is unchanged, otherwise compares etags and downloads only new or changed event files. The login (password or token) is only sent over https to the mail server's own domain (`imap.example.org` → `example.org` and its subdomains), or to Google's CalDAV host for Gmail. Every other host, including where a redirect or a server reply points, is asked without it, so a web server on the email domain run by someone else never sees the password. The raw `.ics` text is stored; the app expands repeating events for the month on screen. Outlook calendars come from Microsoft Graph instead (`protocol/src/graph.rs`): the sign-in asks for mail and Graph access at once, then Rustle gets a separate Graph token from the same refresh token (Microsoft gives one token per service). Graph events are turned into small `.ics` texts so storage and the screen work the same; repeats come already expanded for 180 days back and 365 ahead. Tests for Graph use a local stand-in server (`protocol/tests/graph_mock.rs`). Changing events: the event form (`app/src/event_form.rs`, text checks in `event_draft.rs`) sends `Command::SaveEvent` or `DeleteEvent`. CalDAV writes the whole `.ics` file with `If-Match` on the stored etag (or `If-None-Match: *` for a new one), so a change made elsewhere is never overwritten; `calendar/src/write.rs` rewrites only title, place, notes and times and keeps alarms, attendees and repeat rules. Repeating events only get their text changed from Rustle. Graph uses POST/PATCH/DELETE on `/me/events`. After a write the engine stores the result and syncs that calendar. Tests: `crates/engine/tests/calendar_sync.rs` (fake server) and `crates/protocol/tests/radicale.rs` (real Radicale server, run in CI).

## Next milestones

1. Message bodies (fetch on open, cache, HTML rendering in a safe way).
2. Add-account dialog in the app (today: `rustle-cli accounts add`).
3. Compose, reply, forward; flag/move/delete back to the server.
4. IMAP IDLE for instant new mail.
5. Spam filter with tunable rules, then optional AI features.

## Contacts, in short

After the calendars, the engine syncs the address book, at most every half hour (`engine/src/contacts.rs`). Gmail uses the Google People API (address book plus "other contacts", the people Gmail saved because you mailed them), Outlook uses Microsoft Graph `/me/contacts`, other servers CardDAV (found at `/.well-known/carddav`, same trusted-host rule as calendars). Read-only: Rustle keeps name and addresses per contact and only downloads contacts whose etag changed. While typing in To or Cc, `Store::suggest_addresses` offers contacts first, then people you wrote to, then people who wrote to you. Tests: `crates/engine/tests/contact_sync.rs`, `storage/src/tests.rs`, `protocol/tests/radicale.rs` (CardDAV), `protocol/tests/graph_mock.rs`.
