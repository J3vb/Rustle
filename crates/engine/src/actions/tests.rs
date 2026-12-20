//! Unit tests for the session pool that need its private parts.

use super::*;

/// Review finding: a sync that ran across a new sign-in (or removal, or closing)
/// put its old connection back, and the next sync used it.
#[tokio::test]
async fn a_sync_connection_is_not_kept_across_sign_in_or_closing() {
    use rustle_accounts::{MemorySecrets, OAuthClients, StoredCredentials, preset};
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let server = crate::fake::FakeBackend::new();
    let creds = Arc::new(StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default()));
    let pool = SessionPool::new(store.clone(), Arc::new(server.clone()), creds);
    let acc = store.get_account(account).unwrap();
    let fresh = || async { server.connect(&acc, &rustle_accounts::Credentials::Password("pw".into())).await.unwrap() };

    let ticket = pool.take_for_sync(account).await;
    pool.keep_for_sync(account, ticket, fresh().await).await;
    assert!(pool.take_for_sync(account).await.session.is_some(), "kept when nothing happened");

    let ticket = pool.take_for_sync(account).await;
    pool.forget(account).await;
    pool.keep_for_sync(account, ticket, fresh().await).await;
    assert!(pool.take_for_sync(account).await.session.is_none(), "signed in again meanwhile");

    let ticket = pool.take_for_sync(account).await;
    pool.close_all().await;
    pool.keep_for_sync(account, ticket, fresh().await).await;
    assert!(pool.take_for_sync(account).await.session.is_none(), "closing meanwhile");
}

#[tokio::test]
async fn closed_pool_refuses_checkout() {
    use rustle_accounts::{MemorySecrets, OAuthClients, StoredCredentials, preset};
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let server = crate::fake::FakeBackend::new();
    let creds = Arc::new(StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default()));
    let pool = SessionPool::new(store, Arc::new(server), creds);
    pool.close_all().await;
    let err = pool.checkout(account).await.err().expect("closed pool must reject checkout");
    assert!(err.to_string().contains("closing"));
}

#[derive(Clone, Copy)]
enum RemovalCase {
    RefusedMove,
    RefusedRestore { subscribed: bool },
    ReusedName,
    FailedList,
    Gone,
}

async fn remove_work(case: RemovalCase) -> Vec<String> {
    use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        let mut work = "Work".to_string();
        let mut changes = Vec::new();
        let mut subscriptions = std::collections::BTreeSet::new();
        if !matches!(case, RemovalCase::RefusedRestore { subscribed: false }) {
            subscriptions.insert(work.clone());
        }
        let mut moved = false;
        let mut deleted = false;
        while let Some(line) = lines.next_line().await.unwrap() {
            let (tag, command) = line.split_once(' ').unwrap();
            let mut words = command.split_whitespace();
            let verb = words.next().unwrap();
            let reply = match verb {
                "LOGIN" | "NOOP" => format!("{tag} OK done\r\n"),
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 MOVE\r\n{tag} OK done\r\n"),
                "LSUB" => {
                    let mut reply = String::new();
                    for name in &subscriptions {
                        reply.push_str(&format!("* LSUB () \"/\" \"{name}\"\r\n"));
                    }
                    format!("{reply}{tag} OK done\r\n")
                }
                "LIST" if deleted => {
                    changes.push(verb.to_string());
                    match case {
                        RemovalCase::FailedList => format!("{tag} NO list refused\r\n"),
                        RemovalCase::ReusedName => {
                            format!("* LIST () \"/\" INBOX\r\n* LIST () \"/\" Work\r\n{tag} OK done\r\n")
                        }
                        _ => format!("* LIST () \"/\" INBOX\r\n{tag} OK done\r\n"),
                    }
                }
                "LIST" => format!(
                    "* LIST () \"/\" INBOX\r\n* LIST () \"/\" Trash\r\n* LIST () \"/\" {work}\r\n{tag} OK done\r\n"
                ),
                "SELECT" | "EXAMINE" => {
                    let count = u32::from(!moved);
                    format!("* {count} EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n{tag} OK done\r\n")
                }
                "UID" if command == "UID SEARCH ALL" && moved => format!("* SEARCH\r\n{tag} OK done\r\n"),
                "UID" if command == "UID SEARCH ALL" => format!("* SEARCH 1\r\n{tag} OK done\r\n"),
                "UID" if command.starts_with("UID MOVE ") => {
                    changes.push(command.to_string());
                    if matches!(case, RemovalCase::RefusedMove | RemovalCase::RefusedRestore { .. }) {
                        format!("{tag} NO move refused\r\n")
                    } else {
                        moved = true;
                        format!("{tag} OK moved\r\n")
                    }
                }
                "RENAME" => {
                    assert_eq!(words.next().unwrap().trim_matches('"'), work);
                    changes.push(verb.to_string());
                    let to = words.next().unwrap().trim_matches('"');
                    if to == "Work" && matches!(case, RemovalCase::RefusedRestore { .. }) {
                        format!("{tag} NO restore refused\r\n")
                    } else {
                        work = to.to_string();
                        format!("{tag} OK done\r\n")
                    }
                }
                "DELETE" => {
                    // Another session can create and subscribe to Work just
                    // before the server confirms DELETE of its temporary name.
                    assert_eq!(words.next().unwrap().trim_matches('"'), work);
                    deleted = true;
                    changes.push(verb.to_string());
                    format!("{tag} OK done\r\n")
                }
                "SUBSCRIBE" | "UNSUBSCRIBE" => {
                    let name = words.next().unwrap().trim_matches('"');
                    if verb == "SUBSCRIBE" {
                        subscriptions.insert(name.to_string());
                    } else {
                        subscriptions.remove(name);
                    }
                    let name = if name == work { "temporary" } else { name };
                    changes.push(format!("{verb} {name}"));
                    format!("{tag} OK done\r\n")
                }
                _ => format!("{tag} BAD unexpected command\r\n"),
            };
            write.write_all(reply.as_bytes()).await.unwrap();
        }
        (work, changes)
    });

    let mut cfg = preset(Provider::Telenet, "me@telenet.be", "Me");
    cfg.imap = ServerConfig { host: "127.0.0.1".into(), port, security: rustle_domain::Security::Plain };
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&cfg).unwrap();
    let work = store.upsert_folder(account, "Work", Some("/"), None).unwrap();
    let trash = store.upsert_folder(account, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store.set_uid_validity(work, 7).unwrap();
    store.set_uid_validity(trash, 7).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(account, SecretKind::Password, "pw").unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let pool = SessionPool::new(store.clone(), Arc::new(crate::ImapBackend), creds);
    let timeout = std::time::Duration::from_secs(5);
    let result = tokio::time::timeout(timeout, pool.delete_folder(work)).await.unwrap();
    if matches!(case, RemovalCase::RefusedMove) {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("restored"), "{error}");
    } else if let RemovalCase::RefusedRestore { subscribed } = case {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("temporary"), "{error}");
        let kept = store.folder(work).unwrap().path;
        assert!(kept.starts_with("Work-Rustle-"));
        let check = pool.run_once(account, |s| {
            let path = kept.clone();
            Box::pin(async move { Ok((s.is_subscribed(&path).await?, s.is_subscribed("Work").await?)) })
        });
        assert_eq!(tokio::time::timeout(timeout, check).await.unwrap().unwrap(), (subscribed, false));
    } else {
        result.unwrap();
        assert!(store.folder(work).is_err());
    }
    assert!(store.pending_folder_renames(account).unwrap().is_empty());
    drop(pool);
    let (path, changes) = tokio::time::timeout(timeout, server).await.unwrap().unwrap();
    if matches!(case, RemovalCase::RefusedMove) {
        assert_eq!(path, "Work");
    }
    changes
}

#[tokio::test]
async fn a_refused_move_restores_the_folder_without_touching_subscriptions() {
    let changes = remove_work(RemovalCase::RefusedMove).await;
    assert_eq!(changes, ["RENAME", "UID MOVE 1 \"Trash\"", "RENAME"]);
}

#[tokio::test]
async fn a_failed_move_and_restore_keep_the_subscription_with_the_verified_mailbox() {
    for subscribed in [true, false] {
        let changes = remove_work(RemovalCase::RefusedRestore { subscribed }).await;
        let mut expected = vec!["RENAME", "UID MOVE 1 \"Trash\"", "RENAME"];
        if subscribed {
            expected.extend(["SUBSCRIBE temporary", "UNSUBSCRIBE Work"]);
        }
        assert_eq!(changes, expected);
    }
}

#[tokio::test]
async fn a_name_reused_during_delete_keeps_its_subscription() {
    let expected = ["RENAME", "UID MOVE 1 \"Trash\"", "DELETE", "UNSUBSCRIBE temporary", "LIST"];
    assert_eq!(remove_work(RemovalCase::ReusedName).await, expected);
    assert_eq!(remove_work(RemovalCase::FailedList).await, expected);
    let mut cleanup = expected.to_vec();
    cleanup.push("UNSUBSCRIBE Work");
    assert_eq!(remove_work(RemovalCase::Gone).await, cleanup);
}
