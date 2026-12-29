//! Commands sent into [`super::Engine`] and events emitted back to the UI.

use std::time::Duration;

use rustle_domain::{
    AccountConfig, AccountId, CalendarId, DraftContent, Flags, Folder, FolderId, MessageId, NewMail, OutboxId,
    OutgoingDraft, Secret, ServerConfig,
};

use crate::actions::{FlagChange, FolderEdit};
use crate::sync::SyncReport;

#[expect(
    clippy::large_enum_variant,
    reason = "a command is sent once over a channel; the size of the biggest one (Send) costs nothing"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    SyncAll,
    /// Download the newer version that `UpdateAvailable` announced.
    DownloadUpdate(String),
    /// Look for a newer Rustle now. Answered with `UpdateAvailable`, `UpToDate` or `UpdateCheckFailed`.
    CheckUpdate,
    /// Turn the daily look for a newer Rustle on or off.
    SetUpdateCheck(bool),
    SyncAccount(AccountId),
    /// Change how often every account is synced by itself. `None`: only when asked.
    SetSyncInterval(Option<Duration>),
    /// Download the next batch of mail that is older than what the folder holds.
    LoadOlder(FolderId),
    /// Download a message's full content so it can be shown.
    FetchBody(MessageId),
    SetFlags {
        message: MessageId,
        change: FlagChange,
    },
    /// The same flag change on many messages at once.
    SetFlagsMany {
        messages: Vec<MessageId>,
        change: FlagChange,
    },
    /// Mark every unread message of the folder as read.
    MarkFolderRead(FolderId),
    /// Delete everything in a Trash or Junk folder for good.
    /// Folder operations carry the mailbox as shown in the UI, including its UIDVALIDITY.
    EmptyFolder(Folder),
    /// Make a new folder, inside `parent` or at the top of the account.
    CreateFolder {
        account: AccountId,
        parent: Option<FolderId>,
        name: String,
    },
    RenameFolder {
        folder: Folder,
        name: String,
    },
    /// Delete a folder after moving its contents to Trash.
    DeleteFolder(Folder),
    /// The user explicitly confirmed deleting the folder and its contents for good.
    ExpungeFolder(Folder),
    /// Sign in, check the login, save the account, then sync it.
    AddAccount {
        config: AccountConfig,
        password: Option<Secret>,
    },
    /// New password or OAuth sign-in for an existing account.
    SignIn {
        account: AccountId,
        password: Option<Secret>,
        /// New incoming and outgoing server, for an account with its own servers.
        servers: Option<(ServerConfig, ServerConfig)>,
    },
    /// Switch an existing Gmail app-password account to browser sign-in.
    UseGoogle(AccountId),
    RemoveAccount(AccountId),
    /// Make a QR code that a phone can scan to get accounts. Answered with [`Event::Phone`];
    /// a QR code from an earlier request stops working.
    ShowPhoneCode {
        request: u64,
    },
    /// The user saw the same digits on the phone: send these accounts.
    ConfirmPhone {
        request: u64,
        pick: Box<super::PhonePick>,
    },
    CancelPhone {
        request: u64,
    },
    /// Check a written message and put it in the outbox; it is sent from there.
    /// `source`: the compose screen as it was, to change the message again later.
    Send {
        account: AccountId,
        draft: OutgoingDraft,
        source: Option<Box<DraftContent>>,
    },
    /// Look at the outbox now: "Send now" was pressed on something in it.
    SendOutbox,
    /// Keep this version of a draft in the server's Drafts folder, in place of the last one.
    SaveDraftOnServer {
        account: AccountId,
        draft: Box<OutgoingDraft>,
        token: String,
    },
    /// Remove a draft's copy from the server's Drafts folder.
    DeleteDraftOnServer {
        account: AccountId,
        token: String,
    },
    /// Move messages to another folder of the same account.
    Move {
        messages: Vec<MessageId>,
        to: FolderId,
    },
    /// Move to Trash. A missing destination always stops the operation.
    Delete(Vec<MessageId>),
    /// The user explicitly confirmed deletion for good for this set of messages.
    Expunge(Vec<MessageId>),
    /// Download the web pictures an open message shows.
    FetchImages {
        message: MessageId,
        urls: Vec<String>,
    },
    /// Run the account's mail rules on everything in this folder.
    RunRules(FolderId),
    /// Leave the mailing list of this message with a one-click POST to `url`
    /// (the mail's `List-Unsubscribe` address).
    Unsubscribe {
        message: MessageId,
        url: String,
    },
    /// Create or change a calendar event.
    SaveEvent(crate::calendar::EventDraft),
    DeleteEvent {
        calendar: CalendarId,
        target: crate::calendar::EventTarget,
        series: bool,
        request: u64,
    },
    /// Queue the reply and remember the choice before changing the calendar.
    WriteInviteAnswer {
        account: AccountId,
        draft: Box<OutgoingDraft>,
        /// The calendar text of the invitation (METHOD:REQUEST).
        invite: String,
        answer: rustle_calendar::Answer,
    },
    /// Subscribe the account to a web calendar (an `.ics` or `webcal://` link).
    SubscribeCalendar {
        account: AccountId,
        url: String,
        request: u64,
    },
    /// Remove a web calendar (only those; server calendars stay).
    RemoveWebCalendar(CalendarId),
    Shutdown,
}

impl Command {
    /// A short description for logs. Never holds mail content or web addresses.
    pub fn summary(&self) -> String {
        match self {
            Command::SyncAll => "SyncAll".into(),
            Command::DownloadUpdate(_) => "DownloadUpdate".into(),
            Command::CheckUpdate => "CheckUpdate".into(),
            Command::SetUpdateCheck(on) => format!("SetUpdateCheck {on}"),
            Command::SyncAccount(a) => format!("SyncAccount {a}"),
            Command::SetSyncInterval(d) => format!("SetSyncInterval {:?}", d.map(|d| d.as_secs())),
            Command::LoadOlder(f) => format!("LoadOlder folder={f}"),
            Command::FetchBody(m) => format!("FetchBody message={}", m.0),
            Command::SetFlags { message, change } => format!("SetFlags message={} {change:?}", message.0),
            Command::SetFlagsMany { messages, change } => format!("SetFlagsMany count={} {change:?}", messages.len()),
            Command::MarkFolderRead(f) => format!("MarkFolderRead folder={f}"),
            Command::EmptyFolder(f) => format!("EmptyFolder folder={}", f.id),
            Command::CreateFolder { account, parent, .. } => {
                format!("CreateFolder account={account} inside={}", parent.map_or("-".to_string(), |p| p.to_string()))
            }
            Command::RenameFolder { folder, .. } => format!("RenameFolder folder={}", folder.id),
            Command::DeleteFolder(f) => format!("DeleteFolder folder={}", f.id),
            Command::ExpungeFolder(f) => format!("ExpungeFolder folder={}", f.id),
            Command::AddAccount { .. } => "AddAccount".into(),
            Command::SignIn { account, servers, .. } => format!("SignIn {account} new_servers={}", servers.is_some()),
            Command::UseGoogle(a) => format!("UseGoogle {a}"),
            Command::RemoveAccount(a) => format!("RemoveAccount {a}"),
            Command::ShowPhoneCode { request } => format!("ShowPhoneCode request={request}"),
            Command::ConfirmPhone { request, pick } => {
                format!("ConfirmPhone request={request} accounts={} secrets={}", pick.accounts.len(), pick.secrets)
            }
            Command::CancelPhone { request } => format!("CancelPhone request={request}"),
            Command::SendOutbox => "SendOutbox".into(),
            Command::SaveDraftOnServer { account, draft, .. } => {
                format!("SaveDraftOnServer {account} files={}", draft.files.len())
            }
            Command::DeleteDraftOnServer { account, .. } => format!("DeleteDraftOnServer {account}"),
            Command::Send { account, draft, .. } => {
                format!(
                    "Send {account} recipients={} attachments_from={:?} files={}",
                    draft.to.len() + draft.cc.len() + draft.bcc.len(),
                    draft.attachments_from.map(|m| m.0),
                    draft.files.len()
                )
            }
            Command::Move { messages, to } => format!("Move count={} to={to}", messages.len()),
            Command::Delete(messages) => format!("Delete count={}", messages.len()),
            Command::Expunge(messages) => format!("Expunge count={}", messages.len()),
            Command::FetchImages { message, urls } => format!("FetchImages message={} count={}", message.0, urls.len()),
            Command::RunRules(folder) => format!("RunRules folder={}", folder.0),
            Command::Unsubscribe { message, .. } => format!("Unsubscribe message={}", message.0),
            Command::SaveEvent(d) => format!("SaveEvent calendar={} new={}", d.calendar.0, d.target.is_none()),
            Command::DeleteEvent { calendar, .. } => format!("DeleteEvent calendar={}", calendar.0),
            Command::WriteInviteAnswer { account, answer, .. } => {
                format!("WriteInviteAnswer account={} answer={}", account.0, answer.as_str())
            }
            Command::SubscribeCalendar { account, .. } => format!("SubscribeCalendar {account}"),
            Command::RemoveWebCalendar(c) => format!("RemoveWebCalendar calendar={}", c.0),
            Command::Shutdown => "Shutdown".into(),
        }
    }
}

/// What a sync left out because Rustle cannot read it. Its last good copy stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skipped {
    /// Events of the account's own calendars.
    Events,
    /// Events of a subscribed web calendar.
    FeedEvents {
        calendar: String,
    },
    Contacts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// An automatic rule did not do its work on new mail.
    RuleFailed {
        account: AccountId,
        trouble: crate::rules::RuleTrouble,
    },
    ItemsSkipped {
        account: AccountId,
        what: Skipped,
        count: usize,
    },
    SyncStarted {
        account: AccountId,
    },
    SyncFinished {
        account: AccountId,
        report: SyncReport,
    },
    SyncFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    /// A newer Rustle is published. Nothing is downloaded until `DownloadUpdate`.
    UpdateAvailable {
        version: String,
    },
    /// The newer Rustle is downloaded and checked; it installs on restart.
    UpdateReady {
        version: String,
        path: std::path::PathBuf,
    },
    UpdateFailed {
        version: String,
        error: String,
    },
    /// A look for a newer Rustle found none: this is the newest.
    UpToDate,
    /// A look for a newer Rustle did not get an answer.
    UpdateCheckFailed {
        error: String,
    },
    /// Some folders of the account were synced: after a move, delete or send,
    /// or because the server reported a change in the Inbox.
    FoldersRefreshed {
        account: AccountId,
    },
    /// Unread mail just arrived in the account's Inbox.
    NewMail {
        account: AccountId,
        mail: Vec<NewMail>,
    },
    /// A sync of the account is over and its `NewMail`, if any, has been sent.
    MailAnnounced {
        account: AccountId,
    },
    /// A batch of older mail was downloaded. `remaining` is still only on the server.
    OlderLoaded {
        folder: FolderId,
        loaded: usize,
        remaining: usize,
    },
    /// Mail was downloaded before being opened: list previews can show it now.
    FetchedAhead,
    OlderFailed {
        folder: FolderId,
        error: String,
    },
    BodyReady {
        message: MessageId,
    },
    BodyFailed {
        message: MessageId,
        error: String,
    },
    /// Flags now in effect. Sent after success, and after a failed change was undone.
    FlagsUpdated {
        message: MessageId,
        flags: Flags,
    },
    ActionFailed {
        message: MessageId,
        error: String,
    },
    /// A flag change on many messages is done. `error`: some of them kept their old flags.
    FlagsChanged {
        changed: usize,
        error: Option<String>,
    },
    /// Results for a particular form request. Unscoped engine callers receive the inner event.
    SetupFinished {
        attempt: crate::setup::SetupAttempt,
        result: Box<Event>,
    },
    AccountAdded {
        account: AccountId,
    },
    SignedIn {
        account: AccountId,
    },
    AccountRemoved {
        account: AccountId,
    },
    /// How moving accounts to a phone goes.
    Phone {
        request: u64,
        step: super::PhoneStep,
    },
    /// Adding an account or signing in did not work. `error` is meant for the user.
    AccountSetupFailed {
        account: Option<AccountId>,
        error: String,
    },
    /// A locally saved draft could not be prepared for upload. Reopen it to retry.
    DraftCopyFailed,
    /// Re-read the local-only markers after a durable snapshot or a completed retry.
    DraftCopyChanged,
    /// The message passed the checks and is in the outbox. It is sent in the background.
    SendQueued {
        account: AccountId,
        id: OutboxId,
    },
    /// Something in the outbox changed state (a try started, or a message
    /// turned out to be cut off by closing the program).
    OutboxChanged,
    /// The mail server took a message; it left the outbox.
    MessageSent {
        account: AccountId,
        saved_copy: bool,
        /// The mail went out, but no copy of it could be saved in Sent.
        copy_failed: bool,
    },
    /// Sending did not work. `error` is for the user, `kept` says where the message is now.
    SendFailed {
        account: AccountId,
        error: String,
        kept: Kept,
    },
    /// Messages were moved or deleted on the server.
    Relocated {
        account: AccountId,
        count: usize,
    },
    /// A Trash or Junk folder was emptied on the server.
    FolderEmptied {
        account: AccountId,
        count: usize,
    },
    /// A move or delete failed; the account is resynced so the messages come back.
    /// `messages`: the mail it was about (none when emptying a folder failed).
    RelocateFailed {
        error: String,
        messages: Vec<MessageId>,
    },
    /// A folder was made, renamed or deleted on the server and in the store.
    FolderEdited {
        account: AccountId,
        edit: FolderEdit,
    },
    /// The server (or a check before it) said no; nothing changed. `folder`: the one to rename or delete.
    FolderEditFailed {
        folder: Option<FolderId>,
        error: String,
    },
    /// `RunRules` is done: how many mails a rule did something with.
    RulesRan {
        folder: FolderId,
        acted: usize,
        error: Option<String>,
    },
    /// The pictures asked for with `FetchImages` are stored (or known not to load).
    ImagesReady {
        message: MessageId,
    },
    /// The answer to `Command::Unsubscribe`. `error`: why it did not work.
    Unsubscribed {
        message: MessageId,
        error: Option<String>,
    },
    /// The account's calendars were synced. `changed`: events were added, changed or removed.
    CalendarSynced {
        account: AccountId,
        changed: bool,
    },
    /// A web calendar was added (`SubscribeCalendar`).
    WebCalendarAdded {
        account: AccountId,
        request: u64,
        name: String,
    },
    /// A web calendar changed or was removed, independently of server calendar sync.
    WebCalendarsChanged {
        account: AccountId,
    },
    /// Adding or removing a web calendar failed. `error` is for the user.
    WebCalendarFailed {
        error: String,
        request: Option<u64>,
    },
    /// Calendar sync failed. Mail is not affected.
    CalendarFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    /// The account's address book was synced.
    ContactsSynced {
        account: AccountId,
        changed: bool,
    },
    /// Contact sync failed. Mail and calendars are not affected.
    ContactsFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    /// An invitation answer was put in the user's calendar, or there was nothing to do.
    InviteAnswerWritten {
        account: AccountId,
        written: crate::calendar::AnswerWritten,
    },
    /// The answer went out by mail, but the calendar could not be changed. `error` is for the user.
    InviteAnswerNotWritten {
        error: String,
        needs_sign_in: bool,
    },
    /// An event was saved or deleted (on the server and in the store).
    EventSaved {
        account: AccountId,
        request: u64,
        deleted: bool,
    },
    /// Saving or deleting an event failed; nothing changed. `error` is for the user.
    EventFailed {
        error: String,
        request: u64,
        needs_sign_in: bool,
    },
}

/// Where a message is after sending failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// It did not pass the checks and never got into the outbox: the compose screen still has it.
    No,
    /// In the outbox. It is tried again by itself.
    WillRetry,
    /// In the outbox. It waits for the user: change it, delete it, or sign in again.
    Stopped,
}
