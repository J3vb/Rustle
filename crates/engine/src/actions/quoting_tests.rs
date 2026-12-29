//! A queued reply gets the original's formatting and pictures, or goes out as written.

use std::sync::Arc;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{FolderRole, OutgoingDraft, Provider, QuotedOriginal};

use super::SessionPool;
use crate::fake::FakeBackend;

#[tokio::test]
async fn a_reply_is_sent_with_the_originals_formatting() {
    let store = rustle_storage::Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@example.org", "Me")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(account, SecretKind::Password, "pw").unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let server = FakeBackend::new();
    server.add_folder("INBOX", Some(FolderRole::Inbox));
    let raw = b"Subject: News\r\nContent-Type: text/html\r\n\r\n<p><b>Bold news</b></p>\r\n";
    server.deliver_with_raw("INBOX", "News", "a@example.org", 100, raw.to_vec());
    let acc = store.get_account(account).unwrap();
    crate::sync_account(&store, &server, creds.as_ref(), &acc, &crate::SyncOptions::default()).await.unwrap();
    let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let original = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
    store.save_body(original, raw).unwrap();
    let pool = SessionPool::new(store.clone(), Arc::new(server.clone()), creds);
    let draft = OutgoingDraft {
        to: vec!["a@example.org".into()],
        subject: "Re: News".into(),
        body: "Thanks\n\n> Bold news".into(),
        quoted: Some(QuotedOriginal {
            message: original,
            own_html: "<html><body><div>Thanks</div></body></html>".into(),
            heading: "Anna wrote:".into(),
            reply: true,
        }),
        ..Default::default()
    };
    let page = |server: &FakeBackend| {
        rustle_protocol::mime::open_mail(&server.sent().pop().unwrap(), 0).original.map(|p| p.html)
    };
    pool.send(account, draft.clone()).await.unwrap();
    let html = page(&server).expect("an HTML part");
    assert!(html.contains("Thanks") && html.contains("<b>Bold news</b>"), "{html}");

    // Gone before it was queued: the plain text still goes out.
    store.delete_uids(inbox.id, &[1]).unwrap();
    pool.send(account, draft).await.unwrap();
    assert_eq!(page(&server), None);
}
