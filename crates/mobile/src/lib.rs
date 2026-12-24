//! The bridge between the Android app (Kotlin) and the Rust core. The app holds one
//! [`Mailbox`]; it reads the store, sends commands to the engine and tells the app when
//! something changed. UniFFI writes the Kotlin side from what is exported here.

// UniFFI's scaffolding exports C symbols, and the Android start hook is one.
#![expect(unsafe_code, reason = "exported C symbols written by UniFFI and the JNI start hook")]

#[cfg(target_os = "android")]
mod android;
mod events;
mod mailbox;
mod reading;
mod secrets;
mod types;

#[cfg(test)]
mod tests;

pub use events::CoreListener;
pub use mailbox::Mailbox;
pub use secrets::PhoneSecrets;
pub use types::{
    AccountInfo, FileInfo, Filter, FolderInfo, MailList, MailRow, NewAccount, NewMailInfo, OpenMail, Person, Picture,
    Server, ServerSecurity, Servers, SyncStatus,
};

uniffi::setup_scaffolding!();

/// Every failure that reaches Kotlin. `reason` is a text that can be shown.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{reason}")]
    Failed { reason: String },
}

impl CoreError {
    fn new(reason: impl std::fmt::Display) -> Self {
        Self::Failed { reason: reason.to_string() }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for CoreError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::new(e.reason)
    }
}

impl From<rustle_storage::StoreError> for CoreError {
    fn from(e: rustle_storage::StoreError) -> Self {
        Self::new(e)
    }
}
