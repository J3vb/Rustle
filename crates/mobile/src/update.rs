//! A newer Rustle for the phone. The app asks, shows it, and installs what is
//! downloaded here.

use std::path::PathBuf;

use rustle_engine::update::{WebGet, apk};
use tracing::{instrument, warn};

use crate::CoreError;

/// The version that can be downloaded, when it is newer than `current`.
#[uniffi::export(async_runtime = "tokio")]
#[instrument]
pub async fn find_update(current: String) -> Result<Option<String>, CoreError> {
    apk::find(&WebGet, &current).await.map_err(|e| {
        warn!(error = %e, "update check failed");
        CoreError::new(e)
    })
}

/// Download version `wanted` to the file `to`.
#[uniffi::export(async_runtime = "tokio")]
#[instrument(skip(to))]
pub async fn download_update(current: String, wanted: String, to: String) -> Result<(), CoreError> {
    apk::download(&WebGet, &current, &wanted, &PathBuf::from(to)).await.map_err(|e| {
        warn!(error = %e, "update download failed");
        CoreError::new(e)
    })
}
