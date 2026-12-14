//! Lock when away, in the main window: watch for the user going away and lock.
//! When to lock is decided in `crate::away`; `main.rs` swaps the window for the unlock screen.

use gpui::{Context, EventEmitter, Subscription};

use super::MailView;
use crate::away::{Away, CHECK_EVERY, Why};

/// The main window locked itself: close it and ask for the password again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locked {
    pub why: Why,
    /// What was open and could not be kept, to tell the user on the unlock screen.
    pub not_kept: Option<String>,
}

impl EventEmitter<Locked> for MailView {}

#[derive(Default)]
pub struct AwayWatch {
    pub away: Away,
    started: bool,
    _keys: Option<Subscription>,
    /// The thread that stops the engine after a lock; `main.rs` waits for it before a new engine starts.
    stopping: Option<std::thread::JoinHandle<()>>,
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
        let not_kept = self.not_kept();
        if let Some(what) = &not_kept {
            tracing::info!(what = %what, "closed by the lock without being kept");
        }
        self.away.stopping = self.engine.stop_in_background();
        cx.emit(Locked { why, not_kept });
    }

    /// The thread that stops the engine, once, for `main.rs` after `Locked`.
    pub fn take_engine_stopper(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.away.stopping.take()
    }

    /// Open forms whose content a lock throws away. Security comes first, so they do not
    /// hold the lock back, but the user is told. (A mail being written is kept as a draft.)
    fn not_kept(&self) -> Option<String> {
        let mut lost = Vec::new();
        if self.event_form.is_some() {
            lost.push("the calendar event you were making or changing");
        }
        if self.form.is_some() {
            lost.push("the account you were adding or changing");
        }
        if self.folder_dialog.is_some() {
            lost.push("the folder name you were typing");
        }
        (!lost.is_empty()).then(|| format!("Not kept: {}.", lost.join(", ")))
    }
}
