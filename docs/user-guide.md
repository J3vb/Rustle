# Rustle user guide

How to use Rustle, screen by screen. For the short overview, see the [README](../README.md).

## Adding an account

Pick Gmail, Outlook or IMAP / SMTP and type your address. For IMAP / SMTP accounts, known providers are filled in for you; for others, type your provider's server names. Rustle checks the login before saving anything. Passwords go to Windows Credential Manager, never to disk or logs. To sign in again or remove an account, click the small wheel behind its name in the folder list (or right-click the name and pick **Account and signature…**). When an account needs a new sign-in, a red **sign in** stands behind its name: click that. Removing an account also removes its drafts and unsent mail. If you are writing a message from it at that moment, Rustle asks **Remove this account?** first: **Keep account** (also Enter or Esc) leaves everything, **Remove anyway** also throws that message away. A message you have typed nothing in just closes.

Gmail and Outlook use your browser to sign in. Rustle comes without sign-in ids of its own: register it with Google and Microsoft yourself as [oauth-setup.md](oauth-setup.md) says, then put the ids in **Settings > Accounts and folders > Gmail and Outlook sign-in**. Gmail can also use an app password instead, with no registration (pick **Use an app password** on the Gmail tab).

When a sign-in fails, the dialog says in plain words what is wrong and what to change where; the provider's own error text is behind **Details**. If the browser itself shows an error page, open **The browser shows an error?** in the dialog and look it up, then press **Open the browser again**.

## Set up your phone

Rustle on an Android phone can take your accounts over from this PC, so you do not type them again. Get `rustle.apk` from the same release page as Rustle for Windows and install it on the phone. Put the phone and the PC on the same Wi-Fi.

1. On the PC: **Settings > Accounts and folders > Set up your phone > Show the QR code…**. If you use an unlock password, Rustle asks for it first. Pick what goes along.
2. On the phone: in Rustle, choose **From Rustle on your computer** and point the camera at the QR code.
3. Both show 6 digits. When they are the same, press **Confirm** on the PC.

Accounts, names, send-as addresses, signatures, colours, passwords and sign-ins go to the phone. Mail, folders and rules do not: the phone fetches your mail from the server itself. Nothing goes over the internet. A QR code works for 2 minutes.

You can also sign in to Gmail or Outlook on the phone itself: **Add account > Gmail** or **Outlook**. This needs your own sign-in ids once (see [oauth-setup.md](oauth-setup.md)). They come along with the QR code, or you type them there. Gmail also takes an app password instead. The browser of the phone opens for the sign-in; come back to Rustle when you are done.

Writing on the phone: the **Aa** button next to the paperclip shows a row with bold, italic, underline, list and link. If your mail speaks of an attachment and nothing is attached, Rustle asks before it sends.

If something goes wrong on the phone, open **Settings > Help** there. **Logs for a problem** makes one file with what Rustle did the last 3 days; **Share…** sends it with an app you pick, **Save to phone** keeps it. Mail and passwords are never in it, and addresses are blanked.

To change an account on the phone, open **Settings > Accounts** there and tap it: your name, its colour, a new password, its servers, or **Remove account**. That only changes the phone. Removing takes the mail off the phone; it stays on the server, but drafts that are only on the phone and mail that was not sent yet are lost.

## Keyboard

In the window: click folders and messages, drag the thin lines between panes to resize them (sizes are remembered), and use the keyboard:

| Key | Does |
|---|---|
| ↑ / ↓ (or k / j) | previous / next message |
| N | next unread message (from the top again after the last one) |
| ? (or F1) | show the keys for the mail screen; Esc closes the list |
| Home / End | first / last message |
| Ctrl+click, Shift+click | select several messages: Ctrl adds or removes one, Shift selects a range |
| Shift+↑ / Shift+↓ | grow or shrink the selection |
| → / ← | open / close the selected conversation (same as the small arrow in front of its row) |
| Ctrl+A | select every message in the list |
| Alt+↑ / Alt+↓ | previous / next folder |
| F5 | sync now |
| Ctrl+N | new message |
| Ctrl+R or R / Ctrl+Shift+R | reply / reply all |
| C | new message (same as Ctrl+N) |
| Ctrl+Z | undo the last delete (for five seconds) |
| Ctrl+F | forward (attachments go along) |
| Ctrl+U | view the source of the open mail (while reading) |
| Ctrl+O | open an .eml mail file |
| Ctrl+Enter | send (while writing) |
| Ctrl+B / Ctrl+I / Ctrl+U | bold / italic / underline (while writing): for the marked text, or for what you type next |
| Ctrl+Shift+L | bullet list on the marked lines, or off again (while writing) |
| Ctrl+Z / Ctrl+Y | undo / redo in any text field. Typing goes back a word at a time; bold and lists go back too. Ctrl+Shift+Z also redoes |
| Ctrl+← / Ctrl+→ | jump a word back / forward in any text field; with Shift it selects |
| Ctrl+Backspace / Ctrl+Delete | delete the word before / after the cursor |
| Shift+Home / Shift+End | select to the start / end of the line. Ctrl+Home / Ctrl+End go to the start / end of the whole text (with Shift: select) |
| Double-click / triple-click | select a word / a whole line in a text field |
| Esc | close the message you are writing. What you typed is kept as a draft. |
| U | mark read / unread (all selected messages) |
| Shift+U | mark every message in the folder as read (also the **Mark all read** button above the list) |
| 1 … 9 | put a colour tag on the selected messages, or take it off again (see Colour tags) |
| F | flag / unflag (all selected messages) |
| Ctrl+C | copy text from the open message: drag with the mouse to mark text first (double-click marks a word, triple-click a line, Shift+click extends). With nothing marked it copies the whole message. |
| Ctrl and + / - (or Ctrl + mouse wheel over the text) | make the open mail bigger or smaller. It stays for the next mail until you close Rustle. Ctrl+0 sets it back. |
| Delete (or Ctrl+D) | move the selected messages to Trash; inside Trash it deletes for good, after a question on screen (Enter = delete, Esc = cancel) |
| A or E | archive the selected messages: they go to the account's Archive folder (Gmail: All Mail). Also the **Archive** button. |
| M | move the selected messages to another folder (Esc closes the list). You can also drag them onto a folder. |
| B | snooze the selected messages: they come back later (see Snooze). Also the **Snooze** button. |
| Ctrl+E (or /) | search all mail. Every word must match the start of a word; `from:`, `to:` and `subject:` narrow a word to that field. Filters: `has:attachment`, `is:unread`, `is:read`, `is:flagged` (or `is:starred`), `tag:work` (a colour tag), `in:Jobs` (mail in a folder of that name), `after:2026-12-01` and `before:2026-12-31` (also `1-12-2026`, or counted back: `after:today`, `after:yesterday`, `after:7d` for the last 7 days). A filter works on its own too: `has:attachment is:unread`. Results come a moment after you stop typing. Enter or ↓ goes to the results at once. Esc clears, and so does the × at the right end of the box, which keeps you in the box. |
| Ctrl+1 / Ctrl+2 / Ctrl+3 | the Mail, Calendar and Contacts screen |
| Ctrl+, | settings |
| Ctrl+` | show or hide the activity log |
| Ctrl+Q | quit |

## Colour tags

Keys 1 to 9 put a colour tag on the selected mail; the same key takes it off again. A mail can have several tags; each shows as a small dot in the list. The tags are 1 Urgent (red), 2 Work (orange), 3 Personal (yellow), 4 ToDo (green), 5 Later (blue), 6 Waiting (purple), 7 Family (pink), 8 Money (teal), 9 Travel (brown).

Tags are kept on the mail server when it can keep them, so they are then the same on every PC. On Gmail a tag is a label with the same name: tag a mail "Work" here and Gmail on the web shows the label "Work" (and the other way round). Other mail programs that use keywords (like Thunderbird with its own tag names) see them as keywords.

Some mail servers cannot keep tags. Outlook, Hotmail and Microsoft 365 are like that. There the tags are kept **on this PC only**: your other PCs and webmail do not show them, and removing the account from Rustle removes them. A tag stays with its mail when the mail is moved to another folder. Search (`tag:work`) works the same.

## Quick filter and sort

The bar above the mail list narrows the open folder, or **All inboxes**. **Unread**, **Flagged**, **Attachment** and **Contacts** (mail from people in your address book) can be combined. Type words in the box (Ctrl+Shift+K jumps there) to keep mail whose subject or sender has all of them. The filter stays when you open another folder; **Clear** takes it away. **Sort** puts the list in order of Date, From, Subject or Size; click the same one again to turn the order around. Rustle remembers the order. Conversations are grouped only in the normal view (newest first, no filter).

As soon as you type in the quick filter, actions such as **Delete** and **Move** apply only to the selected rows you can see. Messages hidden inside a conversation stay in place, even while the list is refreshing.

If a message disappears from **Unread** while you're reading it, its text stays open. You can still listen to it and follow its links. Open it in its own window to archive or delete it. With no row selected, the list shortcuts leave your mail alone.

## The search panel

Click in the search box (or press Ctrl+E) and a panel opens under it while the box is empty. **Look in** picks where to search: **All accounts**, **This account** (the account of the open folder) or **This folder** (over All inboxes: every Inbox). The choice stays until you change it. **Add a filter** puts filter words in the box for you: **From…**, **To…** and **Subject…** wait for you to type the name or word, **Has file**, **Unread** and **Flagged** search right away, **Date** and **Tag** open a row to pick from. **Recent** lists the last 8 searches you used (by Enter, ↓, or opening a result): click one to run it again, × forgets it, **Clear** forgets all. Recent searches are kept in the encrypted store on this PC. Esc or a click elsewhere closes the panel; once you type, the results show instead. In a narrow window, such as half a screen, the search box gets narrower and the buttons move closer together, so that they all stay in sight. When even that is not enough for the words (a high Windows scale, large text, or many buttons at once), the top row shows icons only: Mail, Calendar, Contacts, Snoozed, Drafts and Outbox (each still with its count), New mail, Sync, Settings and Activity. Hold the mouse over one to see its word. Widen the window and the words come back.

While you type, a list under the box suggests what the word could be: people from your address book and your mail (pick one for `from:` and the address; after `to:` it gives `to:`), folders whose name has the word (`in:Jobs`, a space in a name is written `_`), and the word in the subject only. ↓ and ↑ pick one, Enter or a click puts it in the box in place of the word; Enter with nothing picked searches as you typed. ↓ past the last one goes to the results.

Above the results a bar says where the search looked, with a link to look in all accounts or only the open folder instead. **Save search** sits there too. **Narrow down** has **Unread**, **Flagged** and **Has file**: a click adds those words to the search, another click takes them out. **Sort** puts the results newest first (**Date**) or best match first (**Best match**: the words in the subject count most).

## Saved searches

Type a search you use often (for example `from:bank has:attachment`), then click **Save search** in the bar above the results. It shows under **Saved searches** in the folder list; one click runs it again. The × removes it. Saved searches are kept in the encrypted store on this PC.

## The buttons above a mail

Above an open mail sits one row of buttons, each with an icon, in groups: **Save to file**, answer (**Reply**, **Reply all**, **Forward**), mark (**Mark read**, **Flag**, **Copy text**) and file (**Archive**, **Spam**, **Move to…**, **Delete**). The row always stays on one line. When the reading pane gets narrow the words go and the icons stay, first in the mark group, then in the file group, then in the answer group. In a very narrow pane only Save to file, Reply, Reply all, Forward and Delete stay, and **⋯** (More) opens a menu with all the rest. Hold the mouse over a button to see its name and its key. The flag is orange on a flagged mail. With several mails selected the row has the buttons that work on all of them.

## Replying and forwarding

In the write window the old mail shows as plain text. What is sent keeps its own look: bold, colours, tables and pictures, under what you wrote. Leave the quoted part as it is for that. If you change anything in it (cut lines, answer between them), the mail goes out as plain text, exactly as you see it. The copy in your server's Drafts folder is plain text too.

## Rustle as your mail program

On Windows, Rustle adds itself to the list of mail programs when it starts. To pick it: Windows **Settings > Apps > Default apps > Rustle**, then choose Rustle for **MAILTO** and **.eml**. After that, clicking an email address on a website starts a new message in Rustle, and double-clicking an .eml file opens it. If Rustle is locked, this happens once you unlock it.

## Mail rules

Rules sort new mail in the Inbox by themselves. Right-click a mail and pick **Make a rule…** (the sender is filled in), or right-click an account and pick **Mail rules…**. A rule says: if the sender, the receiver or the subject has some text, then mark it read, flag it, move it to Trash or move it to a folder. Upper and lower case do not matter. Rules run top to bottom after each sync; a rule that moves a mail is the last one for that mail. When a move cannot be done right now (the connection broke off, or the server said no), the mail stays in the Inbox and no later rule touches it. Rustle tries the rule again at its next looks at the Inbox, three times in all. If it still does not work, you get the normal new-mail notice for that mail, and a **Rule did not run** card says which folder the rule could not move it to. The same card shows when a rule's folder cannot take mail at all, or when a rule cannot mark or flag a mail. It comes once per problem each time Rustle runs, and the line stays in the problem list (⚠ in the status bar). Mail a rule moves away or marks read gives no new-mail notice. **Run on Inbox now** runs the rules on what is already in the Inbox. **Turn off** keeps a rule without using it. A rule that moves to a folder goes away when that folder is deleted.

If Rustle is recovering a folder after an interrupted deletion, rules targeting that folder wait until the destination is known again. A mail a rule moved, that you move back to the Inbox (also on your phone or in webmail), is left there: **Run on Inbox now** still moves it. When a server cannot tell a message moved back to the Inbox apart from a new delivery, Rustle skips automatic rules for both copies. You may see a notification for each. You can still run the rules manually.

## Empty Trash and Junk

In Trash and Junk, the **Empty** button above the list deletes everything in the folder for good. It asks first.

## Conversations

A mail and its replies are one row in the list. The row shows the newest mail and a number: how many mails it stands for. The arrow in front (or →) opens the conversation so every mail has its own row; ← closes it. Delete, Move, Archive, Flag and Mark read on a closed conversation act on all its mail in that folder; Reply answers the newest. Your own answers from Sent show inside the conversation too, marked with the folder they live in; they don't move the conversation up, and acting on the whole conversation leaves them in Sent. A reply with a new subject starts a new conversation. Search results are never grouped. Prefer one row per mail? Settings, **Message list**.

## A mail in its own window

Double-click a mail in the list, or right-click it and pick **Open in its own window**. The mail opens in a window of its own, so you can keep it next to the list, or open a few mails side by side. The window has the same buttons and keys as the reading pane: Reply, Forward, Delete, Archive, Move, Flag. A reply is written in that window.

Esc closes the window. It also closes by itself when its mail is deleted or moved, here or in the main window. Double-click the same mail again and its window comes to the front. On a closed conversation the double-click opens the newest mail. All these windows close together with the main window; a reply you were writing is kept as a draft.

## Writing in its own window

**Own window** at the top of the message you are writing moves it to a window of its own. The main window is free again, so you can read other mail while you write. You can have several of these windows at once. Send, Esc and Discard work there as usual. Closing the window with the X, or closing Rustle, keeps what you wrote as a draft. **Send** is at the top left of a message, so it stays in sight however narrow the window is.

## Writing with bold and lists

The **B**, **I**, **U** and **• List** buttons sit above the text you write. Mark text and press one, or press it first and type. In a list, Enter starts the next bullet (a line like `1. ` counts on); Enter on an empty bullet ends the list. A mail with bold, italic, underline or a list goes out with two versions inside, plain text and HTML, so every mail program can show it. In the HTML version web addresses become links and quoted lines (`>`) get a line in front. A mail without any of this is sent as plain text, as before.

## Outbox

When you press Send the message goes into the Outbox and the screen is free again at once. Rustle sends it in the background. If the mail server cannot be reached (no internet, server down) the message stays in the Outbox and Rustle tries again by itself: after 30 seconds, then 1, 2 and 5 minutes, then every 15 minutes, and right away when a sync works again. This also goes on after you close and open Rustle. The **Outbox** button at the top only shows when something waits; it lists each message with the reason, and **Send now**, **Change** (opens it as a draft again) and **Delete**. A message the server refuses for good (for example an address that does not exist) is not tried again: change or delete it. A message that waits for a new sign-in is sent as soon as you have signed in. If you close Rustle while a message is going out, it gets up to 10 seconds to finish. Mail still waiting behind it is not started then: it goes out the next time Rustle runs.

**Mail that was not sent** and will not go by itself (refused, needs a new sign-in, or stopped by an update) turns the **Outbox** button red, and a card bottom right says so, with **Open Outbox** and **Later**. If you are writing a message, that goes on in its own window.

**Closing with mail not sent yet** (being sent right now, waiting behind another, Send later, the Undo time, or waiting for its next try): Rustle lists it and asks **Keep Rustle open** or **Close anyway**. The restart for an update asks the same. After **Close anyway** it goes out when Rustle runs again; a message that was being sent gets up to 10 seconds to finish. When everything has gone out while the question is open, the question goes away and Rustle stays open. Closing to the tray does not ask, because Rustle keeps running. When Rustle locks itself, the unlock screen says how many messages wait or were still being sent.

Rustle retries a timeout during sign-in. If the connection breaks during delivery, the server may already have the message. Check **Sent** before using **Send now** to avoid a duplicate.

**Undo send**: after **Send** a bar at the bottom says *Sending in a moment…* with an **Undo** button. For 10 seconds you can take the message back; it opens again in the compose screen. Settings, **Undo send**, sets the time (5 to 30 seconds) or turns it off.

**Send later**: next to **Send**, pick *In 1 hour*, *Tomorrow 08:00* or *Monday 08:00*, or type a time (`2026-12-24 08:30`, `24/12/26 8:30`, `24/12 8:30`, or just `14:00`) and press Enter. A day without a year that has just passed is refused; one long past (`2/1` typed in December) means next year. The message waits in the Outbox, which says when it goes ("Sends Mon 21 Dec 08:00"). **Send now** sends it at once, **Change** takes it back as a draft. Rustle has to be running at that time; if it isn't, the message goes out the next time you start it.

## Calendar

**Month** and **Week** at the top (or the keys M and W) switch the view; Rustle remembers your choice. The week view shows Monday to Sunday with the hours down the side, opens on 07:00, and puts all-day events in a row above the hours. Events at the same time stand side by side. A red line marks now. Click a day's name to see its events on the right, click an event to open it, double-click an empty hour to make a new event there. ← → move a day, PageUp / PageDown go back or on (a month in the month view, a week in the week view), T goes to today, N makes a new event. A new event starts in your default calendar (Outlook says which one that is), never in one you cannot change, such as holidays or birthdays. In the month view a click on a grey day of the month before or after selects that day and shows its events; the month stays where it is until you use the arrows. Week numbers stand in front of each week in the month view and in the title of the week view (counted the European way: weeks start on Monday, week 1 holds the first Thursday of the year). Settings has a switch to hide them.

**Today's agenda**: under the folder list on the mail screen, **TODAY** lists today's events from the calendars you show (all-day ones first, finished ones dimmed, six at most and then "+N more"). A click opens that day in the calendar. Settings → Calendar → **Today's agenda** hides it.

**Web calendars** (public holidays, a club's matches): click **+ Subscribe to a web calendar…** under the calendar list and paste the link (`https://…` or `webcal://…`, usually ending in `.ics`). Rustle downloads it once to check it is a calendar, then again every six hours (after a failed download sooner: after 15 minutes, then after an hour; with an Outlook or Hotmail account the first retry can take half an hour). It is read-only: its events can be looked at but not changed, and new events never go there. Plain `http://` links are refused, because anyone on the way could change them. The **✕** next to a web calendar removes it. A web calendar is kept with a mail account; with more than one account the dialog asks which. No password is ever sent to a web calendar link. When a web calendar has failed to download for 3 days (counted from the last time it did download, and only when Rustle really tried at least five times), a card **Calendar not updated** shows in the bottom right corner. Until then you keep seeing its old events. **Open calendar** takes you to the calendar list, where the **✕** removes it; to use a new link, remove it and subscribe again. **Later** hides the card until you start Rustle again.

If a calendar server sends an appointment Rustle cannot read (a missing start time, an impossible date or repeat rule), Rustle skips that one appointment and keeps its last good copy. The rest of the calendar still updates. The same goes for one unreadable event in a web calendar and one unreadable contact in an address book. The problem list (⚠ in the status bar) says how many were skipped. That line does not turn the ⚠ red.

**Calendars on another server than your mail** (for example iCloud): open the account (the gear next to its name), type the address in **Calendar address** and press **Save calendar address**. For iCloud that is `caldav.icloud.com`, with an app-specific password from appleid.apple.com as the account password. The address must use https, because your password goes there. Rustle looks for your calendars there at once. Empty the field and save to let Rustle find the server itself again. When you move the account to the mail server of another provider, Rustle clears this address with its calendars, so your new password is not sent to the old provider: type it again if it is still right. Gmail and Outlook calendars always come from Google and Microsoft, so those accounts have no such field.

## Tasks

Under the calendars on the Calendar screen is a short task list. Type a task in the box and press Enter. **Today** or **Tomorrow** before Enter gives it a day; a task past its day says **late**. The box in front ticks it off, a second click opens it again, and ✕ removes it. Tasks stay on this PC only; they are not sent to Outlook, Google or your mail server. Rustle keeps the 20 most recent done tasks; older ones are removed when it starts.

## Reminders

An event that has a reminder (set in Google Calendar, Outlook, your phone or any CalDAV program) shows a Windows notification and a line at the top of the Rustle window, at the moment the event asks for, for example 15 minutes before. **Snooze 10 min** hides it for ten minutes, **Dismiss** takes it away for good, **Show in calendar** opens that day. A click on the notification opens the day too; its buttons snooze or dismiss without opening Rustle. A reminder you did not dismiss leaves by itself when the event is over. Rustle must be running to remind you. Settings has a switch to turn reminders off. When you make or change an event, the **Reminder** row sets it: none, at the start, 5, 15 or 30 minutes, 1 hour or 1 day before. A new event starts with none. In a window too short for the whole event, the fields scroll and **Save** and **Cancel** stay at the bottom; Tab brings the next field into view.

**Dates of an event** are typed as day/month/year (`15/12/2026`, `15-12-26`, or year first with four digits, `2026-12-15`). Without a year, a day more than 60 days past means next year. An end date without a year is read from the start date, so `30/12` to `2/1` works.

## Invitations

A mail with a meeting invitation shows a card above the text: who invites you, to what, when (in your own time zone) and where. **Accept**, **Maybe** and **Decline** send your answer to the organizer by mail, in the form calendar programs understand, so it shows up in their Outlook, Google Calendar or other calendar. The card shows the organizer's address: that is where your answer goes. When the mail came from someone else than the organizer, the card warns you, and a press on an answer first asks **Send anyway** or **Don't send** (anyone can write any organizer into an invitation). The card remembers your answer (a check mark on the button); press another button to change it. If the organizer changes the meeting, the card asks again. A cancellation and somebody's answer to your own invitation get a card too, without buttons. When the meeting is in one of your own calendars (not a web calendar), the card has a link to that day. With an account on another calendar server than Gmail or Outlook (those keep invitations themselves), your answer also goes into your own calendar: when the meeting is there already, it is marked accepted, maybe or declined; when it is not and you accept or say maybe, Rustle adds it to the first calendar of that account, without the sender's reminders. If that part fails, the status line says so.

## Contacts

The **Contacts** tab at the top (Ctrl+3) lists the people in your Gmail, Outlook and CardDAV address books. **From mail** lists people you only know from mail, the ones you mail with most first; **Everybody** shows both. A person who is in your address books more than once is shown once, with all their addresses: entries are joined when they have the same full name ("Jan Peeters" and "Peeters, Jan"), or the same address and names that fit ("Jan", "J. Peeters", no name). Two different names on one shared address stay two people. Nothing is changed or deleted in the address book itself; the card says how many entries were joined. Just type to search by name or address; ↑ ↓ move through the list and Enter writes a mail to the selected person. On the right, every address has **Write mail**, **Show mail** (the mail that went back and forth with that address) and **Copy address**. People from an account's address book are only shown here: their names and addresses are changed in the address book itself (Google, Outlook or your CardDAV server), and Rustle picks up the change at the next sync.

**+ New contact** makes a contact of your own: a name and one or more addresses, separated by commas. Enter saves, Tab goes to the other box, Esc closes. Your own contacts can be changed (**Change**) and deleted (**Delete**, then click again). They stay on this PC: they are not sent to Google, Outlook or your mail server. People from an account's address book are still changed there.

**Groups** lists your groups. Type a name in the top box and press Enter to make one; then type addresses (`Name <address>` or only the address) and press Enter after each. **Write mail to the group** starts a mail to everybody in it (Enter does the same). On a person, the group buttons put them in a group or take them out again. ✕ takes one address out of a group; **Delete group** (click twice) removes the group, not the people. Groups stay on this PC too.

After an upgrade, Rustle may ask you to check addresses saved by an older version before you can write to the group. Choose **Keep fixed address** to keep using that address, or **Follow** beside a matching local contact to use future changes to their address. Remove any outdated address with ✕. Check every member so nobody is silently left out.

To enter a name containing `@` or a semicolon, put it in quotes, as in `"Shop @ Work" <shop@example.org>`. If an address already follows a contact, typing it again keeps the link. To enter it separately, remove the group member first and add the address again.

If a contact changes to an address you typed separately in the same group, the group keeps one entry that follows the contact. Rustle asks you to check the group first if the address follows another person, still needs review or was marked **Keep fixed address**. Older versions saved some typed addresses in the same way as fixed addresses, so Rustle protects those too. To keep the address fixed, remove the contact's old entry from the group before changing the contact. To follow the contact instead, remove the fixed entry first.

Right-click: a message (or a selection of several) gives a menu with reply, forward, mark read, flag, archive, spam, move and delete. A folder gives **Mark all read**, **New folder inside…**, **Rename…** and **Delete…**. An account name gives **New folder…** and **Sync now**. Esc or a click next to the menu closes it.
## Folders

The folder list on the left starts with the orange **New mail** button. Under it every account has a line with an arrow, an envelope and its name in the account's own colour. A click on that line closes the account: its folders are hidden and the line shows the unread mail (orange) and all mail (grey) of the account, without Spam, Trash, Drafts and Sent. Click again to open it.

When two or more accounts have an Inbox, **All inboxes** sits right under New mail: it shows the Inbox of every account in one list, newest first, with the unread mail of all of them in its pill. Each row says which account it came from, in a short name (the account's name, else its mail provider such as "Gmail" or "Telenet", else the part of the address before the @) in the colour of that account in the folder list. The quick filter bar and sorting work here as in any folder. Archive, Spam and Move work on mail of one account at a time; Delete works on any mix. To load older mail that is only on the server, open that account's own Inbox. Click any folder to leave it.

To hide a folder you don't want to see, right-click it and pick **Hide folder**. Its subfolders go with it, and its mail no longer counts in the numbers of a closed account (a hidden Inbox still counts in All inboxes and the unread number). The mail itself stays where it is. "All Mail" folders (Gmail's and others that hold every mail a second time), Gmail's "Important" and Outlook's "Sync Issues" are hidden from the start. The last folder you can open can't be hidden. To see hidden folders again, right-click the account and pick **Show hidden folders**. They show dimmed, and **Show in folder list** on one of them brings it back for good.

Every folder has an icon in the colour of its kind (Inbox blue, Drafts purple, Sent green, Spam orange, Trash grey, Archive yellow, your own folders gold). Behind the name stand the unread mail in an orange pill and all mail in grey; a folder with unread mail has its name in bold. A folder with subfolders has a small arrow: click it to hide or show the subfolders. A closed folder also counts the unread mail of the folders inside it, so you do not miss anything. Alt+↑ / Alt+↓ skip what is hidden. Rustle remembers what you closed, also after a restart.

Your own order: drag a folder onto a folder next to it and it takes that place (an orange line shows where it lands). Or right-click a folder and pick **Move up** or **Move down**. Subfolders move along with their folder. A folder can only change places with the folders next to it, not go into another folder. The order is Rustle's own: nothing changes on the mail server or in other mail programs. A folder made later comes after the ones you ordered. Settings, **Folder order**, brings the standard order back.

Accounts work the same way: drag an account's name onto another account, or right-click it and pick **Move up** or **Move down**. Its folders come along and it keeps its colour. Rustle opens where you left off, or on the Inbox of the account on top when that folder is gone. An account added later comes last. Settings, **Account order**, brings back the order you added them in.

New folders are made on the mail server, so your other mail programs and your phone see them too. Renaming keeps the mail and the folders inside it. Deleting a folder asks first; the mail in it goes to Trash (or is deleted for good when the account has no Trash). Inbox, Sent, Drafts, Trash, Junk and Archive belong to the mail account and cannot be renamed or deleted here. A folder that still has folders inside it cannot be deleted.

Rustle checks that the server lets it rename a folder before moving the contents to Trash. If the connection breaks during deletion, sync the account to recover the folder. If the server refuses access to the temporary folder, Rustle keeps its local copy, continues syncing the other folders and tries again on the next sync.

## Spam

The **Spam** button moves the selected messages to the Junk folder. Inside Junk the button reads **Not spam** and moves them back to the Inbox. The Archive and Spam buttons only show when the account has such a folder.

## Attachments

A 📎 in the list marks mail with a file attached. Click a file in the open message to save it to the **Rustle** folder in Downloads and open it; **Save as…** next to the name lets you pick the place and the name, and does not open it.

For your safety a click only opens PDFs, pictures, text, calendar and contact files, Office files without macros, zip files, music and video. Anything else (programs, scripts, web pages, Office files with macros, other archives) is saved but not opened: open it yourself only when you trust it. Pictures in SVG format are not shown, and neither are pictures so big they would slow Rustle down.

A PDF shows its first pages as small pictures under the file names. Click a page to see it big over the window; **Previous** and **Next** (or ← and →) go through the pages, and Esc, **Close** or a click beside the page closes it. Hold Ctrl and scroll (or pinch on a touchpad) to zoom the big page from 50% to 300%; Ctrl and + / - / 0 work too. The wheel alone scrolls, and Shift with the wheel scrolls sideways. While a page is big, the other keys do nothing, so you cannot delete the mail under it by accident. **Open in PDF app** opens the file in your own PDF program.

Virus check: before Rustle shows a PDF or a picture, saves or opens an attachment, saves a mail as .eml or forwards a mail with its attachments, it asks Windows Security (or the virus scanner you use instead) to check the file. A flagged file gets a red border and a warning, and Rustle will not show, save, open or forward it. When no virus scanner is there to answer, the file is allowed, as in other mail programs; saving or opening it then says in the status line that it was not checked. A check that takes too long counts as a refusal. When you print, Rustle waits up to 20 seconds for pictures. It leaves out any pictures still waiting for a download or a check. PDF pages are drawn by a separate, locked-down Rustle helper that cannot read your files, use the network or change anything, so a bad PDF cannot harm your PC through the preview.

Forgot to attach? When your text says "attached", "bijlage", "pièce jointe" or similar and nothing is attached, the first **Send** stops and says so. Press **Send** again to send it anyway. Words in the quoted mail and in your signature don't count.

## Mail as a file

Press **Save to file** at the left of the buttons above a mail, or right-click the mail and pick **Save to file…**, to keep it as one `.eml` file that other mail programs open too. **View source** (Ctrl+U) preserves the downloaded text and its line endings. Large messages open in pages of up to 2 MiB. Use Previous or Next, or Ctrl+Page Up and Ctrl+Page Down. On pages marked as using byte escapes, invalid UTF-8 bytes and zero bytes appear as `\xNN` and literal backslashes are doubled. For the complete original bytes, use **Save to file**.

To read an `.eml` file, press Ctrl+O or drop the file on Rustle's window: it opens as plain text in its own window, with who sent it, when, its attachments and its text. Nothing in the file is run or loaded from the web, and it is not added to a folder. Esc closes these windows. The mail must have been opened once so Rustle has downloaded it.

## Original look and clean view

A mail that was made as a web page (most newsletters, order confirmations and invoices) is shown the way its sender made it: its layout, colours, tables and pictures, on a light card under the header. The card scrolls by itself; the subject and the buttons stay at the top.

Above the mail is a small switch: **Original** and **Clean**. **Clean** shows only the text, in your own font, text size and line spacing. The switch counts for that mail. Which of the two every mail starts in is a choice under Settings (**Mail look**).

Good to know:

- A mail that is plain text has no switch: there is only one way to show it.
- The page can do nothing by itself. Scripts are taken out, it cannot load anything from the internet, and a click on a link goes to Rustle, which opens it in your browser.
- A few rarely used parts of a web page are left out, because they can hide things from Rustle's checks: formulas written as MathML, pop-up boxes that lie on top of the page, and some very old tags.
- Pictures from the web follow the same rule as in the clean view (see below). Tracking pixels are never loaded.
- The page follows the text size of the window and the mail zoom (Ctrl and + / -). Your font and line spacing only count in the clean view.
- After a click inside the page, the arrows, Page Up / Page Down, Home and End scroll the mail, Ctrl+C copies the text you marked in it and Ctrl+A marks all of it. Delete, Esc and the other keys with Ctrl still work for Rustle. To move to another mail with the arrows, or to use single letters (like R), click anywhere outside the page first.
- While a menu or a window like Settings is open, the card is empty for that moment.
- The original look uses the web view that comes with Windows (WebView2). If it is missing, Rustle says so above the mail and shows the clean view.
- Rarely, a mail's page cannot be made safe. Rustle then shows its text and says **Shown as plain text** above it.

## Safe links

Before a web link from a mail opens, Rustle looks for the tricks of fake mail. When the link shows one site but goes to another (the text says `www.bank.be`, the link goes to `bank.be.evil.net`), hides its real site behind an `@`, goes to a bare number (an IP address) or uses letters from other alphabets that look like ours, a card asks first. It says where the link really goes. **Don't open** (or Esc) keeps it closed; **Open anyway** opens it in your browser. Ordinary links open at once. Rustle checks this from the mail alone; nothing is sent anywhere.

## Scam warning

When you open a mail, Rustle looks for the signs of a scam (phishing), the way Thunderbird does, and a little more. If it finds any, a red banner under the header says **Be careful: this mail looks like a scam** and lists every reason:

- Your mail server could not confirm the mail really comes from the sender's address (it failed the DMARC check, or SPF failed and no DKIM signature passed).
- The sender's name shows another address or site than where the mail comes from ("service@bank.example" sent from evil.example).
- The sender calls itself a well-known company (LastPass, PayPal, bpost, a bank) but the address is not that company's. A link that goes somewhere else is then listed too. Rustle knows a fixed list of companies.
- The sender's address, or a link, uses letters from other alphabets that look like ours.
- A link shows one site and goes to another, hides its real site behind an `@`, or goes to a bare number (IP address). Addresses on your own network (a router, a NAS) do not count.

**Move to Junk** moves only that mail to the account's Junk folder. **Not a scam** hides the banner for that mail until Rustle restarts. Mail in Sent and Drafts never gets the banner. Everything is checked from the mail itself on your PC; nothing is sent anywhere. Links still get their own check when you click them (see Safe links).

## Unsubscribe

Mail from a mailing list (a newsletter, a shop) shows a small bar: **Unsubscribe**. A card says what Rustle will do before it does it. When the list allows it, Rustle sends one short request to the list's site and you are done (one-click). Otherwise it sends a short "unsubscribe" mail from your account, or opens the list's own page in your browser. Mail in Junk gets no button: answering spam tells the sender your address is read; delete it or leave it in Junk instead.

## Pictures from the web

A sender can see that you opened a message when it loads pictures from the web, so Rustle waits. **Show pictures** loads them for that message; **Always show from …** also does it for all later mail from that sender, when your mail server confirms that the mail really comes from them. If it can't, Rustle keeps asking. Pictures sent inside the mail always show. You can change this under Settings. Mail in Junk always asks first.

## Bcc

Click **Bcc** next to the Cc line to add people the other recipients do not see. Your own copy in Sent keeps the Bcc list.

## Drafts

A message you are writing is saved by itself a moment after you stop typing, and when you close it with Esc or **Close**. The **Drafts** button at the top (it shows only when there are drafts) lists them; click one to go on writing. Sending removes the draft, **Discard** throws it away (it asks first).

When you close a message with Esc or **Close**, Rustle queues a copy for the **Drafts** folder on your mail server. If you are offline, it retries when the account reconnects. A forward may need to wait for the original attachments to download. If Rustle cannot read a local file in time, the draft is marked **Local only** on this computer. Check the attachment and close the draft again to retry. Once the upload succeeds, the new copy replaces the previous one in webmail and on your phone. Sending, **Discard** or deleting the draft here removes that copy too. A message still being written while Rustle is closed stays on this computer until you close it. Addresses that are not finished yet are left out of the copy on the server; your draft here keeps everything. A draft you start in webmail or on your phone shows in the Drafts folder here, but opens to read, not to go on writing.

If you change the incoming mail server while a forward is waiting to upload, reopen the draft and check its attachments. **Saved copy** means Rustle recovered the file from the copy on this computer. If you replaced a file in the editor, Rustle keeps your new selection even when the name is the same. If a file is marked **Unavailable**, remove it and attach the intended file before sending.

## Account settings

Click the small wheel behind an account's name. There you can change **Your name** (press **Save name**; it is shown in front of your address in mail you send), the signature and the send-as addresses. **Colour** has ten colours for the account's name in the folder list and in All inboxes; a click changes it right away. For an account with its own servers (not Gmail, Outlook or a known provider) the incoming and outgoing server and port are there too: change them, type your password and press **Sign in again**. Rustle only keeps the new servers when signing in there works.

If you change the incoming IMAP server or port, Rustle asks you to confirm first. The change clears cached mail and permanently removes local snoozes. Rustle downloads the mail again. Move rules remain paused until you choose their destination folders on the new server. If a folder deletion was interrupted, sync the account first so Rustle can try to recover the folder.

Pending drafts stay on this PC when you switch servers. A copy may remain on your previous server. When you reopen a forwarded draft, Rustle can recover its attachments from a complete local copy if the file names and order match. Wait for the attachment check to finish. If a file is unavailable, check the original message or the old server for a copy before removing the unavailable entry. Close the reviewed draft to queue a copy for the new server.

## Signature

Click the small wheel behind an account's name in the folder list, type the text under **Signature** and press **Save signature**. It is put under every new message, reply and forward from that account (above the quoted mail). Picking another sender while writing swaps in that account's signature.

## Send as another address

Do you also send as `info@yourshop.be` through the same account? Click the small wheel behind the account's name, type the addresses under **Send as** (one per line, like `Shop <info@yourshop.be>`) and press **Save addresses**. While writing, click **From** to switch between the account's own address and these. A reply to mail that was sent to one of them goes out from that address by itself, and a draft remembers which one you picked. The mail server must allow sending as that address (Gmail: add it under *Send mail as* in Gmail's settings first).

## Columns of the mail list

Above the mail list is a row with the names of its columns: **From**, **Subject** and **Date**. Click the small button at the left of that row (or right-click the row) to choose the columns; a check mark shows what is on. The subject is always there. **Restore default columns** at the bottom of that list brings back From, Subject and Date at their first widths.

| Column | What it shows |
| --- | --- |
| **Flag** | A small flag. Click it to flag the mail, click again to take the flag off. |
| **Attachment** | A paperclip on mail that carries files. |
| **From** | Who sent the mail. |
| **To** | Who the mail is to. Handy in the Sent folder. |
| **Correspondents** | Who the mail is with: the sender, and for mail you sent the people it is to (all of Sent and Drafts, and your own mail in Archive, Trash or a folder of yours). One column that fits every folder. |
| **Read or unread** | A dot: filled for unread mail. Click it to mark the mail read or unread. |
| **Junk** | Click the mark to move the mail to Junk. In the Junk folder it moves the mail back to the Inbox. Empty when the account has no Junk folder. |
| **Size** | How big the mail is. |
| **Date** | When it came. |

A click on the flag, the dot or the Junk mark is for that row only: it does not open the mail and your selection stays as it is. On a closed conversation it is for all its mail. The columns with a small picture for a name say what they are when the mouse rests on the picture.

Every row is one line high. A subject or a name that is too long is cut with "…"; make the list or the column wider to read more. The subject above an open mail is one line too: click it to read it whole, click again to fold it.

**Sorting.** Click the name of a column to sort the folder on it; click again to turn the order around. An arrow behind the name (↑ or ↓) shows the column and the direction; a column with a picture for a name lights up instead. The first click shows what matters first: the newest mail for Date, flagged mail for the flag, mail with files for the paperclip, unread mail for the dot, A to Z for the names and the subject, small to big for Size. Junk has nothing to sort on. Rustle remembers the order. Conversations are grouped only when the list is sorted newest first; search results come newest first unless you pick **Best match**. **All inboxes** uses the same order as the folders.

Drag the line behind **From**, **To** or **Correspondents** to make that column wider or narrower. A column stops growing where the list runs out of room; make the list wider first if you want more. When the list is too narrow for everything, the name columns shrink first; after that columns are left out one by one until there is room again: Size, Junk, the read dot, the paperclip, the flag, then To and Correspondents (one name column always stays). While the names are shrunk like that, their edges cannot be dragged. Your choice and the widths are remembered.

A closed conversation shows the size of all its mails together.

## Templates

Text you write often, ready with one click. While writing, press **Templates** at the bottom. Click a template to put its text where the cursor is. To make one: write the text in the mail, type a name next to **Save my text as template** and press it. Only what you typed is saved, not the signature or the quoted mail. The same name saves over the old template. **×** deletes a template (click twice). Templates are kept in the encrypted file on this PC. If Rustle cannot tell where an edited quote begins, copy your own text to a new message and save the template there.

## Snooze

Not now, later. Select a mail (or several) and press **Snooze** or B, then pick when it comes back: **Later today**, **Tomorrow** (8:00), **This weekend** (Saturday 8:00) or **Next week** (Monday 8:00). The mail leaves the list and comes back in its folder as unread at that time, with a notice. **Snoozed** at the top shows what is hidden and when it comes back; **Back now** ends it early. Snooze is kept on this PC only: your phone or webmail still shows the mail. A mail that is deleted or moved somewhere else is no longer snoozed.

## Big folders

The first sync brings in the newest 2000 messages of each folder. The list shows 500 at a time and loads more as you scroll. At the very end, the last row says how many older messages are still on the server; click it to load the next 2000.

## Reading without a connection

After each sync Rustle downloads the mail itself, newest first, so you can read and search it without internet. Mail over 2 MB (mostly mail with big files) and mail in Junk is downloaded when you open it. It takes at most about 1 GB per account per day, so a mail provider does not block you; the rest follows later.

## New mail

Rustle keeps a connection open on each Inbox, so new mail shows up within seconds (on servers that support IMAP IDLE; most do). Windows shows a notification with the sender and subject; click it to open the mail. With an unlock password set it only says to open Rustle, with no sender, subject or **Delete** button; change that in Settings → **Notification details**. The window title shows how many unread messages your inboxes hold, like `(3) Rustle`. All folders are still checked every 5 minutes, and F5 checks right away.

## Undo a delete

A deleted mail leaves the list at once, but Rustle waits five seconds before it tells the mail server. In that time the status bar at the bottom shows **Undo**: click it or press Ctrl+Z and the mail is back, as if nothing happened. Only the last delete can be undone; a new delete, or closing Rustle, sends the one that was waiting. A mail deleted from its own window is deleted right away.

A delete **for good** (inside Trash, or in an account without a Trash folder) first asks "Delete for good?" in the middle of the window. **Enter** or the Delete button says yes, **Esc** or Cancel says no. Pressing Delete a second time does nothing, so a hurried double press cannot remove mail.

## Problems

**Rustle cannot open your mail**: when the mail cannot be opened at start (disk full, damaged file, a newer Rustle used it), a window says why and what to do, with **Open log folder** and **Try again**. Nothing is deleted.

**More than one address** in To, Cc or Bcc: they are also listed under the field, each with a cross to remove it. The line is red when they were filled in before you typed anything: by a reply, a mail link, a contact group, or because you opened a saved draft or took a message back. Check it: a long list can hide an address in the field itself. **Reply all** fills in several by design, so there it is not red.

When something goes wrong (a server says no, a sign-in ran out, a file would not save), the status bar at the bottom says so in red. It stays there while other accounts keep syncing. Every problem is also kept in a list: click **⚠** in the status bar to see the recent ones with their time, and **Clear** to empty it.

**The activity log** (the **Activity** button or Ctrl+`) shows what Rustle is doing, newest first. **Errors**, **Warnings**, **Info** and **All** pick how much you see: each choice also shows everything worse. Type in the box beside them to keep only the lines with those words; Esc empties it. **Copy** puts every line that matches on the clipboard, oldest first, with the same names blanked as in the support bundle below.

To report a bug, open **Settings > Help** and click **Export support bundle…**. Rustle asks where to save one zip file (Downloads by default) and then shows it in its folder. It holds the log of the last 3 days, the newest Activity lines, Rustle's version, the Windows version and your Settings choices. Passwords, sign-in tokens, the key of your encrypted mail, and mail, contacts and events never go in. Mail addresses, server names, IP addresses and your Windows user name are blanked (`[address 1]`, `[server 1]`), but big providers like Gmail and Outlook keep their name. **What goes in** shows the list first, and a `README.txt` in the zip says the same.

## Back up your own data

**Settings > Accounts and folders > Back up your own data**. **Export…** writes your own contacts and groups, tasks, mail rules, templates, saved searches, signatures and send-as addresses to one file. Passwords and mail are not in it. The file is not encrypted, so keep it somewhere safe.

On the new PC: add your accounts first, wait for the first sync, then **Import…**. It only adds what is missing, so you can read the same file again. Rules and signatures belong to the account with the same address.

## Settings

Open it with the **Settings** button at the top, or Ctrl+,. Every choice applies right away and is remembered.

The settings are in six tabs down the left: **Reading**, **Mail**, **Calendar**, **Privacy and security**, **Accounts and folders**, **Help**. Click a tab to see its settings on the right. Ctrl+Tab, Ctrl+Page Down or ↓ goes to the next tab; Ctrl+Shift+Tab, Ctrl+Page Up or ↑ to the one before.

Type in **Search settings** to look through every tab at once: the settings that fit (a word from the name, the help line or the group) show together, and each tab shows how many of its settings fit. Enter opens the tab of the first one; clicking a tab opens that whole tab. Both end the search; Ctrl+Z in the search box brings it back. Esc or **Close** closes Settings.

- **Text size**: Small, Normal, Large or Extra large, for everything in the window. Rows and buttons grow with the text.
- **Colours**: Dark, Light, or Like Windows (follows the light or dark mode of Windows, also when it changes).
- **Line spacing**: more room between the lines of a message you read or write.
- **Font**: the standard font, or one that is made to be easy to read. OpenDyslexic and Atkinson Hyperlegible come with Rustle; Verdana, Tahoma, Calibri, Comic Sans and Lexend are offered when your computer has them.
- **Check all folders**: every 1, 5, 15 or 30 minutes, or only when you press F5.
- **New mail**: show a notification or not.
- **Message list**: one row per conversation (the standard) or one row per mail.
- **Mail look**: original look (the standard) or clean view, for mail that was made as a web page. Every mail also has its own switch.
- **Mail colours**: **Dark** turns the original look of a mail dark too, so a white mail does not light up your screen. Pictures keep their own colours. Off by default; with the light colours it does nothing.
- **Pictures from the web**: ask first (the standard) or always show. **Forget trusted senders** empties the list of senders you chose "Always show" for.
- **Unlock password**: set, change or remove the password Rustle asks for at start (see below).
- **Lock when away** (only with an unlock password): after how long without keyboard or mouse Rustle locks itself, whether it also locks when Windows locks or the PC sleeps, and **Lock now**.

## Your mail on this PC is encrypted

Everything Rustle keeps on your PC (mail, pictures, attachments, the search index, drafts and the outbox) is in one encrypted file. Its key is kept in Windows Credential Manager. A stolen laptop or a copied Rustle folder shows nothing readable. An older Rustle's unencrypted file is converted on the first start, then overwritten and deleted.

Without an unlock password, anyone who can sign in to your Windows account can open Rustle. With one (Settings → **Unlock password**), Rustle asks for it every time it starts. Pick at least 8 characters; a short sentence works well. There is no way to get a forgotten password back: **Start fresh** on the unlock screen keeps the old file aside and downloads your mail again. You add your accounts again, and everything kept only on this PC is lost: drafts, unsent mail, signatures, send-as addresses, your own contacts and groups, tasks, mail rules, templates, saved searches, snoozes, calendar links and colour tags kept on this PC (those your server cannot keep).

With an unlock password, Rustle also locks itself when you are away: after 15 minutes without keyboard or mouse, and when Windows locks or the PC goes to sleep (change both in Settings → **Lock when away**). A mail you were writing is kept as a draft. While Rustle is locked no new mail comes in and calendar reminders do not show; type the password to go on. Forgot it? Close Rustle and open it again: the start screen has **Start fresh**.

What it does not stop: a program spying on you while Rustle is open and unlocked. More in [SECURITY.md](../SECURITY.md).

## Updates

When a new version changes how your mail is stored, Rustle first makes a copy of the encrypted file: `rustle.db.before-update`, next to `rustle.db` (`rustle-cli paths` shows where). One copy is kept, and it is deleted when you remove an account. To go back to the older version: close Rustle, rename `rustle.db` to something else, delete `rustle.db-wal` and `rustle.db-shm` if they are there, rename the copy to `rustle.db`, and start the older `rustle.exe` from its release page. What you did since the update is not in the copy.

Release builds check GitHub Releases once a day. When a newer version is out, the status bar offers it; it downloads only when you click, must be signed with Rustle's release key, and installs on restart. How to publish a version: [releasing.md](releasing.md).
