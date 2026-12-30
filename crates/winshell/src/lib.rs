//! Rustle's place in Windows itself: starting with Windows, and later the tray,
//! the taskbar and the system's spell checker and voice. Windows only: elsewhere
//! every part says it is not there and does nothing.

pub mod about;
pub mod autostart;
pub mod badge;
#[cfg(windows)]
mod com;
pub mod mail_app;
pub mod single;
pub mod speech;
pub mod spell;
pub mod tray;
#[cfg(any(windows, test))]
mod worker;
