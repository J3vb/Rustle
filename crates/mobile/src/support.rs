//! The log file the person can send along with a problem: the same scrubbed bundle as
//! on the computer, made from the phone's own logs.

use std::path::PathBuf;

use rustle_storage::paths::AppPaths;
use rustle_telemetry::bundle::{self, BundleParts, Kind};
use tracing::{instrument, warn};

use crate::CoreError;

/// Write the bundle of the app in `data_dir` to the file `to`. Works without an open
/// mailbox, so it can also be made when the mail does not open.
#[uniffi::export]
#[instrument(skip_all)]
pub fn support_bundle(
    data_dir: String,
    to: String,
    app_version: String,
    android_version: String,
    model: String,
) -> Result<(), CoreError> {
    let parts = BundleParts {
        kind: Kind::Phone,
        log_dir: Some(AppPaths::in_dir(PathBuf::from(data_dir)).log_dir()),
        about: vec![("Rustle".into(), app_version), ("Android".into(), android_version), ("Phone".into(), model)],
        ..Default::default()
    };
    bundle::write(&parts, &PathBuf::from(to)).map(drop).map_err(|e| {
        warn!(error = %e, "support bundle failed");
        CoreError::new(format!("The log file could not be made: {e}"))
    })
}
