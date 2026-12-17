<p align="center"><img src="assets/icons/rustle-icon-256.png" alt="Rustle icon" width="128"></p>

# Rustle

[![CI](https://github.com/J3vb/Rustle/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/J3vb/Rustle/actions/workflows/ci.yml)
[![Status: early alpha](https://img.shields.io/badge/status-early%20alpha-orange)](#status)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows-0078D6)](#try-it)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-B7410E?logo=rust)](rust-toolchain.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/J3vb/Rustle)](https://github.com/J3vb/Rustle/commits/main)


A fast email client for Windows. Built in Rust with [GPUI](https://www.gpui.rs/), the UI toolkit behind the Zed editor.

## What it does

- 📬 **Mail**: Gmail, Outlook and any IMAP/SMTP account.
- 🔑 **Easy sign-in**: Gmail and Outlook sign in through your browser. Passwords stay in Windows Credential Manager.
- ⚡ **New mail in seconds**: with a Windows notification.
- 💬 **Conversations**: a mail and its replies share one row.
- 🪟 **Own window**: double-click a mail to read it in its own window.
- 🧱 **Columns**: choose what the mail list shows: flag, paperclip, From, To, Correspondents, Subject, read dot, Junk, Size, Date. Click the flag, the dot or Junk right in the row. Click a column name to sort on it.
- 🎨 **Original look**: newsletters and order mails look the way the sender made them, or as clean text with one click.
- ✍️ **Writing**: bold, italic, lists, Bcc, a signature per account, drafts that save themselves.
- 📤 **Outbox**: mail waits and retries by itself when you are offline.
- 🔎 **Search**: all your mail, with `from:`, `to:` and `subject:`.
- 📁 **Folders**: make, rename and delete them. Move mail by dragging it.
- 🗑️ **Clean up**: archive, spam, delete and empty Trash.
- ↩️ **Undo a delete**: five seconds to take it back (Ctrl+Z). A delete for good asks first.
- ⌨️ **Quick keys**: J/K to move, R reply, E archive, C new mail. Press ? for the whole list.
- 📎 **Attachments**: open or save them with one click.
- 🛡️ **Privacy**: pictures from the web only load when you allow it.
- 🎣 **Scam warning**: a red banner on mail that looks like phishing, with the reasons. Checked on your PC, nothing is sent anywhere.
- 📅 **Calendar**: Gmail, Outlook and CalDAV. Month and week view. Add, change and delete events.
- ⏰ **Reminders**: a Windows notification before an event.
- ✉️ **Invitations**: answer meeting invites with Accept, Maybe or Decline.
- 👥 **Contacts**: your address books and the people you mail with.
- ⌨️ **Keyboard first**: almost everything has a key.
- 🔤 **Easy to read**: text size, line spacing and dyslexia-friendly fonts.
- 🔄 **Updates**: Rustle tells you when a new version is out.

## Status

- **Early alpha**, but usable every day.
- **Windows only.**
- **Coming later**: spam filtering.

## Try it

You need Rust 1.100 or newer. With rustup, the first `cargo` command gets the right version for you.

```powershell
# Fake mailbox, no account needed
cargo run -p rustle-app -- --demo

# Your real mail: click "+ Add account" in the sidebar
cargo run -p rustle-app
```

## Read more

- [User guide](docs/user-guide.md): every screen and every key.
- [Gmail and Outlook sign-in](docs/oauth-setup.md): register Rustle with Google and Microsoft yourself (about 10 minutes each).
- [Developing](docs/development.md): logs, debug settings and tests.
- [Architecture](docs/architecture.md): how the pieces fit.
- [Releasing](docs/releasing.md): how to publish a version.

## Contributing

Bug reports and ideas are welcome. Use the [issue templates](https://github.com/J3vb/Rustle/issues/new/choose). Read [CONTRIBUTING.md](CONTRIBUTING.md) before a pull request, and [SECURITY.md](SECURITY.md) for security problems.

## License

MIT
