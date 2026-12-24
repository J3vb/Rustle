//! Lock when away, in the main window: watch for the user going away and lock.
//! When to lock is decided in `crate::away`; `main.rs` swaps the window for the unlock screen.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AppContext, Context, EventEmitter, Subscription, Window};
use rustle_webpane::HasWindowHandle;

use super::{MailView, web::Web};
use crate::away::{Away, CHECK_EVERY, Why};

/// The main window locked itself: close it and ask for the password again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locked {
    pub why: Why,
    /// What was open and could not be kept, to tell the user on the unlock screen.
    pub not_kept: Option<String>,
    /// Mail that cannot go out while Rustle is locked, to tell the user on the unlock screen.
    pub mail_waits: Option<String>,
    /// Snoozed and shown reminders, so they do not go off again after unlocking.
    pub reminders: crate::reminders::KeptReminders,
    pub drafts: Vec<rustle_storage::vault::LockedDraft>,
    pub contact: Option<rustle_storage::vault::LockedContact>,
}

impl EventEmitter<Locked> for MailView {}

#[derive(Default)]
pub struct AwayWatch {
    pub away: Away,
    /// Shared with background attachment/save threads so locking aborts disk writes and opens.
    locked: Arc<AtomicBool>,
    started: bool,
    _keys: Option<Subscription>,
    /// Closes when the engine stopped after a lock; `main.rs` waits for it before a new engine starts.
    stopping: Option<async_channel::Receiver<()>>,
    /// A lock that waits for a mail being handed to the engine, and since when.
    pub waiting: Option<(Why, std::time::Instant)>,
}

/// How long a lock waits for a mail that is being handed to the engine before it locks anyway.
/// The engine then still gets time to queue it; the mail is also kept in Drafts, and the unlock
/// screen says to look in Sent before sending it again.
pub const SEND_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Immediately hide an OS window whose destruction must wait for WebView2 startup so no mail stays visible on lock.
pub(crate) fn hide_deferred_window(window: &Window) {
    if let Some(raw) = HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) {
        let _ = rustle_winshell::tray::hide_window(raw);
    }
}

/// Close the window that shows `view`, keeping a reply being written as a draft.
fn close_window_of(view: &gpui::WeakEntity<MailView>, cx: &mut gpui::App) {
    let Some(entity) = view.upgrade() else { return };
    entity.update(cx, |v, cx| {
        v.away.away.locking = true;
        v.away.locked.store(true, Ordering::SeqCst);
        v.clear_web_for_lock();
        v.keep_draft_now(cx);
    });
    for window in cx.windows() {
        let Some(handle) = window.downcast::<MailView>() else { continue };
        if handle.entity(cx).is_ok_and(|e| e == entity) {
            tracing::info!("one-mail window closed by the lock");
            let _ = handle.update(cx, |reader, window, cx| {
                if reader.ready_to_close(cx) {
                    window.remove_window();
                } else {
                    hide_deferred_window(window);
                }
            });
        }
    }
}

impl MailView {
    /// Immediately hide and blank any live WebView2 and drop preview workers holding cloned stores.
    pub(super) fn clear_web_for_lock(&mut self) {
        if let Web::Ready(pane) = &self.web {
            pane.borrow_mut().clear();
        }
        self.pdfs.clear();
        self.pdf_big = None;
        self.office.clear();
        self.office_task = None;
        self.picture_worker = None;
        self.web_page_cache = None;
        self.dark_page = None;
    }

    /// Keep what is being written in this window as a draft, also a mail still being sent.
    fn keep_draft_now(&mut self, cx: &mut Context<Self>) {
        if let Some(compose) = self.compose.as_deref().cloned() {
            compose.update(cx, |c, cx| {
                c.save_draft(cx);
            });
        }
    }

    /// Start watching, in the main window of an encrypted store (not the demo, not a one-mail window).
    pub(super) fn watch_away(&mut self, cx: &mut Context<Self>) {
        if self.reader || self.away.started {
            return;
        }
        let Some(security) = &self.security else { return };
        // Drain any stale sleep signal from before unlock so unlocking does not re-lock at once.
        let _ = rustle_winshell::tray::take_suspended();
        self.away.away.password_set = security.may_have_password();
        self.away.started = true;
        tracing::info!(password_set = self.away.away.password_set, "watching for the user going away");
        // Where Windows cannot say (other systems, or a failed call), key presses in Rustle's
        // own windows count as "here", like mouse moves over them.
        self.away._keys =
            Some(cx.observe_keystrokes(|view, _, _, _| view.away.away.last_key = std::time::Instant::now()));
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHECK_EVERY).await;
                let alive = this.update(cx, |view, cx| {
                    let seen = view.away.away.look();
                    // An idle lock that waits for a send goes on only while the user is still away.
                    let why = view.away.away.check(seen, &view.settings);
                    if why.is_none() {
                        view.away.waiting = None;
                    }
                    if let Some(why) = why {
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

    /// The mouse moved over the window: where Windows cannot say how long the user was away,
    /// this counts as being here, like a key press.
    pub(super) fn mouse_seen(&mut self, cx: &mut Context<Self>) {
        match &self.main {
            Some(main) if self.reader => {
                let _ = main.update(cx, |main, _| main.away.away.last_key = std::time::Instant::now());
            }
            _ => self.away.away.last_key = std::time::Instant::now(),
        }
    }

    /// In a one-mail window: close it when the main window has locked (or is gone). A window
    /// that was still opening when the lock came is not in the main window's list to close.
    pub(super) fn follow_main_lock(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // The first look comes right after the window is made: one that opened just after
            // the lock closes on the next tick (it may show for one frame).
            let mut first = true;
            loop {
                if !first {
                    cx.background_executor().timer(CHECK_EVERY).await;
                }
                first = false;
                let Ok(close) = this.update(cx, |view, cx| {
                    view.main.as_ref().is_some_and(|main| main.upgrade().is_none_or(|m| m.read(cx).away.away.locking))
                }) else {
                    break;
                };
                if close {
                    cx.update(|cx| close_window_of(&this, cx));
                    break;
                }
            }
        })
        .detach();
    }

    /// The unlock password was set, changed or removed in Settings.
    pub(super) fn password_changed(&mut self) {
        if let Some(security) = &self.security {
            self.away.away.password_set = security.may_have_password();
        }
        if !self.away.away.password_set {
            self.away.waiting = None;
        }
    }

    /// Can this window lock (is an unlock password set)?
    pub(super) fn can_lock(&self) -> bool {
        !self.reader && self.away.away.password_set
    }

    /// Lock now: flush pending deletes, keep what is being written as a draft, hide/blank WebView2
    /// and child windows, cancel preview workers, dismiss OS notices, clear our clipboard text,
    /// stop the engine, and tell `main.rs` to swap this window for the unlock screen. Dropping the
    /// window drops the store's connection and the key with it.
    pub fn lock_now(&mut self, why: Why, cx: &mut Context<Self>) {
        if !self.can_lock() || self.away.away.locking {
            return;
        }
        // Read the slot again: an earlier read error counted as "password set" (safe), but if
        // it is clear now that there is no password, there is nothing to lock with.
        if let Some(Some(false)) = self.security.as_ref().map(crate::lock::Security::password_known) {
            tracing::info!("no unlock password after all; not locking");
            self.away.away.password_set = false;
            return;
        }
        // A mail that is being handed to the engine right now would be lost: an idle lock waits
        // for it (the checks every 2 seconds try again), but not for ever. Lock now, Windows
        // lock and sleep lock at once (security first); the mail is then kept in Drafts too.
        let sending = self.compose.as_deref().is_some_and(|c| c.read(cx).busy)
            || self.popped.iter().any(|p| p.compose.read(cx).busy)
            || self
                .readers
                .iter()
                .any(|(_, w)| w.read(cx).is_ok_and(|r| r.compose.as_deref().is_some_and(|c| c.read(cx).busy)));
        if sending && why == Why::Idle {
            let since = *self.away.waiting.get_or_insert((why, std::time::Instant::now()));
            if since.1.elapsed() < SEND_WAIT {
                tracing::info!(?why, "lock waits for the mail being sent");
                return;
            }
            tracing::warn!("locking while a mail is still being handed to the engine; it is kept in Drafts too");
        }
        // A password change may have finished while an idle lock waited for outgoing mail.
        let saved = self.password_dialog.as_deref().is_some_and(|d| d.read(cx).saved_before_lock());
        if saved && self.security.as_ref().and_then(crate::lock::Security::password_known) == Some(false) {
            self.away.away.password_set = false;
            return;
        }
        self.away.waiting = None;
        self.away.away.locking = true;
        self.cancel_setup();
        self.away.locked.store(true, Ordering::SeqCst);
        tracing::info!(?why, "locking Rustle");
        // Flush any undo-held delete to the engine before shutting it down.
        self.send_held_delete();
        super::stop_reading();
        super::remove_taskbar_badge();
        super::clear_own_clipboard(cx);
        self.clear_web_for_lock();
        // Dismiss OS notifications (new-mail toasts, reminders, tray hint) so subjects/titles do not linger.
        let mut tags: HashSet<String> = self.noticed.keys().cloned().collect();
        tags.extend(self.notice_mail.keys().cloned());
        tags.extend(self.reminders.showing.iter().map(crate::reminders::Reminder::tag));
        tags.extend(self.reminders.notified.drain());
        tags.insert("rustle-in-tray".to_string());
        for tag in tags {
            cx.dismiss_system_notification(&tag).detach();
        }
        self.noticed.clear();
        self.notice_mail.clear();
        // A mail still being sent after the wait is kept as a draft too: a copy in Drafts is
        // better than a mail that is lost. The unlock screen says so.
        let (drafts, lost) = self.keep_locked_drafts(cx);
        super::compose_window::set_sending(false, cx);
        self.close_readers(cx);
        // Any mail, text, print, or compose window that opened but is not in the list yet closes too.
        let me = cx.entity();
        for window in cx.windows() {
            if let Some(handle) = window.downcast::<MailView>() {
                if handle.entity(cx).is_ok_and(|e| e != me) {
                    let _ = handle.update(cx, |reader, window, cx| {
                        reader.away.away.locking = true;
                        reader.away.locked.store(true, Ordering::SeqCst);
                        reader.clear_web_for_lock();
                        reader.keep_draft_now(cx);
                        if reader.ready_to_close(cx) {
                            window.remove_window();
                        } else {
                            hide_deferred_window(window);
                        }
                    });
                }
            } else if let Some(handle) = window.downcast::<super::mail_file::TextWindow>() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            } else if let Some(handle) = window.downcast::<crate::phone_window::PhoneWindow>() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            } else if let Some(handle) = window.downcast::<super::compose_window::ComposeWindow>() {
                let _ = handle.update(cx, |w, window, cx| {
                    w.save_draft(cx);
                    window.remove_window();
                });
            } else if let Some(handle) = window.downcast::<super::print::PrintView>() {
                let _ = handle.update(cx, |p, window, cx| {
                    if p.ready_to_close(cx) {
                        window.remove_window();
                    } else {
                        hide_deferred_window(window);
                    }
                });
            }
        }
        let key = self.security.as_ref().map(|s| &s.key);
        let (contact, lost_contact) = self.contacts.update(cx, |c, cx| c.take_contact_edits(key, cx));
        let mut not_kept = self.not_kept(saved, lost_contact, cx);
        if contact.is_some() {
            let note = "Contact changes are held in memory. Unlock before quitting to recover them.";
            not_kept = Some(not_kept.map_or(note.to_string(), |n| format!("{n} {note}")));
        }
        if saved {
            let note = "Your password was changed. Use the new password.";
            not_kept = Some(not_kept.map_or(note.to_string(), |n| format!("{n} {note}")));
        }
        if !drafts.is_empty() {
            let note = "Unsaved drafts are held in memory. Unlock before quitting to recover them.";
            not_kept = Some(not_kept.map_or(note.to_string(), |n| format!("{n} {note}")));
        }
        if lost {
            let note = "Some draft changes could not be saved or recovered.";
            not_kept = Some(not_kept.map_or(note.to_string(), |n| format!("{n} {note}")));
        }
        if sending {
            let note = "Check your Outbox, Sent and Drafts before sending again.";
            not_kept = Some(not_kept.map_or(note.to_string(), |n| format!("{n} {note}")));
        }
        if let Some(what) = &not_kept {
            tracing::info!(what = %what, "closed by the lock without being kept");
        }
        let mail_waits = match self.state.store().outbox_list() {
            Ok(items) => crate::problems::lock_line(&items, chrono::Utc::now().timestamp_millis()),
            Err(e) => {
                tracing::error!(error = %e, "could not read the outbox at the lock");
                None
            }
        };
        self.away.stopping = self.engine.stop_in_background();
        let reminders = self.reminders.keep_over_lock();
        cx.emit(Locked { why, not_kept, mail_waits, reminders, drafts, contact });
    }

    fn keep_locked_drafts(&self, cx: &mut Context<Self>) -> (Vec<rustle_storage::vault::LockedDraft>, bool) {
        let mut backups = Vec::new();
        let mut lost = false;
        for editor in self.draft_editors(cx) {
            if editor.update(cx, |c, cx| c.can_close(cx)) {
                continue;
            }
            if let Some(security) = &self.security
                && let Ok(draft) = editor.read(cx).lock_draft(&security.key, cx)
            {
                backups.push(draft);
            } else {
                tracing::error!("could not keep an encrypted draft during lock");
                lost = true;
            }
        }
        (backups, lost)
    }

    pub fn recover_contact(
        &mut self,
        contact: &rustle_storage::vault::LockedContact,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edits) = self.security.as_ref().and_then(|s| s.key.unlock_contact_edits(contact).ok()) else {
            self.state.status = crate::state::Status::Error("Could not recover unsaved contact changes.".into());
            return cx.notify();
        };
        self.show_screen(super::Screen::Contacts, cx);
        // Keep focus on the form rather than the contacts search box.
        self.pending_focus = None;
        self.contacts.update(cx, |c, cx| c.restore_contact_edits(edits, window, cx));
    }

    pub fn recover_drafts(&mut self, drafts: Vec<rustle_storage::vault::LockedDraft>, cx: &mut Context<Self>) {
        let Some(key) = self.security.as_ref().map(|s| s.key.clone()) else { return };
        let store = self.state.store().clone();
        for draft in drafts {
            let Ok((id, account, content)) = key.unlock_draft(&draft) else {
                self.state.status = crate::state::Status::Error("Could not recover a draft after unlock.".into());
                continue;
            };
            if store.save_draft(id, account, &content).is_ok() {
                continue;
            }
            // The disk is still full. Reopen each editor so its latest text remains accessible.
            if self.compose.is_some() {
                self.pop_out_compose(cx);
            }
            let senders = self.senders();
            let editor = cx.new(|cx| {
                crate::compose::ComposeView::recover(id, account, content, senders, cx).with_store(store.clone())
            });
            self.show_compose(editor, cx);
        }
        self.refresh_drafts(cx);
    }

    /// True once a lock has started (or the main window is gone for a one-mail window).
    pub fn is_locked(&self, cx: &gpui::App) -> bool {
        match &self.main {
            Some(main) => main.upgrade().is_none_or(|m| m.read(cx).away.away.locking),
            None => self.away.away.locking,
        }
    }

    /// Atomic lock flag shared with detached worker threads so scans/saves abort on lock.
    pub(super) fn lock_flag(&self, cx: &gpui::App) -> Arc<AtomicBool> {
        match &self.main {
            Some(main) => {
                main.upgrade().map_or_else(|| Arc::new(AtomicBool::new(true)), |m| m.read(cx).away.locked.clone())
            }
            None => self.away.locked.clone(),
        }
    }

    /// The store, unless a lock has started (for work that waited on the user, such as a save window).
    pub(super) fn store_if_unlocked(&self, cx: &gpui::App) -> Option<rustle_storage::Store> {
        (!self.is_locked(cx)).then(|| self.state.store().clone())
    }

    /// After unlocking: the reminders a lock kept.
    pub fn restore_reminders(&mut self, kept: crate::reminders::KeptReminders) {
        self.reminders.restore(kept);
    }

    /// The main window closes (quit): stop the engine without making the window wait.
    pub fn stop_engine_in_background(&mut self) {
        self.engine.stop_in_background();
    }

    /// The thread that stops the engine, once, for `main.rs` after `Locked`.
    pub fn take_engine_stopper(&mut self) -> Option<async_channel::Receiver<()>> {
        self.away.stopping.take()
    }

    /// Open forms whose content a lock throws away. Security comes first, so they do not
    /// hold the lock back, but the user is told. (A mail being written is kept as a draft.)
    fn not_kept(&self, password_saved: bool, lost_contact: bool, cx: &gpui::App) -> Option<String> {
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
        if lost_contact {
            lost.push("unsaved contact changes");
        }
        if self.password_dialog.as_deref().is_some_and(|d| d.read(cx).changes_password()) && !password_saved {
            lost.push("the unlock password change (the old password still works)");
        }
        (!lost.is_empty()).then(|| format!("Not kept: {}.", lost.join(", ")))
    }
}
