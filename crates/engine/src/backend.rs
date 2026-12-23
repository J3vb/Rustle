//! The seam between sync logic and the network. Tests swap in [`crate::fake::FakeBackend`].

use std::time::Duration;

use async_trait::async_trait;
use rustle_accounts::Credentials;
use rustle_domain::{Account, Flags, MessageHeaders};
use rustle_protocol::smtp::OutgoingMessage;
use rustle_protocol::{IdleEnd, ImapConnection, RemoteFolder, RemoteFolderStatus};

use crate::EngineError;
use crate::calendar::DavSession;

#[async_trait]
pub trait MailBackend: Send + Sync {
    async fn connect(&self, account: &Account, creds: &Credentials) -> Result<Box<dyn MailSession>, EngineError>;
    /// Hand a message to the account's outgoing (SMTP) server.
    async fn send(&self, account: &Account, creds: &Credentials, message: OutgoingMessage) -> Result<(), EngineError>;
    /// Sign in to the account's outgoing (SMTP) server without sending, to check it before it is saved.
    /// The real backend overrides this; the default only serves test fakes.
    async fn check_send(&self, _account: &Account, _creds: &Credentials) -> Result<(), EngineError> {
        Ok(())
    }
    /// Download a picture a message shows from the web. Returns (mime type, bytes).
    async fn fetch_web(&self, url: &str) -> Result<(String, Vec<u8>), EngineError>;
    /// Download a web calendar (`.ics` link): no login, https only.
    async fn fetch_feed(&self, url: &str) -> Result<Vec<u8>, EngineError>;
    /// Leave a mailing list with one POST (see [`crate::unsubscribe`]).
    async fn unsubscribe_one_click(&self, url: &str) -> Result<(), EngineError>;
    /// A client for the account's calendar server. Only `trusted` hosts (and
    /// their subdomains) get the login.
    async fn dav(
        &self,
        account: &Account,
        creds: Credentials,
        trusted: Vec<String>,
    ) -> Result<Box<dyn DavSession>, EngineError>;
    /// A client for the account's address book.
    async fn contacts(
        &self,
        account: &Account,
        creds: Credentials,
    ) -> Result<Box<dyn crate::contacts::ContactSession>, EngineError>;
}

#[async_trait]
pub trait MailSession: Send {
    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, EngineError>;
    async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError>;
    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError>;
    /// UIDs in the open folder that match a simple search key: `UNSEEN` or `FLAGGED`.
    async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, EngineError>;
    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError>;
    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError>;
    /// Flags of the mail in the open folder that changed after the change counter `modseq`.
    async fn fetch_flags_changed_since(&mut self, modseq: u64) -> Result<Vec<(u32, Flags)>, EngineError>;
    /// Open a folder read-write.
    async fn select(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError>;
    /// Open a folder for reading unless it is open already. Only `uid_validity`
    /// of the answer is sure to be current.
    async fn open_read(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        self.examine(path).await
    }
    /// Open a folder read-write unless it is open that way already. Only `uid_validity`
    /// of the answer is sure to be current.
    async fn open_write(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        self.select(path).await
    }
    async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, EngineError>;
    /// The colour tags (bits of `Flags::tags`) the server keeps on mail in the folder
    /// opened for changes. The others are only kept on this PC.
    async fn tags_kept(&mut self) -> Result<u16, EngineError> {
        Ok(rustle_domain::ALL_TAGS)
    }
    /// Flag names are IMAP system flags like `\Seen`.
    async fn store_flags(&mut self, uids: &[u32], add: &[&str], remove: &[&str]) -> Result<(), EngineError>;
    async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), EngineError>;
    /// Can the server move mail without expunging unrelated messages?
    async fn can_move_messages(&mut self) -> Result<bool, EngineError>;
    /// Move messages from the selected folder to `dest`.
    async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), EngineError>;
    /// Also report destination (UIDVALIDITY, UID) pairs when the server supports COPYUID.
    async fn move_with_uids(
        &mut self,
        uids: &[u32],
        dest: &str,
        _copied: &mut Vec<(u32, u32)>,
    ) -> Result<(), EngineError> {
        self.move_messages(uids, dest).await
    }
    /// (source UID, destination UIDVALIDITY, destination UID) from successful COPYUID responses.
    async fn move_mapped(&mut self, uids: &[u32], dest: &str) -> Result<Vec<(u32, u32, u32)>, EngineError> {
        self.move_messages(uids, dest).await?;
        Ok(Vec::new())
    }
    /// Delete messages in the selected folder for good.
    async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), EngineError>;
    /// Can the server tell us about changes by itself (IMAP IDLE)?
    async fn create_folder(&mut self, path: &str) -> Result<(), EngineError>;
    async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), EngineError>;
    /// Rename without changing subscriptions while deletion can still be rolled back.
    async fn rename_only(&mut self, from: &str, to: &str) -> Result<(), EngineError> {
        self.rename_folder(from, to).await
    }
    async fn is_subscribed(&mut self, _path: &str) -> Result<bool, EngineError> {
        Ok(false)
    }
    async fn subscribe_folder(&mut self, _path: &str) -> Result<(), EngineError> {
        Ok(())
    }
    async fn unsubscribe_folder(&mut self, _path: &str) {}
    /// Delete a folder for good, with the mail still in it. It must not be the selected one.
    async fn delete_folder(&mut self, path: &str) -> Result<(), EngineError>;
    /// Is the connection still there? A failed folder on a live connection needs no new login.
    async fn is_alive(&mut self) -> bool;
    async fn can_idle(&mut self) -> Result<bool, EngineError>;
    /// Can `expunge_messages` remove just those messages (IMAP UIDPLUS)?
    async fn can_expunge_some(&mut self) -> Result<bool, EngineError> {
        Ok(true)
    }
    /// Is the connection still there? (IMAP NOOP.) Used before reusing a kept connection.
    async fn noop(&mut self) -> Result<(), EngineError>;
    /// Wait until something changes in the open folder, for at most `max`.
    /// Gives the session back with the reason the wait ended or was skipped.
    /// An error means the connection is gone.
    async fn idle(self: Box<Self>, max: Duration) -> Result<(Box<dyn MailSession>, IdleEnd), EngineError>;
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

    async fn send(&self, account: &Account, creds: &Credentials, message: OutgoingMessage) -> Result<(), EngineError> {
        Ok(rustle_protocol::smtp::send(&account.config.smtp, &account.config.username, creds, message).await?)
    }

    async fn check_send(&self, account: &Account, creds: &Credentials) -> Result<(), EngineError> {
        Ok(rustle_protocol::smtp::check(&account.config.smtp, &account.config.username, creds).await?)
    }

    async fn fetch_web(&self, url: &str) -> Result<(String, Vec<u8>), EngineError> {
        crate::images::download(url).await
    }

    async fn fetch_feed(&self, url: &str) -> Result<Vec<u8>, EngineError> {
        crate::webcal::download(url).await
    }

    async fn unsubscribe_one_click(&self, url: &str) -> Result<(), EngineError> {
        crate::unsubscribe::post_one_click(url).await
    }

    async fn dav(
        &self,
        account: &Account,
        creds: Credentials,
        trusted: Vec<String>,
    ) -> Result<Box<dyn DavSession>, EngineError> {
        if account.config.provider == rustle_domain::Provider::Microsoft {
            let Credentials::OAuth2 { access_token } = &creds else {
                return Err(EngineError::Auth("Outlook calendars need browser sign-in".into()));
            };
            let client = rustle_protocol::graph::GraphClient::new(access_token, rustle_protocol::graph::GRAPH_BASE)?;
            return Ok(Box::new(crate::calendar::GraphSession::new(client)));
        }
        Ok(Box::new(rustle_protocol::caldav::DavClient::new(&account.config.username, creds, trusted)?))
    }

    async fn contacts(
        &self,
        account: &Account,
        creds: Credentials,
    ) -> Result<Box<dyn crate::contacts::ContactSession>, EngineError> {
        use crate::contacts::{CardDavSession, ListedContacts};
        use rustle_domain::Provider;
        match (account.config.provider, &creds) {
            (Provider::Gmail, Credentials::OAuth2 { access_token }) => {
                Ok(Box::new(ListedContacts::google(access_token.clone())))
            }
            (Provider::Microsoft, Credentials::OAuth2 { access_token }) => {
                Ok(Box::new(ListedContacts::outlook(access_token.clone())))
            }
            (Provider::Gmail | Provider::Microsoft, _) => {
                Err(EngineError::Auth("contacts need browser sign-in".into()))
            }
            _ => {
                let trusted = crate::calendar::trusted_hosts(account);
                let client = rustle_protocol::caldav::DavClient::new(&account.config.username, creds, trusted)?;
                Ok(Box::new(CardDavSession::new(client)))
            }
        }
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
    async fn open_read(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        Ok(ImapConnection::open_read(self, path).await?)
    }
    async fn noop(&mut self) -> Result<(), EngineError> {
        Ok(ImapConnection::noop(self).await?)
    }
    async fn open_write(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        Ok(ImapConnection::open_write(self, path).await?)
    }
    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError> {
        Ok(ImapConnection::all_uids(self).await?)
    }
    async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, EngineError> {
        Ok(ImapConnection::search_uids(self, key).await?)
    }
    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError> {
        Ok(ImapConnection::fetch_headers(self, uids).await?)
    }
    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError> {
        Ok(ImapConnection::fetch_flags(self, uids).await?)
    }
    async fn fetch_flags_changed_since(&mut self, modseq: u64) -> Result<Vec<(u32, Flags)>, EngineError> {
        // A server that does not know this question says BAD. Here that is an answer, and
        // nothing against the connection: the caller reads the folder in full on it.
        ImapConnection::fetch_flags_changed_since(self, modseq)
            .await
            .map_err(|e| if e.not_understood() { EngineError::Server(e.to_string()) } else { e.into() })
    }
    async fn select(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        Ok(ImapConnection::select(self, path).await?)
    }
    async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, EngineError> {
        Ok(ImapConnection::fetch_raw(self, uid).await?)
    }
    async fn tags_kept(&mut self) -> Result<u16, EngineError> {
        Ok(ImapConnection::tags_kept(self).await?)
    }
    async fn store_flags(&mut self, uids: &[u32], add: &[&str], remove: &[&str]) -> Result<(), EngineError> {
        Ok(ImapConnection::store_flags(self, uids, add, remove).await?)
    }
    async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), EngineError> {
        Ok(ImapConnection::append(self, path, raw, flags).await?)
    }
    async fn can_move_messages(&mut self) -> Result<bool, EngineError> {
        Ok(ImapConnection::can_move_messages(self).await?)
    }
    async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), EngineError> {
        Ok(ImapConnection::move_messages(self, uids, dest).await?)
    }
    async fn move_with_uids(
        &mut self,
        uids: &[u32],
        dest: &str,
        copied: &mut Vec<(u32, u32)>,
    ) -> Result<(), EngineError> {
        Ok(ImapConnection::move_with_uids(self, uids, dest, copied).await?)
    }
    async fn move_mapped(&mut self, uids: &[u32], dest: &str) -> Result<Vec<(u32, u32, u32)>, EngineError> {
        Ok(ImapConnection::move_mapped(self, uids, dest).await?)
    }
    async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), EngineError> {
        Ok(ImapConnection::expunge_messages(self, uids).await?)
    }
    async fn create_folder(&mut self, path: &str) -> Result<(), EngineError> {
        Ok(ImapConnection::create_folder(self, path).await?)
    }
    async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), EngineError> {
        Ok(ImapConnection::rename_folder(self, from, to).await?)
    }
    async fn rename_only(&mut self, from: &str, to: &str) -> Result<(), EngineError> {
        Ok(ImapConnection::rename_only(self, from, to).await?)
    }
    async fn is_subscribed(&mut self, path: &str) -> Result<bool, EngineError> {
        Ok(ImapConnection::is_subscribed(self, path).await?)
    }
    async fn subscribe_folder(&mut self, path: &str) -> Result<(), EngineError> {
        Ok(ImapConnection::subscribe_folder(self, path).await?)
    }
    async fn unsubscribe_folder(&mut self, path: &str) {
        ImapConnection::unsubscribe_folder(self, path).await;
    }
    async fn delete_folder(&mut self, path: &str) -> Result<(), EngineError> {
        Ok(ImapConnection::delete_folder(self, path).await?)
    }
    async fn is_alive(&mut self) -> bool {
        ImapConnection::is_alive(self).await
    }
    async fn can_idle(&mut self) -> Result<bool, EngineError> {
        Ok(ImapConnection::can_idle(self).await?)
    }
    async fn can_expunge_some(&mut self) -> Result<bool, EngineError> {
        Ok(ImapConnection::can_expunge_some(self).await?)
    }
    async fn idle(self: Box<Self>, max: Duration) -> Result<(Box<dyn MailSession>, IdleEnd), EngineError> {
        let (conn, end) = ImapConnection::idle(*self, max).await?;
        Ok((Box::new(conn), end))
    }
    async fn logout(self: Box<Self>) {
        ImapConnection::logout(*self).await
    }
}
