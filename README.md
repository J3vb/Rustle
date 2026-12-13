<p align="center"><img src="assets/icons/rustle-icon-256.png" alt="Rustle icon" width="128"></p>

# Rustle

[![CI](https://github.com/J3vb/Rustle/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/J3vb/Rustle/actions/workflows/ci.yml)
[![Status: early alpha](https://img.shields.io/badge/status-early%20alpha-orange)](#rustle)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows-0078D6)](#try-it)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-B7410E?logo=rust)](rust-toolchain.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/J3vb/Rustle)](https://github.com/J3vb/Rustle/commits/main)

A fast desktop email client for Windows, written in Rust with [GPUI](https://www.gpui.rs/) (the UI framework behind the Zed editor).

Status: early but usable. Add Gmail, Outlook or any IMAP/SMTP account in the app. Read your mail with pictures and attachments, write, reply and forward, mark read or flagged, move, delete and search. See your Gmail, Outlook and CalDAV calendars by month or by week, and add, change or delete events. While you type a recipient, Rustle suggests addresses from your Gmail, Outlook or CardDAV contacts and from mail you sent and received. The Contacts screen lists those people. Spam filtering comes later.

## Try it

Needs Rust 1.100 or newer. The repo pins it in `rust-toolchain.toml`, so with rustup installed, the first `cargo` command downloads the right version by itself. If you see "rustc 1.9x is not supported", run `rustup update`.

```powershell
# UI with a fake mailbox, no account needed
cargo run -p rustle-app -- --demo

# Your real mail: click "+ Add account" in the sidebar
cargo run -p rustle-app
```

Adding an account: pick Gmail, Outlook or IMAP / SMTP and type your address. For IMAP / SMTP accounts, known providers are filled in for you; for others, type your provider's server names. Rustle checks the login before saving anything. Passwords go to Windows Credential Manager, never to disk or logs. Click an account's name in the sidebar to sign in again or remove it.

Gmail and Outlook use your browser to sign in. Released builds come with Rustle's own sign-in ids, so there is nothing to set up. Gmail can also use an app password instead (pick **Use an app password** on the Gmail tab). If you build Rustle yourself, or want to use your own ids, see [docs/oauth-setup.md](docs/oauth-setup.md).

When a sign-in fails, the dialog says in plain words what is wrong and what to change where; the provider's own error text is behind **Details**. If the browser itself shows an error page, open **The browser shows an error?** in the dialog and look it up, then press **Open the browser again**.

There is also a command-line tool, `rustle-cli`, for scripting and debugging (`cargo run -p rustle-cli -- --help`).

In the window: click folders and messages, drag the thin lines between panes to resize them (sizes are remembered), and use the keyboard:

| Key | Does |
|---|---|
| ↑ / ↓ (or k / j) | previous / next message |
| Home / End | first / last message |
| Ctrl+click, Shift+click | select several messages: Ctrl adds or removes one, Shift selects a range |
| Shift+↑ / Shift+↓ | grow or shrink the selection |
| → / ← | open / close the selected conversation (same as the small arrow in front of its row) |
| Ctrl+A | select every message in the list |
| Alt+↑ / Alt+↓ | previous / next folder |
| F5 | sync now |
| Ctrl+N | new message |
| Ctrl+R / Ctrl+Shift+R | reply / reply all |
| Ctrl+F | forward (attachments go along) |
| Ctrl+Enter | send (while writing) |
| Ctrl+B / Ctrl+I / Ctrl+U | bold / italic / underline (while writing): for the marked text, or for what you type next |
| Ctrl+Shift+L | bullet list on the marked lines, or off again (while writing) |
| Esc | close the message you are writing. What you typed is kept as a draft. |
| U | mark read / unread (all selected messages) |
| Shift+U | mark every message in the folder as read (also the **Mark all read** button above the list) |
| F | flag / unflag (all selected messages) |
| Ctrl+C | copy text from the open message: drag with the mouse to mark text first (double-click marks a word, triple-click a line, Shift+click extends). With nothing marked it copies the whole message. |
| Delete (or Ctrl+D) | move the selected messages to Trash; inside Trash it deletes for good (asks first) |
| A | archive the selected messages: they go to the account's Archive folder (Gmail: All Mail). Also the **Archive** button. |
| M | move the selected messages to another folder (Esc closes the list). You can also drag them onto a folder. |
| Ctrl+E (or /) | search all mail. Every word must match the start of a word; `from:`, `to:` and `subject:` narrow a word to that field. Results come a moment after you stop typing. Enter or ↓ goes to the results at once, Esc clears. |
| Ctrl+1 / Ctrl+2 / Ctrl+3 | the Mail, Calendar and Contacts screen |
| Ctrl+, | settings |
| Ctrl+` | show or hide the activity log |
| Ctrl+Q | quit |

In Trash and Junk, the **Empty** button above the list deletes everything in the folder for good. It asks first.

Conversations: a mail and its replies are one row in the list. The row shows the newest mail and a number: how many mails it stands for. The arrow in front (or →) opens the conversation so every mail has its own row; ← closes it. Delete, Move, Archive, Flag and Mark read on a closed conversation act on all its mail in that folder; Reply answers the newest. A reply with a new subject starts a new conversation. Search results are never grouped. Prefer one row per mail? Settings, **Message list**.

Writing with bold and lists: the **B**, **I**, **U** and **• List** buttons sit above the text you write. Mark text and press one, or press it first and type. In a list, Enter starts the next bullet (a line like `1. ` counts on); Enter on an empty bullet ends the list. A mail with bold, italic, underline or a list goes out with two versions inside, plain text and HTML, so every mail program can show it. In the HTML version web addresses become links and quoted lines (`>`) get a line in front. A mail without any of this is sent as plain text, as before.

Outbox: when you press Send the message goes into the Outbox and the screen is free again at once. Rustle sends it in the background. If the mail server cannot be reached (no internet, server down) the message stays in the Outbox and Rustle tries again by itself: after 30 seconds, then 1, 2 and 5 minutes, then every 15 minutes, and right away when a sync works again. This also goes on after you close and open Rustle. The **Outbox** button at the top only shows when something waits; it lists each message with the reason, and **Send now**, **Change** (opens it as a draft again) and **Delete**. A message the server refuses for good (for example an address that does not exist) is not tried again: change or delete it. A message that waits for a new sign-in is sent as soon as you have signed in. If you close Rustle while a message is going out, it gets up to 10 seconds to finish.

Calendar: **Month** and **Week** at the top (or the keys M and W) switch the view; Rustle remembers your choice. The week view shows Monday to Sunday with the hours down the side, opens on 07:00, and puts all-day events in a row above the hours. Events at the same time stand side by side. A red line marks now. Click a day's name to see its events on the right, click an event to open it, double-click an empty hour to make a new event there. ← → move a day, PageUp / PageDown go back or on (a month in the month view, a week in the week view), T goes to today, N makes a new event.

Reminders: an event that has a reminder (set in Google Calendar, Outlook, your phone or any CalDAV program) shows a Windows notification and a line at the top of the Rustle window, at the moment the event asks for, for example 15 minutes before. **Snooze 10 min** hides it for ten minutes, **Dismiss** takes it away for good, **Show in calendar** opens that day. A click on the notification opens the day too; its buttons snooze or dismiss without opening Rustle. A reminder you did not dismiss leaves by itself when the event is over. Rustle must be running to remind you. Settings has a switch to turn reminders off. When you make or change an event, the **Reminder** row sets it: none, at the start, 5, 15 or 30 minutes, 1 hour or 1 day before. A new event starts with none.

Invitations: a mail with a meeting invitation shows a card above the text: who invites you, to what, when (in your own time zone) and where. **Accept**, **Maybe** and **Decline** send your answer to the organizer by mail, in the form calendar programs understand, so it shows up in their Outlook, Google Calendar or other calendar. The card remembers your answer (a check mark on the button); press another button to change it. If the organizer changes the meeting, the card asks again. A cancellation and somebody's answer to your own invitation get a card too, without buttons. When the meeting is in one of your calendars, the card has a link to that day. Rustle does not put the meeting in your calendar itself and does not change your answer there: Gmail, Outlook and most other servers add an invitation to your calendar on their own.

Contacts: the **Contacts** tab at the top (Ctrl+3) lists the people in your Gmail, Outlook and CardDAV address books. **From mail** lists people you only know from mail, the ones you mail with most first; **Everybody** shows both. Just type to search by name or address; ↑ ↓ move through the list and Enter writes a mail to the selected person. On the right, every address has **Write mail**, **Show mail** (the mail that went back and forth with that address) and **Copy address**. The screen only shows: names and addresses are changed in the address book itself (Google, Outlook or your CardDAV server), and Rustle picks up the change at the next sync.

Right-click: a message (or a selection of several) gives a menu with reply, forward, mark read, flag, archive, spam, move and delete. A folder gives **Mark all read**, **New folder inside…**, **Rename…** and **Delete…**. An account name gives **New folder…** and **Sync now**. Esc or a click next to the menu closes it.

Folders: new folders are made on the mail server, so your other mail programs and your phone see them too. Renaming keeps the mail and the folders inside it. Deleting a folder asks first; the mail in it goes to Trash (or is deleted for good when the account has no Trash). Inbox, Sent, Drafts, Trash, Junk and Archive belong to the mail account and cannot be renamed or deleted here. A folder that still has folders inside it cannot be deleted.

Spam: the **Spam** button moves the selected messages to the Junk folder. Inside Junk the button reads **Not spam** and moves them back to the Inbox. The Archive and Spam buttons only show when the account has such a folder.

Attachments: a 📎 in the list marks mail with a file attached. Click a file in the open message to save it to Downloads and open it; **Save as…** next to the name lets you pick the place and the name, and does not open it.

Pictures from the web: a sender can see that you opened a message when it loads pictures from the web, so Rustle waits. **Show pictures** loads them for that message; **Always show from …** also does it for all later mail from that sender. Pictures sent inside the mail always show. You can change this under Settings. Mail in Junk always asks first.

Writing: click **Bcc** next to the Cc line to add people the other recipients do not see. Your own copy in Sent keeps the Bcc list.

Drafts: a message you are writing is saved by itself a moment after you stop typing, and when you close it with Esc or **Close**. The **Drafts** button at the top (it shows only when there are drafts) lists them; click one to go on writing. Sending removes the draft, **Discard** throws it away (it asks first). Drafts are kept on this computer only, not in the Drafts folder on the mail server.

Signature: click an account name in the sidebar, type the text under **Signature** and press **Save signature**. It is put under every new message, reply and forward from that account (above the quoted mail). Picking another sender while writing swaps in that account's signature.

Big folders: the first sync brings in the newest 2000 messages of each folder. The list shows 500 at a time and loads more as you scroll. At the very end, the last row says how many older messages are still on the server; click it to load the next 2000.

New mail: Rustle keeps a connection open on each Inbox, so new mail shows up within seconds (on servers that support IMAP IDLE; most do). Windows shows a notification with the sender and subject; click it to open the mail. The window title shows how many unread messages your inboxes hold, like `(3) Rustle`. All folders are still checked every 5 minutes, and F5 checks right away.

Settings (the **Settings** button at the top, or Ctrl+,): every choice applies right away and is remembered.

- **Text size**: Small, Normal, Large or Extra large, for everything in the window. Rows and buttons grow with the text.
- **Line spacing**: more room between the lines of a message you read or write.
- **Font**: the standard font, or one that is made to be easy to read. OpenDyslexic and Atkinson Hyperlegible come with Rustle; Verdana, Tahoma, Calibri, Comic Sans and Lexend are offered when your computer has them.
- **Check all folders**: every 1, 5, 15 or 30 minutes, or only when you press F5.
- **New mail**: show a notification or not.
- **Message list**: one row per conversation (the standard) or one row per mail.
- **Pictures from the web**: ask first (the standard) or always show. **Forget trusted senders** empties the list of senders you chose "Always show" for.

## Updates

Release builds check GitHub Releases once a day. When a newer version is out, the status bar offers it; it downloads only when you click, is checked against its SHA-256, and installs on restart. How to publish a version: [docs/releasing.md](docs/releasing.md).

## Seeing what happens inside

- The app's **Activity** panel (toggle with Ctrl+` or the Activity button) shows live log lines. The status bar shows sync state and the last check time.
- Full logs, one JSON object per line: `%LOCALAPPDATA%\Rustle\data\logs\` (`rustle-cli paths` prints the exact folder).
- More detail: set `RUSTLE_LOG=debug`, or `RUSTLE_LOG=info,rustle_protocol=trace` for one area.
- `RUSTLE_FULL_SYNC=1` makes every sync compare every folder with the server again. Normally a folder the server reports as unchanged is skipped.
- `RUSTLE_NO_WATCH=1` turns off the open connection per Inbox. New mail then comes with the sync every 5 minutes.
- `RUSTLE_DRAW_ALL_LINES=1` draws every line of a long mail again, instead of only the lines near the screen. Try it if a long mail shows empty space or jumps while scrolling.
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

## Contributing

Bug reports and ideas are welcome: use the [issue templates](https://github.com/J3vb/Rustle/issues/new/choose). See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, and [SECURITY.md](SECURITY.md) for security problems.

## License

MIT
