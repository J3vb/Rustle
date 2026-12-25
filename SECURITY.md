# Security

Rustle handles email accounts, passwords and OAuth tokens, so security problems matter.

## Reporting a problem

Please do **not** open a public issue. Report it privately here:
[Report a vulnerability](https://github.com/J3vb/Rustle/security/advisories/new).

Say what the problem is, how to trigger it, and what an attacker could do with it. You will get an answer as soon as possible.

## Supported versions

Fixes go into `main` and come with the next release. Older releases are not patched.

## How Rustle stores secrets

- Passwords and OAuth tokens go to Windows Credential Manager, never to disk or log files.
- On Android they are saved encrypted, with a key that stays in the Android Keystore.
- OAuth client settings live in `%APPDATA%\Rustle\config\oauth_clients.toml`, outside the repo.
- Mail is cached in a local database under `%LOCALAPPDATA%\Rustle\`. The whole file is encrypted (SQLCipher, AES-256): headers, bodies, pictures, attachments, the search index, drafts and the outbox. Its key is in Credential Manager, optionally locked with an unlock password (Settings).
- Log files and support bundles never hold mail content (subjects, text, addresses of other people), local Windows usernames in file paths (including JSON-escaped `\\Users\\` paths), OAuth query/fragment parameters, `Basic`/`Bearer` credentials, API keys, or the names of folders you made (they show as a code like `#3f9a` that changes at each start); tests check this.
- `layout.json` in the config folder is not encrypted. It holds only pane sizes, the window's place and the list columns: the folder list's order, closed folders and last open folder are in the encrypted database. A `layout.json` from an older version still names them until the first start moves them into the database (if the database cannot be read then, they stay in the file until a start that can).
- Answers from servers have a size limit: 20 MB per calendar, contacts or Graph answer, 100 MB per mail, and bounded IMAP control/header reads. Remote picture, web calendar, CalDAV/CardDAV (including XML `<href>` targets and DNS resolution), and one-click unsubscribe requests enforce public IP resolution without ambient proxies or unsafe redirects (`rustle_protocol::net`).
- HTML mail ("Original look" and Print) runs inside a sandboxed WebView2 with scripts disabled, a catch-all network request block (`403`), user-initiated-only link navigation, sniffed raster-only subresources (`default-src 'none'; sandbox`), and mandatory virus scan checks (`AMSI` + EICAR) before any image or attachment reaches the screen or printer.

## Code Rustle is built from

- Every crate it uses is checked each day and on each change (`cargo deny`, rules in `deny.toml`): known security holes, licences, and only crates.io as a source.
- Updates use HTTPS only (redirects are followed only to public HTTPS addresses) and are signed (minisign). Rustle atomically stages and re-verifies a download with its release key for exactly that version before launch; see `docs/releasing.md`.
- The Android app downloads `rustle.apk` over HTTPS only when you ask, and checks that it is Rustle, newer and signed with the same key before Android asks you to install it. Android refuses another key too.
- Accepted advisories are listed in `deny.toml` with the reason. Today: `chrono` and `chrono-tz` are unmaintained (no known security hole); moving off them is planned.

## What the encryption protects, and what not

- Protects: a stolen or lost PC, a copied Rustle folder, a backup of it, and (with an unlock password) someone who signs in to your Windows account while Rustle is closed or locked.
- Lock when away (with an unlock password): after a set time without keyboard or mouse (15 minutes unless changed), when Windows locks, or when the PC sleeps/suspends (`GetTickCount64` minus `QueryUnbiasedInterruptTime`, plus `RegisterSuspendResumeNotification` / `WM_POWERBROADCAST` events for Modern Standby), Rustle closes the mail, reader, compose, and print windows and stops syncing. The database connections close, the key is wiped from memory and the unlock screen asks for the password again. That unlock screen has no "Start fresh". Someone at the unattended PC can still close Rustle and use "Start fresh" on the normal start screen: that never shows the mail, but everything kept only on this PC (drafts, unsent mail, signatures, send-as addresses, own contacts and groups, tasks, rules, templates, saved searches, snoozes, calendar links and colour tags kept on this PC) is then lost. Notifications Windows already shows are not taken back. While locked, calendar reminders do not show.
- Does not protect: malware running as you while Rustle is open and unlocked. It can read the screen and the app's memory, like with any mail program.
- Without an unlock password, anyone who can sign in to your Windows account can open Rustle and read the mail.
- Account passwords and sign-in tokens are in Credential Manager, not behind the unlock password. Someone who can run programs as you can use them to fetch mail from the server.
- Known limit, only for a profile made with `RUSTLE_HOME` in version 0.1 or 0.2: those versions kept the key of every profile in one place in Credential Manager (`rustle` / `database-key`), and that copy stays there without a password. An unlock password set later does not protect such a profile from someone who signs in to your Windows account. Rustle writes a warning in its log at every start when it sees this. To fix it, start that profile again in a new, empty `RUSTLE_HOME` folder (it gets a key of its own) and remove the old folder. A default profile from that time has the same key as such a profile: after you set an unlock password on it, remove the `database-key` entries of those old profiles (`rustle-<letters>`) in Credential Manager.
- When an old unencrypted database is converted, its WAL is truncated and the old database, `-wal`, and `-shm` files are overwritten with zeros and deleted. An SSD can still keep old copies of those blocks; full-disk encryption (BitLocker or Windows "Device encryption") covers that.
- Attachments you open or save are written to the folder you chose using atomic `create_new` file creation, unencrypted, like any download, and external links/files are launched directly through Windows `ShellExecuteW` without shell command interpolation.
