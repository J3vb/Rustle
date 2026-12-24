//! An account that came from Rustle on the computer. Its login worked there, so it is kept
//! without trying it first; the next sync says so when it no longer works.

use rustle_accounts::SecretStore;
use rustle_domain::{AccountConfig, AccountId, Secret};
use rustle_storage::Store;
use tracing::info;

use super::{password, validate};
use crate::EngineError;

/// Save the account and its password or token together. `None` when the address is already here.
pub fn keep_moved_account(
    store: &Store,
    secrets: &dyn SecretStore,
    cfg: &AccountConfig,
    secret: &Secret,
) -> Result<Option<AccountId>, EngineError> {
    // The same checks as for a typed account: no password without encryption, and a browser
    // sign-in only for the provider's own servers.
    validate(cfg, Some(secret)).map_err(EngineError::Invalid)?;
    let id = store.insert_account_once_with(cfg, |id| password::stage(secrets, id, cfg, secret))?;
    if let Some(id) = id {
        info!(account = %id, provider = cfg.provider.as_str(), "account from the computer saved");
    }
    Ok(id)
}
