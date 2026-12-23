//! Tests for the IMAP connection (see `imap.rs`), against small scripted servers.

use super::*;

#[test]
fn marks_that_differ_only_in_the_change_counter_are_told_apart() {
    let since = RemoteFolderStatus::only_flags_since;
    assert_eq!(since("7:120:13:500", "7:120:13:560"), Some(500), "same mail, counter moved");
    assert_eq!(since("7:120:13:500", "7:120:13:500"), None, "nothing moved");
    assert_eq!(since("7:120:13:500", "7:120:13:40"), None, "counter went down: a full look");
    assert_eq!(since("7:120:13:0", "7:120:13:40"), None, "zero cannot be asked about");
    assert_eq!(since("7:120:13:500", "7:121:14:560"), None, "new mail: a full look");
    assert_eq!(since("7:120:13:500", "7:120:12:560"), None, "mail gone: a full look");
    assert_eq!(since("8:120:13:500", "7:120:13:560"), None, "other UID validity");
    assert_eq!(since("7:120:13:-", "7:120:13:-"), None, "no counter on this server");
    assert_eq!(since("7:120:13:-", "7:120:13:560"), None);
    assert_eq!(since("7:120:13:500", "7:120:13:-"), None);
    assert_eq!(since("", "x"), None);
}

#[test]
fn roles_from_names() {
    assert_eq!(role_from_name("INBOX"), Some(FolderRole::Inbox));
    assert_eq!(role_from_name("inbox"), Some(FolderRole::Inbox));
    assert_eq!(role_from_name("INBOX.Sent"), Some(FolderRole::Sent));
    assert_eq!(role_from_name("Verzonden items"), Some(FolderRole::Sent));
    assert_eq!(role_from_name("[Gmail]/Spam"), Some(FolderRole::Junk));
    assert_eq!(role_from_name("Projects/2026"), None);
    assert_eq!(listed_role("Project.Spam", Some("/")), None);
    assert_eq!(listed_role("Project.Spam", Some(".")), Some(FolderRole::Junk));
    assert_eq!(listed_role("Project/Trash", None), None);
    assert_eq!(listed_role("Project/INBOX", Some("/")), None);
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

/// Review 23 Dec 2026 (ENGINE-R3-1): a server that is busy or has too many connections
/// answers NO at login. That counted as a wrong password, and the account asked to sign in.
#[tokio::test]
async fn a_login_refused_for_now_is_not_a_wrong_password() {
    for said in [
        "NO [UNAVAILABLE] Temporary authentication failure.",
        "NO [LIMIT] Maximum number of connections from user+IP exceeded",
        "NO [INUSE] The mailbox is in use",
        "NO [ALERT] Too many simultaneous connections. (Failure)",
        "NO [ALERT] Account exceeded command or bandwidth limits. (Failure)",
        "NO Too many connections, try again later",
        "BAD Server Busy",
        "NO Server Unavailable. 15",
    ] {
        let err = connect_quickly(&quiet_server(Some("* OK ready\r\n"), Some(said)).await).await;
        assert!(!err.is_auth() && err.connection_lost(), "{said}: {err:?}");
        let shown = err.to_string();
        assert!(shown.contains("busy or has too many connections"), "{shown}");
    }
}

/// And a wrong password still asks to sign in.
#[tokio::test]
async fn a_wrong_password_still_asks_to_sign_in() {
    for said in [
        "NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)",
        "NO [AUTHORIZATIONFAILED] Not allowed",
        "NO [EXPIRED] Password expired",
        "NO LOGIN failed.",
        "NO [ALERT] Application-specific password required",
        "NO [ALERT] Please log in via your web browser (Failure)",
        "BAD Command unknown",
    ] {
        let err = connect_quickly(&quiet_server(Some("* OK ready\r\n"), Some(said)).await).await;
        assert!(err.is_auth(), "{said}: {err:?}");
    }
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

/// A fake server that logs in, opens a folder, and answers every UID command and LIST with `answer`
/// (`{tag}` is the command's tag).
async fn connection_answering_uid_commands_with(answer: &'static str) -> ImapConnection {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut words = line.split(' ');
            let tag = words.next().unwrap_or_default().to_string();
            let reply = match words.next().unwrap_or_default().to_ascii_uppercase().as_str() {
                "LOGIN" => format!("{tag} OK logged in\r\n"),
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 CONDSTORE\r\n{tag} OK done\r\n"),
                "EXAMINE" => format!(
                    "* 2 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 3] ok\r\n{tag} OK [READ-ONLY] done\r\n"
                ),
                "UID" | "LIST" => answer.replace("{tag}", &tag),
                other => format!("{tag} BAD unknown command {other}\r\n"),
            };
            write.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let limit = Duration::from_millis(300);
    let mut conn = ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, limit).await.unwrap();
    conn.examine("INBOX").await.unwrap();
    conn
}

/// Review: the library under this reads a fetch or search answer up to its last line
/// and never looks at that line. A server that said NO looked like "nothing changed"
/// (flags read elsewhere stayed as they were) or "this folder is empty".
#[tokio::test]
async fn a_no_to_a_search_or_a_flags_question_is_an_error_not_an_empty_answer() {
    let mut conn = connection_answering_uid_commands_with("{tag} NO [THROTTLED] try later\r\n").await;
    let changed = conn.fetch_flags_changed_since(5).await.unwrap_err();
    assert!(matches!(changed, ProtocolError::Imap(async_imap::error::Error::No(_))), "{changed:?}");
    assert!(!changed.not_understood() && !changed.connection_lost());
    // A NO can be about this moment: the short question is asked again next time.
    assert!(matches!(
        conn.fetch_flags_changed_since(5).await.unwrap_err(),
        ProtocolError::Imap(async_imap::error::Error::No(_))
    ));
    assert!(conn.all_uids().await.is_err(), "not: no mail in this folder");
    assert!(conn.fetch_flags(&[1, 2]).await.is_err());
    assert!(conn.store_flags(&[1], &["\\Seen"], &[]).await.is_err(), "a refused flag change is not done");
}

/// Review (PR 61, left for later): header and body fetches, the folder list and the
/// delete mark did not see a NO either. A refused fetch read as "these mails are gone",
/// and a refused folder list as "no folders": the sync then removed every folder here.
#[tokio::test]
async fn a_no_to_a_fetch_a_folder_list_or_a_delete_is_an_error() {
    let mut conn = connection_answering_uid_commands_with("{tag} NO [UNAVAILABLE] try later\r\n").await;
    let refused = |e: ProtocolError| matches!(e, ProtocolError::Imap(async_imap::error::Error::No(_)));
    assert!(refused(conn.fetch_headers(&[1, 2]).await.unwrap_err()), "not: no headers");
    assert!(refused(conn.fetch_raw(1).await.unwrap_err()), "not: the mail is gone");
    assert!(refused(conn.list_folders().await.unwrap_err()), "not: no folders");
    conn.caps = Some(ServerCaps { uidplus: true, ..Default::default() });
    assert!(refused(conn.expunge_messages(&[1]).await.unwrap_err()), "not: deleted");
    // The connection is still in step: the next answer is read as its own.
    assert!(refused(conn.fetch_raw(1).await.unwrap_err()));
}

/// Review: a NO after part of a fetch must not read as a full answer: the sync would
/// take the folder as read, and the mails that did not come would stay away.
#[tokio::test]
async fn a_no_after_part_of_a_fetch_is_an_error() {
    let mut conn = connection_answering_uid_commands_with(
        "* 1 FETCH (UID 4 RFC822.SIZE 900 BODY[HEADER.FIELDS (SUBJECT)] {16}\r\nSubject: Hello\r\n)\r\n\
         * 2 FETCH (UID 9 BODY[] {5}\r\nhello)\r\n\
         {tag} NO Some messages could not be FETCHed (Failure)\r\n",
    )
    .await;
    assert!(conn.fetch_headers(&[4, 5]).await.is_err());
    assert!(conn.fetch_raw(9).await.is_err());
}

/// Every account has an inbox. A list that is empty although the server said OK must
/// not make the sync remove every folder here.
#[tokio::test]
async fn an_empty_folder_list_is_an_error() {
    let mut conn = connection_answering_uid_commands_with("{tag} OK done\r\n").await;
    assert!(conn.list_folders().await.is_err());
}

/// Review 22 Dec 2026 (A6): a server that lists a folder with an empty name froze the
/// window for good, because the folder list takes the empty name for the top of its tree.
#[tokio::test]
async fn a_folder_without_a_name_is_left_out_of_the_list() {
    let mut conn = connection_answering_uid_commands_with(
        "* LIST (\\HasNoChildren) \"/\" \"\"\r\n* LIST (\\HasNoChildren) \"/\" INBOX\r\n{tag} OK done\r\n",
    )
    .await;
    let folders = conn.list_folders().await.unwrap();
    assert_eq!(folders.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["INBOX"]);
}

#[tokio::test]
async fn the_answers_to_a_folder_list_a_header_fetch_and_a_mail_fetch_are_read() {
    let mut conn = connection_answering_uid_commands_with(
        "* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\Noselect \\HasChildren) \"/\" Work\r\n\
         * LIST (\\HasNoChildren \\Sent) \"/\" \"Work/Sent mail\"\r\n\
         * 1 FETCH (UID 4 FLAGS (\\Seen) INTERNALDATE \"17-Jul-1996 02:44:25 -0700\" RFC822.SIZE 900 \
         BODY[HEADER.FIELDS (SUBJECT)] {16}\r\nSubject: Hello\r\n)\r\n\
         * 2 FETCH (UID 9 BODY[]<0> {5}\r\nhello)\r\n\
         * 1 FETCH (UID 4 FLAGS (\\Seen \\Flagged) MODSEQ (20))\r\n\
         * 3 EXISTS\r\n{tag} OK done\r\n",
    )
    .await;
    let folders = conn.list_folders().await.unwrap();
    let paths: Vec<_> = folders.iter().map(|f| (f.path.as_str(), f.selectable, f.role)).collect();
    assert_eq!(
        paths,
        vec![
            ("INBOX", true, Some(FolderRole::Inbox)),
            ("Work", false, None),
            ("Work/Sent mail", true, Some(FolderRole::Sent))
        ]
    );
    let heads = conn.fetch_headers(&[4]).await.unwrap();
    // Review: a line about mail 9 (not asked for) and the server's news about a flag of
    // mail 4 each showed up as an empty mail.
    assert_eq!(heads.len(), 1, "{heads:?}");
    assert_eq!((heads[0].uid, heads[0].subject.as_str(), heads[0].size), (4, "Hello", 900));
    assert!(heads[0].flags.seen && heads[0].flags.flagged, "the newest flags");
    assert_eq!(heads[0].date, 837_596_665, "no Date line: the day it arrived");
    assert_eq!(conn.fetch_raw(9).await.unwrap().as_deref(), Some(&b"hello"[..]));
    assert_eq!(conn.fetch_raw(5).await.unwrap(), None, "a line about another mail is not this one");
}

#[tokio::test]
async fn a_bad_to_the_flags_question_is_remembered_for_the_connection() {
    let mut conn = connection_answering_uid_commands_with("{tag} BAD unknown modifier\r\n").await;
    assert!(conn.fetch_flags_changed_since(5).await.unwrap_err().not_understood());
    let again = conn.fetch_flags_changed_since(5).await.unwrap_err();
    assert!(matches!(again, ProtocolError::Unsupported(_)), "{again:?}");
}

#[tokio::test]
async fn the_answers_to_a_flags_question_and_a_search_are_read() {
    let mut conn = connection_answering_uid_commands_with(
        "* 1 FETCH (UID 4 FLAGS (\\Seen \\Flagged) MODSEQ (12))\r\n* 2 FETCH (UID 9 FLAGS ())\r\n\
         * SEARCH 9 4\r\n{tag} OK done\r\n",
    )
    .await;
    let changed = conn.fetch_flags_changed_since(5).await.unwrap();
    let read_and_starred = Flags { seen: true, flagged: true, ..Default::default() };
    assert_eq!(changed, vec![(4, read_and_starred), (9, Flags::default())]);
    assert_eq!(conn.fetch_flags(&[4, 9]).await.unwrap().len(), 2);
    assert_eq!(conn.all_uids().await.unwrap(), vec![4, 9]);
    conn.store_flags(&[4], &["\\Seen"], &["\\Flagged"]).await.unwrap();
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
                "UID" if rest.starts_with("UID COPY ") => format!("{tag} OK [COPYUID 42 7 91] copied\r\n"),
                "UID" if rest.starts_with("UID MOVE ") && caps == "IMAP4rev1 MOVE" => {
                    format!("* 2 EXISTS\r\n* 2 EXPUNGE\r\n{tag} NO could not move every message\r\n")
                }
                "UID" if rest.starts_with("UID MOVE 7:8 ") => {
                    format!("* OK [COPYUID 42 8 91] moved\r\n{tag} OK [COPYUID 42 7 95] done\r\n")
                }
                "UID" if rest.starts_with("UID MOVE 11:12 ") => {
                    format!("* OK [COPYUID 42 11:12 96,96] moved\r\n{tag} OK done\r\n")
                }
                "UID" if rest.starts_with("UID MOVE ") => {
                    format!("* OK [COPYUID 42 7:9 91,95:96] moved\r\n{tag} OK done\r\n")
                }
                "UID" if rest.starts_with("UID STORE ") && rest.contains("\\Deleted") => {
                    format!("{tag} NO cannot mark deleted\r\n")
                }
                "UID" => {
                    let head = "Subject: Hello\r\nFrom: Ann <ann@example.org>\r\nCc: b@example.org\r\n\r\n";
                    format!(
                        "* 1 FETCH (UID 1 FLAGS (\\Seen Money){extra} RFC822.SIZE 900 BODY[HEADER.FIELDS (DATE FROM TO CC SUBJECT MESSAGE-ID REFERENCES IN-REPLY-TO CONTENT-TYPE)] {{{}}}\r\n{head})\r\n{tag} OK done\r\n",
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
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.select("INBOX").await.unwrap();
    let h = conn.fetch_headers(&[1]).await.unwrap();
    assert!(h[0].flags.has_tag(7), "the Money keyword");
    assert!(conn.fetch_flags(&[1]).await.unwrap()[0].1.has_tag(7), "also in a flags-only fetch");
    conn.store_flags(&[1], &["\\Seen", "Work"], &["Money"]).await.unwrap();
    let cmds = seen.lock().unwrap().clone();
    assert!(cmds.iter().any(|c| c.contains("+FLAGS.SILENT (\\Seen Work)")), "{cmds:?}");
    assert!(cmds.iter().any(|c| c.contains("-FLAGS.SILENT (Money)")), "{cmds:?}");
    assert!(!cmds.iter().any(|c| c.contains("X-GM-LABELS")), "{cmds:?}");

    let (server, seen) =
        recording_server_with("IMAP4rev1 X-GM-EXT-1", " X-GM-LABELS (\"\\\\Important\" Travel \"Old stuff\")").await;
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@gmail.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.select("INBOX").await.unwrap();
    let h = conn.fetch_headers(&[1]).await.unwrap();
    assert!(h[0].flags.has_tag(8) && h[0].flags.has_tag(7), "the Travel label and the Money keyword");
    let f = conn.fetch_flags(&[1]).await.unwrap()[0].1;
    assert!(f.has_tag(8) && f.has_tag(7), "a flags-only fetch reads the labels too");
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
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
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
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.examine("INBOX").await.unwrap();
    let heads = conn.fetch_headers(&[1]).await.unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].subject, "Hello");
    assert_eq!(heads[0].from.as_ref().unwrap().email, "ann@example.org");
    assert_eq!(heads[0].cc[0].email, "b@example.org");
    let fetch = seen.lock().unwrap().iter().find(|c| c.starts_with("UID FETCH")).cloned().unwrap();
    assert!(fetch.contains("HEADER.FIELDS ("), "{fetch}");
    assert!(fetch.contains(" CC "), "{fetch}");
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

#[test]
fn imap_flag_search_validation_and_wire_mailbox_encoding() {
    assert!(validate_imap_flag("\\Seen").is_ok());
    assert!(validate_imap_flag("Work").is_ok());
    assert!(validate_imap_flag("\\Seen)\r\nA2 LOGOUT").is_err());
    assert!(validate_imap_flag("bad flag").is_err());
    assert!(validate_imap_flag("").is_err());

    assert!(validate_search_key("HEADER X-Rustle-Draft \"abc123\"").is_ok());
    assert!(validate_search_key("UNSEEN\r\nA2 EXPUNGE").is_err());
    assert!(validate_search_key("OR (UNSEEN").is_err());
    assert!(validate_search_key("HEADER X \"unterminated").is_err());
    assert!(validate_search_key("TEXT {10+}").is_err(), "a literal would swallow the next command");
    assert!(validate_search_key("TEXT {10}").is_err());
    assert!(validate_search_key("HEADER X \"{1}\"").is_ok(), "inside quotes it is only text");

    assert_eq!(encode_wire_mailbox("INBOX", false), "INBOX");
    assert_eq!(encode_wire_mailbox("Café", true), "Café");
    assert_eq!(encode_wire_mailbox("Caf&AOk-", true), "Café");
    assert_eq!(encode_wire_mailbox("Invoices/Priv&AOk- &- werk", true), "Invoices/Privé & werk");
    let m_utf7 = encode_wire_mailbox("Café", false);
    assert_eq!(m_utf7, "Caf&AOk-");
    assert_eq!(canonical_mailbox("Café", true), "Caf&AOk-");
    assert_eq!(canonical_mailbox("Caf&AOk-", false), "Caf&AOk-");
    // A literal folder named `Caf&AOk-` on a UTF-8 server round-trips losslessly via `Caf&-AOk-`.
    let literal_canonical = canonical_mailbox("Caf&AOk-", true);
    assert_eq!(literal_canonical, "Caf&-AOk-");
    assert_eq!(encode_wire_mailbox(&literal_canonical, true), "Caf&AOk-");
}

#[tokio::test]
async fn utf8_enabled_roundtrips_stored_mutf7_paths_over_wire() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.splitn(2, ' ');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            seen_srv.lock().unwrap().push(rest.to_string());
            let verb = rest.split(' ').next().unwrap_or_default().to_ascii_uppercase();
            let reply = match verb.as_str() {
                "LOGIN" => format!("{tag} OK logged in\r\n"),
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 ENABLE UTF8=ACCEPT IDLE\r\n{tag} OK caps\r\n"),
                "ENABLE" => format!("* ENABLED UTF8=ACCEPT\r\n{tag} OK enabled\r\n"),
                "LIST" => format!(
                    "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\HasNoChildren) \"/\" \"Café\"\r\n{tag} OK list\r\n"
                ),
                "EXAMINE" => format!(
                    "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 1] ok\r\n{tag} OK [READ-ONLY] examine\r\n"
                ),
                _ => format!("{tag} OK done\r\n"),
            };
            let _ = write.write_all(reply.as_bytes()).await;
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    // Enables UTF8=ACCEPT while in Authenticated state.
    assert!(conn.can_idle().await.unwrap());
    // LIST returning UTF-8 "Café" is normalized to canonical Modified UTF-7 "Caf&AOk-".
    let folders = conn.list_folders().await.unwrap();
    assert!(folders.iter().any(|f| f.path == "Caf&AOk-"), "got folders: {folders:?}");
    // Passing stored Modified UTF-7 "Caf&AOk-" to EXAMINE translates to UTF-8 "Café" on the wire.
    conn.examine("Caf&AOk-").await.unwrap();
    let commands = seen.lock().unwrap().clone();
    assert!(commands.iter().any(|c| c == "ENABLE UTF8=ACCEPT"), "expected ENABLE UTF8=ACCEPT: {commands:?}");
    assert!(commands.iter().any(|c| c == "EXAMINE \"Café\""), "expected UTF-8 EXAMINE on wire: {commands:?}");
}

#[tokio::test]
async fn enable_ok_without_enabled_response_stays_in_mutf7_mode() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.splitn(2, ' ');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            seen_srv.lock().unwrap().push(rest.to_string());
            let verb = rest.split(' ').next().unwrap_or_default().to_ascii_uppercase();
            let reply = match verb.as_str() {
                "LOGIN" => format!("{tag} OK logged in\r\n"),
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 ENABLE UTF8=ACCEPT IDLE\r\n{tag} OK caps\r\n"),
                // RFC 5161 §3.2: OK without `* ENABLED UTF8=ACCEPT` means UTF8=ACCEPT was NOT enabled.
                "ENABLE" => format!("{tag} OK ignored\r\n"),
                "EXAMINE" => format!(
                    "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 1] ok\r\n{tag} OK [READ-ONLY] examine\r\n"
                ),
                _ => format!("{tag} OK done\r\n"),
            };
            let _ = write.write_all(reply.as_bytes()).await;
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    assert!(conn.can_idle().await.unwrap());
    conn.examine("Caf&AOk-").await.unwrap();
    let commands = seen.lock().unwrap().clone();
    assert!(commands.iter().any(|c| c == "EXAMINE \"Caf&AOk-\""), "expected Modified UTF-7 on wire: {commands:?}");
}

#[tokio::test]
async fn capability_and_noop_errors_are_not_treated_as_ok() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.splitn(2, ' ');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            let verb = rest.split(' ').next().unwrap_or_default().to_ascii_uppercase();
            let reply = match verb.as_str() {
                "LOGIN" => format!("{tag} OK logged in\r\n"),
                "CAPABILITY" => format!("{tag} NO throttled\r\n"),
                "NOOP" => format!("{tag} NO backend error\r\n"),
                _ => format!("{tag} OK done\r\n"),
            };
            let _ = write.write_all(reply.as_bytes()).await;
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    assert!(conn.caps().await.is_err(), "CAPABILITY NO must return Err instead of caching uidplus=false");
    assert!(conn.noop().await.is_err(), "NOOP NO must return Err");
    assert!(!conn.is_alive().await, "is_alive must return false when NOOP returns NO");
}

/// RFC 5161 §3.1: ENABLE is only allowed before a folder is opened; the server stays in a
/// folder after RENAME and DELETE too.
#[tokio::test]
async fn utf8_is_never_enabled_once_a_folder_was_opened() {
    let (server, seen) = recording_server_with("IMAP4rev1 ENABLE UTF8=ACCEPT", "").await;
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.examine("INBOX").await.unwrap();
    let _ = conn.rename_folder("Old", "Nieuw").await;
    let _ = conn.examine("Café").await;
    assert_eq!(recorded(&seen, "ENABLE").await, 0, "{:?}", seen.lock().unwrap());
}

#[tokio::test]
async fn capability_line_during_enable_does_not_count_as_enabled() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.splitn(2, ' ');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            seen_srv.lock().unwrap().push(rest.to_string());
            let verb = rest.split(' ').next().unwrap_or_default().to_ascii_uppercase();
            let reply = match verb.as_str() {
                "LOGIN" => format!("{tag} OK logged in\r\n"),
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 ENABLE UTF8=ACCEPT IDLE\r\n{tag} OK caps\r\n"),
                // An unasked CAPABILITY list, but no `* ENABLED`: UTF-8 was not switched on.
                "ENABLE" => format!("* CAPABILITY IMAP4rev1 ENABLE UTF8=ACCEPT\r\n{tag} OK ignored\r\n"),
                "EXAMINE" => format!(
                    "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 1] ok\r\n{tag} OK [READ-ONLY] examine\r\n"
                ),
                _ => format!("{tag} OK done\r\n"),
            };
            let _ = write.write_all(reply.as_bytes()).await;
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    assert!(conn.can_idle().await.unwrap());
    conn.examine("Caf&AOk-").await.unwrap();
    let commands = seen.lock().unwrap().clone();
    assert!(commands.iter().any(|c| c == "EXAMINE \"Caf&AOk-\""), "expected Modified UTF-7 on wire: {commands:?}");
}

/// Audit M9: new mail the server told of in the middle of a fetch was dropped, and the
/// wait for news that followed did not hear of it again for up to nine minutes.
#[tokio::test]
async fn news_told_during_a_command_ends_the_next_wait_at_once() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.splitn(2, ' ');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            seen_srv.lock().unwrap().push(rest.to_string());
            let verb = rest.split(' ').next().unwrap_or_default().to_ascii_uppercase();
            let reply = match verb.as_str() {
                "LOGIN" => format!("{tag} OK logged in\r\n"),
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 IDLE\r\n{tag} OK caps\r\n"),
                "EXAMINE" => format!(
                    "* 1 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 2] ok\r\n{tag} OK [READ-ONLY] examine\r\n"
                ),
                "UID" => format!("* 2 EXISTS\r\n{tag} OK fetched\r\n"),
                "IDLE" => "+ idling\r\n".to_string(),
                _ => format!("{tag} OK done\r\n"),
            };
            let _ = write.write_all(reply.as_bytes()).await;
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.examine("INBOX").await.unwrap();
    assert_eq!(conn.fetch_raw(1).await.unwrap(), None);
    let waited = tokio::time::timeout(Duration::from_secs(5), conn.idle(Duration::from_secs(60))).await;
    let (mut conn, end) = waited.expect("no wait").unwrap();
    assert_eq!(end, IdleEnd::Pending);
    assert!(!seen.lock().unwrap().iter().any(|c| c == "IDLE"), "no wait was started");
    // Told once: a fresh look at the folder starts quiet again.
    conn.examine("INBOX").await.unwrap();
    assert!(!conn.news);
}

#[tokio::test]
async fn without_uidplus_no_copy_or_deletion_is_started() {
    // Every UID command here would receive NO. Refuse before even asking.
    let mut conn = connection_answering_uid_commands_with("{tag} NO unexpected UID command\r\n").await;
    assert!(matches!(conn.expunge_messages(&[1]).await, Err(ProtocolError::Unsupported(_))));
    assert!(matches!(conn.move_messages(&[1], "Trash").await, Err(ProtocolError::Unsupported(_))));
}

#[tokio::test]
async fn a_refusal_after_uid_copy_reports_the_copy_already_made() {
    let (server, seen) = recording_server_with("IMAP4rev1 IDLE UIDPLUS", "").await;
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.select("INBOX").await.unwrap();
    let mut copied = Vec::new();
    let error = conn.move_with_uids(&[7], "Archive", &mut copied).await.unwrap_err();
    assert_eq!(copied, [(42, 91)]);
    assert!(matches!(error, ProtocolError::Copied(_)), "{error:?}");
    assert_eq!(recorded(&seen, "UID COPY").await, 1);
    assert_eq!(recorded(&seen, "UID STORE").await, 1);
    assert_eq!(recorded(&seen, "UID EXPUNGE").await, 0);
}

#[tokio::test]
async fn a_tagged_no_after_expunge_leaves_the_source_available_for_reconciliation() {
    let (server, seen) = recording_server_with("IMAP4rev1 MOVE", "").await;
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.select("Trash").await.unwrap();
    let mut copied = Vec::new();
    let err = conn.move_with_uids(&[1, 2], "INBOX", &mut copied).await.unwrap_err();
    assert!(matches!(err, ProtocolError::Imap(async_imap::error::Error::No(_))));
    assert!(copied.is_empty());
    let remaining = conn.fetch_flags(&[1, 2]).await.unwrap();
    assert_eq!(remaining.iter().map(|(uid, _)| *uid).collect::<Vec<_>>(), [1]);
    assert_eq!(recorded(&seen, "UID MOVE 1:2 ").await, 1);
    assert_eq!(recorded(&seen, "UID FETCH 1:2 ").await, 1);
}

#[tokio::test]
async fn copyuid_pairs_keep_their_source_across_tagged_and_untagged_responses() {
    let (server, _) = recording_server_with("IMAP4rev1 MOVE UIDPLUS", "").await;
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.select("Work").await.unwrap();
    assert_eq!(conn.move_mapped(&[7, 8], "Trash").await.unwrap(), [(8, 42, 91), (7, 42, 95)]);
    assert!(conn.move_mapped(&[11, 12], "Trash").await.unwrap().is_empty());
}

#[tokio::test]
async fn move_reports_untagged_copyuid_only_for_requested_messages() {
    let (server, seen) = recording_server_with("IMAP4rev1 MOVE UIDPLUS", "").await;
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    conn.select("Archive").await.unwrap();
    let mut copied = Vec::new();
    conn.move_with_uids(&[7, 8, 9], "INBOX", &mut copied).await.unwrap();
    assert_eq!(copied, [(42, 91), (42, 95), (42, 96)]);
    copied.clear();
    conn.move_with_uids(&[7, 8, 10], "INBOX", &mut copied).await.unwrap();
    assert!(copied.is_empty(), "the server included an unrelated UID");
    assert!(conn.move_with_uids(&[7], "invalid\r\nfolder", &mut copied).await.is_err());
    assert_eq!(recorded(&seen, "UID MOVE").await, 2);
}

/// Review 23 Dec 2026 (PROTOCOL-R2-4): the reply parser hands a quoted name over with its
/// escapes, and sending it back escaped them again: the folder never synced.
#[tokio::test]
async fn folder_names_with_quotes_and_backslashes_are_read_as_the_server_means_them() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let (tag, rest) = line.split_once(' ').unwrap_or_default();
            seen_srv.lock().unwrap().push(rest.to_string());
            // RFC 3501: inside quotes `\"` is a quote and `\\` a backslash. A literal has no escapes.
            let listed = |verb: &str| {
                format!(
                    "* {verb} () \"/\" \"INBOX\"\r\n* {verb} () \"/\" \"Old \\\"2025\\\" bills\"\r\n\
                     * {verb} () \"\\\\\" \"Work\\\\Sent\"\r\n* {verb} () \"/\" {{9}}\r\nA \"b\" \\ c\r\n{tag} OK done\r\n"
                )
            };
            let reply = match rest.split(' ').next().unwrap_or_default() {
                "LIST" => listed("LIST"),
                "LSUB" => listed("LSUB"),
                _ => format!("{tag} OK done\r\n"),
            };
            let _ = write.write_all(reply.as_bytes()).await;
        }
    });
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::Password("pw".into());
    let mut conn =
        ImapConnection::connect_with_timeout(&server, "me@example.com", &creds, Duration::from_secs(5)).await.unwrap();
    let folders = conn.list_folders().await.unwrap();
    let paths: Vec<_> = folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["INBOX", "Old \"2025\" bills", "Work\\Sent", "A \"b\" \\ c"]);
    assert_eq!(folders[2].delimiter.as_deref(), Some("\\"));
    assert_eq!(folders[2].role, Some(FolderRole::Sent), "the last part of the name tells the role");
    for path in paths {
        assert!(conn.is_subscribed(path).await.unwrap(), "{path}");
    }
    conn.examine("Old \"2025\" bills").await.ok();
    let commands = seen.lock().unwrap().clone();
    assert!(commands.iter().any(|c| c == "EXAMINE \"Old \\\"2025\\\" bills\""), "{commands:?}");
}
