//! An in-memory mail server for tests and the offline demo.
//! Behaves like IMAP where it matters for sync: UIDs, UIDVALIDITY, flags, expunge.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rustle_accounts::Credentials;
use rustle_domain::{Account, Address, Flags, FolderRole, MessageHeaders};
use rustle_protocol::smtp::OutgoingMessage;
use rustle_protocol::{RemoteFolder, RemoteFolderStatus};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};
use crate::calendar::DavSession;
use rustle_protocol::contacts::RemoteContact;

mod abilities;
mod dav;
mod line;
mod session;

use session::FakeSession;

#[derive(Debug, Clone)]
struct FakeFolder {
    noselect: bool,
    role: Option<FolderRole>,
    uid_validity: u32,
    next_uid: u32,
    messages: BTreeMap<u32, MessageHeaders>,
    raw: BTreeMap<u32, Vec<u8>>,
}

#[derive(Debug, Default)]
struct State {
    folders: BTreeMap<String, FakeFolder>,
    subscriptions: BTreeSet<String>,
    refuse_lsub: bool,
    reject_login: bool,
    /// Logging in gets no answer, as with the line down.
    unreachable: bool,
    panic_on_connect: bool,
    connects: u32,
    fail_folder: Option<String>,
    raw_fetches: u32,
    fail_actions: bool,
    /// Flag changes the server still takes before it refuses the rest (`None`: no limit).
    stores_before_failing: Option<usize>,
    stores_before_lost: Option<usize>,
    /// The next move fails, and a mail with this (subject, sender) lands in INBOX meanwhile.
    pub(super) arrives_on_failed_move: Option<(String, String)>,
    fail_as_not_understood: bool,
    half_read: Option<String>,
    generation: u32,
    sent: Vec<Vec<u8>>,
    sent_to: Vec<Vec<String>>,
    fail_send: bool,
    /// Sending takes this long.
    slow_send: Option<std::time::Duration>,
    held_send: Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>,
    slow_open: Option<std::time::Duration>,
    /// Moves and deletes wait for a permit here before they act.
    held_moves: Option<Arc<tokio::sync::Semaphore>>,
    /// Runs once, right after the next list of a folder's mail is made.
    after_uid_list: Option<Later>,
    before_examine: Option<Later>,
    held_select: Option<CommandGate>,
    held_capability: Option<CommandGate>,
    refuse_headers_for: Option<u32>,
    /// A closed connection answers with a plain error, as a broken line can.
    quiet_death: bool,
    half_alive: bool,
    slow_changed_since: Option<std::time::Duration>,
    /// The next folder delete is done, but its connection is lost before the answer.
    lose_delete_answer: bool,
    disconnect_after_rename: Option<bool>,
    lose_append_answer: bool,
    stall_append: bool,
    lose_copy_answer: bool,
    move_applied: Option<tokio::sync::oneshot::Sender<()>>,
    arrives_after_copy: Option<(String, String)>,
    refuse_moves_from: Option<String>,
    refuse_after_first_uid: bool,
    refuse_delete: bool,
    refuse_rename: bool,
    allow_parent_delete: bool,
    refuse_flags: bool,
    refuse_idle: bool,
    /// Opening this folder loses the connection, this many times more.
    lose_on: Vec<(String, u32)>,
    open_connections: u32,
    alive_asks: u32,
    /// The change counter a real server keeps: it only goes up. Per folder (or "" for a
    /// counter of the whole account): what the mail looked like, and the number given then.
    modseq_clock: u64,
    modseq_of: BTreeMap<String, (u64, u64)>,
    web: BTreeMap<String, (String, Vec<u8>)>,
    web_fetches: u32,
    unsubscribed: Vec<String>,
    examined: Vec<String>,
    /// The server does not tell whether flags changed (no CONDSTORE).
    no_modseq: bool,
    /// Like Exchange: a keyword is taken (OK) and not kept. Counts the ones sent anyway.
    no_keywords: bool,
    /// What the search for colour tags answers instead of the mail it finds.
    tag_search_fails: Option<fn() -> EngineError>,
    keyword_stores: u32,
    /// One change counter for the whole account, like Gmail: a change in any folder moves it for all.
    account_wide_modseq: bool,
    /// The server refuses the question "what changed since".
    no_changed_since: bool,
    /// The flags each folder had at a change counter it reported.
    flags_at: BTreeMap<(String, u64), BTreeMap<u32, Flags>>,
    changed_since_asks: u32,
    uid_lists: u32,
    flag_fetches: u32,
    headers_fetched: u32,
    searches: u32,
    /// The server cannot report changes by itself (no IDLE).
    no_idle: bool,
    /// The server cannot expunge just some messages (no UIDPLUS).
    no_uidplus: bool,
    no_move: bool,
    renames: usize,
    /// Waits for news started so far, and how many are going on right now.
    idles: u32,
    idling: u32,
    dav: FakeDav,
    contacts: FakeContacts,
}

impl State {
    /// The error of a simulated failure: a plain no, or "not understood" when asked for.
    fn failure(&self, what: &str) -> EngineError {
        if self.fail_as_not_understood {
            EngineError::NotUnderstood(format!("BAD {what}"))
        } else {
            EngineError::Server(what.into())
        }
    }
}

#[derive(Debug, Default)]
struct FakeContacts {
    /// `None`: no address book server.
    home: Option<String>,
    homes: Vec<String>,
    broken_homes: BTreeSet<String>,
    reject: bool,
    deny_old_home: bool,
    /// source → contact
    cards: BTreeMap<String, RemoteContact>,
    next_etag: u32,
    fetched: u32,
    /// Listed, but left out of a download.
    withheld: BTreeSet<String>,
    /// Listed, but handed over as something that is no contact.
    spoiled: BTreeSet<String>,
}

#[derive(Debug, Default, Clone)]
struct FakeCalendar {
    name: String,
    ctag: u32,
    /// file URL → (etag, ics)
    events: BTreeMap<String, (String, String)>,
    read_only: bool,
    is_default: bool,
}

#[derive(Debug, Default)]
struct FakeDav {
    /// The calendar home, found from any start URL. `None`: no calendar server.
    home: Option<String>,
    homes: Vec<String>,
    broken_homes: BTreeSet<String>,
    reject: bool,
    fail_writes: bool,
    read_only: bool,
    held_put: Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>,
    writes: u32,
    calendars: BTreeMap<String, FakeCalendar>,
    next_etag: u32,
    lists: u32,
    fetched: u32,
    starts: Vec<String>,
    broken: std::collections::BTreeSet<String>,
    /// Event files that are listed but never come with a download.
    withheld: BTreeSet<String>,
    /// The hosts the last calendar client was allowed to send the login to.
    trusted: Vec<String>,
}

type Hook = Box<dyn FnOnce() + Send>;
type CommandGate = (tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>);

struct Later(Hook);

impl std::fmt::Debug for Later {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Later")
    }
}

/// Clone it freely; clones share the same mailbox.
#[derive(Clone, Default)]
pub struct FakeBackend {
    state: Arc<Mutex<State>>,
    /// Runs once, while the calendar list is being asked for (as if the user
    /// did something during that network wait).
    during_calendar_list: Arc<Mutex<Option<Hook>>>,
}

impl FakeBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_folder(&self, path: &str, role: Option<FolderRole>) {
        self.state.lock().unwrap().folders.entry(path.into()).or_insert(FakeFolder {
            noselect: false,
            role,
            uid_validity: 1,
            next_uid: 1,
            messages: BTreeMap::new(),
            raw: BTreeMap::new(),
        });
    }

    /// Put a picture on the fake web.
    pub fn serve_web(&self, url: &str, mime: &str, data: &[u8]) {
        self.state.lock().unwrap().web.insert(url.into(), (mime.into(), data.to_vec()));
    }

    /// Give the fake account a calendar server whose home is `home`.
    pub fn serve_contacts(&self, home: &str) {
        let mut st = self.state.lock().unwrap();
        st.contacts.home = Some(home.into());
        st.contacts.homes.clear();
    }

    pub fn serve_contact_homes(&self, homes: &[&str]) {
        let mut st = self.state.lock().unwrap();
        st.contacts.home = homes.first().map(|home| (*home).into());
        st.contacts.homes = homes.iter().map(|home| (*home).into()).collect();
    }

    pub fn break_contact_home(&self, home: &str, broken: bool) {
        let mut st = self.state.lock().unwrap();
        if broken {
            st.contacts.broken_homes.insert(home.into());
        } else {
            st.contacts.broken_homes.remove(home);
        }
    }

    /// A moved address book denies access to its old home, but discovery still works.
    pub fn deny_old_contact_home(&self) {
        self.state.lock().unwrap().contacts.deny_old_home = true;
    }

    /// The address book refuses the login (like Gmail signed in before contacts existed).
    pub fn reject_contacts_login(&self, reject: bool) {
        self.state.lock().unwrap().contacts.reject = reject;
    }

    /// Add or change a contact; its etag changes.
    pub fn put_contact(&self, source: &str, name: &str, emails: &[&str]) {
        let mut st = self.state.lock().unwrap();
        st.contacts.next_etag += 1;
        let etag = format!("c{}", st.contacts.next_etag);
        let contact = RemoteContact {
            source: source.into(),
            etag,
            name: name.into(),
            emails: emails.iter().map(|e| e.to_string()).collect(),
        };
        st.contacts.cards.insert(source.into(), contact);
    }

    pub fn delete_contact(&self, source: &str) {
        self.state.lock().unwrap().contacts.cards.remove(source);
    }

    /// Contacts downloaded so far.
    pub fn contacts_fetched(&self) -> u32 {
        self.state.lock().unwrap().contacts.fetched
    }

    pub fn serve_calendars(&self, home: &str) {
        let mut st = self.state.lock().unwrap();
        st.dav.home = Some(home.into());
        st.dav.homes.clear();
    }

    pub fn serve_calendar_homes(&self, homes: &[&str]) {
        let mut st = self.state.lock().unwrap();
        st.dav.home = homes.first().map(|home| (*home).into());
        st.dav.homes = homes.iter().map(|home| (*home).into()).collect();
    }

    pub fn break_calendar_home(&self, home: &str, broken: bool) {
        let mut st = self.state.lock().unwrap();
        if broken {
            st.dav.broken_homes.insert(home.into());
        } else {
            st.dav.broken_homes.remove(home);
        }
    }

    /// Run `f` once, the next time the calendar list is asked for.
    pub fn during_calendar_list(&self, f: impl FnOnce() + Send + 'static) {
        *self.during_calendar_list.lock().unwrap() = Some(Box::new(f));
    }

    /// Pause a calendar PUT after the server changes the file, before it replies.
    pub fn hold_next_calendar_put(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (wrote, started) = tokio::sync::oneshot::channel();
        let (release, resume) = tokio::sync::oneshot::channel();
        self.state.lock().unwrap().dav.held_put = Some((wrote, resume));
        (started, release)
    }

    /// No calendar server any more: discovery finds nothing.
    pub fn stop_serving_calendars(&self) {
        let mut st = self.state.lock().unwrap();
        st.dav.home = None;
        st.dav.homes.clear();
    }

    /// The calendar server refuses the login (like Google without calendar access).
    pub fn reject_calendar_login(&self, reject: bool) {
        self.state.lock().unwrap().dav.reject = reject;
    }

    pub fn add_calendar(&self, url: &str, name: &str) {
        let mut st = self.state.lock().unwrap();
        st.dav.calendars.entry(url.into()).or_default().name = name.into();
    }

    /// Listing this calendar fails with a server error (`false` heals it).
    pub fn break_calendar(&self, url: &str, broken: bool) {
        let mut st = self.state.lock().unwrap();
        if broken {
            st.dav.broken.insert(url.into());
        } else {
            st.dav.broken.remove(url);
        }
    }

    pub fn remove_calendar(&self, url: &str) {
        self.state.lock().unwrap().dav.calendars.remove(url);
    }

    /// Add or change an event file; its etag and the calendar's ctag change.
    pub fn put_event(&self, calendar: &str, file: &str, ics: &str) {
        let mut st = self.state.lock().unwrap();
        st.dav.next_etag += 1;
        let etag = format!("\"{}\"", st.dav.next_etag);
        let cal = st.dav.calendars.get_mut(calendar).expect("add_calendar first");
        cal.ctag += 1;
        cal.events.insert(file.into(), (etag, ics.into()));
    }

    pub fn delete_event(&self, calendar: &str, file: &str) {
        let mut st = self.state.lock().unwrap();
        let cal = st.dav.calendars.get_mut(calendar).expect("add_calendar first");
        cal.ctag += 1;
        cal.events.remove(file);
    }

    /// This event file stays listed, but a download leaves it out.
    pub fn withhold_event(&self, file: &str) {
        self.state.lock().unwrap().dav.withheld.insert(file.into());
    }

    /// Saving or deleting events fails with a server error.
    pub fn fail_calendar_writes(&self, fail: bool) {
        self.state.lock().unwrap().dav.fail_writes = fail;
    }

    /// Events saved or deleted through Rustle.
    pub fn calendar_writes(&self) -> u32 {
        self.state.lock().unwrap().dav.writes
    }

    /// The event file on the fake server, if there is one.
    pub fn event_file(&self, calendar: &str, file: &str) -> Option<String> {
        let st = self.state.lock().unwrap();
        st.dav.calendars.get(calendar).and_then(|c| c.events.get(file)).map(|(_, ics)| ics.clone())
    }

    /// The event files in a calendar on the fake server.
    pub fn event_files(&self, calendar: &str) -> Vec<String> {
        let st = self.state.lock().unwrap();
        st.dav.calendars.get(calendar).map(|c| c.events.keys().cloned().collect()).unwrap_or_default()
    }

    /// (event lists asked for, event files downloaded)
    pub fn calendar_traffic(&self) -> (u32, u32) {
        let st = self.state.lock().unwrap();
        (st.dav.lists, st.dav.fetched)
    }

    /// The addresses calendar discovery started from.
    pub fn calendar_starts(&self) -> Vec<String> {
        self.state.lock().unwrap().dav.starts.clone()
    }

    /// The one-click unsubscribe addresses that were asked.
    pub fn unsubscribed(&self) -> Vec<String> {
        self.state.lock().unwrap().unsubscribed.clone()
    }

    /// The hosts the last calendar client may send the login to.
    pub fn calendar_trusted(&self) -> Vec<String> {
        self.state.lock().unwrap().dav.trusted.clone()
    }

    pub fn web_fetch_count(&self) -> u32 {
        self.state.lock().unwrap().web_fetches
    }

    /// A folder that only holds other folders, like Gmail's "[Gmail]".
    pub fn add_container(&self, path: &str) {
        self.add_folder(path, None);
        self.state.lock().unwrap().folders.get_mut(path).expect("just added").noselect = true;
    }

    pub fn remove_folder(&self, path: &str) {
        self.state.lock().unwrap().folders.remove(path);
    }

    /// Deliver a message; returns its UID. Its body says "Body of <subject>".
    pub fn deliver(&self, path: &str, subject: &str, from: &str, date: i64) -> u32 {
        self.deliver_with_raw(path, subject, from, date, plain_mail(subject, from))
    }

    /// Deliver a message without the fallback Message-ID normally supplied by this fake server.
    pub fn deliver_without_id(&self, path: &str, subject: &str, from: &str, date: i64) -> u32 {
        let mut state = self.state.lock().expect("fake server lock");
        let uid = insert_mail(&mut state, path, subject, from, date, plain_mail(subject, from));
        let folder = state.folders.get_mut(path).expect("no such fake folder");
        folder.messages.get_mut(&uid).expect("just delivered").message_id_header = None;
        uid
    }

    /// Deliver a message with a given full source.
    pub fn deliver_with_raw(&self, path: &str, subject: &str, from: &str, date: i64, raw: Vec<u8>) -> u32 {
        insert_mail(&mut self.state.lock().unwrap(), path, subject, from, date, raw)
    }

    /// The next move fails, and in that moment a mail from `from` lands in INBOX.
    pub fn next_move_fails_as_mail_arrives(&self, subject: &str, from: &str) {
        self.state.lock().unwrap().arrives_on_failed_move = Some((subject.into(), from.into()));
    }

    /// Make the server claim another size for a message (as RFC822.SIZE).
    pub fn set_size(&self, path: &str, uid: u32, size: u32) {
        let mut st = self.state.lock().unwrap();
        if let Some(m) = st.folders.get_mut(path).and_then(|f| f.messages.get_mut(&uid)) {
            m.size = size;
        }
    }

    /// Change the recipient in the server's header response.
    pub fn set_recipient(&self, path: &str, uid: u32, to: &str) {
        let mut st = self.state.lock().unwrap();
        let folder = st.folders.get_mut(path).expect("no such fake folder");
        folder.messages.get_mut(&uid).expect("no such mail").to = vec![Address { name: None, email: to.into() }];
    }

    pub fn set_flags(&self, path: &str, uid: u32, flags: Flags) {
        let mut st = self.state.lock().unwrap();
        if let Some(m) = st.folders.get_mut(path).and_then(|f| f.messages.get_mut(&uid)) {
            m.flags = flags;
        }
    }

    pub fn expunge(&self, path: &str, uid: u32) {
        if let Some(f) = self.state.lock().unwrap().folders.get_mut(path) {
            f.messages.remove(&uid);
            f.raw.remove(&uid);
        }
    }

    pub fn flags(&self, path: &str, uid: u32) -> Option<Flags> {
        self.state.lock().unwrap().folders.get(path).and_then(|f| f.messages.get(&uid)).map(|m| m.flags)
    }

    /// How many times a full message source was downloaded.
    pub fn raw_fetch_count(&self) -> u32 {
        self.state.lock().unwrap().raw_fetches
    }

    /// Make body fetches and flag changes fail, to test error handling.
    pub fn fail_actions(&self, fail: bool) {
        self.state.lock().unwrap().fail_actions = fail;
    }

    /// A pooled session breaks during STORE and its replacement cannot open the folder.
    pub fn lose_store_then_fail_open(&self, count: usize) {
        self.state.lock().unwrap().stores_before_lost = Some(count);
    }

    /// The server takes `count` more flag change commands, then refuses every later one.
    pub fn fail_stores_after(&self, count: usize) {
        self.state.lock().unwrap().stores_before_failing = Some(count);
    }

    /// The next look at this folder gets an answer that cannot be read. The connection
    /// still answers afterwards, but is out of step.
    pub fn half_read_answer_on(&self, path: &str) {
        self.state.lock().unwrap().half_read = Some(path.to_string());
    }

    /// Make those failures a "BAD" (the server did not understand) instead of a plain no.
    pub fn fail_as_not_understood(&self, bad: bool) {
        self.state.lock().unwrap().fail_as_not_understood = bad;
    }

    /// Simulate the server rebuilding a folder: new UIDVALIDITY, UIDs renumbered.
    pub fn reset_uid_validity(&self, path: &str) {
        let mut st = self.state.lock().unwrap();
        let f = st.folders.get_mut(path).expect("no such fake folder");
        f.uid_validity += 1;
        let old: Vec<_> = std::mem::take(&mut f.messages).into_values().collect();
        let mut old_raw = std::mem::take(&mut f.raw);
        f.next_uid = 1;
        for mut m in old {
            let raw = old_raw.remove(&m.uid);
            m.uid = f.next_uid;
            f.next_uid += 1;
            if let Some(raw) = raw {
                f.raw.insert(m.uid, raw);
            }
            f.messages.insert(m.uid, m);
        }
    }

    /// Make examining this folder fail, to test that one bad folder doesn't stop the rest.
    pub fn fail_folder(&self, path: Option<&str>) {
        self.state.lock().unwrap().fail_folder = path.map(str::to_string);
    }

    /// Raw messages handed to the fake SMTP server, oldest first.
    pub fn sent(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().sent.clone()
    }

    /// For each message sent: the addresses the server was told to deliver it to.
    pub fn sent_to(&self) -> Vec<Vec<String>> {
        self.state.lock().unwrap().sent_to.clone()
    }

    /// Make the fake SMTP server refuse messages.
    pub fn fail_send(&self, fail: bool) {
        self.state.lock().unwrap().fail_send = fail;
    }

    /// Make opening a folder take a while, as on a real line: commands then overlap.
    pub fn slow_open(&self, takes: Option<std::time::Duration>) {
        self.state.lock().unwrap().slow_open = takes;
    }

    /// Moves and deletes wait until the test adds a permit to the returned gate, one each.
    pub fn hold_moves(&self) -> Arc<tokio::sync::Semaphore> {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        self.state.lock().unwrap().held_moves = Some(gate.clone());
        gate
    }

    /// Run `f` once, right after the server made the next list of a folder's mail
    /// (as if something happened while that answer was on its way).
    pub fn after_next_uid_list(&self, f: impl FnOnce() + Send + 'static) {
        self.state.lock().unwrap().after_uid_list = Some(Later(Box::new(f)));
    }

    /// Signal when the next SMTP request arrives and wait for permission to accept it.
    pub fn hold_next_send(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (arrived, started) = tokio::sync::oneshot::channel();
        let (accept, resume) = tokio::sync::oneshot::channel();
        self.state.lock().unwrap().held_send = Some((arrived, resume));
        (started, accept)
    }

    /// Make sending take a while, like a big attachment on a slow line.
    pub fn slow_send(&self, takes: Option<std::time::Duration>) {
        self.state.lock().unwrap().slow_send = takes;
    }

    /// Run once between choosing a folder and receiving its UIDVALIDITY.
    pub fn before_next_examine(&self, f: impl FnOnce() + Send + 'static) {
        self.state.lock().unwrap().before_examine = Some(Later(Box::new(f)));
    }

    /// Pause a successful SELECT before returning its result to the client.
    pub fn hold_next_select(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (arrived, started) = tokio::sync::oneshot::channel();
        let (accept, resume) = tokio::sync::oneshot::channel();
        self.state.lock().unwrap().held_select = Some((arrived, resume));
        (started, accept)
    }

    /// Pause the next CAPABILITY used to prepare a move.
    pub fn hold_next_move_capability(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (arrived, started) = tokio::sync::oneshot::channel();
        let (accept, resume) = tokio::sync::oneshot::channel();
        self.state.lock().unwrap().held_capability = Some((arrived, resume));
        (started, accept)
    }

    /// Refuse the next header request that contains this UID.
    pub fn refuse_next_header_fetch_for(&self, uid: u32) {
        self.state.lock().unwrap().refuse_headers_for = Some(uid);
    }

    /// Raw source of a message on the server.
    pub fn raw(&self, path: &str, uid: u32) -> Option<Vec<u8>> {
        self.state.lock().unwrap().folders.get(path).and_then(|f| f.raw.get(&uid).cloned())
    }

    pub fn uids(&self, path: &str) -> Vec<u32> {
        self.state.lock().unwrap().folders.get(path).map(|f| f.messages.keys().copied().collect()).unwrap_or_default()
    }

    /// Behave like a server without CONDSTORE: it does not say whether flags changed.
    pub fn without_modseq(&self, off: bool) {
        self.state.lock().unwrap().no_modseq = off;
    }

    /// Count changes for the whole account, as Gmail does.
    pub fn with_account_wide_modseq(&self, on: bool) {
        self.state.lock().unwrap().account_wide_modseq = on;
    }

    /// Start the change counter again from zero, as after a mailbox was restored or moved.
    pub fn reset_change_counter(&self) {
        let mut st = self.state.lock().unwrap();
        st.modseq_clock = 0;
        st.modseq_of.clear();
        st.flags_at.clear();
    }

    /// Refuse the question "which flags changed since".
    pub fn without_changed_since(&self, off: bool) {
        self.state.lock().unwrap().no_changed_since = off;
    }

    /// How often "which flags changed since" was asked, since the last call.
    pub fn take_changed_since_asks(&self) -> u32 {
        std::mem::take(&mut self.state.lock().unwrap().changed_since_asks)
    }

    /// How often a sync asked for (all UIDs of a folder, the flags of its mail, unread or flagged mail).
    /// Taking the numbers sets them back to zero.
    pub fn take_sync_work(&self) -> (u32, u32, u32) {
        let mut st = self.state.lock().unwrap();
        let work = (st.uid_lists, st.flag_fetches, st.searches);
        (st.uid_lists, st.flag_fetches, st.searches) = (0, 0, 0);
        work
    }

    pub fn has_folder(&self, path: &str) -> bool {
        self.state.lock().unwrap().folders.contains_key(path)
    }

    /// How many message headers were asked for. Taking the number sets it back to zero.
    pub fn take_headers_fetched(&self) -> u32 {
        std::mem::take(&mut self.state.lock().unwrap().headers_fetched)
    }

    /// (waits for news started so far, waits going on right now)
    pub fn idle_counts(&self) -> (u32, u32) {
        let st = self.state.lock().unwrap();
        (st.idles, st.idling)
    }

    /// The next folder delete gets through, but the connection is lost before the answer.
    pub fn lose_answer_of_next_folder_delete(&self) {
        self.state.lock().unwrap().lose_delete_answer = true;
    }

    pub fn refuse_next_lsub(&self) {
        self.state.lock().unwrap().refuse_lsub = true;
    }

    pub fn subscribe(&self, path: &str) {
        self.state.lock().unwrap().subscriptions.insert(path.into());
    }

    pub fn subscribed(&self, path: &str) -> bool {
        self.state.lock().unwrap().subscriptions.contains(path)
    }

    pub fn rename_count(&self) -> usize {
        self.state.lock().unwrap().renames
    }

    /// Cut the line right before the next EXAMINE after a successful RENAME.
    pub fn disconnect_after_rename(&self, stay_offline: bool) {
        self.state.lock().unwrap().disconnect_after_rename = Some(stay_offline);
    }

    pub fn lose_answer_of_next_append(&self) {
        self.state.lock().unwrap().lose_append_answer = true;
    }

    /// The next APPEND never gets an answer and puts nothing in the folder.
    pub fn stall_next_append(&self) {
        self.state.lock().unwrap().stall_append = true;
    }

    /// Signal that MOVE took effect, then leave the command waiting for its reply.
    pub fn stall_next_move_reply(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (send, ready) = tokio::sync::oneshot::channel();
        self.state.lock().unwrap().move_applied = Some(send);
        ready
    }

    pub fn lose_answer_of_next_copy(&self) {
        self.state.lock().unwrap().lose_copy_answer = true;
    }

    /// UIDPLUS without MOVE: COPY succeeds but STORE is refused during delivery.
    pub fn refuse_store_after_copy_as_mail_arrives(&self, subject: &str, from: &str) {
        self.state.lock().unwrap().arrives_after_copy = Some((subject.into(), from.into()));
    }

    /// One UID MOVE succeeds for the first UID and ends with a tagged NO.
    pub fn refuse_move_after_first_uid(&self) {
        self.state.lock().unwrap().refuse_after_first_uid = true;
    }

    pub fn refuse_moves_from(&self, path: &str) {
        self.state.lock().unwrap().refuse_moves_from = Some(path.to_string());
    }

    pub fn refuse_folder_delete(&self) {
        self.state.lock().unwrap().refuse_delete = true;
    }

    /// Simulate a server that allows MOVE and DELETE but denies RENAME.
    pub fn refuse_folder_rename(&self) {
        self.state.lock().unwrap().refuse_rename = true;
    }

    /// DELETE removes only the parent, leaving its children in the namespace.
    pub fn allow_parent_delete(&self) {
        self.state.lock().unwrap().allow_parent_delete = true;
    }

    pub fn refuse_next_flag_fetch(&self) {
        self.state.lock().unwrap().refuse_flags = true;
    }

    pub fn refuse_idle(&self) {
        self.state.lock().unwrap().refuse_idle = true;
    }

    /// Make "which flags changed since" take this long.
    pub fn slow_changed_since(&self, takes: Option<std::time::Duration>) {
        self.state.lock().unwrap().slow_changed_since = takes;
    }

    /// Every folder a sync looked at, in order. Taking it clears the list.
    pub fn take_examined(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().examined)
    }

    /// A small realistic mailbox for the demo mode.
    pub fn with_demo_data() -> Self {
        let b = Self::new();
        b.add_folder("INBOX", Some(FolderRole::Inbox));
        b.add_folder("Sent", Some(FolderRole::Sent));
        b.add_folder("Drafts", Some(FolderRole::Drafts));
        b.add_folder("Trash", Some(FolderRole::Trash));
        b.add_folder("Projects/Rustle", None);
        let base = 1_797_000_000;
        let senders = ["anna@example.be", "bart@example.com", "noreply@shop.example", "team@rustle.dev"];
        for i in 0..60 {
            let uid = b.deliver(
                "INBOX",
                &format!("Demo message {}", i + 1),
                senders[i % senders.len()],
                base + i as i64 * 3600,
            );
            if i % 3 == 0 {
                b.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
            }
        }
        for i in 0..5 {
            b.deliver("Sent", &format!("Re: Demo message {}", i + 1), "me@example.com", base + i * 7200);
        }
        b.deliver("Projects/Rustle", "Architecture notes", "team@rustle.dev", base);
        let latest = base + 61 * 3600;
        b.deliver_with_raw("INBOX", "Your invoice for December", "billing@example.com", latest, DEMO_INVOICE.to_vec());
        b.deliver_with_raw("INBOX", "Weekend newsletter", "news@shop.example", latest + 60, DEMO_HTML.to_vec());

        // Repeating events, so the demo calendar has something in any month.
        let work = "https://demo.invalid/cal/work/";
        let home = "https://demo.invalid/cal/home/";
        b.serve_calendars("https://demo.invalid/cal/");
        b.serve_contacts("https://demo.invalid/contacts/");
        b.put_contact("ann", "Ann Janssens", &["ann.janssens@example.org"]);
        b.put_contact("bart", "Bart Peeters", &["bart@example.net", "bart.peeters@example.com"]);
        b.put_contact("lotte", "Lotte De Smet", &["lotte@example.be"]);
        b.add_calendar(work, "Work");
        b.add_calendar(home, "Home");
        let event = |uid: &str, summary: &str, start: &str, end: &str, rule: &str, location: &str| {
            format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\nLOCATION:{location}\r\n\
DTSTART{start}\r\nDTEND{end}\r\nRRULE:{rule}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        };
        let demo = [
            (
                work,
                "standup",
                "Standup",
                ":20260105T093000",
                ":20260105T094500",
                "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR",
                "Teams",
            ),
            (
                work,
                "review",
                "Sprint review",
                ":20260109T140000",
                ":20260109T150000",
                "FREQ=WEEKLY;INTERVAL=2;BYDAY=FR",
                "Room 2",
            ),
            (
                work,
                "report",
                "Monthly report",
                ":20260115T100000",
                ":20260115T110000",
                "FREQ=MONTHLY;BYMONTHDAY=15",
                "",
            ),
            (home, "gym", "Gym", ":20260106T190000", ":20260106T200000", "FREQ=WEEKLY;BYDAY=TU,TH", "Basic-Fit"),
            (home, "rent", "Pay rent", ";VALUE=DATE:20260101", ";VALUE=DATE:20260102", "FREQ=MONTHLY", ""),
        ];
        for (cal, uid, summary, start, end, rule, location) in demo {
            b.put_event(cal, &format!("{cal}{uid}.ics"), &event(uid, summary, start, end, rule, location));
        }
        b
    }
}

#[async_trait]
impl MailBackend for FakeBackend {
    async fn connect(&self, _account: &Account, _creds: &Credentials) -> Result<Box<dyn MailSession>, EngineError> {
        let mut st = self.state.lock().unwrap();
        st.connects += 1;
        if st.panic_on_connect {
            drop(st);
            panic!("fake server: crash on connect");
        }
        if st.reject_login {
            return Err(EngineError::Auth("fake server rejected login".into()));
        }
        if st.unreachable {
            return Err(EngineError::Lost("simulated: no route to the server".into()));
        }
        st.open_connections += 1;
        Ok(Box::new(FakeSession { state: self.state.clone(), selected: None, generation: st.generation }))
    }

    async fn send(
        &self,
        _account: &Account,
        _creds: &Credentials,
        message: OutgoingMessage,
    ) -> Result<(), EngineError> {
        let held = self.state.lock().unwrap().held_send.take();
        if let Some((arrived, resume)) = held {
            let _ = arrived.send(());
            let _ = resume.await;
        }
        let slow = self.state.lock().unwrap().slow_send;
        if let Some(takes) = slow {
            tokio::time::sleep(takes).await;
        }
        let mut st = self.state.lock().unwrap();
        if st.reject_login {
            return Err(EngineError::Auth("fake SMTP rejected login".into()));
        }
        if st.fail_send {
            return Err(EngineError::Server("fake SMTP refused the message".into()));
        }
        st.sent_to.push(message.envelope().to().iter().map(|a| a.to_string()).collect());
        st.sent.push(message.formatted());
        Ok(())
    }

    async fn fetch_feed(&self, url: &str) -> Result<Vec<u8>, EngineError> {
        let mut st = self.state.lock().unwrap();
        st.web_fetches += 1;
        st.web.get(url).map(|(_, data)| data.clone()).ok_or_else(|| EngineError::Server(format!("404 for {url}")))
    }

    async fn fetch_web(&self, url: &str) -> Result<(String, Vec<u8>), EngineError> {
        let mut st = self.state.lock().unwrap();
        st.web_fetches += 1;
        st.web.get(url).cloned().ok_or_else(|| EngineError::Server(format!("404 for {url}")))
    }

    async fn unsubscribe_one_click(&self, url: &str) -> Result<(), EngineError> {
        self.state.lock().unwrap().unsubscribed.push(url.to_string());
        Ok(())
    }

    async fn dav(
        &self,
        _account: &Account,
        _creds: Credentials,
        trusted: Vec<String>,
    ) -> Result<Box<dyn DavSession>, EngineError> {
        self.state.lock().unwrap().dav.trusted = trusted;
        Ok(Box::new(self.clone()))
    }

    async fn contacts(
        &self,
        _account: &Account,
        _creds: Credentials,
    ) -> Result<Box<dyn crate::contacts::ContactSession>, EngineError> {
        Ok(Box::new(self.clone()))
    }
}

const DEMO_INVOICE: &[u8] = b"From: Billing <billing@example.com>\r\nTo: me@example.com\r\nSubject: Your invoice for December\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"x\"\r\n\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello,\r\n\r\nYour invoice for December is attached.\r\nThe amount will be collected on the 15th.\r\n\r\nKind regards,\r\nThe billing team\r\n--x\r\nContent-Type: text/plain; name=\"invoice-december.txt\"\r\nContent-Disposition: attachment; filename=\"invoice-december.txt\"\r\n\r\nInvoice 2026-12: 42.00 EUR\r\n--x--\r\n";

const DEMO_HTML: &[u8] = b"From: Shop <news@shop.example>\r\nTo: me@example.com\r\nSubject: Weekend newsletter\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
<html><head><style>body{margin:0;background:#f3efe8;font-family:Georgia,serif} .card{background:#fff;border-radius:8px;padding:24px} \
h1{margin:0;color:#b4552d} th{text-align:left;border-bottom:2px solid #b4552d;padding:6px 0} td{padding:6px 0;border-bottom:1px solid #eee} \
.price{text-align:right} .button{display:inline-block;background:#b4552d;color:#fff;padding:10px 18px;border-radius:4px;text-decoration:none}</style></head>\
<body><table width=\"100%\" cellpadding=\"0\" cellspacing=\"0\"><tr><td align=\"center\" style=\"padding:24px;border:0\">\
<table width=\"560\" class=\"card\" cellpadding=\"0\" cellspacing=\"0\"><tr><td style=\"border:0\">\
<h1>Weekend deals</h1><p>This message is <b>HTML</b>. In its original look you see it the way the shop made it; \
<i>Clean</i> above the mail shows only the text.</p>\
<table width=\"100%\" cellpadding=\"0\" cellspacing=\"0\"><tr><th>Dish</th><th class=\"price\">Price</th></tr>\
<tr><td>Soup of the day</td><td class=\"price\">&euro;4.50</td></tr>\
<tr><td>Cheese sandwich</td><td class=\"price\">&euro;5.00</td></tr>\
<tr><td><b>Both together</b></td><td class=\"price\"><b>&euro;8.00</b></td></tr></table>\
<p style=\"margin-top:20px\"><a class=\"button\" href=\"https://example.com\">Visit the shop</a></p>\
</td></tr></table></td></tr></table></body></html>\r\n";

fn insert_mail(st: &mut State, path: &str, subject: &str, from: &str, date: i64, raw: Vec<u8>) -> u32 {
    let parsed = rustle_protocol::headers::parse(&raw);
    let f = st.folders.get_mut(path).expect("no such fake folder");
    let uid = f.next_uid;
    f.next_uid += 1;
    f.raw.insert(uid, raw);
    f.messages.insert(
        uid,
        MessageHeaders {
            uid,
            subject: subject.into(),
            from: Some(Address { name: None, email: from.into() }),
            to: vec![Address { name: None, email: "me@example.com".into() }],
            cc: parsed.cc,
            date,
            flags: Flags::default(),
            size: 1024,
            message_id_header: parsed.message_id.or_else(|| Some(format!("<{uid}.{date}@fake>"))),
            has_attachments: parsed.has_attachments,
            references: parsed.references,
        },
    );
    uid
}

fn plain_mail(subject: &str, from: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody of {subject}\r\n"
    )
    .into_bytes()
}
