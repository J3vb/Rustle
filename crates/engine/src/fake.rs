//! An in-memory mail server for tests and the offline demo.
//! Behaves like IMAP where it matters for sync: UIDs, UIDVALIDITY, flags, expunge.

use std::collections::BTreeMap;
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
use rustle_protocol::caldav::{DavObject, RemoteCalendar};
use rustle_protocol::contacts::RemoteContact;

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
    reject_login: bool,
    panic_on_connect: bool,
    connects: u32,
    fail_folder: Option<String>,
    raw_fetches: u32,
    fail_actions: bool,
    fail_as_not_understood: bool,
    half_read: Option<String>,
    generation: u32,
    sent: Vec<Vec<u8>>,
    sent_to: Vec<Vec<String>>,
    fail_send: bool,
    /// Sending takes this long.
    slow_send: Option<std::time::Duration>,
    slow_open: Option<std::time::Duration>,
    /// A closed connection answers with a plain error, as a broken line can.
    quiet_death: bool,
    half_alive: bool,
    slow_changed_since: Option<std::time::Duration>,
    /// The next folder delete is done, but its connection is lost before the answer.
    lose_delete_answer: bool,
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
    examined: Vec<String>,
    /// The server does not tell whether flags changed (no CONDSTORE).
    no_modseq: bool,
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
    reject: bool,
    /// source → contact
    cards: BTreeMap<String, RemoteContact>,
    next_etag: u32,
    fetched: u32,
}

#[derive(Debug, Default, Clone)]
struct FakeCalendar {
    name: String,
    ctag: u32,
    /// file URL → (etag, ics)
    events: BTreeMap<String, (String, String)>,
}

#[derive(Debug, Default)]
struct FakeDav {
    /// The calendar home, found from any start URL. `None`: no calendar server.
    home: Option<String>,
    reject: bool,
    fail_writes: bool,
    writes: u32,
    calendars: BTreeMap<String, FakeCalendar>,
    next_etag: u32,
    lists: u32,
    fetched: u32,
    starts: Vec<String>,
    broken: std::collections::BTreeSet<String>,
}

/// Clone it freely; clones share the same mailbox.
#[derive(Clone, Default)]
pub struct FakeBackend {
    state: Arc<Mutex<State>>,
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
        self.state.lock().unwrap().contacts.home = Some(home.into());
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
        self.state.lock().unwrap().dav.home = Some(home.into());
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
        let raw = format!(
            "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody of {subject}\r\n"
        );
        self.deliver_with_raw(path, subject, from, date, raw.into_bytes())
    }

    /// Deliver a message with a given full source.
    pub fn deliver_with_raw(&self, path: &str, subject: &str, from: &str, date: i64, raw: Vec<u8>) -> u32 {
        let parsed = rustle_protocol::headers::parse(&raw);
        let mut st = self.state.lock().unwrap();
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

    pub fn reject_login(&self, reject: bool) {
        self.state.lock().unwrap().reject_login = reject;
    }

    /// Make connecting crash, to test that a bug in sync can't leave an account stuck.
    pub fn panic_on_connect(&self, panic: bool) {
        self.state.lock().unwrap().panic_on_connect = panic;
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

    /// Make sending take a while, like a big attachment on a slow line.
    pub fn slow_send(&self, takes: Option<std::time::Duration>) {
        self.state.lock().unwrap().slow_send = takes;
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

    /// Behave like a server without IDLE: it never reports new mail by itself.
    pub fn without_idle(&self, off: bool) {
        self.state.lock().unwrap().no_idle = off;
    }

    /// (waits for news started so far, waits going on right now)
    pub fn idle_counts(&self) -> (u32, u32) {
        let st = self.state.lock().unwrap();
        (st.idles, st.idling)
    }

    /// Simulate the server closing every open connection (idle timeout).
    pub fn drop_connections(&self) {
        self.state.lock().unwrap().generation += 1;
    }

    /// The next folder delete gets through, but the connection is lost before the answer.
    pub fn lose_answer_of_next_folder_delete(&self) {
        self.state.lock().unwrap().lose_delete_answer = true;
    }

    /// The next `times` tries to open this folder lose the connection.
    pub fn lose_connection_on(&self, path: &str, times: u32) {
        self.state.lock().unwrap().lose_on.push((path.to_string(), times));
    }

    /// The sessions open now go stale: they still answer "are you there", and say BAD
    /// to opening a folder. New logins work.
    pub fn sessions_go_stale(&self) {
        let mut st = self.state.lock().unwrap();
        st.generation += 1;
        st.half_alive = true;
    }

    /// Make "which flags changed since" take this long.
    pub fn slow_changed_since(&self, takes: Option<std::time::Duration>) {
        self.state.lock().unwrap().slow_changed_since = takes;
    }

    /// Like [`Self::drop_connections`], but what fails does not say the connection is gone.
    pub fn drop_connections_quietly(&self) {
        let mut st = self.state.lock().unwrap();
        st.generation += 1;
        st.quiet_death = true;
    }

    /// Connections that were opened and not closed or dropped yet.
    pub fn open_connections(&self) -> u32 {
        self.state.lock().unwrap().open_connections
    }

    /// How often a connection was asked "are you there". Taking the number sets it to zero.
    pub fn take_alive_asks(&self) -> u32 {
        std::mem::take(&mut self.state.lock().unwrap().alive_asks)
    }

    /// Every folder a sync looked at, in order. Taking it clears the list.
    pub fn take_examined(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().examined)
    }

    pub fn connect_count(&self) -> u32 {
        self.state.lock().unwrap().connects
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

struct FakeSession {
    state: Arc<Mutex<State>>,
    selected: Option<String>,
    generation: u32,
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
        st.open_connections += 1;
        Ok(Box::new(FakeSession { state: self.state.clone(), selected: None, generation: st.generation }))
    }

    async fn send(
        &self,
        _account: &Account,
        _creds: &Credentials,
        message: OutgoingMessage,
    ) -> Result<(), EngineError> {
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

    async fn fetch_web(&self, url: &str) -> Result<(String, Vec<u8>), EngineError> {
        let mut st = self.state.lock().unwrap();
        st.web_fetches += 1;
        st.web.get(url).cloned().ok_or_else(|| EngineError::Server(format!("404 for {url}")))
    }

    async fn dav(&self, _account: &Account, _creds: Credentials) -> Result<Box<dyn DavSession>, EngineError> {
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

impl FakeSession {
    fn with_selected<T>(&self, f: impl FnOnce(&FakeFolder) -> T) -> Result<T, EngineError> {
        let st = self.state.lock().unwrap();
        let path = self.selected.as_ref().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let folder = st.folders.get(path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        Ok(f(folder))
    }
}

impl FakeBackend {
    fn dav_state<T>(&self, f: impl FnOnce(&mut FakeDav) -> Result<T, EngineError>) -> Result<T, EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.dav.reject {
            return Err(EngineError::Auth("fake calendar server said 403".into()));
        }
        f(&mut st.dav)
    }
}

#[async_trait]
impl DavSession for FakeBackend {
    async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, EngineError> {
        self.dav_state(|d| {
            d.starts.push(start.into());
            Ok(d.home.clone())
        })
    }

    async fn list_calendars(&self, _home: &str) -> Result<Vec<RemoteCalendar>, EngineError> {
        self.dav_state(|d| {
            Ok(d.calendars
                .iter()
                .map(|(url, c)| RemoteCalendar {
                    url: url.clone(),
                    name: c.name.clone(),
                    color: None,
                    ctag: Some(c.ctag.to_string()),
                })
                .collect())
        })
    }

    async fn list_events(&self, calendar: &str) -> Result<Vec<DavObject>, EngineError> {
        self.dav_state(|d| {
            d.lists += 1;
            if d.broken.contains(calendar) {
                return Err(EngineError::Server("500 broken calendar".into()));
            }
            let cal = d.calendars.get(calendar).ok_or_else(|| EngineError::Server("404".into()))?;
            Ok(cal
                .events
                .iter()
                .map(|(url, (etag, _))| DavObject { url: url.clone(), etag: etag.clone(), ics: None })
                .collect())
        })
    }

    async fn fetch_events(&self, calendar: &str, urls: &[String]) -> Result<Vec<DavObject>, EngineError> {
        self.dav_state(|d| {
            let cal = d.calendars.get(calendar).cloned().ok_or_else(|| EngineError::Server("404".into()))?;
            let out: Vec<DavObject> = urls
                .iter()
                .filter_map(|u| {
                    cal.events.get(u).map(|(etag, ics)| DavObject {
                        url: u.clone(),
                        etag: etag.clone(),
                        ics: Some(ics.clone()),
                    })
                })
                .collect();
            d.fetched += out.len() as u32;
            Ok(out)
        })
    }

    async fn save_event(
        &self,
        calendar: &str,
        existing: Option<&DavObject>,
        fields: &rustle_calendar::EventFields,
        change_times: bool,
    ) -> Result<DavObject, EngineError> {
        self.dav_state(|d| {
            if d.fail_writes {
                return Err(EngineError::Server("fake calendar server said 500".into()));
            }
            let now = chrono::Utc::now();
            let cal = d.calendars.get_mut(calendar).ok_or_else(|| EngineError::Server("404".into()))?;
            let (url, ics) = match existing {
                Some(old) => {
                    let current = cal.events.get(&old.url).map(|(etag, _)| etag);
                    if current != Some(&old.etag) {
                        return Err(EngineError::Server("this event was changed somewhere else".into()));
                    }
                    let ics = rustle_calendar::update_event_ics(
                        old.ics.as_deref().unwrap_or_default(),
                        fields,
                        change_times,
                        now,
                    );
                    (old.url.clone(), ics)
                }
                None => {
                    let uid = crate::calendar::new_uid();
                    (crate::calendar::event_url(calendar, &uid), rustle_calendar::new_event_ics(&uid, fields, now))
                }
            };
            d.next_etag += 1;
            d.writes += 1;
            let etag = format!("\"{}\"", d.next_etag);
            let cal = d.calendars.get_mut(calendar).expect("checked above");
            cal.ctag += 1;
            cal.events.insert(url.clone(), (etag.clone(), ics.clone()));
            Ok(DavObject { url, etag, ics: Some(ics) })
        })
    }

    async fn remove_event(&self, url: &str, _etag: &str) -> Result<(), EngineError> {
        self.dav_state(|d| {
            if d.fail_writes {
                return Err(EngineError::Server("fake calendar server said 500".into()));
            }
            d.writes += 1;
            for cal in d.calendars.values_mut() {
                if cal.events.remove(url).is_some() {
                    cal.ctag += 1;
                }
            }
            Ok(())
        })
    }
}

#[async_trait]
impl MailSession for FakeSession {
    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, EngineError> {
        let st = self.state.lock().unwrap();
        Ok(st
            .folders
            .iter()
            .map(|(path, f)| RemoteFolder {
                path: path.clone(),
                delimiter: Some("/".into()),
                role: f.role,
                selectable: !f.noselect,
                special_use: f.role.is_some(),
            })
            .collect())
    }

    async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        let slow = self.state.lock().unwrap().slow_open;
        if let Some(takes) = slow {
            tokio::time::sleep(takes).await;
        }
        let mut st = self.state.lock().unwrap();
        st.examined.push(path.to_string());
        if st.generation != self.generation && st.half_alive {
            return Err(EngineError::NotUnderstood("BAD User is authenticated but not connected".into()));
        }
        if st.generation != self.generation {
            return Err(if st.quiet_death {
                EngineError::Server("simulated broken line".into())
            } else {
                EngineError::Lost("connection closed by server".into())
            });
        }
        if let Some((_, left)) = st.lose_on.iter_mut().find(|(on, left)| on == path && *left > 0) {
            *left -= 1;
            // This connection is gone for good, as a real one would be.
            self.generation = u32::MAX;
            return Err(EngineError::Lost("simulated: connection cut off".into()));
        }
        if st.half_read.as_deref() == Some(path) {
            st.half_read = None;
            return Err(EngineError::Lost("simulated: answer could not be read".into()));
        }
        if st.fail_folder.as_deref() == Some(path) {
            return Err(st.failure(&format!("simulated failure on {path}")));
        }
        let f = st.folders.get(path).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        let (counted, looks) = if st.account_wide_modseq {
            (String::new(), st.folders.values().fold(0u64, |all, f| all.rotate_left(7) ^ fingerprint(f)))
        } else {
            (path.to_string(), fingerprint(f))
        };
        let f = f.clone();
        let fingerprint = match st.modseq_of.get(&counted) {
            Some((seen, modseq)) if *seen == looks => *modseq,
            _ => {
                st.modseq_clock += 1;
                let now = st.modseq_clock;
                st.modseq_of.insert(counted, (looks, now));
                now
            }
        };
        let status = RemoteFolderStatus {
            uid_validity: f.uid_validity,
            uid_next: Some(f.next_uid),
            exists: f.messages.len() as u32,
            highest_modseq: (!st.no_modseq).then_some(fingerprint),
        };
        let flags_now = f.messages.iter().map(|(uid, m)| (*uid, m.flags)).collect();
        st.flags_at.insert((path.to_string(), fingerprint), flags_now);
        drop(st);
        self.selected = Some(path.to_string());
        Ok(status)
    }

    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError> {
        self.state.lock().unwrap().uid_lists += 1;
        self.with_selected(|f| f.messages.keys().copied().collect())
    }

    async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, EngineError> {
        self.state.lock().unwrap().searches += 1;
        let wanted: fn(&Flags) -> bool = match key {
            "UNSEEN" => |f| !f.seen,
            "FLAGGED" => |f| f.flagged,
            other => return Err(EngineError::Server(format!("fake server: unknown search {other}"))),
        };
        self.with_selected(|f| f.messages.iter().filter(|(_, m)| wanted(&m.flags)).map(|(u, _)| *u).collect())
    }

    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError> {
        self.state.lock().unwrap().headers_fetched += uids.len() as u32;
        self.with_selected(|f| uids.iter().filter_map(|u| f.messages.get(u).cloned()).collect())
    }

    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError> {
        self.state.lock().unwrap().flag_fetches += 1;
        self.with_selected(|f| uids.iter().filter_map(|u| f.messages.get(u).map(|m| (*u, m.flags))).collect())
    }

    async fn fetch_flags_changed_since(&mut self, modseq: u64) -> Result<Vec<(u32, Flags)>, EngineError> {
        let slow = self.state.lock().unwrap().slow_changed_since;
        if let Some(takes) = slow {
            tokio::time::sleep(takes).await;
        }
        let mut st = self.state.lock().unwrap();
        st.changed_since_asks += 1;
        if st.no_changed_since {
            return Err(EngineError::Server("fake server: BAD unknown modifier CHANGEDSINCE".into()));
        }
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let then =
            st.flags_at.get(&(path.clone(), modseq)).cloned().ok_or_else(|| {
                EngineError::Server(format!("fake server: never reported counter {modseq} for {path}"))
            })?;
        let folder = st.folders.get(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        Ok(folder
            .messages
            .iter()
            .filter(|(uid, m)| then.get(uid) != Some(&m.flags))
            .map(|(uid, m)| (*uid, m.flags))
            .collect())
    }

    async fn select(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        self.examine(path).await
    }

    async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, EngineError> {
        {
            let mut st = self.state.lock().unwrap();
            if st.fail_actions {
                return Err(st.failure("simulated fetch failure"));
            }
            st.raw_fetches += 1;
        }
        self.with_selected(|f| f.raw.get(&uid).cloned())
    }

    async fn store_flags(&mut self, uids: &[u32], add: &[&str], remove: &[&str]) -> Result<(), EngineError> {
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated store failure"));
        }
        let f = st.folders.get_mut(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        for uid in uids {
            if let Some(m) = f.messages.get_mut(uid) {
                let mut names: Vec<&str> = Vec::new();
                let cur = m.flags;
                for (on, name) in [
                    (cur.seen, "\\Seen"),
                    (cur.flagged, "\\Flagged"),
                    (cur.answered, "\\Answered"),
                    (cur.deleted, "\\Deleted"),
                    (cur.draft, "\\Draft"),
                ] {
                    if on && !remove.contains(&name) {
                        names.push(name);
                    }
                }
                names.extend(add.iter().copied());
                m.flags = Flags::from_imap(names);
            }
        }
        Ok(())
    }

    async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated append failure"));
        }
        let f = st.folders.get_mut(path).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        let h = rustle_protocol::headers::parse(raw);
        let uid = f.next_uid;
        f.next_uid += 1;
        f.raw.insert(uid, raw.to_vec());
        f.messages.insert(
            uid,
            MessageHeaders {
                uid,
                subject: h.subject,
                from: h.from,
                to: h.to,
                date: h.date.unwrap_or(0),
                flags: Flags::from_imap(flags.iter().copied()),
                size: raw.len() as u32,
                message_id_header: h.message_id,
                has_attachments: h.has_attachments,
                references: h.references,
            },
        );
        Ok(())
    }

    async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), EngineError> {
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated move failure"));
        }
        if !st.folders.contains_key(dest) {
            return Err(EngineError::Server(format!("no folder {dest}")));
        }
        let mut moving = Vec::new();
        {
            let src = st.folders.get_mut(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
            for uid in uids {
                if let Some(m) = src.messages.remove(uid) {
                    moving.push((m, src.raw.remove(uid)));
                }
            }
        }
        let dst = st.folders.get_mut(dest).expect("checked above");
        for (mut m, raw) in moving {
            m.uid = dst.next_uid;
            dst.next_uid += 1;
            if let Some(raw) = raw {
                dst.raw.insert(m.uid, raw);
            }
            dst.messages.insert(m.uid, m);
        }
        Ok(())
    }

    async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), EngineError> {
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated expunge failure"));
        }
        let f = st.folders.get_mut(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        for uid in uids {
            f.messages.remove(uid);
            f.raw.remove(uid);
        }
        Ok(())
    }

    async fn create_folder(&mut self, path: &str) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated folder failure"));
        }
        if st.folders.contains_key(path) {
            return Err(EngineError::Server(format!("folder {path} already exists")));
        }
        let uid_validity = st.folders.len() as u32 + 100;
        st.folders.insert(
            path.into(),
            FakeFolder {
                noselect: false,
                role: None,
                uid_validity,
                next_uid: 1,
                messages: BTreeMap::new(),
                raw: BTreeMap::new(),
            },
        );
        Ok(())
    }

    async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated folder failure"));
        }
        if !st.folders.contains_key(from) {
            return Err(EngineError::Server(format!("no folder {from}")));
        }
        if self.selected.as_deref() == Some(from) {
            return Err(EngineError::Server(format!("folder {from} is open on this connection")));
        }
        if st.folders.contains_key(to) {
            return Err(EngineError::Server(format!("folder {to} already exists")));
        }
        let inside = format!("{from}/");
        let moving: Vec<String> = st.folders.keys().filter(|p| *p == from || p.starts_with(&inside)).cloned().collect();
        for old in moving {
            let folder = st.folders.remove(&old).expect("listed above");
            st.folders.insert(format!("{to}{}", &old[from.len()..]), folder);
        }
        Ok(())
    }

    async fn delete_folder(&mut self, path: &str) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated folder failure"));
        }
        if self.selected.as_deref() == Some(path) {
            return Err(EngineError::Server("the selected folder cannot be deleted".into()));
        }
        let inside = format!("{path}/");
        if st.folders.keys().any(|p| p.starts_with(&inside)) {
            return Err(EngineError::Server(format!("folder {path} has subfolders")));
        }
        st.folders.remove(path).map(|_| ()).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        if std::mem::take(&mut st.lose_delete_answer) {
            return Err(EngineError::Lost("simulated: connection cut off before the answer".into()));
        }
        Ok(())
    }

    async fn is_alive(&mut self) -> bool {
        let mut st = self.state.lock().unwrap();
        st.alive_asks += 1;
        st.generation == self.generation || st.half_alive
    }

    async fn can_idle(&mut self) -> Result<bool, EngineError> {
        Ok(!self.state.lock().unwrap().no_idle)
    }

    async fn idle(self: Box<Self>, max: Duration) -> Result<(Box<dyn MailSession>, bool), EngineError> {
        let before = self.with_selected(|f| (f.uid_validity, fingerprint(f)))?;
        self.state.lock().unwrap().idles += 1;
        let _waiting = Idling::start(&self.state);
        let give_up = tokio::time::Instant::now() + max;
        loop {
            if self.state.lock().unwrap().generation != self.generation {
                return Err(EngineError::Lost("connection closed by server".into()));
            }
            if self.with_selected(|f| (f.uid_validity, fingerprint(f)))? != before {
                return Ok((self, true));
            }
            if tokio::time::Instant::now() >= give_up {
                return Ok((self, false));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn logout(self: Box<Self>) {}
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        let mut st = self.state.lock().unwrap();
        st.open_connections = st.open_connections.saturating_sub(1);
    }
}

/// Counts a wait for news as "going on" until it ends, also when its task is stopped halfway.
struct Idling(Arc<Mutex<State>>);

impl Idling {
    fn start(state: &Arc<Mutex<State>>) -> Self {
        state.lock().unwrap().idling += 1;
        Self(state.clone())
    }
}

impl Drop for Idling {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).idling -= 1;
    }
}

/// A real server counts changes. Here a fingerprint of all mail and flags does the same job:
/// it differs whenever anything in the folder differs.
fn fingerprint(f: &FakeFolder) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (uid, m) in &f.messages {
        (uid, m.flags.to_bits()).hash(&mut h);
    }
    h.finish() >> 1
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

#[async_trait]
impl crate::contacts::ContactSession for FakeBackend {
    async fn find_home(&self, _start: &str) -> Result<Option<String>, EngineError> {
        let st = self.state.lock().unwrap();
        if st.contacts.reject {
            return Err(EngineError::Auth("fake address book said 403".into()));
        }
        Ok(st.contacts.home.clone())
    }

    async fn contact_versions(&self, _home: &str) -> Result<Vec<(String, String)>, EngineError> {
        let st = self.state.lock().unwrap();
        if st.contacts.reject {
            return Err(EngineError::Auth("fake address book said 403".into()));
        }
        Ok(st.contacts.cards.values().map(|c| (c.source.clone(), c.etag.clone())).collect())
    }

    async fn fetch_contacts(&self, sources: &[String]) -> Result<Vec<RemoteContact>, EngineError> {
        let mut st = self.state.lock().unwrap();
        let out: Vec<RemoteContact> = sources.iter().filter_map(|s| st.contacts.cards.get(s).cloned()).collect();
        st.contacts.fetched += out.len() as u32;
        Ok(out)
    }
}
