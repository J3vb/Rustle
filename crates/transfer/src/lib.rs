//! Moves accounts from Rustle on the computer to Rustle on a phone: the computer shows a QR
//! code, the phone scans it, both show the same 6 digits, and after Confirm on the computer
//! the accounts go over the local network, encrypted.
//!
//! How it is kept safe (`docs/architecture.md`, "Moving accounts to a phone"):
//!
//! - The QR code holds a one-time 256-bit key and the computer's one-time public key. Both are
//!   made for this one QR code and are gone when it ends. Nobody without the QR code gets past
//!   the first message, and nobody can pretend to the phone to be the computer.
//! - The two sides talk Noise (`NKpsk0`, X25519, AES-256-GCM, SHA-256), from the `snow` crate.
//!   A recording of the traffic stays unreadable, also for who sees the QR code later.
//! - The 6 digits come out of that handshake. Someone who photographed the QR code and was
//!   faster than the phone has a connection of their own: the phone then shows no digits.
//! - Nothing about the accounts is sent before [`Connected::send`], which the computer calls
//!   after Confirm. One phone per QR code; the QR code and the digits stop working in time.
//! - The computer listens on addresses of the local network only, and only answers devices in
//!   the same network.

mod bundle;
mod link;
mod network;
mod qr;
mod receiver;
mod sender;

pub use bundle::{Bundle, MAX_ACCOUNTS, MovedAccount, MovedClient, MovedSecret};
pub use link::Code;
pub use network::LocalNet;
pub use qr::QrText;
pub use receiver::Receiver;
pub use sender::{Connected, Offer};

use std::time::Duration;

/// How long each step may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// A QR code works this long.
    pub scan: Duration,
    /// After scanning: how long the digits wait for Confirm.
    pub confirm: Duration,
    /// Connecting and agreeing on the keys.
    pub handshake: Duration,
    /// Sending the accounts, and the phone saving them.
    pub send: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            scan: Duration::from_secs(120),
            confirm: Duration::from_secs(60),
            handshake: Duration::from_secs(10),
            send: Duration::from_secs(30),
        }
    }
}

/// Why a transfer did not happen. The texts are for the user and hold nothing secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    #[error("This is not a Rustle QR code.")]
    NotRustle,
    #[error("The other Rustle is newer. Update Rustle on this device first.")]
    Newer,
    #[error("This computer is not on a home network. Connect it to the same Wi-Fi as your phone.")]
    NoNetwork,
    #[error(
        "Could not reach the computer. Check that both are on the same Wi-Fi, or make a new QR code: each one works once."
    )]
    NotReached,
    #[error("The time ran out. Make a new QR code.")]
    Expired,
    #[error("The transfer was cancelled on the computer.")]
    Cancelled,
    #[error("The connection was lost. Make a new QR code.")]
    Lost,
    #[error("The phone could not save the accounts.")]
    NotSaved,
    #[error("The phone stopped answering. Look on the phone if the accounts are there.")]
    NoAnswer,
    #[error("These are too many accounts for one transfer.")]
    TooBig,
}
