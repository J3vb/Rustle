//! An in-memory mail server for tests and the offline demo.
//! Behaves like IMAP where it matters for sync: UIDs, UIDVALIDITY, flags, expunge.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rustle_accounts::Credentials;
use rustle_domain::{Account, Address, Flags, FolderRole, MessageHeaders};
use rustle_protocol::{RemoteFolder, RemoteFolderStatus};

use crate::EngineError;
use crate::backend::{MailBackend, MailSession};

#[derive(Debug, Clone)]
struct FakeFolder {
    role: Option<FolderRole>,
    uid_validity: u32,
    next_uid: u32,
    messages: BTreeMap<u32, MessageHeaders>,
}

#[derive(Debug, Default)]
struct State {
    folders: BTreeMap<String, FakeFolder>,
    reject_login: bool,
    connects: u32,
    fail_folder: Option<String>,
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
            role,
            uid_validity: 1,
            next_uid: 1,
            messages: BTreeMap::new(),
        });
    }

    pub fn remove_folder(&self, path: &str) {
        self.state.lock().unwrap().folders.remove(path);
    }

    /// Deliver a message; returns its UID.
    pub fn deliver(&self, path: &str, subject: &str, from: &str, date: i64) -> u32 {
        let mut st = self.state.lock().unwrap();
        let f = st.folders.get_mut(path).expect("no such fake folder");
        let uid = f.next_uid;
        f.next_uid += 1;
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
                message_id_header: Some(format!("<{uid}.{date}@fake>")),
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
        }
    }

    /// Simulate the server rebuilding a folder: new UIDVALIDITY, UIDs renumbered.
    pub fn reset_uid_validity(&self, path: &str) {
        let mut st = self.state.lock().unwrap();
        let f = st.folders.get_mut(path).expect("no such fake folder");
        f.uid_validity += 1;
        let old: Vec<_> = std::mem::take(&mut f.messages).into_values().collect();
        f.next_uid = 1;
        for mut m in old {
            m.uid = f.next_uid;
            f.next_uid += 1;
            f.messages.insert(m.uid, m);
        }
    }

    pub fn reject_login(&self, reject: bool) {
        self.state.lock().unwrap().reject_login = reject;
    }

    /// Make examining this folder fail, to test that one bad folder doesn't stop the rest.
    pub fn fail_folder(&self, path: Option<&str>) {
        self.state.lock().unwrap().fail_folder = path.map(str::to_string);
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
        b
    }
}

struct FakeSession {
    state: Arc<Mutex<State>>,
    selected: Option<String>,
}

#[async_trait]
impl MailBackend for FakeBackend {
    async fn connect(&self, _account: &Account, _creds: &Credentials) -> Result<Box<dyn MailSession>, EngineError> {
        let mut st = self.state.lock().unwrap();
        st.connects += 1;
        if st.reject_login {
            return Err(EngineError::Auth("fake server rejected login".into()));
        }
        Ok(Box::new(FakeSession { state: self.state.clone(), selected: None }))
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
                selectable: true,
            })
            .collect())
    }

    async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        let st = self.state.lock().unwrap();
        if st.fail_folder.as_deref() == Some(path) {
            return Err(EngineError::Server(format!("simulated failure on {path}")));
        }
        let f = st.folders.get(path).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        let status = RemoteFolderStatus {
            uid_validity: f.uid_validity,
            uid_next: Some(f.next_uid),
            exists: f.messages.len() as u32,
        };
        drop(st);
        self.selected = Some(path.to_string());
        Ok(status)
    }

    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError> {
        self.with_selected(|f| f.messages.keys().copied().collect())
    }

    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError> {
        self.with_selected(|f| uids.iter().filter_map(|u| f.messages.get(u).cloned()).collect())
    }

    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError> {
        self.with_selected(|f| uids.iter().filter_map(|u| f.messages.get(u).map(|m| (*u, m.flags))).collect())
    }

    async fn logout(self: Box<Self>) {}
}
