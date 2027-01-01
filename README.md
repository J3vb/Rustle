<p align="center"><img src="assets/icons/rustle-icon-256.png" alt="Rustle icon" width="128"></p>

# Rustle

[![CI](https://github.com/J3vb/Rustle/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/J3vb/Rustle/actions/workflows/ci.yml)
[![Status: alpha](https://img.shields.io/badge/status-alpha-orange)](#status)
[![Platform: Windows and Android](https://img.shields.io/badge/platform-Windows%20%7C%20Android-0078D6)](#platforms)
[![Latest release](https://img.shields.io/github/v/release/J3vb/Rustle)](https://github.com/J3vb/Rustle/releases/latest)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-B7410E?logo=rust)](rust-toolchain.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/J3vb/Rustle)](https://github.com/J3vb/Rustle/commits/main)


A fast email client for Windows, with a companion app for Android. Built in Rust: the Windows app uses [GPUI](https://www.gpui.rs/), the UI toolkit behind the Zed editor, and the Android app uses Jetpack Compose on the same Rust mail core.

## Platforms

| | Windows | Android (10 or newer, 64-bit ARM) |
|---|---|---|
| Mail | ✅ | ✅ |
| Calendar, tasks and contacts | ✅ | No |
| Notifications for new mail | ✅ | ✅ Also when Rustle is closed, about every 15 minutes |
| Updates | Rustle tells you | Rustle tells you and can install it |

## On Windows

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
- 🦠 **Virus check**: attachments are checked by Windows Security before they open. PDFs are drawn by a separate helper, locked down on Windows.
- 🛡️ **Pictures from the web** only load when you allow it.

### Windows
- 🪟 **Tray and start-up**: optionally keep Rustle running in the tray when you close the window, and start it with Windows.
- 🔢 **Unread count** on the taskbar button.
- ⌨️ **Keyboard first**: J/K to move, R reply, E archive, C new mail. Press ? for the mail keys.
- 🔤 **Easy to read**: dark or light, text size, line spacing and dyslexia-friendly fonts.
- 🔄 **Updates**: Rustle tells you when a new version is out. Updates are signed.
- 🧰 **Support bundle**: Settings > Help makes one zip with the logs, with your private details taken out.

## On your phone

- 📲 **Set up with a QR code**: your accounts, signatures and passwords come over from your PC on your own Wi-Fi. You can also add an account on the phone itself.
- 📬 **Mail**: All inboxes, folders, search, original or clean look.
- ✍️ **Writing**: new mail, reply and forward, with files.
- 🗂️ **Sorting out**: archive, junk, delete, move, flag, colour tags and snooze.
- 📎 **Attachments**: open, save or share them.
- 🔒 **Private**: mail is encrypted on the phone, with an optional fingerprint lock.

Gmail and Outlook come along with the QR code. Signing in to them on the phone itself, and bold, lists and links while writing, arrive in the first release after 0.5.0.

## Status

**Alpha**, but usable every day.

## Try it

**Windows**: get `rustle.exe` from the [latest release](https://github.com/J3vb/Rustle/releases/latest) and run it. There is no installer: put it in a folder of your own, for example `C:\Users\you\Apps\Rustle`. The exe is not code-signed yet, so Windows SmartScreen may warn the first time: click **More info**, then **Run anyway**.

**Android**: get `rustle.apk` from the same release page and open it on your phone. Android asks you to allow installing apps from your browser. Then pick **From Rustle on your computer** and scan the code from **Settings > Accounts and folders > Set up your phone** on your PC.

Gmail and Outlook need sign-in ids that you register yourself (see [Gmail and Outlook sign-in](docs/oauth-setup.md)). Gmail can also use an app password, and other IMAP accounts work right away.

**Linux** (early version, from the first release after 0.7.0): get `rustle-linux-x86_64.tar.gz` from the latest release, unpack it and run `./install.sh`. It keeps passwords in GNOME Keyring or KWallet and needs a graphics driver with Vulkan. It does not yet update itself, show HTML mail in its original look, sit in the tray, read aloud, check spelling or check attachments for viruses. The PDF preview runs in its own process with a memory limit, but is not locked down: it has the same rights as you. Lock when away counts keys and mouse in Rustle only, and locks with the screen where the desktop tells the system about it (GNOME, KDE).

**Build it yourself** (Windows app; for Android see [Developing](docs/development.md#android-app)): you need Rust 1.100 or newer. With rustup, the first `cargo` command gets the right version for you.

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
