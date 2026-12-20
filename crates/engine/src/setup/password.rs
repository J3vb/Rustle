//! Compensate password and OAuth token changes if the account transaction fails.

use rustle_accounts::{SecretKind, SecretStore, credentials::server_password};
use rustle_domain::{AccountConfig, AccountId, AuthKind, Provider, Secret};

use crate::EngineError;

fn restore_failed(account: AccountId) -> EngineError {
    tracing::warn!(%account, "could not restore the previous credential");
    EngineError::Invalid("The change failed and the credentials could not be restored. Sign in again.".into())
}

/// Save under the database writer lock and return an undo operation for a failed COMMIT.
pub(super) fn stage(
    secrets: &dyn SecretStore,
    account: AccountId,
    cfg: &AccountConfig,
    secret: &Secret,
) -> Result<impl FnOnce() -> Result<(), EngineError>, EngineError> {
    let kind = match (cfg.provider, cfg.auth) {
        (_, AuthKind::OAuth2) => SecretKind::RefreshToken,
        (Provider::Custom, AuthKind::Password) => SecretKind::ServerPassword,
        (_, AuthKind::Password) => SecretKind::Password,
    };
    let previous = secrets.get(account, kind)?.map(Secret::new);
    let legacy = if kind == SecretKind::ServerPassword {
        secrets.get(account, SecretKind::Password)?.map(Secret::new)
    } else {
        None
    };
    let migrating = legacy.is_some();
    let undo = move || {
        let failed = |_| restore_failed(account);
        if let Some(old) = legacy {
            secrets.set(account, SecretKind::Password, old.expose()).map_err(failed)?;
        }
        match previous {
            Some(old) => secrets.set(account, kind, old.expose()),
            None => secrets.delete(account, kind),
        }
        .map_err(failed)
    };
    if kind == SecretKind::ServerPassword {
        secrets.set(account, kind, server_password(cfg, secret).expose())?;
    } else {
        secrets.set(account, kind, secret.expose())?;
    }
    if migrating && let Err(error) = secrets.delete(account, SecretKind::Password) {
        undo()?;
        return Err(error.into());
    }
    Ok(undo)
}

/// Read every record before deleting any. A failed keyring operation can be partial.
pub(super) fn stage_removal(
    secrets: &dyn SecretStore,
    account: AccountId,
) -> Result<impl FnOnce() -> Result<(), EngineError>, EngineError> {
    let mut previous = Vec::new();
    for kind in [SecretKind::ServerPassword, SecretKind::Password, SecretKind::RefreshToken] {
        if let Some(value) = secrets.get(account, kind)? {
            previous.push((kind, Secret::new(value)));
        }
    }
    let undo = move || {
        let mut result = Ok(());
        for (kind, old) in previous {
            if secrets.set(account, kind, old.expose()).is_err() {
                result = Err(restore_failed(account));
            }
        }
        result
    };
    if let Err(error) = secrets.delete_all(account) {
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
    use rustle_domain::Account;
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

    #[test]
    fn rollback_restores_or_removes_preset_credentials() {
        let id = AccountId(1);
        let cases = [(Provider::Gmail, SecretKind::RefreshToken), (Provider::Telenet, SecretKind::Password)];
        for (provider, kind) in cases {
            let secrets = MemorySecrets::default();
            if provider == Provider::Gmail {
                secrets.set(id, SecretKind::Password, "app password").unwrap();
            }
            let cfg = rustle_accounts::preset(provider, "me@example.org", "Me");
            let replacement = Secret::new("new");
            for previous in [None, Some("old")] {
                if let Some(old) = previous {
                    secrets.set(id, kind, old).unwrap();
                }
                let undo = stage(&secrets, id, &cfg, &replacement).unwrap();
                assert_eq!(secrets.get(id, kind).unwrap().as_deref(), Some("new"));
                undo().unwrap();
                assert_eq!(secrets.get(id, kind).unwrap().as_deref(), previous);
            }
            if provider == Provider::Gmail {
                assert_eq!(secrets.get(id, SecretKind::Password).unwrap().as_deref(), Some("app password"));
            }
        }
    }

    #[test]
    fn failed_removal_restores_all_credential_kinds_even_after_a_partial_delete() {
        let id = AccountId(1);
        let secrets = MemorySecrets::default();
        let records = [
            (SecretKind::ServerPassword, "bound"),
            (SecretKind::Password, "legacy"),
            (SecretKind::RefreshToken, "token"),
        ];
        for (kind, value) in records {
            secrets.set(id, kind, value).unwrap();
        }
        let undo = stage_removal(&secrets, id).unwrap();
        for (kind, _) in records {
            assert!(secrets.get(id, kind).unwrap().is_none());
        }
        undo().unwrap();
        for (kind, value) in records {
            assert_eq!(secrets.get(id, kind).unwrap().as_deref(), Some(value));
        }
        let locked = RefuseUndo(secrets);
        assert!(stage_removal(&locked, id).is_err());
        for (kind, value) in records {
            assert_eq!(locked.get(id, kind).unwrap().as_deref(), Some(value));
        }
    }

    struct RefuseUndo(MemorySecrets);

    impl SecretStore for RefuseUndo {
        fn get(&self, id: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
            self.0.get(id, kind)
        }

        fn set(&self, id: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
            self.0.set(id, kind, value)
        }

        fn delete(&self, id: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
            if kind == SecretKind::ServerPassword {
                return Err(AccountsError::Secret("locked".into()));
            }
            self.0.delete(id, kind)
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
