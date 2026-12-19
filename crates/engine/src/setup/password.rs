//! Compensation for a failed SQLite commit after replacing a custom account password.

use rustle_accounts::{SecretKind, SecretStore, credentials::server_password};
use rustle_domain::{AccountConfig, AccountId, Secret};

use crate::EngineError;

/// Called under the setup and store locks. Only the keyring sees the old and new secrets.
/// Return a synchronous undo operation to run before releasing the locks if COMMIT fails.
pub(super) fn stage(
    secrets: &dyn SecretStore,
    account: AccountId,
    cfg: &AccountConfig,
    password: &Secret,
) -> Result<impl FnOnce() -> Result<(), EngineError>, EngineError> {
    let kind = SecretKind::ServerPassword;
    let previous = secrets.get(account, kind)?.map(Secret::new);
    let legacy = secrets.get(account, SecretKind::Password)?.map(Secret::new);
    let migrating = legacy.is_some();
    let undo = move || {
        let failed = |_| {
            tracing::warn!(%account, "could not restore the previous server credential");
            EngineError::Invalid("The change failed and the password could not be restored. Sign in again.".into())
        };
        if let Some(old) = legacy {
            secrets.set(account, SecretKind::Password, old.expose()).map_err(failed)?;
        }
        match previous {
            Some(old) => secrets.set(account, kind, old.expose()),
            None => secrets.delete(account, kind),
        }
        .map_err(failed)
    };
    secrets.set(account, kind, server_password(cfg, password).expose())?;
    if migrating && let Err(error) = secrets.delete(account, SecretKind::Password) {
        undo()?;
        return Err(error.into());
    }
    Ok(undo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_accounts::{
        AccountsError, CredentialSource, Credentials, MemorySecrets, OAuthClients, StoredCredentials,
    };
    use rustle_domain::{Account, Provider};
    use std::sync::Arc;

    #[tokio::test]
    async fn rollback_restores_legacy_bound_and_absent_passwords() {
        let id = AccountId(1);
        let mut cfg = rustle_accounts::preset(Provider::Telenet, "me@example.org", "Me");
        cfg.provider = Provider::Custom;
        let old = Account { id, config: cfg.clone() };
        cfg.imap.host = "new.example.org".into();
        let secrets = Arc::new(MemorySecrets::default());
        let source = StoredCredentials::new(secrets.clone(), OAuthClients::default());
        let replacement = Secret::new("replacement");
        let stage_change = || {
            let undo = stage(secrets.as_ref(), id, &cfg, &replacement).unwrap();
            undo().unwrap();
        };
        stage_change();
        assert!(source.credentials(&old).await.is_err());
        secrets.set(id, SecretKind::Password, "initial").unwrap();
        stage_change();
        assert_eq!(source.credentials(&old).await.unwrap(), Credentials::Password("initial".into()));
        let updated = Secret::new("updated");
        let _committed = stage(secrets.as_ref(), id, &old.config, &updated).unwrap();
        stage_change();
        assert_eq!(source.credentials(&old).await.unwrap(), Credentials::Password("updated".into()));
    }

    struct RefuseUndo(MemorySecrets);

    impl SecretStore for RefuseUndo {
        fn get(&self, id: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
            self.0.get(id, kind)
        }

        fn set(&self, id: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
            self.0.set(id, kind, value)
        }

        fn delete(&self, _: AccountId, _: SecretKind) -> Result<(), AccountsError> {
            Err(AccountsError::Secret("locked".into()))
        }
    }

    #[tokio::test]
    async fn failed_compensation_never_exposes_the_new_password_to_the_old_host() {
        let id = AccountId(1);
        let mut cfg = rustle_accounts::preset(Provider::Telenet, "me@example.org", "Me");
        cfg.provider = Provider::Custom;
        let old = Account { id, config: cfg.clone() };
        cfg.smtp.port += 1;
        let secrets = Arc::new(RefuseUndo(MemorySecrets::default()));
        let source = StoredCredentials::new(secrets.clone(), OAuthClients::default());
        let replacement = Secret::new("replacement");
        let undo = stage(secrets.as_ref(), id, &cfg, &replacement).unwrap();
        let error = undo().unwrap_err().to_string();
        assert!(error.contains("Sign in again") && !error.contains(replacement.expose()));
        assert!(source.credentials(&old).await.is_err());
        let retry = Secret::new("retry");
        let _committed = stage(secrets.as_ref(), id, &old.config, &retry).unwrap();
        assert_eq!(source.credentials(&old).await.unwrap(), Credentials::Password(retry.expose().to_owned()));
    }
}
