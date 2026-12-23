//! A thin, logged wrapper around `async-imap` with the few operations sync needs.

use std::time::Duration;

use async_imap::types::NameAttribute;
use rustle_accounts::Credentials;
use rustle_accounts::oauth::xoauth2_string;
use rustle_domain::folder_label;
use rustle_domain::{ALL_TAGS, Flags, FolderRole, MessageHeaders, Security, ServerConfig, any_tag_search};
use tokio::net::TcpStream;
use tracing::{debug, info, instrument, warn};

use crate::timeout::IdleTimeout;
use crate::tls::{MaybeTls, wrap_tls};
use crate::{ProtocolError, headers, server_words, uidset};

mod moving;
mod names;
mod selecting;
pub(crate) use names::{canonical_mailbox, encode_wire_mailbox, unescape_quoted, validate_search_key};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the server may stay silent in the middle of a command before we give up.
const IO_TIMEOUT: Duration = Duration::from_secs(90);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(3);
const GREETING_BUDGET: u64 = 256 * 1024;
const COMMAND_READ_BUDGET: u64 = 32 * 1024 * 1024;
const FETCH_BATCH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    pub path: String,
    pub delimiter: Option<String>,
    pub role: Option<FolderRole>,
    pub selectable: bool,
    /// The role came from the server's SPECIAL-USE flag, not from the name.
    pub special_use: bool,
}

/// When the server marks a folder as Trash (or Sent, ...) with a SPECIAL-USE flag,
/// other folders that only got that role from their name lose it. Gmail accounts
/// often have an old "Trash" label next to the real "[Gmail]/Bin".
pub fn settle_roles(folders: &mut [RemoteFolder]) {
    let flagged: Vec<FolderRole> = folders.iter().filter(|f| f.special_use).filter_map(|f| f.role).collect();
    for f in folders.iter_mut() {
        if !f.special_use && f.role.is_some_and(|r| r != FolderRole::Inbox && flagged.contains(&r)) {
            f.role = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFolderStatus {
    pub uid_validity: u32,
    pub uid_next: Option<u32>,
    pub exists: u32,
    /// A number the server raises on every change in the folder, flags included.
    /// Only servers with CONDSTORE send it.
    pub highest_modseq: Option<u64>,
}

impl RemoteFolderStatus {
    fn of(mb: &async_imap::types::Mailbox) -> Self {
        Self {
            uid_validity: mb.uid_validity.unwrap_or(0),
            uid_next: mb.uid_next,
            exists: mb.exists,
            highest_modseq: mb.highest_modseq,
        }
    }

    /// Two marks that differ only in their change counter: no mail came or went since `old`,
    /// only flags can be different. Gives the counter of `old`, to ask what changed after it.
    pub fn only_flags_since(old: &str, new: &str) -> Option<u64> {
        let (old_rest, old_modseq) = old.rsplit_once(':')?;
        let (new_rest, new_modseq) = new.rsplit_once(':')?;
        let (old_modseq, new_modseq) = (old_modseq.parse::<u64>().ok()?, new_modseq.parse::<u64>().ok()?);
        // A counter that went down (the mailbox was restored or moved) says nothing: read in
        // full. So does zero: "changed since 0" is not a question IMAP allows.
        (old_rest == new_rest && old_modseq > 0 && new_modseq > old_modseq).then_some(old_modseq)
    }

    /// A short text that stays the same as long as no mail came or went. With
    /// `highest_modseq` it also covers flags. `None`: this server gives too little to tell.
    pub fn mark(&self) -> Option<String> {
        let next = self.uid_next?;
        let modseq = self.highest_modseq.map_or("-".to_string(), |m| m.to_string());
        Some(format!("{}:{next}:{}:{modseq}", self.uid_validity, self.exists))
    }
}

/// How long the server gets to answer "are you there".
const ALIVE_WAIT: Duration = Duration::from_secs(5);
/// The biggest mail Rustle downloads and opens (100 MB). A broken or hostile
/// server could otherwise send hundreds of MB that are then unpacked to show it.
pub const MAX_MESSAGE: u32 = 100 * 1_048_576;
/// Room on top of the mail for the lines around it in the server's answer.
const FETCH_SLACK: u64 = 1_048_576;

pub struct ImapConnection {
    session: async_imap::Session<IdleTimeout<MaybeTls>>,
    host: String,
    /// MOVE, UIDPLUS, IDLE, Gmail (X-GM-EXT-1), and UTF8=ACCEPT, asked once per connection.
    caps: Option<ServerCaps>,
    /// True once `ENABLE UTF8=ACCEPT` succeeded on this connection.
    utf8_enabled: bool,
    /// The server said no to "which flags changed since": not asked again on this connection.
    changed_since_refused: bool,
    /// The server said BAD to the search for colour tags: not asked again on this connection.
    tag_search_refused: bool,
    /// The folder this connection has open, so opening it again can be skipped.
    open: Option<OpenFolder>,
    /// A folder was opened on this connection once. The server then stays in the Selected
    /// state (also after RENAME or DELETE), where ENABLE is not allowed (RFC 5161 §3.1).
    ever_selected: bool,
    /// The server told of new or removed mail in the open folder in the middle of another
    /// command. Such a line is not sent again, so the next wait for news ends at once.
    news: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ServerCaps {
    has_move: bool,
    uidplus: bool,
    idle: bool,
    gmail: bool,
    utf8_accept: bool,
    enable: bool,
}

/// A folder opened by `examine` (read-only) or `select` (read-write).
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFolder {
    path: String,
    writable: bool,
    status: RemoteFolderStatus,
    /// The colour tags (bits of `Flags::tags`) a keyword stays on here. Only `select` is told.
    keeps_tags: u16,
    /// The server listed what it keeps and no tag can be among it: none to search for.
    no_tags: bool,
}

/// The header lines the message list needs. Asking for these alone instead of the
/// whole header (often 5-20 KB of Received and DKIM lines) makes a sync much smaller.
pub const LIST_HEADER_FIELDS: &str =
    "BODY.PEEK[HEADER.FIELDS (DATE FROM TO CC SUBJECT MESSAGE-ID REFERENCES IN-REPLY-TO CONTENT-TYPE)]";

/// How a wait for news ([`ImapConnection::idle`]) ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEnd {
    /// News arrived during an earlier command. No IDLE was attempted.
    Pending,
    /// The server said something changed while waiting in IDLE.
    Changed,
    /// Nothing happened for the whole wait.
    Quiet,
}

struct XOAuth2(zeroize::Zeroizing<String>);

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> String {
        // A second challenge means the server sent an error as JSON; answer empty to finish.
        std::mem::take(&mut *self.0)
    }
}

/// Reject IMAP flags/keywords that could inject protocol syntax (CR/LF, parens, quotes, NUL, spaces).
pub(crate) fn validate_imap_flag(flag: &str) -> Result<(), ProtocolError> {
    let body = flag.strip_prefix('\\').unwrap_or(flag);
    if body.is_empty()
        || !body.bytes().all(|b| {
            b.is_ascii_graphic() && !matches!(b, b'(' | b')' | b'{' | b'}' | b'%' | b'*' | b'"' | b'\\' | b']')
        })
    {
        return Err(ProtocolError::Imap(async_imap::error::Error::Bad(format!("invalid IMAP flag: {flag:?}"))));
    }
    Ok(())
}

impl ImapConnection {
    pub async fn connect(server: &ServerConfig, username: &str, creds: &Credentials) -> Result<Self, ProtocolError> {
        Self::connect_with_timeout(server, username, creds, IO_TIMEOUT).await
    }

    /// Like [`connect`](Self::connect), with a chosen limit on how long the server may stay silent.
    // Not in the span: the user name (an address) and the whole server config; host and port say enough.
    #[instrument(skip(server, username, creds, io_timeout), fields(host = %server.host, port = server.port))]
    pub async fn connect_with_timeout(
        server: &ServerConfig,
        username: &str,
        creds: &Credentials,
        io_timeout: Duration,
    ) -> Result<Self, ProtocolError> {
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((server.host.as_str(), server.port)))
            .await
            .map_err(|_| ProtocolError::Timeout(CONNECT_TIMEOUT.as_secs()))?
            .map_err(|source| ProtocolError::Connect { host: server.host.clone(), port: server.port, source })?;
        let stream = match server.security {
            Security::Tls => {
                let tls = tokio::time::timeout(CONNECT_TIMEOUT, wrap_tls(tcp, &server.host))
                    .await
                    .map_err(|_| ProtocolError::Timeout(CONNECT_TIMEOUT.as_secs()))??;
                MaybeTls::Tls(Box::new(tls))
            }
            Security::Plain => {
                warn!("using an unencrypted IMAP connection");
                MaybeTls::Plain(tcp)
            }
            Security::StartTls => return Err(ProtocolError::Unsupported("IMAP STARTTLS; use port 993 with TLS")),
        };

        let mut transport = IdleTimeout::new(stream, io_timeout);
        transport.set_read_budget(Some(GREETING_BUDGET));
        let mut client = async_imap::Client::new(transport);
        let greeting = client.read_response().await.map_err(|source| ProtocolError::Connect {
            host: server.host.clone(),
            port: server.port,
            source: server_words::imap_io(source),
        })?;
        // The text of a greeting can hold the user's own IP address (Gmail does that), so it
        // is only written when someone asks for trace logs.
        debug!(got_one = greeting.is_some(), "server greeting");
        tracing::trace!(greeting = ?greeting.as_ref().map(|g| format!("{:?}", g.parsed())), "server greeting text");

        let mut session = match creds {
            Credentials::Password(pw) => {
                client.login(username, pw).await.map_err(|(e, _)| server_words::login(e, server))?
            }
            Credentials::OAuth2 { access_token } => client
                .authenticate("XOAUTH2", XOAuth2(xoauth2_string(username, access_token)))
                .await
                .map_err(|(e, _)| server_words::login(e, server))?,
        };
        session.as_mut().set_read_budget(Some(COMMAND_READ_BUDGET));
        info!("IMAP logged in");
        Ok(Self {
            session,
            host: server.host.clone(),
            caps: None,
            utf8_enabled: false,
            changed_since_refused: false,
            tag_search_refused: false,
            open: None,
            ever_selected: false,
            news: false,
        })
    }

    fn reset_budget(&mut self) {
        self.session.as_mut().set_read_budget(Some(COMMAND_READ_BUDGET));
    }

    async fn wire_mailbox<'a>(&mut self, path: &'a str) -> std::borrow::Cow<'a, str> {
        if !path.is_ascii() && !self.utf8_enabled && !self.ever_selected {
            let _ = self.caps().await;
        }
        encode_wire_mailbox(path, self.utf8_enabled)
    }

    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, ProtocolError> {
        use async_imap::imap_proto::{MailboxDatum, MailboxListData, Response};
        let mut folders: Vec<RemoteFolder> = Vec::new();
        let utf8_enabled = self.utf8_enabled;
        // Through `ask`: a refused list read as "no folders", and the sync then removed
        // every folder here, with its mail.
        self.ask("LIST \"\" *", |line| {
            // A folder without a name is none. The folder list starts its tree at the empty
            // name, so one such line made it walk in a circle without end.
            if let Response::MailboxData(MailboxDatum::List(MailboxListData { name_attributes, delimiter, name })) =
                line
                && !name.is_empty()
            {
                let flagged = role_from_attributes(name_attributes);
                let name = unescape_quoted(name);
                let delimiter = delimiter.as_deref().map(unescape_quoted);
                folders.push(RemoteFolder {
                    path: canonical_mailbox(&name, utf8_enabled),
                    delimiter: delimiter.as_deref().map(str::to_string),
                    role: flagged.or_else(|| listed_role(&name, delimiter.as_deref())),
                    selectable: !name_attributes.iter().any(|a| matches!(a, NameAttribute::NoSelect)),
                    special_use: flagged.is_some(),
                });
            }
        })
        .await?;
        // Every account has an inbox, so an empty list is a server that is not itself.
        if folders.is_empty() {
            return Err(async_imap::error::Error::No("the server listed no folders".into()).into());
        }
        settle_roles(&mut folders);
        debug!(count = folders.len(), "listed folders");
        Ok(folders)
    }

    /// Open a folder read-only.
    #[instrument(skip(self, path), fields(host = %self.host, path = %folder_label(path)))]
    pub async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, ProtocolError> {
        self.open = None;
        let wire = self.wire_mailbox(path).await.into_owned();
        self.reset_budget();
        self.ever_selected = true;
        self.news = false;
        let mb = self.session.examine(&wire).await?;
        let status = RemoteFolderStatus::of(&mb);
        debug!(?status, "examined");
        // A read-only folder says it keeps nothing, which says nothing about keywords.
        let no_tags = selecting::lists_no_tag(&mb.permanent_flags);
        self.open = Some(OpenFolder { path: path.to_string(), writable: false, status, keeps_tags: ALL_TAGS, no_tags });
        Ok(status)
    }

    /// Make `path` the open folder for reading, unless it already is (read-only or
    /// read-write). The status is from when it was opened: only `uid_validity` is
    /// sure to be current, as the server may not renumber an open folder.
    pub async fn open_read(&mut self, path: &str) -> Result<RemoteFolderStatus, ProtocolError> {
        match &self.open {
            Some(o) if o.path == path => {
                debug!("folder already open");
                Ok(o.status)
            }
            _ => self.examine(path).await,
        }
    }

    /// Like [`Self::open_read`], for changes: a folder open read-only is opened again read-write.
    pub async fn open_write(&mut self, path: &str) -> Result<RemoteFolderStatus, ProtocolError> {
        match &self.open {
            Some(o) if o.path == path && o.writable => {
                debug!("folder already open for changes");
                Ok(o.status)
            }
            _ => self.select(path).await,
        }
    }

    /// All UIDs in the selected folder, sorted.
    pub async fn all_uids(&mut self) -> Result<Vec<u32>, ProtocolError> {
        self.search_uids("ALL").await
    }

    /// Send a command and look at every line of its answer, the last one too. async-imap's
    /// own fetch and search stop before that line without reading it, so a server that
    /// says NO or BAD looks like one with nothing to tell: "no mail in this folder",
    /// "no flag changed". Here that is an error.
    async fn ask(
        &mut self,
        command: &str,
        each: impl FnMut(&async_imap::imap_proto::Response<'_>),
    ) -> Result<(), ProtocolError> {
        self.ask_with_budget(command, COMMAND_READ_BUDGET, each).await
    }

    async fn ask_with_budget(
        &mut self,
        command: &str,
        budget: u64,
        mut each: impl FnMut(&async_imap::imap_proto::Response<'_>),
    ) -> Result<(), ProtocolError> {
        use async_imap::error::Error as Imap;
        use async_imap::imap_proto::{Response, Status};
        self.session.as_mut().set_read_budget(Some(budget));
        let res = async {
            let tag = self.session.run_command(command).await?;
            loop {
                let line = match self.session.read_response().await {
                    Ok(Some(line)) => line,
                    Ok(None) => return Err(Imap::ConnectionLost.into()),
                    Err(e) => return Err(Imap::Io(e).into()),
                };
                match line.parsed() {
                    Response::Done { tag: of, status, outcome } if *of == tag => {
                        // The same shape as async-imap's own errors: the log mask finds `info:`.
                        let said = format!("code: {:?}, info: {:?}", outcome.code, outcome.information);
                        return match status {
                            Status::Ok => {
                                // COPYUID can be on the final tagged OK (RFC 4315).
                                each(line.parsed());
                                Ok(())
                            }
                            Status::No => Err(Imap::No(said).into()),
                            Status::Bad => Err(Imap::Bad(said).into()),
                            other => Err(Imap::Io(std::io::Error::other(format!("{other:?}: {said}"))).into()),
                        };
                    }
                    other => {
                        use async_imap::imap_proto::MailboxDatum;
                        if matches!(other, Response::MailboxData(MailboxDatum::Exists(_)) | Response::Expunge(_)) {
                            self.news = true;
                        }
                        each(other)
                    }
                }
            }
        }
        .await;
        self.session.as_mut().set_read_budget(Some(COMMAND_READ_BUDGET));
        res
    }

    /// Make a new folder and subscribe to it, so other mail programs show it too.
    #[instrument(skip(self, path), fields(host = %self.host, path = %folder_label(path)))]
    pub async fn create_folder(&mut self, path: &str) -> Result<(), ProtocolError> {
        let wire = self.wire_mailbox(path).await.into_owned();
        self.reset_budget();
        self.session.create(&wire).await?;
        self.reset_budget();
        if let Err(e) = self.session.subscribe(&wire).await {
            debug!(error = %server_words::imap(e), "could not subscribe to the new folder");
        }
        debug!("folder created");
        Ok(())
    }

    /// A temporary name and its reversal must leave the subscription list alone.
    #[instrument(skip(self, from, to), fields(host = %self.host, from = %folder_label(from), to = %folder_label(to)))]
    pub async fn rename_only(&mut self, from: &str, to: &str) -> Result<(), ProtocolError> {
        self.open = None;
        let wire_from = self.wire_mailbox(from).await.into_owned();
        let wire_to = self.wire_mailbox(to).await.into_owned();
        self.reset_budget();
        self.session.rename(&wire_from, &wire_to).await?;
        Ok(())
    }

    /// Check exact names locally so wildcards in a server-provided name are literal.
    pub async fn is_subscribed(&mut self, path: &str) -> Result<bool, ProtocolError> {
        use async_imap::imap_proto::{MailboxDatum, Response};
        let utf8 = self.utf8_enabled;
        let mut found = false;
        self.ask("LSUB \"\" *", |line| {
            // imap-proto decodes both LIST and LSUB as List.
            if let Response::MailboxData(MailboxDatum::List(data)) = line {
                found |= canonical_mailbox(&unescape_quoted(&data.name), utf8) == path;
            }
        })
        .await?;
        Ok(found)
    }

    pub async fn subscribe_folder(&mut self, path: &str) -> Result<(), ProtocolError> {
        let wire = self.wire_mailbox(path).await.into_owned();
        self.reset_budget();
        self.session.subscribe(&wire).await?;
        Ok(())
    }

    /// Best effort after a confirmed deletion or a user-requested rename.
    pub async fn unsubscribe_folder(&mut self, path: &str) {
        let wire = self.wire_mailbox(path).await.into_owned();
        self.reset_budget();
        let _ = self.session.unsubscribe(&wire).await;
    }

    /// Give a folder another name or place. The server moves its subfolders along.
    pub async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), ProtocolError> {
        self.rename_only(from, to).await?;
        self.unsubscribe_folder(from).await;
        if let Err(e) = self.subscribe_folder(to).await {
            debug!(error = %e, "could not subscribe to the renamed folder");
        }
        debug!("folder renamed");
        Ok(())
    }

    /// Delete a folder and the mail in it for good.
    #[instrument(skip(self, path), fields(host = %self.host, path = %folder_label(path)))]
    pub async fn delete_folder(&mut self, path: &str) -> Result<(), ProtocolError> {
        self.open = None;
        let wire = self.wire_mailbox(path).await.into_owned();
        self.reset_budget();
        self.session.delete(&wire).await?;
        self.reset_budget();
        let _ = self.session.unsubscribe(&wire).await;
        debug!("folder deleted");
        Ok(())
    }

    /// UIDs in the selected folder that match a simple search key such as `UNSEEN` or `FLAGGED`, sorted.
    pub async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, ProtocolError> {
        use async_imap::imap_proto::{MailboxDatum, Response};
        validate_search_key(key)?;
        let for_tags = key == any_tag_search();
        // None to find, or the server said it cannot look: the same answer, unasked.
        if for_tags && (self.tag_search_refused || self.open.as_ref().is_some_and(|o| o.no_tags)) {
            return Ok(Vec::new());
        }
        let mut uids: Vec<u32> = Vec::new();
        let asked = self
            .ask(&format!("UID SEARCH {key}"), |line| {
                if let Response::MailboxData(MailboxDatum::Search(found)) = line {
                    uids.extend(found.iter().copied());
                }
            })
            .await;
        if let Err(e) = asked {
            // Exchange knows no keyword but its own and says BAD. A NO can be about one folder.
            self.tag_search_refused |= for_tags && e.not_understood();
            return Err(e);
        }
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// Header data for the given UIDs in the selected folder.
    #[instrument(skip(self, uids), fields(host = %self.host, count = uids.len()))]
    pub async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, ProtocolError> {
        let labels = self.label_item().await?;
        let mut out = Vec::with_capacity(uids.len());
        for batch in uidset::chunks(uids, FETCH_BATCH) {
            // Through `ask`, so a refused fetch is an error and not "these mails are gone".
            let command = format!(
                "UID FETCH {} (UID FLAGS{labels} INTERNALDATE RFC822.SIZE {LIST_HEADER_FIELDS})",
                uidset::format(batch)
            );
            // A server may also tell about other mail meanwhile (a flag set elsewhere), or
            // split one answer: only the mails asked for count, each once, or such a line
            // would show up as an empty mail.
            let asked: std::collections::HashSet<u32> = batch.iter().copied().collect();
            let mut parts: Vec<HeaderPart> = Vec::with_capacity(batch.len());
            let asked_for = self.ask(&command, |line| {
                let Some(part) = HeaderPart::of(line).filter(|p| asked.contains(&p.uid)) else { return };
                match parts.iter_mut().find(|p| p.uid == part.uid) {
                    Some(earlier) => earlier.add(part),
                    None => parts.push(part),
                }
            });
            // A NO after part of the answer is an error too: kept, it would let the sync
            // take the folder as read, and the mails that did not come would stay away.
            asked_for.await?;
            out.extend(parts.into_iter().filter(HeaderPart::answers_the_question).map(HeaderPart::into_headers));
        }
        debug!(fetched = out.len(), "headers fetched");
        Ok(out)
    }

    /// Current flags for the given UIDs in the selected folder.
    #[instrument(skip(self, uids), fields(host = %self.host, count = uids.len()))]
    pub async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, ProtocolError> {
        let labels = self.label_item().await?;
        let mut out = Vec::with_capacity(uids.len());
        for batch in uidset::chunks(uids, 1000) {
            let command = format!("UID FETCH {} (UID FLAGS{labels})", uidset::format(batch));
            self.ask(&command, |line| out.extend(uid_and_flags(line))).await?;
        }
        Ok(out)
    }

    /// Flags of the mail in the selected folder that changed after `modseq` (CONDSTORE's
    /// CHANGEDSINCE). On a server that counts changes for the whole account (Gmail) this is
    /// empty for every folder the change was not in.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn fetch_flags_changed_since(&mut self, modseq: u64) -> Result<Vec<(u32, Flags)>, ProtocolError> {
        if self.changed_since_refused {
            return Err(ProtocolError::Unsupported("flags changed since"));
        }
        let labels = self.label_item().await?;
        let mut out: Vec<(u32, Flags)> = Vec::new();
        let command = format!("UID FETCH 1:* (UID FLAGS{labels}) (CHANGEDSINCE {modseq})");
        let asked = self.ask(&command, |line| out.extend(uid_and_flags(line)));
        match asked.await {
            Ok(()) => {}
            Err(ProtocolError::Imap(e)) => {
                // "I do not know that question" (BAD) is remembered, so a sync of many
                // folders asks it once. A NO or an odd answer can be about this one folder.
                // Should the BAD come from a session gone stale instead, the full read
                // that follows on this connection gets one too, and that one counts.
                self.changed_since_refused = matches!(e, async_imap::error::Error::Bad(_));
                return Err(e.into());
            }
            Err(e) => return Err(e),
        }
        debug!(changed = out.len(), "flags changed since the last look");
        Ok(out)
    }

    /// The full source of one message in the selected folder, without marking it read.
    /// At most [`MAX_MESSAGE`] + 1 bytes are asked for, whatever size the server
    /// claimed, so a longer mail shows as too big. A server that sends more than
    /// asked anyway is cut off a little past that (the connection is then gone).
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, ProtocolError> {
        let query = format!("(UID BODY.PEEK[]<0.{}>)", u64::from(MAX_MESSAGE) + 1);
        let mut raw = None;
        // Through `ask_with_budget`, so a refused fetch is an error and not "this mail is gone",
        // and the full message size budget is not overwritten by the smaller command budget.
        self.ask_with_budget(&format!("UID FETCH {uid} {query}"), u64::from(MAX_MESSAGE) + FETCH_SLACK, |line| {
            if raw.is_none() {
                raw = body_of(line, uid);
            }
        })
        .await?;
        debug!(bytes = raw.as_ref().map(Vec::len), "message source fetched");
        Ok(raw)
    }

    /// Add and remove flags on messages in the selected folder. Tags (names without a
    /// `\\`) are keywords, or labels on Gmail.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn store_flags(&mut self, uids: &[u32], add: &[&str], remove: &[&str]) -> Result<(), ProtocolError> {
        if uids.is_empty() {
            return Ok(());
        }
        for flag in add.iter().chain(remove.iter()) {
            validate_imap_flag(flag)?;
        }
        let gmail = self.caps().await?.gmail;
        let is_tag = |n: &&str| gmail && !n.starts_with('\\');
        // Gmail: a tag goes on as a label. It comes off as a label and as a keyword,
        // which another program may have set; a keyword left behind would bring it back.
        let add_labels: Vec<&str> = add.iter().copied().filter(is_tag).collect();
        let add: Vec<&str> = add.iter().copied().filter(|n| !is_tag(n)).collect();
        let remove_labels: Vec<&str> = remove.iter().copied().filter(is_tag).collect();
        let remove = remove.to_vec();
        for chunk in uidset::chunks(uids, 500) {
            let set = uidset::format(chunk);
            for (sign, item, names) in [
                ('+', "FLAGS.SILENT", &add),
                ('-', "FLAGS.SILENT", &remove),
                ('+', "X-GM-LABELS", &add_labels),
                ('-', "X-GM-LABELS", &remove_labels),
            ] {
                if !names.is_empty() {
                    // Through `ask`, so a server that refuses the change is heard.
                    self.ask(&format!("UID STORE {set} {sign}{item} ({})", names.join(" ")), |_| {}).await?;
                }
            }
        }
        debug!(?add, ?remove, labels_added = add_labels.len(), labels_removed = remove_labels.len(), "flags stored");
        Ok(())
    }

    /// " X-GM-LABELS" on Gmail, so a fetch also brings the labels (tags live there).
    async fn label_item(&mut self) -> Result<&'static str, ProtocolError> {
        Ok(if self.caps().await?.gmail { " X-GM-LABELS" } else { "" })
    }

    async fn caps(&mut self) -> Result<ServerCaps, ProtocolError> {
        if let Some(c) = self.caps {
            return Ok(c);
        }
        use async_imap::imap_proto::{Capability, Outcome, Response, ResponseCode};
        let mut c = ServerCaps::default();
        let mut saw_list = false;
        let mut record = |list: &[Capability<'_>]| {
            saw_list = true;
            for cap in list {
                if let Capability::Atom(atom) = cap {
                    if atom.eq_ignore_ascii_case("MOVE") {
                        c.has_move = true;
                    } else if atom.eq_ignore_ascii_case("UIDPLUS") {
                        c.uidplus = true;
                    } else if atom.eq_ignore_ascii_case("IDLE") {
                        c.idle = true;
                    } else if atom.eq_ignore_ascii_case("X-GM-EXT-1") {
                        c.gmail = true;
                    } else if atom.eq_ignore_ascii_case("UTF8=ACCEPT") {
                        c.utf8_accept = true;
                    } else if atom.eq_ignore_ascii_case("ENABLE") {
                        c.enable = true;
                    }
                }
            }
        };
        // Route through `ask` so a NO/BAD from a throttled server returns Err instead of
        // silently caching a partial capability list.
        self.ask("CAPABILITY", |line| match line {
            Response::Capabilities(list) => record(list),
            Response::Data { outcome: Outcome { code: Some(ResponseCode::Capabilities(list)), .. }, .. } => {
                record(list)
            }
            _ => {}
        })
        .await?;
        if !saw_list {
            return Err(async_imap::error::Error::No("server returned no CAPABILITY list".into()).into());
        }
        // RFC 5161 §3.1-3.2: ENABLE is only valid in the Authenticated state (before selecting a
        // mailbox), and only takes effect if the server confirms UTF8=ACCEPT in an ENABLED response.
        if c.utf8_accept && c.enable && !self.utf8_enabled && !self.ever_selected {
            let mut confirmed = false;
            if self
                .ask("ENABLE UTF8=ACCEPT", |line| {
                    // `* CAPABILITY` parses to the same type; only `* ENABLED` lacks IMAP4rev1.
                    if let Response::Capabilities(list) = line
                        && !list.contains(&Capability::Imap4rev1)
                        && list.iter().any(
                            |cap| matches!(cap, Capability::Atom(atom) if atom.eq_ignore_ascii_case("UTF8=ACCEPT")),
                        )
                    {
                        confirmed = true;
                    }
                })
                .await
                .is_ok()
                && confirmed
            {
                self.utf8_enabled = true;
            }
        }
        debug!(
            r#move = c.has_move,
            uidplus = c.uidplus,
            idle = c.idle,
            gmail = c.gmail,
            utf8 = self.utf8_enabled,
            "server capabilities"
        );
        self.caps = Some(c);
        Ok(c)
    }

    /// Is the connection still there? Asks the server for nothing (NOOP).
    pub async fn is_alive(&mut self) -> bool {
        matches!(tokio::time::timeout(ALIVE_WAIT, self.noop()).await, Ok(Ok(())))
    }

    /// Ask the server whether the connection still works.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn noop(&mut self) -> Result<(), ProtocolError> {
        self.ask("NOOP", |_| {}).await
    }

    /// Can this server tell us about new mail by itself (IMAP IDLE)?
    pub async fn can_idle(&mut self) -> Result<bool, ProtocolError> {
        Ok(self.caps().await?.idle)
    }

    /// Can the server remove just some messages (UIDPLUS)? Without it an expunge
    /// removes every message marked deleted in the folder, also other programs' ones.
    pub async fn can_expunge_some(&mut self) -> Result<bool, ProtocolError> {
        Ok(self.caps().await?.uidplus)
    }

    /// Wait until the server reports a change in the open folder, for at most `max`.
    ///
    /// Open the folder first (`examine`). An error means the connection is gone;
    /// it cannot be used again, which is why this takes the connection and hands it back.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn idle(self, max: Duration) -> Result<(Self, IdleEnd), ProtocolError> {
        if self.news {
            debug!("news came in during the last command; not waiting");
            return Ok((Self { news: false, ..self }, IdleEnd::Pending));
        }
        let Self { mut session, host, caps, utf8_enabled, open, ever_selected, .. } = self;
        let Self { changed_since_refused, tag_search_refused, .. } = self;
        session.as_mut().set_read_budget(Some(COMMAND_READ_BUDGET));
        let mut handle = session.idle();
        handle.init().await?;
        // While waiting the server is meant to be silent, far longer than in a normal command.
        let normal = handle.as_mut().read_limit();
        handle.as_mut().set_read_limit(max + normal);
        let outcome = {
            // `_stop` has to live as long as the wait: dropping it ends the wait.
            let (wait, _stop) = handle.wait_with_timeout(max);
            tokio::time::timeout(max, wait).await
        };
        handle.as_mut().set_read_limit(normal);
        let end = match outcome {
            Ok(Ok(async_imap::extensions::idle::IdleResponse::NewData(_))) => IdleEnd::Changed,
            Ok(Ok(_)) | Err(_) => IdleEnd::Quiet,
            Ok(Err(e)) => return Err(e.into()),
        };
        let mut session = handle.done().await?;
        session.as_mut().set_read_budget(Some(COMMAND_READ_BUDGET));
        debug!(?end, "wait for news ended");
        let after = Self {
            session,
            host,
            caps,
            utf8_enabled,
            changed_since_refused,
            tag_search_refused,
            open,
            ever_selected,
            news: false,
        };
        Ok((after, end))
    }

    /// Delete messages in the selected folder for good.
    #[instrument(skip(self, uids), fields(host = %self.host, count = uids.len()))]
    pub async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), ProtocolError> {
        if uids.is_empty() {
            return Ok(());
        }
        // Plain EXPUNGE also removes mail marked by other clients. Check before UID STORE.
        if !self.can_expunge_some().await? {
            return Err(ProtocolError::Unsupported("deleting individual messages safely requires UIDPLUS"));
        }
        for chunk in uidset::chunks(uids, 500) {
            let set = uidset::format(chunk);
            // Through `ask`: after a refused mark, the expunge below would delete nothing and say so.
            self.ask(&format!("UID STORE {set} +FLAGS.SILENT (\\Deleted)"), |_| {}).await?;
            self.ask(&format!("UID EXPUNGE {set}"), |_| {}).await?;
        }
        debug!("messages expunged");
        Ok(())
    }

    /// Store a message in a folder, e.g. a copy of sent mail in Sent.
    #[instrument(skip(self, path, raw), fields(host = %self.host, path = %folder_label(path), bytes = raw.len()))]
    pub async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), ProtocolError> {
        for flag in flags {
            validate_imap_flag(flag)?;
        }
        let wire = self.wire_mailbox(path).await.into_owned();
        let flags = (!flags.is_empty()).then(|| format!("({})", flags.join(" ")));
        self.reset_budget();
        self.session.append(&wire, flags.as_deref(), None, raw).await?;
        debug!("message appended");
        Ok(())
    }

    pub async fn logout(mut self) {
        self.reset_budget();
        match tokio::time::timeout(LOGOUT_TIMEOUT, self.session.logout()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => debug!(error = %server_words::imap(e), "logout failed (ignored)"),
            Err(_) => debug!("logout timed out (ignored)"),
        }
    }
}

/// The UID and flags in one line of a fetch answer, when it has both.
fn uid_and_flags(line: &async_imap::imap_proto::Response<'_>) -> Option<(u32, Flags)> {
    use async_imap::imap_proto::{AttributeValue, Response};
    let Response::Fetch(_, attributes) = line else { return None };
    let uid = attributes.iter().find_map(|a| match a {
        AttributeValue::Uid(uid) => Some(*uid),
        _ => None,
    })?;
    let mut flags = attributes.iter().find_map(|a| match a {
        AttributeValue::Flags(flags) => Some(Flags::from_imap(flags.iter().map(|f| f.as_ref()))),
        _ => None,
    })?;
    // Gmail's labels (asked for only there): a label with a tag's name is that tag.
    for a in attributes {
        if let AttributeValue::GmailLabels(labels) = a {
            for label in labels {
                flags = flags.with_tag_named(label);
            }
        }
    }
    Some((uid, flags))
}

/// What one line of a header fetch said about one mail. A server may split its answer
/// over more lines, or add a line of its own when a flag changes meanwhile.
struct HeaderPart {
    uid: u32,
    size: Option<u32>,
    flags: Option<Flags>,
    /// Colour tags from Gmail's labels (asked for only there).
    labels: Option<Flags>,
    arrived: Option<i64>,
    head: Option<Vec<u8>>,
}

impl HeaderPart {
    fn of(line: &async_imap::imap_proto::Response<'_>) -> Option<Self> {
        use async_imap::imap_proto::{AttributeValue, MessageSection, Response, SectionPath};
        let Response::Fetch(_, attributes) = line else { return None };
        let mut part = HeaderPart { uid: 0, size: None, flags: None, labels: None, arrived: None, head: None };
        let mut uid = None;
        for a in attributes {
            match a {
                AttributeValue::Uid(u) => uid = Some(*u),
                AttributeValue::Rfc822Size(s) => part.size = Some(*s),
                AttributeValue::Flags(f) => part.flags = Some(Flags::from_imap(f.iter().map(|f| f.as_ref()))),
                AttributeValue::GmailLabels(l) => {
                    part.labels = Some(l.iter().fold(Flags::default(), |f, label| f.with_tag_named(label)))
                }
                AttributeValue::InternalDate(d) => {
                    part.arrived = chrono::DateTime::parse_from_str(d, INTERNAL_DATE).ok().map(|d| d.timestamp())
                }
                AttributeValue::BodySection {
                    section: Some(SectionPath::Full(MessageSection::Header)),
                    data: Some(h),
                    ..
                }
                | AttributeValue::Rfc822Header(Some(h)) => part.head = part.head.or(Some(h.to_vec())),
                _ => {}
            }
        }
        part.uid = uid?;
        Some(part)
    }

    fn add(&mut self, more: HeaderPart) {
        self.size = self.size.or(more.size);
        self.flags = more.flags.or(self.flags);
        self.labels = more.labels.or(self.labels);
        self.arrived = self.arrived.or(more.arrived);
        self.head = self.head.take().or(more.head);
    }

    /// Something only the list's own question asks for: a line with flags alone is the
    /// server's news about a flag, not a mail.
    fn answers_the_question(&self) -> bool {
        self.head.is_some() || self.size.is_some() || self.arrived.is_some()
    }

    fn into_headers(self) -> MessageHeaders {
        let parsed = self.head.as_deref().map(headers::parse).unwrap_or_default();
        MessageHeaders {
            uid: self.uid,
            subject: parsed.subject,
            from: parsed.from,
            to: parsed.to,
            cc: parsed.cc,
            date: parsed.date.or(self.arrived).unwrap_or(0),
            flags: {
                let mut flags = self.flags.unwrap_or_default();
                flags.tags |= self.labels.map_or(0, |l| l.tags);
                flags
            },
            size: self.size.unwrap_or(0),
            message_id_header: parsed.message_id,
            has_attachments: parsed.has_attachments,
            references: parsed.references,
        }
    }
}

/// How a server writes when a mail arrived (INTERNALDATE).
const INTERNAL_DATE: &str = "%d-%b-%Y %H:%M:%S %z";

/// The whole mail in one line of a fetch answer, when the line is about `uid`.
fn body_of(line: &async_imap::imap_proto::Response<'_>, uid: u32) -> Option<Vec<u8>> {
    use async_imap::imap_proto::{AttributeValue, Response};
    let Response::Fetch(_, attributes) = line else { return None };
    if !attributes.iter().any(|a| matches!(a, AttributeValue::Uid(u) if *u == uid)) {
        return None;
    }
    attributes.iter().find_map(|a| match a {
        AttributeValue::BodySection { section: None, data: Some(body), .. } | AttributeValue::Rfc822(Some(body)) => {
            Some(body.to_vec())
        }
        _ => None,
    })
}

fn role_from_attributes(attrs: &[NameAttribute<'_>]) -> Option<FolderRole> {
    attrs.iter().find_map(|a| match a {
        NameAttribute::Sent => Some(FolderRole::Sent),
        NameAttribute::Drafts => Some(FolderRole::Drafts),
        NameAttribute::Trash => Some(FolderRole::Trash),
        NameAttribute::Junk => Some(FolderRole::Junk),
        NameAttribute::Archive => Some(FolderRole::Archive),
        NameAttribute::All => Some(FolderRole::All),
        _ => None,
    })
}

/// LIST supplies the hierarchy delimiter. A period in "Project.Spam" on a slash
/// server is just another character in the name.
fn listed_role(path: &str, delimiter: Option<&str>) -> Option<FolderRole> {
    let last = delimiter.filter(|d| !d.is_empty()).and_then(|d| path.rsplit_once(d)).map_or(path, |(_, s)| s);
    role_of_segment(path, last)
}

/// Fallback for servers without SPECIAL-USE (Telenet, older servers).
/// Covers English and Dutch names.
pub fn role_from_name(path: &str) -> Option<FolderRole> {
    role_of_segment(path, path.rsplit(['/', '.']).next().unwrap_or(path))
}

fn role_of_segment(path: &str, last: &str) -> Option<FolderRole> {
    if path.eq_ignore_ascii_case("INBOX") {
        return Some(FolderRole::Inbox);
    }
    Some(match last.to_lowercase().as_str() {
        "sent" | "sent items" | "sent mail" | "sent messages" | "verzonden" | "verzonden items" => FolderRole::Sent,
        "drafts" | "draft" | "concepten" => FolderRole::Drafts,
        "trash" | "deleted" | "deleted items" | "deleted messages" | "prullenbak" | "verwijderde items" => {
            FolderRole::Trash
        }
        "junk" | "spam" | "junk e-mail" | "junk email" | "ongewenste e-mail" => FolderRole::Junk,
        "archive" | "archief" => FolderRole::Archive,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
