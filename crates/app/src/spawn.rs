//! One lock around starting other programs. While the PDF helper starts, its two
//! pipe ends must be inheritable for a moment; a program Rustle started in that
//! same moment with handle inheritance on (std's `Command`, which the `open` crate
//! also uses on Windows to run explorer or PowerShell) would get copies of them.
//! So every start in the app crate takes this lock first. The sign-in browser in
//! `crates/accounts/src/oauth.rs` starts outside it: it runs only from the
//! account dialog, and a stray pipe copy there only keeps one PDF preview from
//! ending until its time limit, which then stops the helper.

use std::sync::{Mutex, MutexGuard};

static STARTING: Mutex<()> = Mutex::new(());

/// Hold this while starting a program.
pub fn lock() -> MutexGuard<'static, ()> {
    STARTING.lock().unwrap_or_else(|e| e.into_inner())
}
