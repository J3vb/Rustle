//! The seam between sync logic and the network. Tests swap in [`crate::fake::FakeBackend`].

use async_trait::async_trait;
use rustle_accounts::Credentials;
use rustle_domain::{Account, Flags, MessageHeaders};
use rustle_protocol::{ImapConnection, RemoteFolder, RemoteFolderStatus};

use crate::EngineError;

#[async_trait]
pub trait MailBackend: Send + Sync {
    async fn connect(&self, account: &Account, creds: &Credentials) -> Result<Box<dyn MailSession>, EngineError>;
}

#[async_trait]
pub trait MailSession: Send {
    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, EngineError>;
    async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError>;
    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError>;
    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError>;
    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError>;
    async fn logout(self: Box<Self>);
}

/// The real thing: IMAP over the network.
#[derive(Default)]
pub struct ImapBackend;

#[async_trait]
impl MailBackend for ImapBackend {
    async fn connect(&self, account: &Account, creds: &Credentials) -> Result<Box<dyn MailSession>, EngineError> {
        let conn = ImapConnection::connect(&account.config.imap, &account.config.username, creds).await?;
        Ok(Box::new(conn))
    }
}

#[async_trait]
impl MailSession for ImapConnection {
    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, EngineError> {
        Ok(ImapConnection::list_folders(self).await?)
    }
    async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        Ok(ImapConnection::examine(self, path).await?)
    }
    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError> {
        Ok(ImapConnection::all_uids(self).await?)
    }
    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError> {
        Ok(ImapConnection::fetch_headers(self, uids).await?)
    }
    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError> {
        Ok(ImapConnection::fetch_flags(self, uids).await?)
    }
    async fn logout(self: Box<Self>) {
        ImapConnection::logout(*self).await
    }
}
