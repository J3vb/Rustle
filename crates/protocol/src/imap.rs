//! A thin, logged wrapper around `async-imap` with the few operations sync needs.

use std::time::Duration;

use async_imap::types::{Fetch, Flag, NameAttribute};
use futures::TryStreamExt;
use rustle_accounts::Credentials;
use rustle_accounts::oauth::xoauth2_string;
use rustle_domain::{Flags, FolderRole, MessageHeaders, Security, ServerConfig};
use tokio::net::TcpStream;
use tracing::{debug, info, instrument, warn};

use crate::timeout::IdleTimeout;
use crate::tls::{MaybeTls, wrap_tls};
use crate::{ProtocolError, headers, uidset};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the server may stay silent in the middle of a command before we give up.
const IO_TIMEOUT: Duration = Duration::from_secs(90);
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

    /// A short text that stays the same as long as no mail came or went. With
    /// `highest_modseq` it also covers flags. `None`: this server gives too little to tell.
    pub fn mark(&self) -> Option<String> {
        let next = self.uid_next?;
        let modseq = self.highest_modseq.map_or("-".to_string(), |m| m.to_string());
        Some(format!("{}:{next}:{}:{modseq}", self.uid_validity, self.exists))
    }
}

pub struct ImapConnection {
    session: async_imap::Session<IdleTimeout<MaybeTls>>,
    host: String,
    /// (MOVE, UIDPLUS, IDLE) support, asked once per connection.
    /// MOVE, UIDPLUS, IDLE, and Gmail's own commands (X-GM-EXT-1).
    caps: Option<(bool, bool, bool, bool)>,
    /// The folder this connection has open, so opening it again can be skipped.
    open: Option<OpenFolder>,
}

/// A folder opened by `examine` (read-only) or `select` (read-write).
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFolder {
    path: String,
    writable: bool,
    status: RemoteFolderStatus,
}

/// The header lines the message list needs. Asking for these alone instead of the
/// whole header (often 5-20 KB of Received and DKIM lines) makes a sync much smaller.
pub const LIST_HEADER_FIELDS: &str =
    "BODY.PEEK[HEADER.FIELDS (DATE FROM TO SUBJECT MESSAGE-ID REFERENCES IN-REPLY-TO CONTENT-TYPE)]";

/// How a wait for news ([`ImapConnection::idle`]) ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEnd {
    /// The server said something changed in the open folder.
    Changed,
    /// Nothing happened for the whole wait.
    Quiet,
}

struct XOAuth2(String);

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> String {
        // A second challenge means the server sent an error as JSON; answer empty to finish.
        std::mem::take(&mut self.0)
    }
}

/// Only a "no" from the server means the password or token is wrong. A dropped or
/// silent connection during login is a network problem, not a reason to sign in again.
fn login_error(e: async_imap::error::Error) -> ProtocolError {
    use async_imap::error::Error;
    match e {
        Error::No(_) | Error::Bad(_) => ProtocolError::Auth(e.to_string()),
        other => ProtocolError::Imap(other),
    }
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

        let mut client = async_imap::Client::new(IdleTimeout::new(stream, io_timeout));
        let greeting = client.read_response().await.map_err(|source| ProtocolError::Connect {
            host: server.host.clone(),
            port: server.port,
            source,
        })?;
        // The text of a greeting can hold the user's own IP address (Gmail does that), so it
        // is only written when someone asks for trace logs.
        debug!(got_one = greeting.is_some(), "server greeting");
        tracing::trace!(greeting = ?greeting.as_ref().map(|g| format!("{:?}", g.parsed())), "server greeting text");

        let session = match creds {
            Credentials::Password(pw) => client.login(username, pw).await.map_err(|(e, _)| login_error(e))?,
            Credentials::OAuth2 { access_token } => client
                .authenticate("XOAUTH2", XOAuth2(xoauth2_string(username, access_token)))
                .await
                .map_err(|(e, _)| login_error(e))?,
        };
        info!("IMAP logged in");
        Ok(Self { session, host: server.host.clone(), caps: None, open: None })
    }

    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, ProtocolError> {
        let names: Vec<_> = self.session.list(Some(""), Some("*")).await?.try_collect().await?;
        let folders: Vec<RemoteFolder> = names
            .iter()
            .map(|n| {
                let attrs = n.attributes();
                let flagged = role_from_attributes(attrs);
                RemoteFolder {
                    path: n.name().to_string(),
                    delimiter: n.delimiter().map(str::to_string),
                    role: flagged.or_else(|| role_from_name(n.name())),
                    selectable: !attrs.iter().any(|a| matches!(a, NameAttribute::NoSelect)),
                    special_use: flagged.is_some(),
                }
            })
            .collect();
        let mut folders = folders;
        settle_roles(&mut folders);
        debug!(count = folders.len(), "listed folders");
        Ok(folders)
    }

    /// Open a folder read-only.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, ProtocolError> {
        self.open = None;
        let mb = self.session.examine(path).await?;
        let status = RemoteFolderStatus::of(&mb);
        debug!(?status, "examined");
        self.open = Some(OpenFolder { path: path.to_string(), writable: false, status });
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
        let mut uids: Vec<u32> = self.session.uid_search("ALL").await?.into_iter().collect();
        uids.sort_unstable();
        Ok(uids)
    }

    /// Make a new folder and subscribe to it, so other mail programs show it too.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn create_folder(&mut self, path: &str) -> Result<(), ProtocolError> {
        self.session.create(path).await?;
        if let Err(e) = self.session.subscribe(path).await {
            debug!(error = %e, "could not subscribe to the new folder");
        }
        debug!("folder created");
        Ok(())
    }

    /// Give a folder another name or place. The server moves its subfolders along.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), ProtocolError> {
        self.open = None;
        self.session.rename(from, to).await?;
        let _ = self.session.unsubscribe(from).await;
        if let Err(e) = self.session.subscribe(to).await {
            debug!(error = %e, "could not subscribe to the renamed folder");
        }
        debug!("folder renamed");
        Ok(())
    }

    /// Delete a folder and the mail in it for good.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn delete_folder(&mut self, path: &str) -> Result<(), ProtocolError> {
        self.open = None;
        self.session.delete(path).await?;
        let _ = self.session.unsubscribe(path).await;
        debug!("folder deleted");
        Ok(())
    }

    /// UIDs in the selected folder that match a simple search key such as `UNSEEN` or `FLAGGED`, sorted.
    pub async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, ProtocolError> {
        let mut uids: Vec<u32> = self.session.uid_search(key).await?.into_iter().collect();
        uids.sort_unstable();
        Ok(uids)
    }

    /// Header data for the given UIDs in the selected folder.
    #[instrument(skip(self, uids), fields(host = %self.host, count = uids.len()))]
    pub async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, ProtocolError> {
        let labels = self.label_item().await?;
        let mut out = Vec::with_capacity(uids.len());
        for batch in uidset::chunks(uids, FETCH_BATCH) {
            let fetches: Vec<Fetch> = self
                .session
                .uid_fetch(
                    uidset::format(batch),
                    format!("(UID FLAGS{labels} INTERNALDATE RFC822.SIZE {LIST_HEADER_FIELDS})"),
                )
                .await?
                .try_collect()
                .await?;
            out.extend(fetches.iter().filter_map(fetch_to_headers));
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
            let fetches: Vec<Fetch> = self
                .session
                .uid_fetch(uidset::format(batch), format!("(UID FLAGS{labels})"))
                .await?
                .try_collect()
                .await?;
            out.extend(fetches.iter().filter_map(|f| Some((f.uid?, flags_of(f)))));
        }
        Ok(out)
    }

    /// Open a folder read-write (needed to change flags).
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn select(&mut self, path: &str) -> Result<RemoteFolderStatus, ProtocolError> {
        self.open = None;
        let mb = self.session.select(path).await?;
        let status = RemoteFolderStatus::of(&mb);
        self.open = Some(OpenFolder { path: path.to_string(), writable: true, status });
        Ok(status)
    }

    /// The full source of one message in the selected folder, without marking it read.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, ProtocolError> {
        let fetches: Vec<Fetch> =
            self.session.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])").await?.try_collect().await?;
        let raw = fetches.iter().find(|f| f.uid == Some(uid)).and_then(|f| f.body()).map(<[u8]>::to_vec);
        debug!(bytes = raw.as_ref().map(Vec::len), "message source fetched");
        Ok(raw)
    }

    /// Add and remove flags on messages in the selected folder. Tags (names without a
    /// `\\`) are keywords, or labels on Gmail.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn store_flags(&mut self, uids: &[u32], add: &[&str], remove: &[&str]) -> Result<(), ProtocolError> {
        let set = uidset::format(uids);
        let gmail = self.caps().await?.3;
        let is_tag = |n: &&str| gmail && !n.starts_with('\\');
        // Gmail: a tag goes on as a label. It comes off as a label and as a keyword,
        // which another program may have set; a keyword left behind would bring it back.
        let add_labels: Vec<&str> = add.iter().copied().filter(is_tag).collect();
        let add: Vec<&str> = add.iter().copied().filter(|n| !is_tag(n)).collect();
        let remove_labels: Vec<&str> = remove.iter().copied().filter(is_tag).collect();
        let remove = remove.to_vec();
        for (sign, item, names) in [
            ('+', "FLAGS.SILENT", &add),
            ('-', "FLAGS.SILENT", &remove),
            ('+', "X-GM-LABELS", &add_labels),
            ('-', "X-GM-LABELS", &remove_labels),
        ] {
            if names.is_empty() {
                continue;
            }
            let _: Vec<Fetch> = self
                .session
                .uid_store(&set, format!("{sign}{item} ({})", names.join(" ")))
                .await?
                .try_collect()
                .await?;
        }
        debug!(?add, ?remove, labels_added = add_labels.len(), labels_removed = remove_labels.len(), "flags stored");
        Ok(())
    }

    /// " X-GM-LABELS" on Gmail, so a fetch also brings the labels (tags live there).
    async fn label_item(&mut self) -> Result<&'static str, ProtocolError> {
        Ok(if self.caps().await?.3 { " X-GM-LABELS" } else { "" })
    }

    async fn caps(&mut self) -> Result<(bool, bool, bool, bool), ProtocolError> {
        if let Some(c) = self.caps {
            return Ok(c);
        }
        let caps = self.session.capabilities().await?;
        let c = (caps.has_str("MOVE"), caps.has_str("UIDPLUS"), caps.has_str("IDLE"), caps.has_str("X-GM-EXT-1"));
        debug!(r#move = c.0, uidplus = c.1, idle = c.2, gmail = c.3, "server capabilities");
        self.caps = Some(c);
        Ok(c)
    }

    /// Can this server tell us about new mail by itself (IMAP IDLE)?
    pub async fn can_idle(&mut self) -> Result<bool, ProtocolError> {
        Ok(self.caps().await?.2)
    }

    /// Wait until the server reports a change in the open folder, for at most `max`.
    ///
    /// Open the folder first (`examine`). An error means the connection is gone;
    /// it cannot be used again, which is why this takes the connection and hands it back.
    #[instrument(skip(self), fields(host = %self.host))]
    pub async fn idle(self, max: Duration) -> Result<(Self, IdleEnd), ProtocolError> {
        let Self { session, host, caps, open } = self;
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
        let session = handle.done().await?;
        debug!(?end, "wait for news ended");
        Ok((Self { session, host, caps, open }, end))
    }

    /// Move messages from the selected folder to `dest`. Uses MOVE when the
    /// server has it, otherwise copy, mark deleted and expunge.
    #[instrument(skip(self, uids), fields(host = %self.host, count = uids.len()))]
    pub async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), ProtocolError> {
        if uids.is_empty() {
            return Ok(());
        }
        let (has_move, ..) = self.caps().await?;
        for chunk in uids.chunks(500) {
            let set = uidset::format(chunk);
            if has_move {
                self.session.uid_mv(&set, dest).await?;
            } else {
                self.session.uid_copy(&set, dest).await?;
                self.expunge_messages(chunk).await?;
            }
        }
        debug!(has_move, "messages moved");
        Ok(())
    }

    /// Delete messages in the selected folder for good.
    #[instrument(skip(self, uids), fields(host = %self.host, count = uids.len()))]
    pub async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), ProtocolError> {
        if uids.is_empty() {
            return Ok(());
        }
        let (_, uidplus, ..) = self.caps().await?;
        let set = uidset::format(uids);
        let _: Vec<Fetch> = self.session.uid_store(&set, "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
        if uidplus {
            let _: Vec<_> = self.session.uid_expunge(&set).await?.try_collect().await?;
        } else {
            let _: Vec<_> = self.session.expunge().await?.try_collect().await?;
        }
        debug!(uidplus, "messages expunged");
        Ok(())
    }

    /// Store a message in a folder, e.g. a copy of sent mail in Sent.
    #[instrument(skip(self, raw), fields(host = %self.host, bytes = raw.len()))]
    pub async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), ProtocolError> {
        let flags = (!flags.is_empty()).then(|| format!("({})", flags.join(" ")));
        self.session.append(path, flags.as_deref(), None, raw).await?;
        debug!("message appended");
        Ok(())
    }

    pub async fn logout(mut self) {
        if let Err(e) = self.session.logout().await {
            debug!(error = %e, "logout failed (ignored)");
        }
    }
}

fn flags_of(f: &Fetch) -> Flags {
    let mut out = Flags::default();
    for flag in f.flags() {
        match flag {
            Flag::Seen => out.seen = true,
            Flag::Flagged => out.flagged = true,
            Flag::Answered => out.answered = true,
            Flag::Deleted => out.deleted = true,
            Flag::Draft => out.draft = true,
            Flag::Custom(name) => out = out.with_tag_named(&name),
            _ => {}
        }
    }
    for label in f.gmail_labels().into_iter().flatten() {
        out = out.with_tag_named(label);
    }
    out
}

fn fetch_to_headers(f: &Fetch) -> Option<MessageHeaders> {
    let uid = f.uid?;
    let parsed = f.header().map(headers::parse).unwrap_or_default();
    let date = parsed.date.or_else(|| f.internal_date().map(|d| d.timestamp())).unwrap_or(0);
    Some(MessageHeaders {
        uid,
        subject: parsed.subject,
        from: parsed.from,
        to: parsed.to,
        date,
        flags: flags_of(f),
        size: f.size.unwrap_or(0),
        message_id_header: parsed.message_id,
        has_attachments: parsed.has_attachments,
        references: parsed.references,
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

/// Fallback for servers without SPECIAL-USE (Telenet, older servers).
/// Covers English and Dutch names.
pub fn role_from_name(path: &str) -> Option<FolderRole> {
    if path.eq_ignore_ascii_case("INBOX") {
        return Some(FolderRole::Inbox);
    }
    let last = path.rsplit(['/', '.']).next().unwrap_or(path).to_lowercase();
    Some(match last.as_str() {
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
mod tests {
    use super::*;

    #[test]
    fn roles_from_names() {
        assert_eq!(role_from_name("INBOX"), Some(FolderRole::Inbox));
        assert_eq!(role_from_name("inbox"), Some(FolderRole::Inbox));
        assert_eq!(role_from_name("INBOX.Sent"), Some(FolderRole::Sent));
        assert_eq!(role_from_name("Verzonden items"), Some(FolderRole::Sent));
        assert_eq!(role_from_name("[Gmail]/Spam"), Some(FolderRole::Junk));
        assert_eq!(role_from_name("Projects/2026"), None);
    }

    /// A fake server on a local port. It sends `greeting` (if any), answers the
    /// first command with `reply` (if any) and then stays silent with the line open.
    async fn quiet_server(greeting: Option<&'static str>, reply: Option<&'static str>) -> ServerConfig {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            if let Some(g) = greeting {
                socket.get_mut().write_all(g.as_bytes()).await.unwrap();
            }
            let mut line = String::new();
            let _ = socket.read_line(&mut line).await;
            if let Some(r) = reply {
                let tag = line.split(' ').next().unwrap_or("*").to_string();
                socket.get_mut().write_all(format!("{tag} {r}\r\n").as_bytes()).await.unwrap();
            }
            std::future::pending::<()>().await;
        });
        ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain }
    }

    async fn connect_quickly(server: &ServerConfig) -> ProtocolError {
        let creds = Credentials::Password("pw".into());
        let limit = Duration::from_millis(300);
        match tokio::time::timeout(
            Duration::from_secs(20),
            ImapConnection::connect_with_timeout(server, "me@example.com", &creds, limit),
        )
        .await
        {
            Ok(Err(e)) => e,
            Ok(Ok(_)) => panic!("connect should not succeed"),
            Err(_) => panic!("connect hung: the idle timeout did not fire"),
        }
    }

    /// Review finding: a server that accepts the connection and then says nothing
    /// kept the sync waiting forever.
    #[tokio::test]
    async fn a_server_that_never_greets_times_out() {
        let server = quiet_server(None, None).await;
        match connect_quickly(&server).await {
            ProtocolError::Connect { source, .. } => assert_eq!(source.kind(), std::io::ErrorKind::TimedOut),
            other => panic!("expected a connect timeout, got {other}"),
        }
    }

    /// A server that goes silent during login is a network problem: it must end,
    /// and it must not ask the user to sign in again.
    #[tokio::test]
    async fn a_server_that_stalls_during_login_times_out_and_is_not_an_auth_error() {
        let server = quiet_server(Some("* OK ready\r\n"), None).await;
        let err = connect_quickly(&server).await;
        assert!(!err.is_auth(), "{err}");
        assert!(err.to_string().contains("did not answer"), "{err}");
    }

    #[tokio::test]
    async fn a_refused_login_is_an_auth_error() {
        let server = quiet_server(Some("* OK ready\r\n"), Some("NO [AUTHENTICATIONFAILED] wrong password")).await;
        let err = connect_quickly(&server).await;
        assert!(err.is_auth(), "{err}");
    }

    /// What the fake server does once the client is waiting for news (IDLE).
    #[derive(Clone, Copy)]
    enum WhileWaiting {
        /// A new message arrives.
        NewMail,
        /// Only "still here" lines, as Dovecot sends them.
        KeepAlive,
        /// The line goes dead: no more answers at all.
        Dead,
    }

    /// A fake server that speaks just enough IMAP to log in, open INBOX and wait for news.
    async fn waiting_server(mode: WhileWaiting) -> ServerConfig {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            let mut lines = BufReader::new(read).lines();
            write.write_all(b"* OK ready\r\n").await.unwrap();
            let mut idle_tag = String::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut words = line.split(' ');
                let tag = words.next().unwrap_or_default().to_string();
                let reply = match words.next().unwrap_or_default().to_ascii_uppercase().as_str() {
                    "LOGIN" => format!("{tag} OK logged in\r\n"),
                    "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 IDLE\r\n{tag} OK done\r\n"),
                    "EXAMINE" => format!(
                        "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 2] ok\r\n{tag} OK [READ-ONLY] done\r\n"
                    ),
                    "IDLE" => {
                        idle_tag = tag;
                        match mode {
                            WhileWaiting::NewMail => "+ idling\r\n* 2 EXISTS\r\n".to_string(),
                            WhileWaiting::KeepAlive => "+ idling\r\n* OK Still here\r\n".to_string(),
                            WhileWaiting::Dead => {
                                write.write_all(b"+ idling\r\n").await.unwrap();
                                std::future::pending::<()>().await;
                                unreachable!()
                            }
                        }
                    }
                    _ if tag.eq_ignore_ascii_case("DONE") => format!("{idle_tag} OK idle ended\r\n"),
                    other => format!("{tag} BAD unknown command {other}\r\n"),
                };
                write.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain }
    }

    async fn waiting_connection(mode: WhileWaiting) -> ImapConnection {
        let server = waiting_server(mode).await;
        let creds = Credentials::Password("pw".into());
        let limit = Duration::from_millis(300);
        let mut conn = ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, limit).await.unwrap();
        assert!(conn.can_idle().await.unwrap());
        conn.examine("INBOX").await.unwrap();
        conn
    }

    #[tokio::test]
    async fn waiting_for_news_ends_when_mail_arrives_and_the_connection_still_works() {
        let conn = waiting_connection(WhileWaiting::NewMail).await;
        let (mut conn, end) = conn.idle(Duration::from_secs(20)).await.unwrap();
        assert_eq!(end, IdleEnd::Changed);
        assert_eq!(conn.examine("INBOX").await.unwrap().uid_validity, 7);
    }

    /// The wait is far longer than the normal "server went silent" limit (300 ms here),
    /// and "still here" lines are not news.
    #[tokio::test]
    async fn a_quiet_wait_ends_by_itself_and_the_connection_still_works() {
        let conn = waiting_connection(WhileWaiting::KeepAlive).await;
        let started = std::time::Instant::now();
        let (mut conn, end) = conn.idle(Duration::from_millis(900)).await.unwrap();
        assert_eq!(end, IdleEnd::Quiet);
        assert!(started.elapsed() >= Duration::from_millis(900), "the wait ended early");
        assert_eq!(conn.examine("INBOX").await.unwrap().exists, 1);
    }

    /// A line that died while waiting (sleeping laptop, dropped Wi-Fi) must be noticed, not waited on forever.
    #[tokio::test]
    async fn a_dead_line_while_waiting_is_an_error_not_a_hang() {
        let conn = waiting_connection(WhileWaiting::Dead).await;
        let result = tokio::time::timeout(Duration::from_secs(20), conn.idle(Duration::from_millis(400))).await;
        match result {
            Ok(Err(e)) => assert!(!e.is_auth(), "{e}"),
            Ok(Ok(_)) => panic!("a dead line cannot end the wait cleanly"),
            Err(_) => panic!("waiting on a dead line hung"),
        }
    }

    /// A fake server that logs in, opens any folder and answers a header fetch.
    /// Every command it gets is written to the returned list.
    async fn recording_server() -> (ServerConfig, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        recording_server_with("IMAP4rev1", "").await
    }

    /// Like [`recording_server`], with these capabilities and these extra items in every fetch answer.
    async fn recording_server_with(
        caps: &'static str,
        extra: &'static str,
    ) -> (ServerConfig, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            let mut lines = BufReader::new(read).lines();
            write.write_all(b"* OK ready\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                let (tag, rest) = line.split_once(' ').unwrap_or((&line, ""));
                log.lock().unwrap().push(rest.to_string());
                let verb = rest.split(' ').next().unwrap_or_default().to_ascii_uppercase();
                let opened = "* 1 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 2] ok\r\n";
                let reply = match verb.as_str() {
                    "LOGIN" => format!("{tag} OK logged in\r\n"),
                    "CAPABILITY" => format!("* CAPABILITY {caps}\r\n{tag} OK done\r\n"),
                    "EXAMINE" => format!("{opened}{tag} OK [READ-ONLY] done\r\n"),
                    "SELECT" => format!("{opened}{tag} OK [READ-WRITE] done\r\n"),
                    "UID" => {
                        let head = "Subject: Hello\r\nFrom: Ann <ann@example.org>\r\n\r\n";
                        format!(
                            "* 1 FETCH (UID 1 FLAGS (\\Seen Money){extra} RFC822.SIZE 900 BODY[HEADER.FIELDS (DATE FROM TO SUBJECT MESSAGE-ID REFERENCES IN-REPLY-TO CONTENT-TYPE)] {{{}}}\r\n{head})\r\n{tag} OK done\r\n",
                            head.len()
                        )
                    }
                    other => format!("{tag} BAD unknown command {other}\r\n"),
                };
                write.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain }, seen)
    }

    async fn recorded(seen: &std::sync::Mutex<Vec<String>>, verb: &str) -> usize {
        seen.lock().unwrap().iter().filter(|c| c.to_ascii_uppercase().starts_with(verb)).count()
    }

    /// Tags: a keyword on the server is a tag; on Gmail a label is too, and a tag is
    /// written as a label (so Gmail on the web shows it), never as a keyword.
    #[tokio::test]
    async fn tags_are_keywords_and_on_gmail_labels() {
        let creds = Credentials::Password("pw".into());
        let (server, seen) = recording_server().await;
        let mut conn = ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5))
            .await
            .unwrap();
        conn.select("INBOX").await.unwrap();
        let h = conn.fetch_headers(&[1]).await.unwrap();
        assert!(h[0].flags.has_tag(7), "the Money keyword");
        conn.store_flags(&[1], &["\\Seen", "Work"], &["Money"]).await.unwrap();
        let cmds = seen.lock().unwrap().clone();
        assert!(cmds.iter().any(|c| c.contains("+FLAGS.SILENT (\\Seen Work)")), "{cmds:?}");
        assert!(cmds.iter().any(|c| c.contains("-FLAGS.SILENT (Money)")), "{cmds:?}");
        assert!(!cmds.iter().any(|c| c.contains("X-GM-LABELS")), "{cmds:?}");

        let (server, seen) =
            recording_server_with("IMAP4rev1 X-GM-EXT-1", " X-GM-LABELS (\"\\\\Important\" Travel \"Old stuff\")")
                .await;
        let mut conn = ImapConnection::connect_with_timeout(&server, "me@gmail.com", &creds, Duration::from_secs(5))
            .await
            .unwrap();
        conn.select("INBOX").await.unwrap();
        let h = conn.fetch_headers(&[1]).await.unwrap();
        assert!(h[0].flags.has_tag(8) && h[0].flags.has_tag(7), "the Travel label and the Money keyword");
        conn.store_flags(&[1], &["\\Seen", "Work"], &["Money"]).await.unwrap();
        let cmds = seen.lock().unwrap().clone();
        assert!(cmds.iter().any(|c| c.contains("X-GM-LABELS") && c.contains("FETCH")), "labels are fetched: {cmds:?}");
        assert!(cmds.iter().any(|c| c.contains("+FLAGS.SILENT (\\Seen)")), "{cmds:?}");
        assert!(cmds.iter().any(|c| c.contains("+X-GM-LABELS (Work)")), "{cmds:?}");
        assert!(cmds.iter().any(|c| c.contains("-X-GM-LABELS (Money)")), "{cmds:?}");
        assert!(cmds.iter().any(|c| c.contains("-FLAGS.SILENT (Money)")), "an old keyword comes off too: {cmds:?}");
        assert!(!cmds.iter().any(|c| c.contains("(\\Seen Work)")), "a new tag is a label, not a keyword: {cmds:?}");
    }

    /// Speed: opening a mail asked EXAMINE every time, also when the folder was open already.
    #[tokio::test]
    async fn an_open_folder_is_not_opened_again() {
        let (server, seen) = recording_server().await;
        let creds = Credentials::Password("pw".into());
        let mut conn = ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(conn.open_read("INBOX").await.unwrap().uid_validity, 7);
        conn.open_read("INBOX").await.unwrap();
        assert_eq!(recorded(&seen, "EXAMINE").await, 1);
        // Read-only is not enough for changes; read-write is enough for both.
        conn.open_write("INBOX").await.unwrap();
        conn.open_write("INBOX").await.unwrap();
        conn.open_read("INBOX").await.unwrap();
        assert_eq!(recorded(&seen, "SELECT").await, 1);
        assert_eq!(recorded(&seen, "EXAMINE").await, 1);
        // Another folder, or a plain examine (the sync needs fresh numbers), always asks.
        conn.open_read("Sent").await.unwrap();
        conn.examine("Sent").await.unwrap();
        assert_eq!(recorded(&seen, "EXAMINE").await, 3);
    }

    /// Speed: the list asked for the whole header block of each mail.
    #[tokio::test]
    async fn the_list_asks_only_for_the_header_lines_it_shows() {
        let (server, seen) = recording_server().await;
        let creds = Credentials::Password("pw".into());
        let mut conn = ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5))
            .await
            .unwrap();
        conn.examine("INBOX").await.unwrap();
        let heads = conn.fetch_headers(&[1]).await.unwrap();
        assert_eq!(heads.len(), 1);
        assert_eq!(heads[0].subject, "Hello");
        assert_eq!(heads[0].from.as_ref().unwrap().email, "ann@example.org");
        let fetch = seen.lock().unwrap().iter().find(|c| c.starts_with("UID FETCH")).cloned().unwrap();
        assert!(fetch.contains("HEADER.FIELDS ("), "{fetch}");
        assert!(!fetch.contains("BODY.PEEK[HEADER]"), "{fetch}");
    }

    fn remote(path: &str, role: Option<FolderRole>, special_use: bool) -> RemoteFolder {
        RemoteFolder { path: path.into(), delimiter: Some("/".into()), role, selectable: true, special_use }
    }

    /// Test report: an old Gmail "Trash" label competed with the real "[Gmail]/Prullenbak".
    #[test]
    fn flagged_folder_takes_the_role_from_name_guesses() {
        let mut f = vec![
            remote("INBOX", Some(FolderRole::Inbox), false),
            remote("Trash", Some(FolderRole::Trash), false),
            remote("[Gmail]/Prullenbak", Some(FolderRole::Trash), true),
            remote("Sent", Some(FolderRole::Sent), false),
        ];
        settle_roles(&mut f);
        let roles: Vec<_> = f.iter().map(|f| f.role).collect();
        assert_eq!(roles, vec![Some(FolderRole::Inbox), None, Some(FolderRole::Trash), Some(FolderRole::Sent)]);
    }

    #[test]
    fn special_use_wins() {
        assert_eq!(role_from_attributes(&[NameAttribute::Marked, NameAttribute::Trash]), Some(FolderRole::Trash));
        assert_eq!(role_from_attributes(&[NameAttribute::NoSelect]), None);
    }
}
