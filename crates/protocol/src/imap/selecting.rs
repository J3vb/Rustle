//! SELECT, read here: its PERMANENTFLAGS line says which colour tags the server can
//! keep, and async-imap cannot tell "no such line" from an empty one.

use async_imap::imap_proto::{Response, ResponseCode};
use async_imap::types::Flag;
use rustle_domain::tag_index;

use super::*;

/// Did the server list the flags it keeps, without `\*` and without any tag? Then no mail
/// in the folder has one to search for. An empty list says nothing: a folder opened only to
/// read keeps nothing, while others may still tag its mail.
pub(super) fn lists_no_tag(permanent: &[Flag<'_>]) -> bool {
    !permanent.is_empty()
        && permanent.iter().all(|f| match f {
            Flag::MayCreate => false,
            Flag::Custom(name) => tag_index(name).is_none(),
            _ => true,
        })
}

impl ImapConnection {
    /// Open a folder read-write (needed to change flags).
    #[instrument(skip(self, path), fields(host = %self.host, path = %folder_label(path)))]
    pub async fn select(&mut self, path: &str) -> Result<RemoteFolderStatus, ProtocolError> {
        self.open = None;
        let wire = self.wire_mailbox(path).await.into_owned();
        if wire.contains(['\0', '\r', '\n']) {
            return Err(ProtocolError::Unsupported("invalid folder name"));
        }
        let quoted = wire.replace('\\', "\\\\").replace('"', "\\\"");
        self.ever_selected = true;
        let mut status = RemoteFolderStatus { uid_validity: 0, uid_next: None, exists: 0, highest_modseq: None };
        // A server that says nothing about it can keep every flag (RFC 3501).
        let mut keeps_tags = None;
        let mut no_tags = false;
        self.ask(&format!("SELECT \"{quoted}\""), |line| {
            use async_imap::imap_proto::{MailboxDatum, Status};
            let code = match line {
                Response::MailboxData(MailboxDatum::Exists(n)) => {
                    status.exists = *n;
                    return;
                }
                Response::Data { status: Status::Ok, outcome } => outcome.code.as_ref(),
                _ => return,
            };
            match code {
                Some(ResponseCode::UidValidity(v)) => status.uid_validity = *v,
                Some(ResponseCode::UidNext(n)) => status.uid_next = Some(*n),
                Some(ResponseCode::HighestModSeq(m)) => status.highest_modseq = Some(*m),
                Some(ResponseCode::PermanentFlags(flags)) => {
                    // `\*`: any keyword. Else only the ones listed.
                    let any = flags.iter().any(|f| f == "\\*");
                    let listed = Flags::from_imap(flags.iter().map(|f| f.as_ref())).tags;
                    keeps_tags = Some(if any { ALL_TAGS } else { listed });
                    no_tags = !flags.is_empty() && !any && listed == 0;
                }
                _ => {}
            }
        })
        .await?;
        // The count of mail is part of opening, not news.
        self.news = false;
        let keeps_tags = keeps_tags.unwrap_or(ALL_TAGS);
        debug!(?status, keeps_tags, "selected");
        self.open = Some(OpenFolder { path: path.to_string(), writable: true, status, keeps_tags, no_tags });
        Ok(status)
    }

    /// The colour tags (bits of `Flags::tags`) that stay on mail in the folder opened
    /// with [`Self::select`]. On Gmail a tag is a label, which always stays.
    pub async fn tags_kept(&mut self) -> Result<u16, ProtocolError> {
        if self.caps().await?.gmail {
            return Ok(ALL_TAGS);
        }
        Ok(self.open.as_ref().map_or(ALL_TAGS, |o| o.keeps_tags))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use rustle_accounts::Credentials;
    use rustle_domain::any_tag_search;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;

    /// A server that answers SELECT and EXAMINE with this PERMANENTFLAGS line.
    async fn server(caps: &'static str, permanent: &'static str) -> ImapConnection {
        searching_server(caps, permanent, "OK done", Arc::default()).await
    }

    /// Like [`server`]: it ends every search with `search` and counts them in `asked`.
    /// The answer "drop" closes the line instead.
    async fn searching_server(
        caps: &'static str,
        permanent: &'static str,
        search: &'static str,
        asked: Arc<AtomicU32>,
    ) -> ImapConnection {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            let mut lines = BufReader::new(read).lines();
            write.write_all(b"* OK ready\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                let (tag, rest) = line.split_once(' ').unwrap_or((&line, ""));
                let data = match rest.split(' ').next().unwrap_or_default() {
                    "CAPABILITY" => format!("* CAPABILITY {caps}\r\n"),
                    "SELECT" | "EXAMINE" => format!(
                        "* 3 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 9] ok\r\n\
                         * OK [HIGHESTMODSEQ 42] ok\r\n{permanent}"
                    ),
                    _ => String::new(),
                };
                let mut done = "OK done";
                if rest.starts_with("UID SEARCH") {
                    asked.fetch_add(1, Ordering::SeqCst);
                    if search == "drop" {
                        return;
                    }
                    done = search;
                }
                write.write_all(format!("{data}{tag} {done}\r\n").as_bytes()).await.unwrap();
            }
        });
        let at = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let creds = Credentials::Password("pw".into());
        ImapConnection::connect_with_timeout(&at, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap()
    }

    /// WILD-1: a server without `\*` in PERMANENTFLAGS (Exchange) keeps no colour tags.
    #[tokio::test]
    async fn wild1_select_says_which_tags_the_server_keeps() {
        const EXCHANGE: &str =
            "* OK [PERMANENTFLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft $MDNSent)] Permanent flags\r\n";
        let work = Flags::default().with_tag(1, true).tags;
        for (caps, line, kept) in [
            ("IMAP4rev1", EXCHANGE, 0),
            ("IMAP4rev1", "* OK [PERMANENTFLAGS (\\Seen \\*)] ok\r\n", ALL_TAGS),
            // Said nothing: it can keep them (RFC 3501).
            ("IMAP4rev1", "", ALL_TAGS),
            ("IMAP4rev1", "* OK [PERMANENTFLAGS ()] read only\r\n", 0),
            ("IMAP4rev1", "* OK [PERMANENTFLAGS (\\Seen work)] ok\r\n", work),
            // Gmail: a tag is a label.
            ("IMAP4rev1 X-GM-EXT-1", EXCHANGE, ALL_TAGS),
        ] {
            let mut conn = server(caps, line).await;
            let status = conn.select("INBOX").await.unwrap();
            assert_eq!(
                status,
                RemoteFolderStatus { uid_validity: 7, uid_next: Some(9), exists: 3, highest_modseq: Some(42) }
            );
            assert_eq!(conn.tags_kept().await.unwrap(), kept, "{caps} {line}");
            // A folder opened only to read says nothing about tags.
            conn.examine("INBOX").await.unwrap();
            assert_eq!(conn.tags_kept().await.unwrap(), ALL_TAGS);
        }
    }

    const EXCHANGE_LINE: &str =
        "* OK [PERMANENTFLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft $MDNSent)] Permanent flags\r\n";

    /// SERVERS-1: a folder that keeps none of the tags is not searched for them.
    #[tokio::test]
    async fn servers1_no_tag_search_where_no_tag_can_be() {
        let work = "* OK [PERMANENTFLAGS (\\Seen work)] ok\r\n";
        for (line, searches) in [
            (EXCHANGE_LINE, 0),
            // These can hold a tag. An empty list says nothing: others may still tag.
            (work, 1),
            ("* OK [PERMANENTFLAGS (\\Seen \\*)] ok\r\n", 1),
            ("* OK [PERMANENTFLAGS ()] read only\r\n", 1),
            ("", 1),
        ] {
            for writable in [false, true] {
                let asked = Arc::new(AtomicU32::new(0));
                let mut conn = searching_server("IMAP4rev1", line, "OK done", asked.clone()).await;
                if writable {
                    conn.select("INBOX").await.unwrap();
                } else {
                    conn.examine("INBOX").await.unwrap();
                }
                assert_eq!(conn.search_uids(&any_tag_search()).await.unwrap(), Vec::<u32>::new());
                assert_eq!(asked.load(Ordering::SeqCst), searches, "{line} writable {writable}");
                // Every other search is still asked.
                conn.search_uids("UNSEEN").await.unwrap();
                assert_eq!(asked.load(Ordering::SeqCst), searches + 1);
            }
        }
    }

    /// SERVERS-1: BAD to the tag search is remembered for the connection, so a sync of many
    /// folders asks once. A NO can be about one folder, and a dropped line is an error.
    #[tokio::test]
    async fn servers1_a_refused_tag_search_is_not_asked_again() {
        for (answer, searches) in [("BAD Command Argument Error. 11", 1), ("NO try later", 2)] {
            let asked = Arc::new(AtomicU32::new(0));
            let mut conn = searching_server("IMAP4rev1", "", answer, asked.clone()).await;
            conn.examine("INBOX").await.unwrap();
            assert!(conn.search_uids(&any_tag_search()).await.is_err(), "{answer}");
            conn.examine("Archive").await.unwrap();
            let again = conn.search_uids(&any_tag_search()).await;
            assert_eq!(asked.load(Ordering::SeqCst), searches, "{answer}");
            assert_eq!(again.is_ok(), searches == 1, "{answer}");
            // The connection is as good as before.
            assert!(conn.is_alive().await);
        }
        let mut conn = searching_server("IMAP4rev1", "", "drop", Arc::default()).await;
        conn.examine("INBOX").await.unwrap();
        assert!(conn.search_uids(&any_tag_search()).await.unwrap_err().connection_lost());
    }
}
