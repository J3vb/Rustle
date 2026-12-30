//! Plain data types shared by every Rustle crate. No I/O lives here.

mod rules;
pub use rules::{Rule, RuleAction, RuleField, RuleId, actions_for};
mod quoted;
pub use quoted::{InlinePicture, QuotedOriginal};
mod folder_label;
mod image;
mod scam;
pub use folder_label::folder_label;
pub use image::safe_image_mime;
pub use scam::ScamSign;

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FolderId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MessageId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CalendarId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DraftId(pub i64);

/// A saved copy from an edited or undone send. The bytes stay out of list queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub draft: DraftId,
    pub position: i64,
    pub filename: String,
    /// Local identity for an explicit re-pick of a recovered disk file.
    /// Never read this path for delivery. Only the immutable bytes are sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<std::path::PathBuf>,
}

/// Place a remaining disk file among the immutable parts of a restored forward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePlacement {
    pub saved_before: usize,
    /// Only an explicit choice in the editor can turn this into a saved attachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_copy: Option<DraftAttachment>,
}

/// The editor, server draft and outgoing message must agree, even for equal filenames.
/// Newly appended files and older drafts have no placement and follow all saved parts.
pub fn merge_attachments<T>(mut saved: Vec<T>, files: Vec<T>, placements: &[FilePlacement]) -> Vec<T> {
    if placements.is_empty() {
        saved.extend(files);
        return saved;
    }
    let count = saved.len();
    let mut remaining = saved.into_iter();
    let mut ordered = Vec::with_capacity(count + files.len());
    for (i, file) in files.into_iter().enumerate() {
        let before = placements.get(i).map_or(count, |p| p.saved_before);
        ordered.extend(remaining.by_ref().take(before.saturating_sub(ordered.len() - i)));
        ordered.push(file);
    }
    ordered.extend(remaining);
    ordered
}

// An unchanged draft from before file selection tracking must serialize
// identically: changing its stored JSON would cancel its pending upload.
fn initial_selection(value: &u64) -> bool {
    *value == 0
}

/// Before per-file tokens, a whole selection and each position within it
/// identified the original files. New picks have alphanumeric tokens instead.
pub fn legacy_file_tokens(selection: u64, count: usize) -> Vec<String> {
    (0..count).map(|i| format!("{selection}:{i}")).collect()
}

/// A message that is still being written, as the compose screen holds it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DraftContent {
    /// "new", "reply", "reply_all" or "forward".
    pub kind: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    /// The quoted or forwarded mail the body started with.
    pub tail: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub replying_to: Option<MessageId>,
    pub attachments_from: Option<MessageId>,
    /// The mail whose quote the body started with, for keeping its formatting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quoted: Option<MessageId>,
    /// With no source these are unavailable legacy attachments awaiting review.
    pub attachment_names: Vec<String>,
    /// Immutable copies from an earlier send, retained across local saves.
    pub saved_attachments: Vec<DraftAttachment>,
    /// Files from disk to attach.
    pub files: Vec<std::path::PathBuf>,
    /// Changes on explicit selection, even when reattaching a file at the same path.
    #[serde(skip_serializing_if = "initial_selection")]
    pub file_selection: u64,
    /// One identity per file, assigned on selection. Empty for unedited older drafts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub file_tokens: Vec<String>,
    /// Order of disk files relative to saved copies after partial recovery.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub file_placements: Vec<FilePlacement>,
    /// Bold, italic and underlined parts of the body: (start, end, marks) in
    /// bytes, marks 1 bold + 2 italic + 4 underline.
    pub marks: Vec<(usize, usize, u8)>,
    /// Words of the body that are a link: (start, end, address) in bytes. Only the phone makes these.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<(usize, usize, String)>,
    /// The address it is sent from when that is not the account's own (an alias).
    pub from: Option<Address>,
    /// When it was set to go out (Unix milliseconds), for a message taken back from the outbox.
    pub send_at: Option<i64>,
    /// Marks the copy of this draft in the server's Drafts folder (a header of that copy),
    /// so a newer copy can replace it and sending or discarding can remove it.
    pub server_token: Option<String>,
    /// The account whose Drafts folder has that copy. The draft here can move to another
    /// account (the sender was changed) before the copy follows.
    pub server_account: Option<AccountId>,
}

/// A draft as kept on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDraft {
    pub id: DraftId,
    pub account: AccountId,
    /// Unix time of the last change.
    pub updated_at: i64,
    pub content: DraftContent,
}

/// A calendar of an account, as kept locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    pub id: CalendarId,
    pub account_id: AccountId,
    /// Where it lives on the server.
    pub url: String,
    pub name: String,
    /// Like `#3A87AD` or `#3A87ADFF`, if the server has one.
    pub color: Option<String>,
    /// A web calendar the user subscribed to (an `.ics` link): read-only.
    pub web: bool,
    /// The server lets the user change its events. Outlook's holidays and birthdays do not.
    pub can_edit: bool,
    /// Where the server puts new events (Outlook says which).
    pub is_default: bool,
}

impl Calendar {
    /// A new event may start here.
    pub fn takes_new_events(&self) -> bool {
        !self.web && self.can_edit
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "account#{}", self.0)
    }
}

impl fmt::Display for FolderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "folder#{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Telenet,
    Gmail,
    Microsoft,
    Custom,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Telenet => "telenet",
            Provider::Gmail => "gmail",
            Provider::Microsoft => "microsoft",
            Provider::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "telenet" => Provider::Telenet,
            "gmail" => Provider::Gmail,
            "microsoft" => Provider::Microsoft,
            "custom" => Provider::Custom,
            _ => return None,
        })
    }
}

/// How the TCP connection is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Security {
    /// TLS from the first byte (IMAP 993, SMTP 465).
    Tls,
    /// Plain connect, then upgrade with STARTTLS (SMTP 587).
    StartTls,
    /// No encryption. Only for local test servers.
    Plain,
}

impl Security {
    pub fn as_str(self) -> &'static str {
        match self {
            Security::Tls => "tls",
            Security::StartTls => "starttls",
            Security::Plain => "plain",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "tls" => Security::Tls,
            "starttls" => Security::StartTls,
            "plain" => Security::Plain,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    Password,
    OAuth2,
}

impl AuthKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthKind::Password => "password",
            AuthKind::OAuth2 => "oauth2",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "password" => AuthKind::Password,
            "oauth2" => AuthKind::OAuth2,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

/// Everything needed to reach an account, except the secret itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub display_name: String,
    pub email: String,
    pub provider: Provider,
    pub username: String,
    pub auth: AuthKind,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub config: AccountConfig,
}

/// Well-known folder purposes, from IMAP SPECIAL-USE or the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    All,
}

impl FolderRole {
    pub fn as_str(self) -> &'static str {
        match self {
            FolderRole::Inbox => "inbox",
            FolderRole::Sent => "sent",
            FolderRole::Drafts => "drafts",
            FolderRole::Trash => "trash",
            FolderRole::Junk => "junk",
            FolderRole::Archive => "archive",
            FolderRole::All => "all",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "inbox" => FolderRole::Inbox,
            "sent" => FolderRole::Sent,
            "drafts" => FolderRole::Drafts,
            "trash" => FolderRole::Trash,
            "junk" => FolderRole::Junk,
            "archive" => FolderRole::Archive,
            "all" => FolderRole::All,
            _ => return None,
        })
    }

    /// Sort order in the folder list: Inbox first, then the usual suspects.
    pub fn sort_rank(role: Option<FolderRole>) -> u8 {
        match role {
            Some(FolderRole::Inbox) => 0,
            Some(FolderRole::Drafts) => 1,
            Some(FolderRole::Sent) => 2,
            Some(FolderRole::Archive) => 3,
            Some(FolderRole::All) => 4,
            Some(FolderRole::Junk) => 5,
            Some(FolderRole::Trash) => 6,
            None => 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: FolderId,
    pub account_id: AccountId,
    /// Full IMAP path, e.g. "INBOX" or "[Gmail]/Sent Mail".
    pub path: String,
    pub delimiter: Option<String>,
    pub role: Option<FolderRole>,
    pub uid_validity: Option<u32>,
    pub unread: u32,
    pub total: u32,
    /// False for folders that only hold other folders (IMAP \Noselect), like "[Gmail]".
    pub selectable: bool,
}

impl Folder {
    /// Last segment of the path, for display, with accented letters decoded.
    /// `path` itself stays as the server sent it, because that is what IMAP commands need.
    pub fn display_name(&self) -> String {
        let last = match &self.delimiter {
            Some(d) if !d.is_empty() => self.path.rsplit(d.as_str()).next().unwrap_or(&self.path),
            _ => &self.path,
        };
        Self::display_text(last)
    }

    /// The complete, decoded name for lists without a visible folder tree.
    pub fn display_path(&self) -> String {
        Self::display_text(&self.path)
    }

    /// Display a stored path, including a previous server’s move destination.
    pub fn display_text(path: &str) -> String {
        let decoded = decode_folder_name(path);
        let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
        let turns = |c: char| matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        decoded
            .chars()
            .filter(|c| !turns(*c))
            .map(|c| if breaks(c) { ' ' } else { c })
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// How deep the folder sits in the tree: 0 for top-level folders.
    pub fn depth(&self) -> usize {
        match &self.delimiter {
            Some(d) if !d.is_empty() => self.path.matches(d.as_str()).count(),
            _ => 0,
        }
    }
}

/// IMAP sends folder names in "modified UTF-7": `Verk&APY-ft` means `Verköft` and
/// `&-` means `&`. Anything that does not decode cleanly is kept as it came.
pub fn decode_folder_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('-') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let chunk = &after[..end];
        if chunk.is_empty() {
            out.push('&');
        } else if let Some(text) = decode_utf7_chunk(chunk) {
            out.push_str(&text);
        } else {
            out.push_str(&rest[start..start + chunk.len() + 2]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The other way round: a name the user typed, as IMAP wants it. Plain letters stay as
/// they are, `&` becomes `&-`, and everything else is packed as `&<base64 of UTF-16>-`.
pub fn encode_folder_name(name: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";
    fn flush(units: &mut Vec<u16>, out: &mut String) {
        if units.is_empty() {
            return;
        }
        out.push('&');
        let bytes: Vec<u8> = units.drain(..).flat_map(u16::to_be_bytes).collect();
        for chunk in bytes.chunks(3) {
            let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
            for i in 0..=chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out.push('-');
    }
    let mut out = String::with_capacity(name.len());
    let mut units = Vec::new();
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut units, &mut out);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            units.extend(c.encode_utf16(&mut [0; 2]).iter().copied());
        }
    }
    flush(&mut units, &mut out);
    out
}

/// One `&...-` part: base64 (with `,` for `/`) of UTF-16 text.
fn decode_utf7_chunk(chunk: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(chunk.len());
    let (mut bits, mut count) = (0u32, 0u32);
    for c in chunk.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b',' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    if bytes.is_empty() || bytes.len() % 2 != 0 || count >= 6 || bits != 0 {
        return None;
    }
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|p| u16::from_be_bytes(*p)).collect();
    String::from_utf16(&units).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub deleted: bool,
    pub draft: bool,
    /// Colour tags: bit `i` is `TAGS[i]`.
    #[serde(default)]
    pub tags: u16,
}

/// Every colour tag, as bits of [`Flags::tags`].
pub const ALL_TAGS: u16 = (1 << TAGS.len()) - 1;

const TAG_MASK: i64 = ALL_TAGS as i64;

/// One colour tag. On the server it is an IMAP keyword with this name; on Gmail a
/// label with this name, so Gmail on the web shows the same tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag {
    pub name: &'static str,
    /// 0xRRGGBB.
    pub color: u32,
}

/// The nine colour tags, keys 1 to 9. The names are plain words (IMAP atoms): they go
/// to the server as they are.
pub const TAGS: [Tag; 9] = [
    Tag { name: "Urgent", color: 0xe5484d },
    Tag { name: "Work", color: 0xf76b15 },
    Tag { name: "Personal", color: 0xffc53d },
    Tag { name: "ToDo", color: 0x30a46c },
    Tag { name: "Later", color: 0x0090ff },
    Tag { name: "Waiting", color: 0x8e4ec6 },
    Tag { name: "Family", color: 0xd6409f },
    Tag { name: "Money", color: 0x12a594 },
    Tag { name: "Travel", color: 0xad7f58 },
];

/// An IMAP search for mail with any of the tags as a keyword:
/// `OR KEYWORD Urgent OR KEYWORD Work … KEYWORD Travel`.
pub fn any_tag_search() -> String {
    let mut out = String::new();
    for (i, t) in TAGS.iter().enumerate() {
        if i + 1 < TAGS.len() {
            out.push_str("OR ");
        }
        out.push_str("KEYWORD ");
        out.push_str(t.name);
        if i + 1 < TAGS.len() {
            out.push(' ');
        }
    }
    out
}

/// Which tag a server keyword or Gmail label stands for (case does not matter).
pub fn tag_index(name: &str) -> Option<usize> {
    TAGS.iter().position(|t| t.name.eq_ignore_ascii_case(name))
}

impl Flags {
    /// Parse IMAP flag strings like `\Seen`. Unknown flags are ignored.
    pub fn from_imap<'a>(flags: impl IntoIterator<Item = &'a str>) -> Self {
        let mut out = Flags::default();
        for f in flags {
            match f.to_ascii_lowercase().as_str() {
                "\\seen" => out.seen = true,
                "\\flagged" => out.flagged = true,
                "\\answered" => out.answered = true,
                "\\deleted" => out.deleted = true,
                "\\draft" => out.draft = true,
                _ => {
                    if let Some(i) = tag_index(f) {
                        out.tags |= 1 << i;
                    }
                }
            }
        }
        out
    }

    /// Set the tag with this keyword or label name, if it is one of ours.
    pub fn with_tag_named(self, name: &str) -> Self {
        match tag_index(name) {
            Some(i) => self.with_tag(i, true),
            None => self,
        }
    }

    pub fn has_tag(self, ix: usize) -> bool {
        ix < TAGS.len() && self.tags & (1 << ix) != 0
    }

    /// Is any tag of these flags among `tags` (bits like [`Flags::tags`])?
    pub fn has_tags_in(self, tags: u16) -> bool {
        self.tags & tags != 0
    }

    pub fn with_tag(mut self, ix: usize, on: bool) -> Self {
        if ix < TAGS.len() {
            if on {
                self.tags |= 1 << ix;
            } else {
                self.tags &= !(1 << ix);
            }
        }
        self
    }

    /// The tags that are set, in key order.
    pub fn tag_list(self) -> impl Iterator<Item = (usize, Tag)> {
        TAGS.into_iter().enumerate().filter(move |(i, _)| self.has_tag(*i))
    }

    pub fn to_bits(self) -> i64 {
        (self.seen as i64)
            | (self.flagged as i64) << 1
            | (self.answered as i64) << 2
            | (self.deleted as i64) << 3
            | (self.draft as i64) << 4
            | (self.tags as i64 & TAG_MASK) << 8
    }

    pub fn from_bits(bits: i64) -> Self {
        Flags {
            seen: bits & 1 != 0,
            flagged: bits & 2 != 0,
            answered: bits & 4 != 0,
            deleted: bits & 8 != 0,
            draft: bits & 16 != 0,
            tags: ((bits >> 8) & TAG_MASK) as u16,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn display(&self) -> &str {
        self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.email)
    }
}

/// Header-level info about a message, as shown in the message list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSummary {
    pub id: MessageId,
    pub folder_id: FolderId,
    pub uid: u32,
    pub subject: String,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    /// Unix seconds.
    pub date: i64,
    pub flags: Flags,
    pub size: u32,
    pub message_id_header: Option<String>,
    /// The message carries files (shown as a paperclip). From the headers it is a
    /// good guess; once the message was opened it is exact.
    pub has_attachments: bool,
    /// The conversation this message belongs to: mail that answers each other
    /// shares the number. A message on its own has a number nobody else has.
    pub thread: i64,
}

/// A message that just arrived in an Inbox and is still unread: what a "new mail" notice shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMail {
    pub message: MessageId,
    pub folder: FolderId,
    /// The sender's name, or their address when there is no name.
    pub from: String,
    pub subject: String,
}

/// Header data for one message as it comes off the server, before it has a local id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageHeaders {
    pub uid: u32,
    pub subject: String,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub date: i64,
    pub flags: Flags,
    pub size: u32,
    pub message_id_header: Option<String>,
    /// The message carries files (shown as a paperclip). From the headers it is a
    /// good guess; once the message was opened it is exact.
    pub has_attachments: bool,
    /// The Message-IDs this mail answers (its References and In-Reply-To headers),
    /// in `<id>` form. They tie a reply to its conversation.
    pub references: Vec<String>,
}

/// What stays of a subject when the "Re:" and "Fwd:" in front are taken off, in
/// lower case. Two mails are only put in one conversation when this is the same,
/// like Gmail does: a new subject starts a new conversation.
pub fn subject_key(subject: &str) -> String {
    const PREFIXES: [&str; 12] = ["re", "fw", "fwd", "aw", "antw", "doorst", "tr", "sv", "vs", "wg", "rif", "r"];
    let mut rest = subject.trim();
    while let Some((head, tail)) = rest.split_once(':') {
        // "Re", "RE[2]", "Re (3)" all count.
        let word = head.trim().trim_end_matches(|c: char| c.is_ascii_digit() || "[]() ".contains(c));
        if !PREFIXES.iter().any(|p| word.eq_ignore_ascii_case(p)) {
            break;
        }
        rest = tail.trim_start();
    }
    rest.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// Position among the message's attachments, used to fetch its bytes later.
    pub index: usize,
    pub filename: String,
    pub mime: String,
    pub size: usize,
}

/// A run of text with one style inside a body line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// Where the text links to, if it is a link.
    pub link: Option<String>,
}

/// A picture in the body. `src` is `cid:<id>` for a picture sent with the
/// message, or an `http(s)` address for one on the web.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BodyImage {
    pub src: String,
    pub alt: String,
    pub link: Option<String>,
}

/// One paragraph of a message body, as the reading pane shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BodyLine {
    pub spans: Vec<Span>,
    /// How many levels of quoted reply this line is in (0 = not quoted).
    pub quote: u8,
    pub heading: bool,
    /// When set, this line is a picture (and `spans` is empty).
    pub image: Option<BodyImage>,
}

impl BodyLine {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    pub fn is_blank(&self) -> bool {
        self.image.is_none() && self.spans.iter().all(|s| s.text.trim().is_empty())
    }
}

/// The readable content of a message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageBody {
    /// Visible copy recipients, available after the message is downloaded.
    pub cc: Vec<Address>,
    /// Plain text version, for quoting in replies and for search. Quoted lines start with "> ".
    pub text: String,
    /// What the reading pane draws: paragraphs with bold, italic, links and quote depth.
    pub lines: Vec<BodyLine>,
    /// True if the content was made from HTML.
    pub from_html: bool,
    pub attachments: Vec<AttachmentInfo>,
    /// The calendar text (`.ics`) of a meeting invitation in this mail, if it has one.
    pub invite: Option<String>,
    /// How to leave the mailing list this mail came from, if it says.
    pub unsubscribe: Option<Unsubscribe>,
    /// Why this mail may be a scam. Empty when nothing was found.
    pub scam: Vec<ScamSign>,
}

/// The ways a mail offers to leave its mailing list (`List-Unsubscribe`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Unsubscribe {
    /// An `https` address that unsubscribes with one POST, without a web page
    /// (`List-Unsubscribe-Post: List-Unsubscribe=One-Click`, RFC 8058).
    pub one_click: Option<String>,
    /// A web page (`http`/`https`) where you unsubscribe yourself.
    pub web: Option<String>,
    /// A `mailto:` address: a mail to it unsubscribes.
    pub mail: Option<String>,
}

/// Where a message lives on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageLocation {
    pub account: AccountId,
    pub folder: FolderId,
    pub folder_path: String,
    pub uid: u32,
    pub uid_validity: Option<u32>,
}

#[cfg(test)]
mod tests;

/// A password or token on its way to the secret store. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// A message the user wrote, ready to send.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OutgoingDraft {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// People who get the message without the others seeing their address.
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// The same text as HTML, when it has bold, italic, underline or a list.
    /// It is sent next to the plain text; without it the mail is plain text only.
    pub html: Option<String>,
    /// Message-ID of the message being answered, for threading.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Mark this message as answered once sent.
    pub replying_to: Option<MessageId>,
    /// Send along the attachments of this (forwarded) message.
    pub attachments_from: Option<MessageId>,
    /// Immutable parts kept by the draft until the new outbox row owns its copies.
    pub saved_attachments: Vec<DraftAttachment>,
    /// Files from disk to attach. The engine reads them when queuing.
    pub files: Vec<std::path::PathBuf>,
    /// Changes on explicit selection, even when reattaching a file at the same path.
    #[serde(skip_serializing_if = "initial_selection")]
    pub file_selection: u64,
    /// Only needed to tie a server draft snapshot to the editor's exact file picks.
    #[serde(skip)]
    pub file_tokens: Vec<String>,
    /// Applied once, before the outbox or a pending upload freezes the ordered parts.
    #[serde(skip)]
    pub file_placements: Vec<FilePlacement>,
    /// The answer to a meeting invitation, sent next to the text so the
    /// organizer's calendar program can read it.
    pub calendar: Option<CalendarPart>,
    /// Send no earlier than this (Unix time in milliseconds); `None` sends right away.
    pub send_at: Option<i64>,
    /// The app added this deadline for Undo when the user chose to send immediately.
    pub undo_delay: bool,
    /// Send as another address of the account (an alias). `None`: the account's own address.
    pub from: Option<Address>,
    /// Stable Message-ID persisted when queued in the outbox so retries never mint duplicates.
    pub message_id: Option<String>,
    /// The draft on this computer the message was written in, as it was when Send was pressed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_draft: Option<DraftId>,
    /// Identifies one editor close, including while its files are still being read.
    /// Only needed to admit a server draft job. Never part of saved mail or retries.
    #[serde(skip)]
    pub upload_revision: Option<String>,
    /// The mail answered or forwarded, when its quote was left as it was: the engine
    /// puts the mail's own formatting under the new text when it queues the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quoted: Option<QuotedOriginal>,
    /// Pictures the HTML shows from inside the message.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<InlinePicture>,
}

impl OutgoingDraft {
    /// A forward can contribute more than one file.
    pub fn minimum_attachments(&self) -> usize {
        self.files.len() + self.saved_attachments.len() + usize::from(self.attachments_from.is_some())
    }
}

/// Calendar text inside a mail, with what the receiver should do with it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CalendarPart {
    /// `REPLY` for an answer to an invitation.
    pub method: String,
    pub ics: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OutboxId(pub i64);

/// Where a message in the outbox stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxState {
    /// Will be sent (again) by itself, at `next_try_at`.
    Waiting,
    /// Being sent right now.
    Sending,
    /// Sending did not work and trying again will not help: the user has to
    /// change the message or delete it.
    Stopped,
    /// The account has to be signed in again first.
    SignIn,
}

impl OutboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            OutboxState::Waiting => "waiting",
            OutboxState::Sending => "sending",
            OutboxState::Stopped => "stopped",
            OutboxState::SignIn => "sign_in",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name {
            "sending" => OutboxState::Sending,
            "stopped" => OutboxState::Stopped,
            "sign_in" => OutboxState::SignIn,
            _ => OutboxState::Waiting,
        }
    }
}

/// A message on its way out: kept until the mail server has taken it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    pub id: OutboxId,
    pub account: AccountId,
    pub draft: OutgoingDraft,
    /// The compose screen as it was, so the message can be changed again.
    pub source: Option<DraftContent>,
    pub state: OutboxState,
    /// How often sending was tried.
    pub attempts: u32,
    /// Why the last try failed, in words for the user.
    pub last_error: Option<String>,
    /// Unix time of the next try (for `Waiting`).
    pub next_try_at: i64,
    /// Earliest send time (Unix milliseconds), including Undo. Send now resets this to zero.
    pub send_at: i64,
    pub created_at: i64,
}

impl OutboxItem {
    /// The time to restore on Change. In 0.3.0 the editor could omit a real
    /// schedule. Keep the queue time unless we know it was just an Undo delay.
    pub fn scheduled_at(&self) -> Option<i64> {
        (self.send_at > 0 && !self.draft.undo_delay).then_some(self.send_at)
    }
}

/// A file to attach to an outgoing message.
#[derive(Clone, PartialEq, Eq)]
pub struct OutgoingAttachment {
    pub filename: String,
    pub mime: String,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for OutgoingAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OutgoingAttachment({}, {}, {} bytes)", self.filename, self.mime, self.data.len())
    }
}
