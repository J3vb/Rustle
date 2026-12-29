//! The plain records that cross to Kotlin.

use rustle_domain::{Account, Address, AuthKind, Folder, FolderRole, MessageSummary, Provider, Security, ServerConfig};

#[derive(Debug, Clone, uniffi::Record)]
pub struct AccountInfo {
    pub id: i64,
    pub name: String,
    pub email: String,
    /// The name of its colour on the computer, when it came from there.
    pub colour: Option<String>,
    /// Signs in with a password, not in the browser.
    pub password: bool,
    /// The server or the provider turned its login down: the user has to sign in again.
    pub needs_sign_in: bool,
    /// Only for an account whose servers can be changed.
    pub servers: Option<Servers>,
    /// Goes under new mail. Empty means none.
    pub signature: String,
}

impl From<&Account> for AccountInfo {
    fn from(a: &Account) -> Self {
        let config = &a.config;
        let password = config.auth == AuthKind::Password;
        let own_servers = password && config.provider == Provider::Custom;
        Self {
            id: a.id.0,
            name: config.display_name.clone(),
            email: config.email.clone(),
            colour: None,
            signature: String::new(),
            password,
            needs_sign_in: false,
            servers: own_servers
                .then(|| Servers { imap: config.imap.clone().into(), smtp: config.smtp.clone().into() }),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FolderInfo {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    /// "inbox", "sent", "drafts", "trash", "junk", "archive", "all" or nothing.
    pub role: Option<String>,
    pub unread: u32,
    pub total: u32,
    pub depth: u32,
    pub selectable: bool,
}

impl From<&Folder> for FolderInfo {
    fn from(f: &Folder) -> Self {
        Self {
            id: f.id.0,
            account_id: f.account_id.0,
            name: f.display_name(),
            role: f.role.map(|r| r.as_str().to_string()),
            unread: f.unread,
            total: f.total,
            depth: u32::try_from(f.depth()).unwrap_or(u32::MAX),
            selectable: f.selectable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Filter {
    All,
    Unread,
    Flagged,
    HasFiles,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MailRow {
    pub id: i64,
    pub folder_id: i64,
    /// The sender's name, or the address when there is no name. In Sent and Drafts:
    /// who the mail goes to.
    pub from: String,
    pub subject: String,
    /// The start of the text, on one line. Empty as long as the mail is not on the phone.
    pub preview: String,
    /// Unix seconds.
    pub date: i64,
    pub unread: bool,
    pub flagged: bool,
    pub has_files: bool,
    pub tags: Vec<Tag>,
}

impl MailRow {
    /// `folder` is the role of the folder the mail is in.
    pub(crate) fn new(m: &MessageSummary, folder: Option<FolderRole>) -> Self {
        let outgoing = matches!(folder, Some(FolderRole::Sent | FolderRole::Drafts));
        let who = if outgoing { m.to.first() } else { m.from.as_ref() };
        Self {
            id: m.id.0,
            folder_id: m.folder_id.0,
            from: who.map(|a| a.display().to_string()).unwrap_or_default(),
            subject: m.subject.clone(),
            preview: String::new(),
            date: m.date,
            unread: !m.flags.seen,
            flagged: m.flags.flagged,
            has_files: m.has_attachments,
            tags: crate::Mailbox::tags(m.flags.tags),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MailList {
    pub rows: Vec<MailRow>,
    /// Unread in the whole folder, not only in `rows`.
    pub unread: u32,
    /// There is more than `rows`, on this phone or still on the server.
    pub has_more: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FileInfo {
    pub index: u32,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Person {
    pub name: Option<String>,
    pub address: String,
    /// The account's own address.
    pub is_me: bool,
}

impl Person {
    pub(crate) fn new(a: &Address, own: &str) -> Self {
        Self { name: a.name.clone(), address: a.email.clone(), is_me: a.email.eq_ignore_ascii_case(own) }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct OpenMail {
    pub row: MailRow,
    pub from_address: String,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    /// A page that is safe to show in a web view with scripts and network off. Its
    /// pictures are asked for with [`crate::Mailbox::picture`].
    pub html: String,
    /// Web pictures were left out until the user allows them.
    pub pictures_hidden: bool,
    /// Why this mail looks like a scam, one sentence each. Empty when nothing was found.
    pub scam: Vec<String>,
    pub files: Vec<FileInfo>,
}

/// What [`crate::Mailbox::check_link`] found about a tapped link.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LinkCheck {
    /// The address to open. Nothing when it is not one that may be opened.
    pub address: Option<String>,
    /// The site it really goes to.
    pub site: String,
    /// Why to ask first. Empty: open it.
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Picture {
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct SyncStatus {
    pub running: bool,
    /// Unix seconds.
    pub last_check: Option<i64>,
    pub next_check: Option<i64>,
    pub error: Option<String>,
    pub needs_sign_in: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct NewMailInfo {
    pub id: i64,
    pub account: i64,
    pub from: String,
    pub subject: String,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum ServerSecurity {
    Tls,
    StartTls,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: ServerSecurity,
}

impl From<Server> for ServerConfig {
    fn from(s: Server) -> Self {
        let security = match s.security {
            ServerSecurity::Tls => Security::Tls,
            ServerSecurity::StartTls => Security::StartTls,
        };
        Self { host: s.host.trim().to_string(), port: s.port, security }
    }
}

/// The incoming and outgoing server of an address.
#[derive(Debug, Clone, uniffi::Record)]
pub struct Servers {
    pub imap: Server,
    pub smtp: Server,
}

impl From<ServerConfig> for Server {
    fn from(s: ServerConfig) -> Self {
        let security = match s.security {
            Security::StartTls => ServerSecurity::StartTls,
            // The known providers never ask for a connection without encryption.
            Security::Tls | Security::Plain => ServerSecurity::Tls,
        };
        Self { host: s.host, port: s.port, security }
    }
}

/// An account that signs in with a password.
#[derive(Clone, uniffi::Record)]
pub struct NewAccount {
    pub name: String,
    pub email: String,
    pub password: String,
    /// Left out: the servers Rustle knows for this address.
    pub imap: Option<Server>,
    pub smtp: Option<Server>,
}

impl std::fmt::Debug for NewAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NewAccount(..)")
    }
}

/// The colour tags, in the desktop's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Tag {
    Urgent,
    Work,
    Personal,
    ToDo,
    Later,
    Waiting,
    Family,
    Money,
    Travel,
}

const TAG_ORDER: [Tag; rustle_domain::TAGS.len()] =
    [Tag::Urgent, Tag::Work, Tag::Personal, Tag::ToDo, Tag::Later, Tag::Waiting, Tag::Family, Tag::Money, Tag::Travel];

impl Tag {
    pub(crate) fn place(self) -> u8 {
        self as u8
    }

    pub(crate) fn at(place: usize) -> Option<Self> {
        TAG_ORDER.get(place).copied()
    }
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum SearchPlace {
    Everywhere,
    Account {
        id: i64,
    },
    /// No folder: every Inbox together.
    Folder {
        id: Option<i64>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_the_desktops_in_the_same_order() {
        for (place, tag) in TAG_ORDER.iter().enumerate() {
            assert_eq!(usize::from(tag.place()), place);
            assert_eq!(format!("{tag:?}"), rustle_domain::TAGS[place].name);
        }
    }
}
