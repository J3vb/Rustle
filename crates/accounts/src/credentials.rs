//! Turns an account into something the protocol layer can log in with,
//! refreshing OAuth tokens when they run out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use rustle_domain::{Account, AccountConfig, AccountId, AuthKind, Provider, Secret, ServerConfig};
use tracing::{debug, instrument, warn};

use crate::AccountsError;
use crate::oauth::{self, OAuthSource, TokenSet};
use crate::secrets::{SecretKind, SecretStore};

#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Password(String),
    OAuth2 { access_token: String },
}

impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        match self {
            Credentials::Password(s) | Credentials::OAuth2 { access_token: s } => s.zeroize(),
        }
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credentials::Password(_) => f.write_str("Password(***)"),
            Credentials::OAuth2 { .. } => f.write_str("OAuth2(***)"),
        }
    }
}

#[async_trait]
pub trait CredentialSource: Send + Sync {
    async fn credentials(&self, account: &Account) -> Result<Credentials, AccountsError>;
    /// Login for the account's calendar server. Usually the same as for mail;
    /// Microsoft needs a separate token for Graph.
    async fn calendar_credentials(&self, account: &Account) -> Result<Credentials, AccountsError> {
        self.credentials(account).await
    }
    /// Forget any cached token, e.g. after the server rejected it.
    fn invalidate(&self, account: AccountId);
}

/// One refresh lock per account: mail and calendar (e.g. Outlook + Microsoft Graph)
/// share one rotating refresh token, so concurrent refreshes must serialize.
type RefreshLocks = Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>;

/// In-memory OAuth token caches plus per-account invalidation generations, guarded by one
/// mutex so an in-flight refresh can never commit stale tokens after `invalidate`/`sign_in`/`remove`.
#[derive(Default)]
struct TokenCache {
    mail: HashMap<AccountId, TokenSet>,
    calendar: HashMap<AccountId, TokenSet>,
    generations: HashMap<AccountId, u64>,
    /// A rotated refresh token that could not be saved yet: (the one still stored, the new one).
    /// It is only used while that old one is still stored, so a new sign-in replaces it.
    unsaved: HashMap<AccountId, (zeroize::Zeroizing<String>, zeroize::Zeroizing<String>)>,
}

impl TokenCache {
    fn get(&self, account: AccountId, calendar: bool) -> Option<&TokenSet> {
        if calendar { self.calendar.get(&account) } else { self.mail.get(&account) }
    }

    fn insert(&mut self, account: AccountId, calendar: bool, tokens: TokenSet) {
        if calendar {
            self.calendar.insert(account, tokens);
        } else {
            self.mail.insert(account, tokens);
        }
    }

    fn generation(&self, account: AccountId) -> u64 {
        self.generations.get(&account).copied().unwrap_or(0)
    }

    fn invalidate(&mut self, account: AccountId) {
        *self.generations.entry(account).or_default() += 1;
        self.mail.remove(&account);
        self.calendar.remove(&account);
    }
}

/// Length-prefix the host names so even an unusual host or password cannot change the boundary.
/// Keep the binding in the same keyring record as the password, never in the SQLite cache.
fn server_prefix(cfg: &AccountConfig) -> String {
    fn endpoint(server: &ServerConfig) -> String {
        let host = server.host.to_ascii_lowercase();
        format!("{}:{host}:{}:{};", host.len(), server.port, server.security.as_str())
    }
    format!("v1;{}{}", endpoint(&cfg.imap), endpoint(&cfg.smtp))
}

/// Only the credential store may receive this record. The protocol layer gets the password alone.
pub fn server_password(cfg: &AccountConfig, password: &Secret) -> Secret {
    let mut record = server_prefix(cfg);
    record.push_str(password.expose());
    Secret::new(record)
}

/// Reads secrets from a [`SecretStore`] and keeps access tokens in memory.
pub struct StoredCredentials {
    secrets: Arc<dyn SecretStore>,
    oauth: OAuthSource,
    tokens: Mutex<TokenCache>,
    refresh_locks: RefreshLocks,
}

impl StoredCredentials {
    pub fn new(secrets: Arc<dyn SecretStore>, oauth: impl Into<OAuthSource>) -> Self {
        Self {
            secrets,
            oauth: oauth.into(),
            tokens: Mutex::new(TokenCache::default()),
            refresh_locks: Mutex::new(HashMap::new()),
        }
    }

    fn refresh_lock(&self, account: AccountId) -> Arc<tokio::sync::Mutex<()>> {
        self.refresh_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(account)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Commit refreshed tokens only if `account` was not invalidated/re-signed-in/removed
    /// since `gen_before` (and the stored refresh token still matches `old_refresh_token`).
    fn commit_refreshed(
        &self,
        account: AccountId,
        calendar: bool,
        gen_before: u64,
        old_refresh_token: &str,
        tokens: TokenSet,
    ) -> Result<String, AccountsError> {
        let access_token = tokens.access_token.clone();
        // Held across the check and the write of the rotated token: a sign-in or removal
        // (which invalidates first) then either waits for this commit or makes it stale.
        let mut cache = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.generation(account) != gen_before {
            debug!(%account, "discarding stale OAuth refresh after concurrent invalidation");
            return Err(AccountsError::OAuth(oauth::OAuthError::Token(
                "account credentials changed during token refresh".into(),
            )));
        }
        // Microsoft rotates refresh tokens; keep the newest one only if the stored token has not changed.
        if let Some(new_rt) = &tokens.refresh_token
            && new_rt != old_refresh_token
        {
            self.save_rotated(&mut cache, account, old_refresh_token, new_rt);
        }
        cache.insert(account, calendar, tokens);
        Ok(access_token)
    }

    /// Put `new` in place of `old` in the secret store. When that fails the new one is
    /// kept here and saved at a later refresh: the access token that came with it is good.
    fn save_rotated(&self, cache: &mut TokenCache, account: AccountId, old: &str, new: &str) {
        let save = || -> Result<(), AccountsError> {
            let current = self.secrets.get(account, SecretKind::RefreshToken)?.map(zeroize::Zeroizing::new);
            // `old` may be a token that itself never reached the store.
            let stored_before = cache.unsaved.get(&account).filter(|(_, held)| held.as_str() == old).map(|(s, _)| s);
            let replaces = current.as_deref().map(String::as_str);
            if replaces == Some(old) || (replaces.is_some() && replaces == stored_before.map(|s| s.as_str())) {
                self.secrets.set(account, SecretKind::RefreshToken, new)?;
                debug!("refresh token rotated");
            }
            Ok(())
        };
        match save() {
            Ok(()) => {
                cache.unsaved.remove(&account);
            }
            Err(e) => {
                warn!(%account, error = %e, "could not save the renewed sign-in; trying again later");
                let stored = match cache.unsaved.remove(&account) {
                    Some((stored, held)) if held.as_str() == old => stored,
                    _ => old.to_owned().into(),
                };
                cache.unsaved.insert(account, (stored, new.to_owned().into()));
            }
        }
    }

    /// The refresh token to use: the stored one, or the newer one that could not be saved.
    fn refresh_token(&self, account: AccountId) -> Result<zeroize::Zeroizing<String>, AccountsError> {
        let stored = zeroize::Zeroizing::new(
            self.secrets
                .get(account, SecretKind::RefreshToken)?
                .ok_or(AccountsError::MissingSecret { account: account.0, kind: SecretKind::RefreshToken })?,
        );
        let cache = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(match cache.unsaved.get(&account) {
            Some((before, newer)) if *before == stored => newer.clone(),
            _ => stored,
        })
    }

    /// A fresh access token for `scopes`, from the stored refresh token.
    async fn oauth_token(&self, account: &Account, calendar: bool) -> Result<String, AccountsError> {
        if let Some(t) = self.tokens.lock().unwrap_or_else(PoisonError::into_inner).get(account.id, calendar)
            && !t.is_expired()
        {
            return Ok(t.access_token.clone());
        }
        let lock = self.refresh_lock(account.id);
        let _guard = lock.lock().await;
        let gen_before = {
            let cache = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(t) = cache.get(account.id, calendar)
                && !t.is_expired()
            {
                return Ok(t.access_token.clone());
            }
            cache.generation(account.id)
        };
        let refresh_token = self.refresh_token(account.id)?;
        let provider = self.oauth.clients()?.provider(account.config.provider)?;
        let scopes = if calendar { &provider.calendar_scopes } else { &provider.mail_scopes };
        let tokens = oauth::refresh_with(&provider, &refresh_token, scopes).await?;
        self.commit_refreshed(account.id, calendar, gen_before, &refresh_token, tokens)
    }
}

#[async_trait]
impl CredentialSource for StoredCredentials {
    #[instrument(skip_all, fields(account = %account.id))]
    async fn credentials(&self, account: &Account) -> Result<Credentials, AccountsError> {
        match account.config.auth {
            AuthKind::Password => {
                if account.config.provider == Provider::Custom
                    && let Some(record) = self.secrets.get(account.id, SecretKind::ServerPassword)?.map(Secret::new)
                {
                    // A stale account, an interrupted commit or even a failed rollback must fail closed.
                    let pw = record
                        .expose()
                        .strip_prefix(&server_prefix(&account.config))
                        .ok_or(AccountsError::ServersChanged)?;
                    return Ok(Credentials::Password(pw.to_owned()));
                }
                let pw = self
                    .secrets
                    .get(account.id, SecretKind::Password)?
                    .ok_or(AccountsError::MissingSecret { account: account.id.0, kind: SecretKind::Password })?;
                Ok(Credentials::Password(pw))
            }
            AuthKind::OAuth2 => {
                let access_token = self.oauth_token(account, false).await?;
                Ok(Credentials::OAuth2 { access_token })
            }
        }
    }

    #[instrument(skip_all, fields(account = %account.id))]
    async fn calendar_credentials(&self, account: &Account) -> Result<Credentials, AccountsError> {
        // Only Microsoft needs a separate calendar (Graph) token.
        if account.config.auth == AuthKind::OAuth2 && account.config.provider == rustle_domain::Provider::Microsoft {
            let access_token = self.oauth_token(account, true).await?;
            return Ok(Credentials::OAuth2 { access_token });
        }
        self.credentials(account).await
    }

    fn invalidate(&self, account: AccountId) {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner).invalidate(account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::OAuthClients;
    use crate::presets::preset;
    use crate::secrets::MemorySecrets;

    fn account(provider: Provider) -> Account {
        Account { id: AccountId(1), config: preset(provider, "me@example.com", "Me") }
    }

    #[tokio::test]
    async fn password_account_reads_secret() {
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set(AccountId(1), SecretKind::Password, "pw").unwrap();
        let src = StoredCredentials::new(secrets, OAuthClients::default());
        let c = src.credentials(&account(Provider::Telenet)).await.unwrap();
        assert_eq!(c, Credentials::Password("pw".into()));
    }

    #[tokio::test]
    async fn missing_password_is_clear_error() {
        let src = StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default());
        let err = src.credentials(&account(Provider::Telenet)).await.unwrap_err();
        assert!(matches!(err, AccountsError::MissingSecret { kind: SecretKind::Password, .. }));
    }

    #[tokio::test]
    async fn cached_oauth_token_is_used_without_network() {
        let src = StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default());
        src.tokens.lock().unwrap().insert(
            AccountId(1),
            false,
            TokenSet { access_token: "cached".into(), refresh_token: None, expires_at: None },
        );
        let c = src.credentials(&account(Provider::Gmail)).await.unwrap();
        assert_eq!(c, Credentials::OAuth2 { access_token: "cached".into() });
        src.invalidate(AccountId(1));
        assert!(src.credentials(&account(Provider::Gmail)).await.is_err());
    }

    #[tokio::test]
    async fn concurrent_oauth_callers_wait_on_refresh_lock_and_reuse_cache() {
        let src = Arc::new(StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default()));
        let guard = src.refresh_lock(AccountId(1)).lock_owned().await;
        let waiting = {
            let src = src.clone();
            tokio::spawn(async move { src.credentials(&account(Provider::Gmail)).await })
        };
        let waiting_cal = {
            let src = src.clone();
            tokio::spawn(async move { src.calendar_credentials(&account(Provider::Microsoft)).await })
        };
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "second caller waits while another task holds the refresh lock");
        assert!(!waiting_cal.is_finished(), "calendar refresh shares the account refresh lock");
        {
            let mut cache = src.tokens.lock().unwrap();
            cache.insert(
                AccountId(1),
                false,
                TokenSet { access_token: "fresh".into(), refresh_token: None, expires_at: None },
            );
            cache.insert(
                AccountId(1),
                true,
                TokenSet { access_token: "fresh-cal".into(), refresh_token: None, expires_at: None },
            );
        }
        drop(guard);
        let c = waiting.await.unwrap().unwrap();
        assert_eq!(c, Credentials::OAuth2 { access_token: "fresh".into() });
        let cal = waiting_cal.await.unwrap().unwrap();
        assert_eq!(cal, Credentials::OAuth2 { access_token: "fresh-cal".into() });
    }

    #[test]
    fn invalidate_during_refresh_blocks_stale_commit_and_rotation() {
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set(AccountId(1), SecretKind::RefreshToken, "new-rt-after-signin").unwrap();
        let src = StoredCredentials::new(secrets.clone(), OAuthClients::default());
        let gen_before = src.tokens.lock().unwrap().generation(AccountId(1));
        src.invalidate(AccountId(1));
        let stale = TokenSet {
            access_token: "old-access".into(),
            refresh_token: Some("old-rotated-rt".into()),
            expires_at: None,
        };
        assert!(src.commit_refreshed(AccountId(1), false, gen_before, "old-rt", stale).is_err());
        assert!(src.tokens.lock().unwrap().get(AccountId(1), false).is_none());
        assert_eq!(
            secrets.get(AccountId(1), SecretKind::RefreshToken).unwrap().as_deref(),
            Some("new-rt-after-signin"),
            "stale refresh must not overwrite rotated secret after sign-in"
        );
    }

    /// Writes the rotated token slowly, and says when it starts, so a sign-in can try to get in between.
    struct SlowRotation {
        inner: MemorySecrets,
        writing: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }

    impl SecretStore for SlowRotation {
        fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
            self.inner.get(account, kind)
        }
        fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
            if value == "rotated-rt"
                && let Some(tx) = self.writing.lock().unwrap().take()
            {
                tx.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            self.inner.set(account, kind, value)
        }
        fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
            self.inner.delete(account, kind)
        }
    }

    #[test]
    fn a_sign_in_during_a_token_rotation_keeps_the_new_token() {
        let (tx, started) = std::sync::mpsc::channel();
        let secrets =
            Arc::new(SlowRotation { inner: MemorySecrets::default(), writing: std::sync::Mutex::new(Some(tx)) });
        secrets.set(AccountId(1), SecretKind::RefreshToken, "old-rt").unwrap();
        let src = Arc::new(StoredCredentials::new(secrets.clone(), OAuthClients::default()));
        let gen_before = src.tokens.lock().unwrap().generation(AccountId(1));
        let refreshing = {
            let src = src.clone();
            std::thread::spawn(move || {
                let tokens = TokenSet {
                    access_token: "access".into(),
                    refresh_token: Some("rotated-rt".into()),
                    expires_at: None,
                };
                let _ = src.commit_refreshed(AccountId(1), false, gen_before, "old-rt", tokens);
            })
        };
        started.recv().unwrap();
        // What a sign-in does: invalidate first, then save the new token.
        src.invalidate(AccountId(1));
        secrets.set(AccountId(1), SecretKind::RefreshToken, "signed-in-rt").unwrap();
        refreshing.join().unwrap();
        assert_eq!(secrets.get(AccountId(1), SecretKind::RefreshToken).unwrap().as_deref(), Some("signed-in-rt"));
    }

    /// A secret store that cannot be written to until told otherwise.
    #[derive(Default)]
    struct Full {
        inner: MemorySecrets,
        full: std::sync::atomic::AtomicBool,
    }

    impl SecretStore for Full {
        fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
            self.inner.get(account, kind)
        }
        fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
            if self.full.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(AccountsError::Secret("full".into()));
            }
            self.inner.set(account, kind, value)
        }
        fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
            self.inner.delete(account, kind)
        }
    }

    /// Review D13: a renewed token that could not be saved took the good access token with it.
    #[test]
    fn a_token_that_cannot_be_saved_is_still_used_and_saved_later() {
        use std::sync::atomic::Ordering::SeqCst;
        let secrets = Arc::new(Full::default());
        let id = AccountId(1);
        secrets.set(id, SecretKind::RefreshToken, "rt-1").unwrap();
        secrets.full.store(true, SeqCst);
        let src = StoredCredentials::new(secrets.clone(), OAuthClients::default());
        let renewed = |access: &str, rt: &str| TokenSet {
            access_token: access.into(),
            refresh_token: Some(rt.into()),
            expires_at: None,
        };
        let gen_before = src.tokens.lock().unwrap().generation(id);
        let access = src.commit_refreshed(id, false, gen_before, "rt-1", renewed("access-2", "rt-2")).unwrap();
        assert_eq!(access, "access-2");
        assert_eq!(src.tokens.lock().unwrap().get(id, false).unwrap().access_token, "access-2");
        assert_eq!(src.refresh_token(id).unwrap().as_str(), "rt-2", "the next renewal uses the new one");

        // Still full at the next renewal, then there is room again.
        src.commit_refreshed(id, false, gen_before, "rt-2", renewed("access-3", "rt-3")).unwrap();
        assert_eq!(src.refresh_token(id).unwrap().as_str(), "rt-3");
        secrets.full.store(false, SeqCst);
        src.commit_refreshed(id, false, gen_before, "rt-3", renewed("access-4", "rt-4")).unwrap();
        assert_eq!(secrets.get(id, SecretKind::RefreshToken).unwrap().as_deref(), Some("rt-4"));
        assert!(src.tokens.lock().unwrap().unsaved.is_empty());
    }

    /// A sign-in after a failed save wins over the token that was still waiting.
    #[test]
    fn a_waiting_token_never_replaces_a_newer_sign_in() {
        let secrets = Arc::new(Full::default());
        let id = AccountId(1);
        secrets.set(id, SecretKind::RefreshToken, "rt-1").unwrap();
        secrets.full.store(true, std::sync::atomic::Ordering::SeqCst);
        let src = StoredCredentials::new(secrets.clone(), OAuthClients::default());
        let tokens = TokenSet { access_token: "a".into(), refresh_token: Some("rt-2".into()), expires_at: None };
        src.commit_refreshed(id, false, 0, "rt-1", tokens).unwrap();
        secrets.full.store(false, std::sync::atomic::Ordering::SeqCst);
        // Signed in again from another run of the program: the store moved on.
        secrets.set(id, SecretKind::RefreshToken, "signed-in").unwrap();
        assert_eq!(src.refresh_token(id).unwrap().as_str(), "signed-in");
    }

    #[test]
    fn debug_never_prints_secret() {
        let s = format!("{:?}", Credentials::Password("hunter2".into()));
        assert!(!s.contains("hunter2"));
    }
}
