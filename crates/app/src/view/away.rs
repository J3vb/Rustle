//! Lock when away, in the main window: watch for the user going away and lock.
//! When to lock is decided in `crate::away`; `main.rs` swaps the window for the unlock screen.

use gpui::{Context, EventEmitter, Subscription};

use super::MailView;
use crate::away::{Away, CHECK_EVERY, Why};

/// The main window locked itself: close it and ask for the password again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Locked(pub Why);

impl EventEmitter<Locked> for MailView {}

#[derive(Default)]
pub struct AwayWatch {
    pub away: Away,
    started: bool,
    _keys: Option<Subscription>,
}

impl MailView {
    /// Start watching, in the main window of an encrypted store (not the demo, not a one-mail window).
    pub(super) fn watch_away(&mut self, cx: &mut Context<Self>) {
        if self.reader || self.away.started {
            return;
        }
        let Some(security) = &self.security else { return };
        self.away.away.password_set = security.password_set();
        self.away.started = true;
        tracing::info!(password_set = self.away.away.password_set, "watching for the user going away");
        if crate::away::system_idle().is_none() {
            // Not on Windows: only key presses in Rustle's own windows count as "here".
            self.away._keys =
                Some(cx.observe_keystrokes(|view, _, _, _| view.away.away.last_key = std::time::Instant::now()));
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHECK_EVERY).await;
                let alive = this.update(cx, |view, cx| {
                    let seen = view.away.away.look();
                    if let Some(why) = view.away.away.check(seen, &view.settings) {
                        view.lock_now(why, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The unlock password was set, changed or removed in Settings.
    pub(super) fn password_changed(&mut self) {
        if let Some(security) = &self.security {
            self.away.away.password_set = security.password_set();
        }
    }

    /// Can this window lock (is an unlock password set)?
    pub(super) fn can_lock(&self) -> bool {
        !self.reader && self.away.away.password_set
    }

    /// Lock now: keep what is being written as a draft, close the one-mail windows, stop the
    /// engine, and tell `main.rs` to swap this window for the unlock screen. Dropping the
    /// window drops the store's connection and the key with it.
    pub fn lock_now(&mut self, why: Why, cx: &mut Context<Self>) {
        if !self.can_lock() || self.away.away.locking {
            return;
        }
        self.away.away.locking = true;
        tracing::info!(?why, "locking Rustle");
        if let Some(compose) = self.compose.clone() {
            compose.update(cx, |c, cx| {
                if !c.busy {
                    c.save_draft(cx);
                }
            });
        }
        self.close_readers(cx);
        self.engine.stop_in_background();
        cx.emit(Locked(why));
    }
}
