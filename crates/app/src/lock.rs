//! The unlock screen, and the password dialog in Settings.
//!
//! The mail database is always encrypted (see `rustle_storage::vault`). Without an
//! unlock password the key opens by itself; with one, [`UnlockView`] asks for it
//! before anything is read.

use crate::click::once;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, SharedString, Window, actions,
    div, px,
};
use rustle_accounts::SecretStore;
use rustle_storage::{DbKey, KeySlot, Lock, Vault, VaultError};
use tracing::{info, warn};
use zeroize::Zeroizing;

use crate::account_form::button;
use crate::icons::{Icon, icon};
use crate::input::TextInput;
use crate::tab_inside::tab_inside;
use crate::theme::{Theme, scaled};

actions!(lock, [Submit, CancelDialog, NextBox, PrevBox]);

pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("enter", Submit, Some("Unlock")),
        KeyBinding::new("enter", Submit, Some("PasswordDialog")),
        KeyBinding::new("escape", CancelDialog, Some("PasswordDialog")),
        KeyBinding::new("tab", NextBox, Some("PasswordDialog")),
        KeyBinding::new("shift-tab", PrevBox, Some("PasswordDialog")),
    ]
}

/// What the open app needs to change the password: where the key is kept, and the key.
#[derive(Clone)]
pub struct Security {
    pub slot: Arc<dyn KeySlot>,
    pub key: DbKey,
}

impl Security {
    /// For Settings: is a password set? `None` when the slot cannot be read right now.
    pub fn password_known(&self) -> Option<bool> {
        Vault::new(&*self.slot).lock().ok().map(|lock| lock == Lock::Password)
    }

    /// For locking: a slot that cannot be read right now counts as "a password is set", so
    /// a short hiccup in Windows never turns locking off.
    pub fn may_have_password(&self) -> bool {
        match Vault::new(&*self.slot).lock() {
            Ok(lock) => lock == Lock::Password,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the key slot; locking stays on");
                true
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordAsk {
    Set,
    Change,
    Remove,
    /// Before the QR code that moves the accounts, with their passwords, to a phone.
    Phone,
}

/// What the user typed in the password dialog.
#[derive(Default)]
pub struct Typed {
    pub current: Zeroizing<String>,
    pub new: Zeroizing<String>,
    pub repeat: Zeroizing<String>,
}

/// Do what the dialog asks. `Ok` has the line to show; `Err` the problem to fix.
pub fn apply(ask: PasswordAsk, security: &Security, typed: &Typed) -> Result<&'static str, String> {
    let vault = Vault::new(&*security.slot);
    if ask != PasswordAsk::Set {
        match vault.unlock(&typed.current) {
            Ok(_) => {}
            Err(VaultError::WrongPassword) => return Err("The current password is not right.".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    if matches!(ask, PasswordAsk::Set | PasswordAsk::Change) {
        if typed.new.chars().count() < rustle_storage::vault::MIN_PASSWORD_CHARS {
            return Err(format!(
                "Use at least {} characters. A short sentence is easy to remember and hard to guess.",
                rustle_storage::vault::MIN_PASSWORD_CHARS
            ));
        }
        if *typed.new != *typed.repeat {
            return Err("The two new passwords are not the same.".into());
        }
    }
    match ask {
        PasswordAsk::Set | PasswordAsk::Change => {
            vault.set_password(&security.key, &typed.new).map_err(|e| e.to_string())?;
            Ok("Unlock password saved. Rustle asks for it every time it starts.")
        }
        PasswordAsk::Remove => {
            vault.remove_password(&security.key).map_err(|e| e.to_string())?;
            Ok("Unlock password removed. Your mail stays encrypted; Rustle opens without asking.")
        }
        PasswordAsk::Phone => Ok("The unlock password is right."),
    }
}

/// What the second click on "Start fresh" does, with everything that is lost by it.
const FRESH_WARNING: &str = "Click again to start fresh: mail downloads again from the server. Lost for good: drafts, unsent mail, signatures, send-as addresses, your own contacts and groups, tasks, rules, templates, saved searches, snoozes, calendar links and colour tags kept on this PC. Your accounts must be added again, and there is no unlock password until you set one in Settings.";

/// Account ids "start fresh" clears secrets for. The old database cannot be read,
/// so the ids are not known; accounts get small ids, counted from 1.
const OLD_ACCOUNT_IDS: i64 = 200;

/// Move a database that cannot be opened out of the way and make a new key.
/// The old file stays (still encrypted) as `rustle.db.unreadable-<time>`.
/// The old accounts' passwords and sign-in tokens are removed from Credential
/// Manager: the new database gives ids from 1 again, so they would be mixed up.
/// The new key is not behind a password: the screen says so before the click.
pub fn start_fresh(db: &Path, slot: &dyn KeySlot, secrets: &dyn SecretStore) -> anyhow::Result<DbKey> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let with = |suffix: &str| {
        let mut s = db.as_os_str().to_owned();
        s.push(suffix);
        PathBuf::from(s)
    };
    for suffix in ["", "-wal"] {
        let from = with(suffix);
        if from.exists() {
            std::fs::rename(&from, with(&format!(".unreadable-{stamp}{suffix}")))?;
        }
    }
    rustle_storage::encrypt::wipe_file(&with("-shm"))?;
    for id in 1..=OLD_ACCOUNT_IDS {
        if let Err(e) = secrets.delete_all(rustle_domain::AccountId(id)) {
            warn!(error = %e, "could not remove an old account secret");
        }
    }
    let key = Vault::new(slot).reset()?;
    warn!("started with an empty database; the old one was kept aside, old account secrets removed");
    Ok(key)
}

/// Why the unlock screen is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlockMode {
    /// A password is set: ask for it.
    Password,
    /// Rustle locked itself while it was open (see `crate::away`). Asks for the password, and
    /// offers no "Start fresh": someone at an unattended PC must not be able to reset Rustle.
    /// Who forgot the password can still start fresh after closing and opening Rustle.
    Away,
    /// The saved key does not open the database (Windows lost it, or it was copied
    /// from another PC). Only starting fresh helps.
    KeyLost,
}

pub enum UnlockEvent {
    Unlocked(DbKey),
}

/// Encrypted unsaved edits live only in memory until the new mail window takes them back.
/// Ctrl+Q is global, including while the two windows are changing places.
enum DraftRecovery {
    Opening,
    Locked(gpui::WeakEntity<UnlockView>),
    Done,
}

impl gpui::Global for DraftRecovery {}

pub fn begin_recovery(cx: &mut App) {
    cx.set_global(DraftRecovery::Opening);
}

pub fn guard_recovery(view: &Entity<UnlockView>, window: &mut Window, cx: &mut App) {
    cx.set_global(DraftRecovery::Locked(view.downgrade()));
    window.on_window_should_close(cx, |_, cx| !warn_before_quit(cx));
}

pub fn finish_recovery(cx: &mut App) {
    cx.set_global(DraftRecovery::Done);
}

/// Repeated close requests never confirm a discard. Only the button can do that.
pub fn warn_before_quit(cx: &mut App) -> bool {
    let view = match cx.try_global::<DraftRecovery>() {
        Some(DraftRecovery::Opening) => return true,
        Some(DraftRecovery::Locked(view)) => view.upgrade(),
        _ => return false,
    };
    let Some(view) = view else { return false };
    view.update(cx, |view, cx| {
        view.confirm_quit = true;
        cx.notify();
    });
    true
}

pub struct UnlockView {
    mode: UnlockMode,
    slot: Arc<dyn KeySlot>,
    secrets: Arc<dyn SecretStore>,
    db: PathBuf,
    password: Entity<TextInput>,
    focus: FocusHandle,
    problem: Option<SharedString>,
    busy: bool,
    /// "Start fresh" was clicked once; the second click does it.
    confirm_fresh: bool,
    confirm_quit: bool,
    /// A line under the text, such as what a lock could not keep.
    note: Option<SharedString>,
    /// "1 mail waits until you unlock".
    mail_waits: Option<SharedString>,
    /// Why unlocking takes a moment (the old engine is still finishing).
    waiting: Option<SharedString>,
}

impl EventEmitter<UnlockEvent> for UnlockView {}

impl UnlockView {
    pub fn new(
        mode: UnlockMode,
        slot: Arc<dyn KeySlot>,
        secrets: Arc<dyn SecretStore>,
        db: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let password = cx.new(|cx| TextInput::new("Unlock password", 1, cx).password());
        Self {
            mode,
            slot,
            secrets,
            db,
            password,
            focus: cx.focus_handle(),
            problem: None,
            busy: false,
            confirm_fresh: false,
            confirm_quit: false,
            note: None,
            mail_waits: None,
            waiting: None,
        }
    }

    /// Why unlocking takes a moment, shown under the note; `None` takes it away.
    pub fn set_waiting(&mut self, waiting: Option<&'static str>, cx: &mut Context<Self>) {
        self.waiting = waiting.map(Into::into);
        cx.notify();
    }

    pub fn with_mail_waiting(mut self, line: Option<String>) -> Self {
        self.mail_waits = line.map(Into::into);
        self
    }

    pub fn with_note(mut self, note: Option<String>) -> Self {
        self.note = note.map(Into::into);
        self
    }

    fn recovery_note(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.confirm_quit {
            let note = self.note.clone()?;
            return Some(div().debug_selector(|| "unlock-note".into()).text_color(Theme::muted()).child(note));
        }
        let discard = button("unlock-discard", "Discard changes and quit", false);
        let discard = discard.on_click(cx.listener(|v, _, _, cx| {
            if v.confirm_quit && matches!(cx.try_global::<DraftRecovery>(), Some(DraftRecovery::Locked(_))) {
                warn!("user chose to quit without recovering unsaved changes");
                finish_recovery(cx);
                cx.quit();
            }
        }));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .text_color(Theme::error())
                .child("Quitting will lose unsaved changes. Unlock to recover them.")
                .child(div().flex().child(discard)),
        )
    }

    fn asks_password(&self) -> bool {
        self.mode != UnlockMode::KeyLost
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        match self.mode {
            UnlockMode::Password | UnlockMode::Away => self.password.read(cx).focus_handle(cx),
            UnlockMode::KeyLost => self.focus.clone(),
        }
    }

    /// Shown when the key was right but opening still failed.
    pub fn fail(&mut self, problem: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        self.problem = Some(problem.into());
        cx.notify();
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.mode == UnlockMode::KeyLost {
            return;
        }
        self.confirm_quit = false;
        let typed = Zeroizing::new(self.password.read(cx).text().to_string());
        if typed.is_empty() {
            self.fail("Type your unlock password.", cx);
            return;
        }
        self.busy = true;
        self.problem = None;
        cx.notify();
        let slot = self.slot.clone();
        // Argon2 takes about half a second: keep the window responsive.
        let task = cx.background_spawn(async move { Vault::new(&*slot).unlock(&typed) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(key) => {
                    view.password.update(cx, |p, cx| p.set_text("", cx));
                    cx.emit(UnlockEvent::Unlocked(key));
                }
                Err(VaultError::WrongPassword) => {
                    view.password.update(cx, |p, cx| p.set_text("", cx));
                    view.fail("That password is not right. Try again.", cx);
                }
                Err(e) => view.fail(e.to_string(), cx),
            });
        })
        .detach();
    }

    fn start_fresh(&mut self, cx: &mut Context<Self>) {
        if self.mode == UnlockMode::Away {
            return;
        }
        if !self.confirm_fresh {
            self.confirm_fresh = true;
            cx.notify();
            return;
        }
        match start_fresh(&self.db, &*self.slot, &*self.secrets) {
            Ok(key) => {
                info!("starting fresh after a lost key or password");
                cx.emit(UnlockEvent::Unlocked(key));
            }
            Err(e) => self.fail(format!("Could not start fresh: {e}"), cx),
        }
    }
}

impl Render for UnlockView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, text) = match self.mode {
            UnlockMode::Password => {
                ("Rustle is locked", "Your mail on this PC is encrypted. Type your unlock password to open it.")
            }
            UnlockMode::Away => {
                ("Rustle is locked", "Rustle locked itself while you were away. Type your unlock password to go on.")
            }
            UnlockMode::KeyLost => (
                "Rustle cannot open your mail",
                "The key for the encrypted mail on this PC is missing from Windows. Without it the mail cannot be read.",
            ),
        };
        let fresh_text = if self.confirm_fresh { FRESH_WARNING } else { "Forgot it? You can start fresh." };
        div()
            .id("unlock")
            .role(gpui::Role::Dialog)
            .aria_label("Unlock Rustle")
            .debug_selector(|| "unlock".into())
            .key_context("Unlock")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::submit))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(Theme::bg())
            .font_family(Theme::font_family())
            .text_color(Theme::text())
            .child(
                div()
                    .w(scaled(420.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px(px(24.))
                    .py(px(22.))
                    .bg(Theme::bar())
                    .border_1()
                    .border_color(Theme::input_border())
                    .rounded(px(6.))
                    .text_sm()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(title))
                    .child(div().child(text))
                    .children(self.recovery_note(cx))
                    .when_some(self.mail_waits.clone(), |d, line| {
                        d.child(
                            div()
                                .debug_selector(|| "unlock-mail-waits".into())
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .py_1()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(Theme::scam_border())
                                .bg(Theme::scam_bg())
                                .text_color(Theme::scam_text())
                                .child(icon(Icon::Warning, 14., Theme::error()))
                                .child(div().flex_1().min_w_0().child(line)),
                        )
                    })
                    .when_some(self.waiting.clone(), |d, waiting| {
                        d.child(
                            div().debug_selector(|| "unlock-waiting".into()).text_color(Theme::muted()).child(waiting),
                        )
                    })
                    .when(self.asks_password(), |d| d.child(self.password.clone()))
                    .when_some(self.problem.clone(), |d, p| {
                        d.child(div().debug_selector(|| "unlock-problem".into()).text_color(Theme::error()).child(p))
                    })
                    .when(self.asks_password(), |d| {
                        d.child(
                            div().flex().justify_end().child(
                                button("unlock-ok", if self.busy { "Unlocking…" } else { "Unlock" }, true)
                                    .on_click(cx.listener(|t, _, w, cx| t.submit(&Submit, w, cx))),
                            ),
                        )
                    })
                    .when(self.mode != UnlockMode::Away, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(Theme::border())
                                .text_xs()
                                .child(div().text_color(Theme::muted()).child(fresh_text))
                                .child(
                                    div().flex().child(
                                        button("unlock-fresh", "Start fresh", false)
                                            .on_click(once(cx.listener(|t, _, _, cx| t.start_fresh(cx)))),
                                    ),
                                ),
                        )
                    }),
            )
    }
}

impl Focusable for UnlockView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub enum PasswordDialogEvent {
    /// Done; the line to show in the status bar.
    Done(&'static str),
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveState {
    Pending,
    Cancelled,
    Saved,
}

/// A lock can interrupt the expensive password check. Serialize only the actual keyring write
/// against the lock, so the unlock screen always describes the key the vault will read.
struct PasswordSlot {
    slot: Arc<dyn KeySlot>,
    state: std::sync::Mutex<SaveState>,
}

impl PasswordSlot {
    fn new(slot: Arc<dyn KeySlot>) -> Self {
        Self { slot, state: std::sync::Mutex::new(SaveState::Pending) }
    }

    fn cancel_or_saved(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *state == SaveState::Saved {
            return true;
        }
        *state = SaveState::Cancelled;
        false
    }
}

impl KeySlot for PasswordSlot {
    fn load(&self) -> Result<Option<String>, String> {
        self.slot.load()
    }

    fn save(&self, value: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *state != SaveState::Pending {
            return Err("Password change cancelled by lock.".into());
        }
        self.slot.save(value)?;
        *state = SaveState::Saved;
        Ok(())
    }
}

pub struct PasswordDialog {
    pending: Option<Arc<PasswordSlot>>,
    ask: PasswordAsk,
    security: Security,
    current: Entity<TextInput>,
    new: Entity<TextInput>,
    repeat: Entity<TextInput>,
    focus: FocusHandle,
    problem: Option<String>,
    busy: bool,
}

impl EventEmitter<PasswordDialogEvent> for PasswordDialog {}

impl PasswordDialog {
    pub fn new(ask: PasswordAsk, security: Security, cx: &mut Context<Self>) -> Self {
        Self {
            ask,
            pending: None,
            security,
            current: cx.new(|cx| TextInput::new("Current password", 1, cx).password()),
            new: cx.new(|cx| TextInput::new("New password", 2, cx).password()),
            repeat: cx.new(|cx| TextInput::new("New password again", 3, cx).password()),
            focus: cx.focus_handle(),
            problem: None,
            busy: false,
        }
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        match self.ask {
            PasswordAsk::Set => self.new.read(cx).focus_handle(cx),
            _ => self.current.read(cx).focus_handle(cx),
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let typed = Typed {
            current: Zeroizing::new(self.current.read(cx).text().to_string()),
            new: Zeroizing::new(self.new.read(cx).text().to_string()),
            repeat: Zeroizing::new(self.repeat.read(cx).text().to_string()),
        };
        let ask = self.ask;
        let pending = Arc::new(PasswordSlot::new(self.security.slot.clone()));
        self.pending = Some(pending.clone());
        let security = Security { slot: pending, key: self.security.key.clone() };
        self.busy = true;
        self.problem = None;
        cx.notify();
        // Argon2 takes a moment: run off the window thread so the app stays responsive.
        let work = cx.background_spawn(async move { apply(ask, &security, &typed) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |dialog, cx| {
                dialog.busy = false;
                match result {
                    Ok(done) => cx.emit(PasswordDialogEvent::Done(done)),
                    Err(problem) => dialog.problem = Some(problem),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// False when it only asks for the password, before something else.
    pub fn changes_password(&self) -> bool {
        self.ask != PasswordAsk::Phone
    }

    /// Stop a pending change. If the write already finished, the new password is active.
    pub fn saved_before_lock(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.cancel_or_saved())
    }

    fn cancel(&mut self, _: &CancelDialog, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        cx.emit(PasswordDialogEvent::Close);
    }
}

impl Render for PasswordDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, text, action) = match self.ask {
            PasswordAsk::Set => (
                "Set an unlock password",
                "Rustle will ask for this password every time it starts. There is no way to get it back: if you forget it, you can only start fresh and download your mail again.",
                "Set password",
            ),
            PasswordAsk::Change => {
                ("Change the unlock password", "Type the current password, then the new one twice.", "Change")
            }
            PasswordAsk::Remove => (
                "Remove the unlock password",
                "Your mail stays encrypted, but Rustle opens without asking. Anyone who can sign in to your Windows account can then read it.",
                "Remove password",
            ),
            PasswordAsk::Phone => (
                "Set up your phone",
                "Type your unlock password first: the QR code can move your passwords and sign-ins to a phone.",
                "Continue",
            ),
        };
        let asks_current = self.ask != PasswordAsk::Set;
        let asks_new = matches!(self.ask, PasswordAsk::Set | PasswordAsk::Change);
        let ok_label = match (self.busy, self.ask) {
            (false, _) => action,
            (true, PasswordAsk::Phone) => "Checking…",
            (true, _) => "Saving…",
        };
        div()
            .id("password-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .debug_selector(|| "password-dialog".into())
            .key_context("PasswordDialog")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(|t, _: &NextBox, window, cx| tab_inside(&t.focus, true, window, cx)))
            .on_action(cx.listener(|t, _: &PrevBox, window, cx| tab_inside(&t.focus, false, window, cx)))
            .w(scaled(440.))
            .flex()
            .flex_col()
            .gap_3()
            .px(px(20.))
            .py(px(18.))
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::input_border())
            .rounded(px(6.))
            .shadow_lg()
            .text_sm()
            .text_color(Theme::text())
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(title))
            .child(div().child(text))
            .when(asks_current, |d| d.child(self.current.clone()))
            .when(asks_new, |d| d.child(self.new.clone()).child(self.repeat.clone()))
            .when_some(self.problem.clone(), |d, problem| {
                d.child(
                    div()
                        .debug_selector(|| "password-dialog-problem".into())
                        .text_xs()
                        .text_color(Theme::error())
                        .child(problem),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .child(
                        button("password-dialog-cancel", "Cancel", false)
                            .on_click(cx.listener(|t, _, w, cx| t.cancel(&CancelDialog, w, cx))),
                    )
                    .child(
                        button("password-dialog-ok", ok_label, true)
                            .on_click(cx.listener(|t, _, w, cx| t.submit(&Submit, w, cx))),
                    ),
            )
    }
}

impl Focusable for PasswordDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_storage::MemorySlot;

    fn security() -> Security {
        let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
        let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
        Security { slot, key }
    }

    /// A made-up password, different every run (no fixed passwords in the code).
    fn made_up() -> String {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u8(0);
        format!("{:016x}", h.finish())
    }

    fn typed(current: &str, new: &str, repeat: &str) -> Typed {
        Typed {
            current: Zeroizing::new(current.into()),
            new: Zeroizing::new(new.into()),
            repeat: Zeroizing::new(repeat.into()),
        }
    }

    #[test]
    fn locking_wins_before_a_keyring_write_and_observes_a_completed_write() {
        let memory = Arc::new(MemorySlot::default());
        let first = PasswordSlot::new(memory.clone());
        let saved = made_up();
        first.save(&saved).unwrap();
        assert!(first.cancel_or_saved());
        let late = PasswordSlot::new(memory.clone());
        assert!(!late.cancel_or_saved());
        assert!(late.save(&made_up()).is_err());
        assert_eq!(memory.raw(), Some(saved));
    }

    #[test]
    fn set_change_and_remove_the_password() {
        let (first, second, wrong) = (made_up(), made_up(), made_up());
        let s = security();
        assert_eq!(s.password_known(), Some(false));
        apply(PasswordAsk::Set, &s, &typed("", &first, &first)).unwrap();
        assert_eq!(s.password_known(), Some(true));

        let refused = apply(PasswordAsk::Change, &s, &typed(&wrong, &second, &second));
        assert!(refused.unwrap_err().contains("not right"));
        apply(PasswordAsk::Change, &s, &typed(&first, &second, &second)).unwrap();
        assert!(Vault::new(&*s.slot).unlock(&second).is_ok());

        assert!(apply(PasswordAsk::Remove, &s, &typed(&first, "", "")).is_err());
        apply(PasswordAsk::Remove, &s, &typed(&second, "", "")).unwrap();
        assert_eq!(s.password_known(), Some(false));
    }

    /// Windows' key store that cannot be read right now.
    struct Unreadable;

    impl KeySlot for Unreadable {
        fn load(&self) -> Result<Option<String>, String> {
            Err("busy".into())
        }
        fn save(&self, _: &str) -> Result<(), String> {
            Err("busy".into())
        }
    }

    /// An unreadable slot keeps locking on (safe), but Settings does not pretend to know.
    #[test]
    fn an_unreadable_slot_counts_as_password_set_for_locking_only() {
        let s = Security { slot: Arc::new(Unreadable), key: rustle_storage::DbKey::from_bytes([7; 32]) };
        assert!(s.may_have_password());
        assert_eq!(s.password_known(), None);
    }

    #[test]
    fn typing_mistakes_are_caught_before_saving() {
        let s = security();
        let short = &made_up()[..5];
        assert!(apply(PasswordAsk::Set, &s, &typed("", short, short)).unwrap_err().contains("at least"));
        assert!(apply(PasswordAsk::Set, &s, &typed("", &made_up(), &made_up())).unwrap_err().contains("not the same"));
        assert_eq!(s.password_known(), Some(false));
    }

    #[test]
    fn starting_fresh_keeps_the_old_file_aside_and_makes_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let slot = MemorySlot::default();
        let old = Vault::new(&slot).open_without_password().unwrap().unwrap();
        drop(rustle_storage::Store::open(&db, &old).unwrap());

        let secrets = rustle_accounts::MemorySecrets::default();
        let (old, other) = (rustle_domain::AccountId(1), rustle_domain::AccountId(37));
        secrets.set(old, rustle_accounts::SecretKind::Password, &made_up()).unwrap();
        secrets.set(other, rustle_accounts::SecretKind::RefreshToken, &made_up()).unwrap();
        let key = start_fresh(&db, &slot, &secrets).unwrap();
        assert_eq!(
            secrets.get(old, rustle_accounts::SecretKind::Password).unwrap(),
            None,
            "security review finding 13"
        );
        assert_eq!(secrets.get(other, rustle_accounts::SecretKind::RefreshToken).unwrap(), None);
        assert!(!db.exists());
        let kept = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with("rustle.db.unreadable-"));
        assert!(kept, "old file kept aside");
        assert!(rustle_storage::Store::open(&db, &key).is_ok(), "new empty database opens with the new key");
    }
}

#[cfg(test)]
mod recovery_tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn closing_or_quitting_requires_a_separate_discard_while_drafts_wait(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::view::key_bindings());
            cx.on_action(|_: &crate::view::Quit, cx| crate::view::quit_from_anywhere(cx));
            assert!(!warn_before_quit(cx));
            begin_recovery(cx);
            assert!(warn_before_quit(cx), "the unlock window is still opening");
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            UnlockView::new(
                UnlockMode::Away,
                Arc::new(rustle_storage::MemorySlot::default()),
                Arc::new(rustle_accounts::MemorySecrets::default()),
                PathBuf::new(),
                cx,
            )
        });
        cx.update(|window, cx| {
            guard_recovery(&view, window, cx);
            window.focus(&view.read(cx).first_field(cx), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("unlock-discard").is_none());
        cx.simulate_keystrokes("ctrl-q ctrl-q");
        cx.run_until_parked();
        assert!(cx.debug_bounds("unlock-discard").is_some());
        view.update(cx, |v, cx| {
            v.confirm_quit = false;
            cx.notify();
        });
        assert!(!cx.simulate_close());
        assert!(!cx.simulate_close());
        assert!(view.read_with(cx, |v, _| v.confirm_quit));
        cx.update(|_, cx| finish_recovery(cx));
        assert!(cx.simulate_close(), "the drafts are back in the mail window");
    }

    /// APPFLOWS-1: the second click of a double-click is not the "click again".
    #[gpui::test]
    fn a_second_click_does_not_start_fresh(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mail.db");
        let (view, cx) = cx.add_window_view(|_, cx| {
            UnlockView::new(
                UnlockMode::KeyLost,
                Arc::new(rustle_storage::MemorySlot::default()),
                Arc::new(rustle_accounts::MemorySecrets::default()),
                db,
                cx,
            )
        });
        let started = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = started.clone();
        let _sub = cx.update(|_, cx| cx.subscribe(&view, move |_, _: &UnlockEvent, _| seen.set(true)));
        cx.run_until_parked();
        let at = cx.debug_bounds("unlock-fresh").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.confirm_fresh));
        let position = cx.debug_bounds("unlock-fresh").unwrap().center();
        let (modifiers, button, click_count) = (gpui::Modifiers::none(), gpui::MouseButton::Left, 2);
        cx.simulate_event(gpui::MouseDownEvent { position, modifiers, button, click_count, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { position, modifiers, button, click_count });
        cx.run_until_parked();
        assert!(!started.get(), "started fresh without a real confirm");
    }

    /// Pick 7A (23 Dec 2026): the warning names everything that is lost, and the screen still fits
    /// the window it opens in.
    #[gpui::test]
    fn the_start_fresh_warning_names_all_that_is_lost_and_fits(cx: &mut TestAppContext) {
        for lost in [
            "drafts",
            "unsent mail",
            "your own contacts and groups",
            "tasks",
            "rules",
            "templates",
            "saved searches",
            "snoozes",
            "signatures",
            "send-as addresses",
            "calendar links",
            "colour tags kept on this PC",
        ] {
            assert!(FRESH_WARNING.contains(lost), "{lost}");
        }
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mail.db");
        let (view, cx) = cx.add_window_view(|_, cx| {
            let slot = Arc::new(rustle_storage::MemorySlot::default());
            let secrets = Arc::new(rustle_accounts::MemorySecrets::default());
            UnlockView::new(UnlockMode::Password, slot, secrets, db, cx)
        });
        // The size `main.rs` opens it with.
        cx.simulate_resize(gpui::size(px(560.), px(420.)));
        view.update(cx, |v, cx| {
            v.confirm_fresh = true;
            v.fail("That password is not right. Try again.", cx);
        });
        cx.run_until_parked();
        let screen = cx.update(|window, _| window.viewport_size());
        for button in ["unlock-ok", "unlock-fresh"] {
            let at = cx.debug_bounds(button).unwrap_or_else(|| panic!("{button} not drawn"));
            assert!(at.top() >= px(0.) && at.bottom() <= screen.height, "{button} at {at:?} in {screen:?}");
        }
    }
}
