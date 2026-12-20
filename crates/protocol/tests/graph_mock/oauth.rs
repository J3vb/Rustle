//! Use the OAuth refresh responses for real mail and contact requests, all on loopback.

use std::collections::HashMap;
use std::time::Duration;

use rustle_accounts::oauth::{ClientConfig, refresh, refresh_with};
use rustle_accounts::{Credentials, OAuthProvider};
use rustle_domain::{Security, ServerConfig};
use rustle_protocol::{ImapConnection, smtp};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::{GraphClient, PeopleClient, serve};

fn check_refresh(request: &str, refresh_token: &str, scopes: &[&str]) {
    assert!(request.starts_with("POST "));
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    let form: HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], refresh_token);
    if scopes.is_empty() {
        assert!(!form.contains_key("scope"));
    } else {
        let mut requested: Vec<_> = form["scope"].split_whitespace().collect();
        requested.sort_unstable();
        assert_eq!(requested, scopes);
    }
}

fn check_bearer(requests: &[String], token: &str) {
    let expected = format!("Bearer {token}");
    for request in requests {
        let (_, auth) = request
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .unwrap();
        assert_eq!(auth.trim(), expected);
    }
}

/// Both servers expect the base64 XOAUTH2 response for me@example.org and "mail-test".
/// The outgoing check must authenticate without submitting any mail.
async fn check_mail_login(access_token: &str) {
    const RESPONSE: &str = "dXNlcj1tZUBleGFtcGxlLm9yZwFhdXRoPUJlYXJlciBtYWlsLXRlc3QBAQ==";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
    let creds = Credentials::OAuth2 { access_token: access_token.into() };
    let login = async {
        let _imap = ImapConnection::connect(&server, "me@example.org", &creds).await.unwrap();
        smtp::check(&server, "me@example.org", &creds).await.unwrap();
    };
    let accept = async {
        let (imap, _) = listener.accept().await.unwrap();
        let (read, mut reply) = imap.into_split();
        let mut lines = BufReader::new(read).lines();
        reply.write_all(b"* OK IMAP ready\r\n").await.unwrap();
        let command = lines.next_line().await.unwrap().unwrap();
        let (tag, auth) = command.split_once(' ').unwrap();
        assert_eq!(auth, "AUTHENTICATE XOAUTH2");
        reply.write_all(b"+ \r\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap(), RESPONSE);
        reply.write_all(format!("{tag} OK authenticated\r\n").as_bytes()).await.unwrap();

        let (smtp, _) = listener.accept().await.unwrap();
        let (read, mut reply) = smtp.into_split();
        let mut lines = BufReader::new(read).lines();
        reply.write_all(b"220 SMTP ready\r\n").await.unwrap();
        assert!(lines.next_line().await.unwrap().unwrap().starts_with("EHLO "));
        reply.write_all(b"250-ready\r\n250 AUTH PLAIN LOGIN XOAUTH2\r\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap(), format!("AUTH XOAUTH2 {RESPONSE}"));
        reply.write_all(b"235 authenticated\r\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap(), "NOOP");
        reply.write_all(b"250 ok\r\n").await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(login, accept) }).await.unwrap();
}

#[tokio::test]
async fn gmail_refresh_covers_imap_smtp_and_both_people_lists() {
    let (base, seen) = serve(vec![
        ("/v1.0/token", r#"{"access_token":"mail-test","token_type":"Bearer","expires_in":3600}"#.into()),
        (
            "/v1.0/people/me/connections?personFields=names%2CemailAddresses&pageSize=1000&pageToken=two%2B%2F%3D",
            r#"{"connections":[{"resourceName":"people/2","emailAddresses":[{"value":"two@example.org"}]}]}"#.into(),
        ),
        (
            "/v1.0/people/me/connections",
            r#"{"connections":[{"resourceName":"people/1"}],"totalItems":2,"nextPageToken":"two+/="}"#.into(),
        ),
        (
            "/v1.0/otherContacts",
            r#"{"otherContacts":[{"resourceName":"otherContacts/3","emailAddresses":[{"value":"o@x.test"}]}]}"#.into(),
        ),
    ])
    .await;
    let client = ClientConfig { client_id: "desktop".into(), client_secret: Some("example".into()) };
    let mut google = OAuthProvider::google(client);
    google.token_url = format!("{base}/token");
    let mail = refresh(&google, "old+/=").await.unwrap();
    check_mail_login(&mail.access_token).await;
    let contacts = PeopleClient::new(&mail.access_token, &base).unwrap().list_contacts().await.unwrap();
    assert_eq!(contacts.len(), 2);
    assert_eq!(contacts[0].emails, ["two@example.org"]);
    assert_eq!(contacts[1].emails, ["o@x.test"]);
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 4);
    check_refresh(&requests[0], "old+/=", &[]);
    check_bearer(&requests[1..], "mail-test");
}

#[tokio::test]
async fn outlook_refresh_separates_imap_and_smtp_from_graph() {
    let (base, seen) = serve(vec![
        (
            "/v1.0/mail-token",
            r#"{"access_token":"mail-test","token_type":"Bearer","refresh_token":"rotated+/="}"#.into(),
        ),
        ("/v1.0/graph-token", r#"{"access_token":"graph-test","token_type":"Bearer"}"#.into()),
        ("/v1.0/me/contacts", r#"{"value":[{"id":"a","emailAddresses":[{"address":"a@example.org"}]}]}"#.into()),
        ("/v1.0/me/contactFolders", r#"{"value":[]}"#.into()),
        ("/v1.0/me/calendars", r#"{"value":[{"id":"c","name":"Work"}]}"#.into()),
    ])
    .await;
    let mut ms = OAuthProvider::microsoft(ClientConfig { client_id: "desktop".into(), client_secret: None });
    ms.token_url = format!("{base}/mail-token");
    let mail = refresh(&ms, "old").await.unwrap();
    check_mail_login(&mail.access_token).await;
    ms.token_url = format!("{base}/graph-token");
    let rotated = mail.refresh_token.as_deref().unwrap();
    let graph = refresh_with(&ms, rotated, &ms.calendar_scopes).await.unwrap();
    let client = GraphClient::new(&graph.access_token, &base).unwrap();
    assert_eq!(client.list_contacts().await.unwrap()[0].emails, ["a@example.org"]);
    assert_eq!(client.list_calendars().await.unwrap()[0].name, "Work");
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 5);
    let mail_scopes =
        &["https://outlook.office.com/IMAP.AccessAsUser.All", "https://outlook.office.com/SMTP.Send", "offline_access"];
    check_refresh(&requests[0], "old", mail_scopes);
    check_refresh(
        &requests[1],
        "rotated+/=",
        &[
            "https://graph.microsoft.com/Calendars.ReadWrite",
            "https://graph.microsoft.com/Contacts.ReadWrite",
            "offline_access",
        ],
    );
    check_bearer(&requests[2..], "graph-test");
}
