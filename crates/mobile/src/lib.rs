//! The bridge between the Android app (Kotlin) and the Rust core. The app holds one
//! [`Mailbox`]; it reads the store, sends commands to the engine and tells the app when
//! something changed. UniFFI writes the Kotlin side from what is exported here.

mod accounts;
#[cfg(target_os = "android")]
mod android;
mod checking;
mod events;
mod mailbox;
mod organise;
mod phone;
mod prefetch;
mod reading;
mod secrets;
mod sign_in;
mod styled;
mod support;
mod types;
mod update;
mod writing;

#[cfg(test)]
mod tests;

pub use events::CoreListener;
pub use mailbox::Mailbox;
pub use phone::{ComputerLink, Moved};
pub use secrets::PhoneSecrets;
pub use sign_in::SignInProvider;
pub use styled::StyledPart;
pub use support::support_bundle;
pub use types::{
    AccountInfo, FileInfo, Filter, FolderInfo, MailList, MailRow, NewAccount, NewMailInfo, OpenMail, Person, Picture,
    SearchPlace, Server, ServerSecurity, Servers, SyncStatus, Tag,
};

pub use update::{download_update, find_update};
pub use writing::{Answer, Draft, DraftFile, Quote};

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
