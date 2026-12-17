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
