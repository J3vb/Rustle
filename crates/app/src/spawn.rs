//! One lock around starting other programs. While the PDF helper starts, its two
//! pipe ends must be inheritable for a moment; a program Rustle started in that
//! same moment would get copies of them. Every place that starts a program takes
//! this lock first.

use std::sync::{Mutex, MutexGuard};

static STARTING: Mutex<()> = Mutex::new(());

/// Hold this while starting a program.
pub fn lock() -> MutexGuard<'static, ()> {
    STARTING.lock().unwrap_or_else(|e| e.into_inner())
}
