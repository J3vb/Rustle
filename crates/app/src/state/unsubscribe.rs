//! What the status line says after an Unsubscribe.

use super::Status;

pub(super) fn status(error: Option<&str>) -> Status {
    match error {
        None => Status::Ok("Unsubscribed. Some lists take a few days to stop.".into()),
        Some(e) => Status::Error(format!("Could not unsubscribe ({e}). The list's own page may still work.")),
    }
}
