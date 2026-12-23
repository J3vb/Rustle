//! Fake servers that are slow or never answer, for the tests of closing the engine.

use std::time::Duration;

use rustle_domain::Flags;
use rustle_engine::fake::FakeBackend;

/// A server that takes a while to answer a login, and (with `hang_logout`) never answers a goodbye.
pub struct SlowLogin(pub FakeBackend, pub bool);

/// A session of the fake server whose LOGOUT never answers, like a connection that died in sleep.
struct HangingLogout(Box<dyn rustle_engine::MailSession>);

#[async_trait::async_trait]
impl rustle_engine::MailSession for HangingLogout {
    async fn list_folders(&mut self) -> Result<Vec<rustle_protocol::RemoteFolder>, rustle_engine::EngineError> {
        self.0.list_folders().await
    }
    async fn examine(&mut self, path: &str) -> Result<rustle_protocol::RemoteFolderStatus, rustle_engine::EngineError> {
        self.0.examine(path).await
    }
    async fn all_uids(&mut self) -> Result<Vec<u32>, rustle_engine::EngineError> {
        self.0.all_uids().await
    }
    async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, rustle_engine::EngineError> {
        self.0.search_uids(key).await
    }
    async fn fetch_headers(
        &mut self,
        uids: &[u32],
    ) -> Result<Vec<rustle_domain::MessageHeaders>, rustle_engine::EngineError> {
        self.0.fetch_headers(uids).await
    }
    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, rustle_engine::EngineError> {
        self.0.fetch_flags(uids).await
    }
    async fn select(&mut self, path: &str) -> Result<rustle_protocol::RemoteFolderStatus, rustle_engine::EngineError> {
        self.0.select(path).await
    }
    async fn fetch_flags_changed_since(
        &mut self,
        modseq: u64,
    ) -> Result<Vec<(u32, Flags)>, rustle_engine::EngineError> {
        self.0.fetch_flags_changed_since(modseq).await
    }
    async fn is_alive(&mut self) -> bool {
        self.0.is_alive().await
    }
    async fn noop(&mut self) -> Result<(), rustle_engine::EngineError> {
        self.0.noop().await
    }
    async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, rustle_engine::EngineError> {
        self.0.fetch_raw(uid).await
    }
    async fn tags_kept(&mut self) -> Result<u16, rustle_engine::EngineError> {
        self.0.tags_kept().await
    }
    async fn store_flags(
        &mut self,
        uids: &[u32],
        add: &[&str],
        remove: &[&str],
    ) -> Result<(), rustle_engine::EngineError> {
        self.0.store_flags(uids, add, remove).await
    }
    async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), rustle_engine::EngineError> {
        self.0.append(path, raw, flags).await
    }
    async fn can_move_messages(&mut self) -> Result<bool, rustle_engine::EngineError> {
        self.0.can_move_messages().await
    }
    async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), rustle_engine::EngineError> {
        self.0.move_messages(uids, dest).await
    }
    async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), rustle_engine::EngineError> {
        self.0.expunge_messages(uids).await
    }
    async fn create_folder(&mut self, path: &str) -> Result<(), rustle_engine::EngineError> {
        self.0.create_folder(path).await
    }
    async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), rustle_engine::EngineError> {
        self.0.rename_folder(from, to).await
    }
    async fn delete_folder(&mut self, path: &str) -> Result<(), rustle_engine::EngineError> {
        self.0.delete_folder(path).await
    }
    async fn can_idle(&mut self) -> Result<bool, rustle_engine::EngineError> {
        self.0.can_idle().await
    }
    async fn idle(
        self: Box<Self>,
        max: Duration,
    ) -> Result<(Box<dyn rustle_engine::MailSession>, rustle_protocol::IdleEnd), rustle_engine::EngineError> {
        let (inner, end) = self.0.idle(max).await?;
        Ok((Box::new(HangingLogout(inner)), end))
    }
    async fn logout(self: Box<Self>) {
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

#[async_trait::async_trait]
impl rustle_engine::MailBackend for SlowLogin {
    async fn connect(
        &self,
        account: &rustle_domain::Account,
        creds: &rustle_accounts::Credentials,
    ) -> Result<Box<dyn rustle_engine::MailSession>, rustle_engine::EngineError> {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let session = self.0.connect(account, creds).await?;
        Ok(if self.1 { Box::new(HangingLogout(session)) } else { session })
    }
    async fn send(
        &self,
        account: &rustle_domain::Account,
        creds: &rustle_accounts::Credentials,
        message: rustle_protocol::smtp::OutgoingMessage,
    ) -> Result<(), rustle_engine::EngineError> {
        self.0.send(account, creds, message).await
    }
    async fn fetch_web(&self, url: &str) -> Result<(String, Vec<u8>), rustle_engine::EngineError> {
        self.0.fetch_web(url).await
    }
    async fn fetch_feed(&self, url: &str) -> Result<Vec<u8>, rustle_engine::EngineError> {
        self.0.fetch_feed(url).await
    }
    async fn unsubscribe_one_click(&self, url: &str) -> Result<(), rustle_engine::EngineError> {
        self.0.unsubscribe_one_click(url).await
    }
    async fn dav(
        &self,
        account: &rustle_domain::Account,
        creds: rustle_accounts::Credentials,
        trusted: Vec<String>,
    ) -> Result<Box<dyn rustle_engine::calendar::DavSession>, rustle_engine::EngineError> {
        self.0.dav(account, creds, trusted).await
    }
    async fn contacts(
        &self,
        account: &rustle_domain::Account,
        creds: rustle_accounts::Credentials,
    ) -> Result<Box<dyn rustle_engine::contacts::ContactSession>, rustle_engine::EngineError> {
        self.0.contacts(account, creds).await
    }
}
