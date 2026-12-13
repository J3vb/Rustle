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
| `rustle-storage` | Encrypted SQLite store (SQLCipher) with numbered migrations, the database key (`vault.rs`), one-time encryption of old databases (`encrypt.rs`). Paths for data/config/logs. | no |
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

Unchanged folders stop after EXAMINE. The server's answer (UIDVALIDITY, UIDNEXT, message count, and HIGHESTMODSEQ where the server has CONDSTORE) is stored as `folders.sync_mark` after a full pass; when the next EXAMINE gives the same text, the folder is skipped. Triggers on `messages` clear the mark whenever a row of that folder changes here, so a local change (a delete the server refused, an optimistic flag) is always checked again. Servers without HIGHESTMODSEQ cannot say whether flags changed: there the sync asks `UID SEARCH UNSEEN` and `UID SEARCH FLAGGED` and applies those two short lists (the "answered" mark from another device then waits until the folder changes). `RUSTLE_FULL_SYNC=1` turns the skipping off.

New mail without waiting (`engine/src/watch.rs`): after an account's full sync worked, the engine keeps one more connection per account open on the Inbox and waits there with IMAP IDLE. When the server reports a change, only the Inbox is synced, on that same connection, and the UI gets `FoldersRefreshed`. A quiet wait is ended and started again every 9 minutes, because routers drop silent connections. A lost connection is retried with growing pauses (10 s up to 5 min). A refused login stops the watch until the next sync that works; a server without IDLE is asked once and then left to the timed sync. Removing an account or signing in again ends its watch. `RUSTLE_NO_WATCH=1` turns it off.

`Event::NewMail` lists unread mail that just arrived in an Inbox. A sync fills it (`SyncReport::new_mail`) from the rows `Store::upsert_messages` reports as newly inserted, so two syncs that overlap announce a message once. A folder's first sync and a refetch after UIDVALIDITY changed announce nothing. The app turns the event into a system notification (`app/src/notify.rs`, GPUI's `show_system_notification`; on Windows a toast under the app id `Rustle.Mail`) and shows the unread count of all inboxes in the window title. A click on the notification opens the newest mail it named.

Paperclip: `messages.has_attachments` is a guess from the top-level Content-Type in the headers (`protocol/src/headers.rs`: `multipart/mixed`, or a message that is itself a file), so the list can show it without downloading anything. When a message is opened the app knows for sure and corrects the mark (`Store::set_has_attachments`); a later sync keeps the mark of downloaded mail. Mail stored before the column existed gets its marks once per folder (`folders.attachments_checked`): the first sync after the upgrade fetches the headers of the stored messages again. The mark is our own note, so the update trigger only clears `sync_mark` for changes of folder, UID or flags.

Folders (`SessionPool::create_folder`, `rename_folder`, `delete_folder` in `engine/src/actions.rs`): the name the user typed is checked (not empty, no delimiter, no `%` or `*`, 80 letters at most) and packed in IMAP's modified UTF-7 (`rustle_domain::encode_folder_name`). The server is asked first; only when it agrees is the store changed, so a refusal leaves everything as it was. A rename updates the path of the folder and its subfolders in place (`Store::rename_folder`), which keeps the stored mail. A delete first moves the folder's mail to Trash on the server (all of it, also what was never downloaded), opens the Inbox so the folder is no longer selected, and then deletes it. Folders with a role and folders with subfolders are refused. On servers that keep every folder inside the Inbox ("INBOX.Work") a new top folder goes there too. The UI gets `Event::FolderEdited` or `FolderEditFailed`.

Mail older than the first window stays on the server. Each sync stores how many such messages a folder has (`folders.older_on_server`); the `LoadOlder` command fetches the next batch, newest first, and later syncs keep everything that was loaded.

## Calendars, in short

After each mail sync the engine syncs the account's calendars over CalDAV. It finds the server once (`/.well-known/caldav` on the mail domain, or Google's CalDAV address for Gmail) and remembers it; when there is none it looks again after a week. Per calendar it skips everything when the server's ctag is unchanged, otherwise compares etags and downloads only new or changed event files. The login (password or token) is only sent over https to the mail server's own domain (`imap.example.org` → `example.org` and its subdomains), or to Google's CalDAV host for Gmail. Every other host, including where a redirect or a server reply points, is asked without it, so a web server on the email domain run by someone else never sees the password. The raw `.ics` text is stored; the app expands repeating events for the month on screen. Outlook calendars come from Microsoft Graph instead (`protocol/src/graph.rs`): the sign-in asks for mail and Graph access at once, then Rustle gets a separate Graph token from the same refresh token (Microsoft gives one token per service). Graph events are turned into small `.ics` texts so storage and the screen work the same; repeats come already expanded for 180 days back and 365 ahead. Tests for Graph use a local stand-in server (`protocol/tests/graph_mock.rs`). Changing events: the event form (`app/src/event_form.rs`, text checks in `event_draft.rs`) sends `Command::SaveEvent` or `DeleteEvent`. CalDAV writes the whole `.ics` file with `If-Match` on the stored etag (or `If-None-Match: *` for a new one), so a change made elsewhere is never overwritten; `calendar/src/write.rs` rewrites only title, place, notes and times and keeps alarms, attendees and repeat rules. Repeating events only get their text changed from Rustle. Graph uses POST/PATCH/DELETE on `/me/events`. After a write the engine stores the result and syncs that calendar. Tests: `crates/engine/tests/calendar_sync.rs` (fake server) and `crates/protocol/tests/radicale.rs` (real Radicale server, run in CI).

Reminders: `calendar/src/ics.rs` reads each event's `VALARM` blocks (before the start, before the end, or a fixed moment; mail reminders and switched-off ones are skipped), and `expand` gives every occurrence its reminder times in the display zone. Outlook's own reminder (`isReminderOn`, `reminderMinutesBeforeStart`) is written into the stored `.ics` as a `VALARM`; the stored mark of a Graph event carries a reading version, so events stored by an older Rustle are written again once. The app owns the clock (`app/src/reminders.rs`, no drawing; `app/src/view/reminders.rs`, bar and notice): every 20 seconds it compares the time with the planned reminders, and it reads the calendar again every ten minutes and after each change. A due reminder is shown when its event is not over yet, one line per event. Snooze lives in memory only. Dismissed reminders are kept in the table `reminders_done` (key: calendar, event, start and reminder time), so they stay away after a restart; rows older than 60 days are removed at startup. The event form sets one reminder (`ReminderChoice` in `calendar/src/write.rs`): untouched means `Keep` and the event's alarms are left alone; a changed choice replaces the alarms Rustle shows and keeps mail alarms. For Outlook it is sent as `isReminderOn` and `reminderMinutesBeforeStart`.

Invitations: `protocol/src/mime.rs` hands the first calendar part of a mail that has a `METHOD` line to the app as `MessageBody.invite`. `calendar/src/invite.rs` reads it (`REQUEST`, `CANCEL`, `REPLY`; organizer, guests and `SEQUENCE` come from `ics.rs`) and writes the answer: a `METHOD:REPLY` calendar text with only the answering guest, times in UTC so no time zone table is needed. `app/src/invite.rs` makes the card and the answer mail (to the organizer only), `app/src/view/invite.rs` draws it. The answer is an ordinary `Command::Send` with `OutgoingDraft.calendar` set; SMTP adds it as a `text/calendar; method=REPLY` part next to the plain text, and it goes through the outbox like any mail. The table `invite_answers` remembers the answer per account and meeting UID with the `SEQUENCE` it was for; a higher `SEQUENCE` in a later mail means the organizer changed the meeting and the answer no longer counts. Rustle does not write the meeting or the answer into the user's own calendar.

Folder list: `app/src/sidebar.rs` (no drawing) knows what is closed (`Collapsed`: accounts by mail address, folders by address plus path, so it survives a new local database) and gives the folder lines on screen with their numbers (`folder_lines`; a closed folder adds up its hidden subfolders). It is saved at once in `layout.json` next to the pane sizes. `app/src/view/sidebar.rs` draws it, `app/src/icons.rs` holds the line icons as SVG text in the code (drawn with `svg().data(..)`, one colour each), so there are no icon files to find at run time. An account's colour goes by the order accounts were added, not by its place in the list. The user's own folder order (`Order` in `sidebar.rs`, also in `layout.json`) is a list of paths per place in the tree; `arrange` applies it to the store's standard tree order each time the folders are read, so the store and the server never know about it. The account order is a list of mail addresses in the same `Order`; `MailState::arranged` starts with it, so the first folder that opens is the Inbox of the account on top.

Week view: `CalendarState` has a mode (month or week, saved in the settings). `week()` gives the seven days, `page(n)` goes a month or a week back or on, and `blocks(day)` turns the timed events of a day into blocks with start and end minute plus a column, so events at the same time each get an equal share of the day's width. An event that runs past midnight is cut at the day; all-day events are not blocks, they sit in a row above the hours. `calendar_view.rs` draws the blocks at `minute / 60 × hour height`, so the picture follows the text size setting. A click on a day in the month grid calls `select_shown`, which keeps the month when the day is on screen (a grey day of the neighbouring month); the arrow keys use `select`, which lets the month follow. Week numbers are ISO weeks (`week_number`), shown per row in the month view and in the title of the week view, behind the setting `calendar_week_numbers`.

## Writing mail, in short

The compose screen (`app/src/compose.rs`, logic in `compose_logic.rs`) turns its fields into an `OutgoingDraft` and sends `Command::Send`. `protocol::smtp::compose` builds the message twice over: the one for the server has no Bcc line, the copy for the Sent folder keeps it. Each account can have a signature (`accounts.signature`); it goes above the quoted mail.

Formatting: the text in the editor stays plain. `app/src/rich.rs` keeps which byte ranges are bold, italic or underlined (`Spans`), the text area (`textarea.rs`) moves them along with every edit and draws them, and `rich::to_html` makes the HTML version: one block per line, `<ul>`/`<ol>` for list lines, `<blockquote>` for `>` lines, links for web addresses. `OutgoingDraft.html` is only set when there is something to show (`rich::wants_html`); then `smtp::compose` sends `multipart/alternative` (plain + HTML). A draft stores the ranges in `DraftContent.marks`.

Outbox: `Command::Send` only checks the message (addresses, files) and puts it in the `outbox` table (`storage/src/outbox.rs`); the answer is `SendQueued`, or `SendFailed { kept: No }` when a check fails and the compose screen keeps it. One worker (`engine/src/outbox.rs`) sends what is due, oldest first, and reports `MessageSent` or `SendFailed`. After a failure: trouble reaching the server waits and is tried again (`OutboxOptions::retry`, and at once after a working sync); a refusal by the server (`ProtocolError::Rejected`) or a failed check stops and waits for the user; a failed login waits for the next sign-in. A row found in state `sending` at start was cut off by closing the program: it may have gone out, so it is stopped and not sent twice. On close, a send in flight gets `finish_on_close` to end. The UI reads the table itself and changes it only through `outbox_take` and `outbox_retry_now`, which leave a row alone while it is being sent.

Drafts are local: the `drafts` table holds the compose fields as JSON (`storage/src/drafts.rs`). The compose screen saves 1.5 s after the last change, on close and on quit; sending or Discard deletes the row. They are not uploaded to the server's Drafts folder.

## Encryption at rest, in short

Everything Rustle keeps about mail is in `rustle.db`, and that file is encrypted with SQLCipher (rusqlite's `bundled-sqlcipher`; AES-256-CBC per page with an HMAC). SQLCipher gets its AES from AWS-LC through the `aws-lc-sqlcipher` crate, switched on by `LIBSQLITE3_FLAGS` in `.cargo/config.toml`, so building needs no OpenSSL or Perl. The temp store is in memory, so no plain temp files appear.

The key is 32 random bytes, given to SQLCipher as a raw key (`PRAGMA key = "x'…'"`), so opening skips SQLCipher's own slow password step. `storage/src/vault.rs` keeps it in a `KeySlot`: in the app that is Windows Credential Manager (`rustle` / `database-key`, `accounts::KeyringKeySlot`). Without an unlock password the slot holds the key itself. With one, it holds the key sealed with AES-256-GCM under a key made from the password with Argon2id (64 MiB, 3 passes); the app then shows `lock::UnlockView` before anything else and starts the engine only after the password is right. Setting, changing or removing the password reseals the same key, so the database is never rewritten for it. "Start fresh" (forgotten password, or Windows lost the key) moves the old file aside as `rustle.db.unreadable-<time>` and makes a new key; mail then downloads again.

`Store::open(path, key)` first runs `encrypt::prepare`: an unencrypted database from an older Rustle is copied into `rustle.db.encrypting` with `sqlcipher_export`, checked, put in place, and the old file is overwritten with zeros and deleted. Every step can be cut off; the next start finishes it. Tests: `storage/src/tests.rs` (no readable text in any file, migration, cut-off migration) and `engine/tests/no_mail_in_logs.rs` (a message walked through sync, open, search and send with all logging on; no subject, text or address of another person in any log line).

Speed (20 000 headers, release build, `speed_check` in `storage/src/tests.rs`): listing about 7% slower, search about 16% slower, indexing an opened body about 0.5 ms instead of 0.25 ms. Opening the database stays under a millisecond.

What it does not cover is in `SECURITY.md`.

## Settings, in short

`app/src/settings.rs` holds the choices (text size, line spacing, font, minutes between syncs, notifications on or off) and saves them as `settings.json` in the config folder; `settings_view.rs` is the dialog. Text size sets GPUI's "rem" for the window (`window.set_rem_size`). Text sizes were already given in rems, and every height or width that has to fit text goes through `theme::scaled(pixels at Normal size)`, so rows, bars, inputs and dialogs grow with the text. At Normal (16 px) everything is the same size as before settings existed. Use `scaled` for new sizes that hold text and plain `px` only for lines, gaps and pictures. Line spacing changes the line height of message text in the reading pane and of the text area in compose. The font is set once on the window's root element; OpenDyslexic and Atkinson Hyperlegible are built in from `assets/fonts` (SIL Open Font License, texts next to the files). A new sync interval goes to the engine as `Command::SetSyncInterval`.

Web pictures (`MailState::load_pictures`): a picture from the web is only asked for when the user clicked "Show pictures" for that message, the sender is in the `picture_senders` table ("Always show from …"), or the setting says "Always show". Mail in Junk needs the click whatever the setting. A picture that was downloaded before is shown from the store without asking, because that contacts nobody. Pictures inside the mail (`cid:`) always show.

## Conversations, in short

Every message has a conversation number, `messages.thread` (`storage/src/threads.rs`). When a mail is stored, its own Message-ID and the ids it answers (References, In-Reply-To, read with the headers the sync fetches anyway) are looked up in `thread_ids` (per account). It joins the conversation one of those ids belongs to, when the subject without "Re:"/"Fwd:" is the same (`domain::subject_key`), like Gmail; if several match they become one. Otherwise it starts its own. So the order mail arrives in does not matter, a moved mail finds its conversation again, and a sender that reuses one Message-ID for everything does not end up in one giant conversation. Mail stored before this existed is linked once per folder at the next sync (`folders.threads_checked`), with the same header fetch as the paperclip marks.

The list groups per folder, in the UI state (`state.rs`): `messages` holds the rows, a closed conversation is its newest mail, the older ones wait in `folded`. `selection()` adds the folded mail of the selected rows, so every action covers the whole conversation. Opening a conversation only changes which rows there are; nothing is asked from the store. The mail being read never disappears: if a newer reply arrives, its conversation is shown opened. Search results and the setting "One row per mail" skip the grouping. Not done: showing your own replies from Sent inside the conversation in the Inbox.

## Speed, in short

Search waits 150 ms after the last key (`view::SEARCH_DELAY`) and then runs on a background thread; a result that arrives after more typing is dropped (`search_round`). Enter searches at once. Recipient suggestions read the small `known_addresses` table (see Contacts).

Opening a mail reads it from SQLite once and unpacks it once (`mime::open_mail`: text, pictures inside the mail, previews of attached pictures). The state keeps those pictures while the mail is open, so a web picture arriving does not read the mail again. This stays on the UI thread on purpose. Measured in a release build: reading a 12 MB mail takes about 10 ms, unpacking the MIME parts 1 ms, turning 2000 HTML paragraphs into lines 22 ms; a normal mail is a few ms in total.

A mail of 200 lines or more draws only the lines near the screen (`app/src/body_window.rs`). The first frame draws every line and notes its height; later frames replace far-away lines with empty space of the same height, so the scroll range does not change. Heights are thrown away when the message, the text width, or the text settings change. Lines with a picture are always drawn. If empty space ends up on screen anyway, the pane asks for one more frame. `RUSTLE_DRAW_ALL_LINES=1` turns this off. A newly opened mail starts at its top.

## Next milestones

1. Writing an invitation answer into the user's own calendar. Changing contacts.
2. Spam filter with tunable rules, then optional AI features.

## Contacts, in short

After the calendars, the engine syncs the address book, at most every half hour (`engine/src/contacts.rs`). Gmail uses the Google People API (address book plus "other contacts", the people Gmail saved because you mailed them), Outlook uses Microsoft Graph `/me/contacts`, other servers CardDAV (found at `/.well-known/carddav`, same trusted-host rule as calendars). Read-only: Rustle keeps name and addresses per contact and only downloads contacts whose etag changed. While typing in To or Cc, `Store::suggest_addresses` offers contacts first, then people you wrote to, then people who wrote to you. People from mail live in the table `known_addresses` (one row per account and address, with a score: 3 per mail you sent them, 1 per mail they sent). `upsert_messages` adds to it when a mail is new, so a key press never reads the mail itself. Addresses stay known after their mail is deleted. Tests: `crates/engine/tests/contact_sync.rs`, `storage/src/tests.rs`, `protocol/tests/radicale.rs` (CardDAV), `protocol/tests/graph_mock.rs`.

Contacts screen: `Store::list_people` gives one list of everybody: the address books of all accounts, with entries of the same person joined (`join_duplicates` in `storage/src/contacts.rs`: the same full name of two words or more in any order, or the same address with names that fit; only for the list, the stored entries are not touched), then addresses only known from mail (`known_addresses`), without the user's own addresses, with the mail score added up per person. `app/src/contacts_state.rs` filters (address book, from mail, everybody), searches (every word must be part of the name or an address) and keeps the selection across a reload; `app/src/contacts_view.rs` draws the list (only the rows on screen) and the selected person. The keyboard stays in the search box, so typing always searches. The screen asks the main window to write a mail or to search mail for an address; it changes nothing itself.
