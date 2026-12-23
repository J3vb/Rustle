<p align="center"><img src="assets/icons/rustle-icon-256.png" alt="Rustle icon" width="128"></p>

# Rustle

[![CI](https://github.com/J3vb/Rustle/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/J3vb/Rustle/actions/workflows/ci.yml)
[![Status: early alpha](https://img.shields.io/badge/status-early%20alpha-orange)](#status)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows-0078D6)](#try-it)
[![Latest release](https://img.shields.io/github/v/release/J3vb/Rustle)](https://github.com/J3vb/Rustle/releases/latest)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-B7410E?logo=rust)](rust-toolchain.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/J3vb/Rustle)](https://github.com/J3vb/Rustle/commits/main)


A fast email client for Windows. Built in Rust with [GPUI](https://www.gpui.rs/), the UI toolkit behind the Zed editor.

## What it does

### Mail
- 📬 **Accounts**: Gmail, Outlook and any IMAP/SMTP account. **All inboxes** shows them together.
- 🔑 **Easy sign-in**: Gmail and Outlook sign in through your browser. Passwords stay in Windows Credential Manager.
- ⚡ **New mail in seconds**: with a Windows notification that has **Mark as read** and **Delete** buttons (no Delete while an unlock password hides the details).
- 💬 **Conversations**: a mail and its replies share one row.
- 🪟 **Own window**: double-click a mail to read it in its own window.
- 🧱 **Columns**: choose what the mail list shows and click a column name to sort on it.
- 🔍 **Quick filter**: Unread, Flagged, Attachment or Contacts, plus a word box, right above the list.
- 🏷️ **Colour tags**: keys 1 to 9. Kept on the mail server where it can (Gmail shows them as labels). Outlook and Hotmail cannot, so there they stay on this PC.
- 📏 **Mail rules**: move, flag or mark new mail as read by sender, receiver or subject.
- 😴 **Snooze**: hide a mail until later today, tomorrow, the weekend or next week.
- 🎨 **Original look**: newsletters and order mails look the way the sender made them, or as clean text with one click. Can be dark too.
- 🔎 **Search**: all your mail or one account or folder, with `from:`, `to:` and `subject:`, suggestions while you type and saved searches.
- 📁 **Folders**: make, rename and delete them. Move mail by dragging it.
- 🗑️ **Clean up**: archive, spam, delete, empty Trash, and **Unsubscribe** from mailing lists.
- ↩️ **Undo a delete**: five seconds to take it back (Ctrl+Z). A delete for good asks first.
- 📎 **Attachments**: open or save them. PDF pages, pictures, Word and Excel files show a preview inside Rustle.
- 🖨️ **Print** and 🔊 **Read aloud** with Windows' own voice.

### Writing
- ✍️ **Text**: bold, italic, lists, Bcc, a signature per account, spell check while you type.
- 💾 **Drafts** save themselves, also to your mail server.
- 📝 **Templates** for text you write often.
- ⏱️ **Undo send** and **Send later**.
- 📤 **Outbox**: mail waits and retries by itself when you are offline.
- 👤 **Send as** another address of the same account.

### Calendar and contacts
- 📅 **Calendar**: Gmail, Outlook and CalDAV. Month and week view. Add, change and delete events. Today's agenda under the folder list.
- 🌐 **Web calendars**: subscribe to a `.ics` or `webcal://` link, like public holidays.
- ✅ **Tasks**: a short to-do list next to the calendar.
- ⏰ **Reminders**: a Windows notification before an event.
- ✉️ **Invitations**: answer meeting invites with Accept, Maybe or Decline.
- 👥 **Contacts**: your address books, the people you mail with, and your own contacts and groups.

### Safety and privacy
- 🔒 **Encrypted on your PC**: mail, attachments and the search index are in one encrypted file. An optional unlock password locks Rustle when you are away.
- 🎣 **Scam warning**: a red banner on mail that looks like phishing, with the reasons. Checked on your PC, nothing is sent anywhere.
- 🔗 **Safe links**: hover a link to see where it goes. A link that hides where it really goes asks first.
- 🦠 **Virus check**: attachments are checked by Windows Security before they open. PDFs are drawn by a locked-down helper.
- 🛡️ **Pictures from the web** only load when you allow it.

### Windows
- 🪟 **Tray and start-up**: optionally keep Rustle running in the tray when you close the window, and start it with Windows.
- 🔢 **Unread count** on the taskbar button.
- ⌨️ **Keyboard first**: J/K to move, R reply, E archive, C new mail. Press ? for the mail keys.
- 🔤 **Easy to read**: dark or light, text size, line spacing and dyslexia-friendly fonts.
- 🔄 **Updates**: Rustle tells you when a new version is out. Updates are signed.
- 🧰 **Support bundle**: Settings > Help makes one zip with the logs, with your private details taken out.

## Status

- **Early alpha**, but usable every day.
- **Windows only.**
- **Coming later**: spam filtering.

## Try it

**Download**: get `rustle.exe` from the [latest release](https://github.com/J3vb/Rustle/releases/latest) and run it. There is no installer: put it in a folder of your own, for example `C:\Users\you\Apps\Rustle`. The exe is not code-signed yet, so Windows SmartScreen may warn the first time: click **More info**, then **Run anyway**.

Gmail and Outlook need sign-in ids that you register yourself (see [Gmail and Outlook sign-in](docs/oauth-setup.md)). Gmail can also use an app password, and other IMAP accounts work right away.

**Build it yourself**: you need Rust 1.100 or newer. With rustup, the first `cargo` command gets the right version for you.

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
