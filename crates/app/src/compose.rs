//! The compose screen: new message, reply, reply all, forward. Shown in the reading pane.

use gpui::prelude::*;
use std::path::PathBuf;

use gpui::{
    App, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, FontWeight, KeyBinding,
    PathPromptOptions, SharedString, Subscription, Window, actions, div, px,
};
use rustle_domain::{AccountId, Address, DraftContent, DraftId, SavedDraft};
use rustle_engine::Command;
use rustle_storage::Store;
use tracing::{debug, warn};

use crate::account_form::button;
use crate::compose_logic::{
    ComposeKind, Seed, Typed, complete, later_choices, local_time, mentions_attachment, parse_send_time,
    swap_signature, to_draft, with_signature, worth_suggesting,
};
use crate::input::{Changed, TextInput};
use crate::rich::{Mark, Spans};
use crate::textarea::TextArea;
use crate::theme::{Theme, scaled};

mod templates;

actions!(
    compose,
    [SendMessage, CloseCompose, DiscardMessage, NextField, PrevField, SuggestDown, SuggestUp, AcceptSuggestion]
);

pub const FORGOT_ATTACHMENT: &str =
    "You mention an attachment, but nothing is attached. Press Send again to send anyway.";

/// How long after the last change a draft is saved.
pub const AUTOSAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("Compose");
    vec![
        KeyBinding::new("ctrl-enter", SendMessage, ctx),
        KeyBinding::new("escape", CloseCompose, ctx),
        KeyBinding::new("tab", NextField, ctx),
        KeyBinding::new("shift-tab", PrevField, ctx),
        KeyBinding::new("down", SuggestDown, ctx),
        KeyBinding::new("up", SuggestUp, ctx),
        KeyBinding::new("enter", AcceptSuggestion, ctx),
    ]
}

/// An account that can send: id, name and address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub account: AccountId,
    pub name: String,
    pub email: String,
    /// Text put under new messages from this account; empty for none.
    pub signature: String,
    /// One of the account's other addresses rather than its own.
    pub alias: bool,
}

impl Sender {
    /// The address the mail goes out as, when that is not the account's own.
    pub fn alias_address(&self) -> Option<Address> {
        self.alias
            .then(|| Address { name: Some(self.name.clone()).filter(|n| !n.is_empty()), email: self.email.clone() })
    }
}

pub enum ComposeEvent {
    Send(Box<Command>),
    /// Closed without sending. `kept` says a draft of it is saved.
    Close {
        kept: bool,
    },
    /// Thrown away, draft and all.
    Discard,
    /// A draft was saved for the first time.
    DraftSaved,
}

pub struct ComposeView {
    pub kind: ComposeKind,
    senders: Vec<Sender>,
    sender_ix: usize,
    seed: Seed,
    to: Entity<TextInput>,
    cc: Entity<TextInput>,
    bcc: Entity<TextInput>,
    /// The Bcc line is hidden until asked for, or until it holds something.
    show_bcc: bool,
    subject: Entity<TextInput>,
    body: Entity<TextArea>,
    /// The quoted or forwarded mail the body started with, without signature.
    tail: String,
    /// Files from disk to attach, with their size in bytes.
    files: Vec<(PathBuf, u64)>,
    pub busy: bool,
    pub error: Option<String>,
    confirm_discard: bool,
    /// "Send later": the time typed in its box, shown while the choices are open.
    later: Option<Entity<TextInput>>,
    /// The time it was set to go out, when it was taken back from the outbox to change it.
    scheduled: Option<i64>,
    /// Send was pressed once while the text speaks of a file that isn't attached.
    warned_attachment: bool,
    /// Where address suggestions come from and drafts go; none in some tests.
    store: Option<Store>,
    /// The saved draft of this message, once there is one.
    draft_id: Option<DraftId>,
    /// Counts changes, so only the last one in a row saves the draft.
    save_round: u64,
    /// Addresses offered under To or Cc while typing.
    pub suggestions: Vec<Address>,
    suggest_field: Option<Field>,
    pub suggest_ix: usize,
    /// The reply template list, while it is open.
    templates: Option<templates::Menu>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    To,
    Cc,
    Bcc,
}

impl EventEmitter<ComposeEvent> for ComposeView {}

impl ComposeView {
    pub fn new(
        kind: ComposeKind,
        mut seed: Seed,
        senders: Vec<Sender>,
        sender: AccountId,
        cx: &mut Context<Self>,
    ) -> Self {
        let sender_ix = senders.iter().position(|s| s.account == sender).unwrap_or(0);
        let tail = seed.body.clone();
        seed.body = with_signature(&tail, senders.get(sender_ix).map_or("", |s| s.signature.as_str()));
        Self::build(kind, seed, tail, senders, sender_ix, cx)
    }

    /// Open a saved draft again, as it was left.
    pub fn resume(draft: &SavedDraft, senders: Vec<Sender>, cx: &mut Context<Self>) -> Self {
        let c = &draft.content;
        let seed = Seed {
            to: c.to.clone(),
            cc: c.cc.clone(),
            bcc: c.bcc.clone(),
            subject: c.subject.clone(),
            body: c.body.clone(),
            in_reply_to: c.in_reply_to.clone(),
            references: c.references.clone(),
            replying_to: c.replying_to,
            attachments_from: c.attachments_from,
            attachment_names: c.attachment_names.clone(),
        };
        let from = c.from.as_ref().map(|a| a.email.as_str());
        let sender_ix = senders
            .iter()
            .position(|s| s.account == draft.account && from.is_none_or(|e| s.alias && s.email.eq_ignore_ascii_case(e)))
            .or_else(|| senders.iter().position(|s| s.account == draft.account))
            .unwrap_or(0);
        let mut view = Self::build(ComposeKind::from_name(&c.kind), seed, c.tail.clone(), senders, sender_ix, cx);
        let marks = Spans::from_saved(&c.marks, &c.body);
        view.body.update(cx, |a, cx| a.set_spans(marks, cx));
        view.draft_id = Some(draft.id);
        view.scheduled = c.send_at;
        for path in &c.files {
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() => view.files.push((path.clone(), meta.len())),
                _ => warn!("a file attached to the draft is gone"),
            }
        }
        view
    }

    fn build(
        kind: ComposeKind,
        seed: Seed,
        tail: String,
        senders: Vec<Sender>,
        sender_ix: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let to = cx.new(|cx| TextInput::new("Recipients, separated by commas", 1, cx));
        let cc = cx.new(|cx| TextInput::new("", 2, cx));
        let bcc = cx.new(|cx| TextInput::new("Hidden from the other recipients", 3, cx));
        let subject = cx.new(|cx| TextInput::new("Subject", 4, cx));
        let body = cx.new(|cx| TextArea::new("Write your message", 5, cx));
        to.update(cx, |i, cx| i.set_text(seed.to.clone(), cx));
        cc.update(cx, |i, cx| i.set_text(seed.cc.clone(), cx));
        bcc.update(cx, |i, cx| i.set_text(seed.bcc.clone(), cx));
        subject.update(cx, |i, cx| i.set_text(seed.subject.clone(), cx));
        body.update(cx, |a, cx| a.set_text(seed.body.clone(), 0, cx));
        let mut subs = Vec::new();
        subs.push(cx.subscribe(&to, |this: &mut Self, _, _: &Changed, cx| {
            this.touched(cx);
            this.suggest(Field::To, cx);
        }));
        subs.push(cx.subscribe(&cc, |this: &mut Self, _, _: &Changed, cx| {
            this.touched(cx);
            this.suggest(Field::Cc, cx);
        }));
        subs.push(cx.subscribe(&bcc, |this: &mut Self, _, _: &Changed, cx| {
            this.touched(cx);
            this.suggest(Field::Bcc, cx);
        }));
        subs.push(cx.subscribe(&subject, |this: &mut Self, _, _: &Changed, cx| this.touched(cx)));
        subs.push(cx.subscribe(&body, |this: &mut Self, _, _: &Changed, cx| this.touched(cx)));
        // Quitting in the middle of a message keeps it as a draft.
        subs.push(cx.on_app_quit(|this: &mut Self, cx| {
            if !this.busy {
                this.save_draft(cx);
            }
            async {}
        }));
        Self {
            kind,
            senders,
            sender_ix,
            show_bcc: !seed.bcc.is_empty(),
            seed,
            to,
            cc,
            bcc,
            subject,
            body,
            tail,
            files: Vec::new(),
            busy: false,
            error: None,
            confirm_discard: false,
            warned_attachment: false,
            later: None,
            scheduled: None,
            store: None,
            draft_id: None,
            save_round: 0,
            suggestions: Vec::new(),
            suggest_field: None,
            suggest_ix: 0,
            templates: None,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Offer addresses from contacts and past mail while typing, and keep drafts.
    pub fn with_store(mut self, store: Store) -> Self {
        self.store = Some(store);
        self
    }

    #[cfg(test)]
    pub fn draft_id(&self) -> Option<DraftId> {
        self.draft_id
    }

    /// The whole screen as a draft.
    fn content(&self, cx: &App) -> DraftContent {
        let t = self.typed(cx);
        let s = &self.seed;
        DraftContent {
            kind: self.kind.as_str().into(),
            to: t.to,
            cc: t.cc,
            bcc: t.bcc,
            subject: t.subject,
            body: t.body,
            tail: self.tail.clone(),
            in_reply_to: s.in_reply_to.clone(),
            references: s.references.clone(),
            replying_to: s.replying_to,
            attachments_from: s.attachments_from,
            attachment_names: s.attachment_names.clone(),
            files: self.files.iter().map(|(p, _)| p.clone()).collect(),
            marks: t.marks.to_saved(),
            from: self.sender().and_then(Sender::alias_address),
            send_at: self.scheduled,
        }
    }

    /// Start from this address of the account, when it is one of its aliases (a reply to mail sent to it).
    pub fn prefer_sender(mut self, email: Option<&str>) -> Self {
        let found = email.and_then(|e| self.senders.iter().position(|s| s.alias && s.email.eq_ignore_ascii_case(e)));
        if let Some(ix) = found
            && self.senders.get(ix).map(|s| s.account) == self.sender().map(|s| s.account)
        {
            self.sender_ix = ix;
        }
        self
    }

    /// Save the draft now, if there is something worth keeping. True if a draft exists afterwards.
    pub fn save_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(store), Some(sender)) = (self.store.clone(), self.sender().cloned()) else { return false };
        if self.draft_id.is_none() && !self.is_edited(cx) {
            return false;
        }
        match store.save_draft(self.draft_id, sender.account, &self.content(cx)) {
            Ok(id) => {
                if self.draft_id.replace(id).is_none() {
                    cx.emit(ComposeEvent::DraftSaved);
                }
                true
            }
            Err(e) => {
                warn!(error = %e, "could not save the draft");
                self.draft_id.is_some()
            }
        }
    }

    /// Save the draft a moment after the last change.
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        self.save_round += 1;
        let round = self.save_round;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DELAY).await;
            let _ = this.update(cx, |t, cx| {
                if t.save_round == round && !t.busy {
                    t.save_draft(cx);
                }
            });
        })
        .detach();
    }

    /// Delete the saved draft: the message was sent or thrown away.
    pub fn drop_draft(&mut self) {
        // No late autosave may bring it back.
        self.save_round += 1;
        if let (Some(store), Some(id)) = (&self.store, self.draft_id.take())
            && let Err(e) = store.delete_draft(id)
        {
            warn!(error = %e, "could not delete the draft");
        }
    }

    fn field(&self, f: Field) -> &Entity<TextInput> {
        match f {
            Field::To => &self.to,
            Field::Cc => &self.cc,
            Field::Bcc => &self.bcc,
        }
    }

    fn suggest(&mut self, f: Field, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        let text = self.field(f).read(cx).text().to_string();
        let term = crate::compose_logic::typed_term(&text).to_string();
        let found = if term.chars().count() >= 2 {
            store.suggest_addresses(&term).unwrap_or_else(|e| {
                warn!(error = %e, "address suggestions failed");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        self.suggestions = worth_suggesting(&text, found);
        self.suggest_field = (!self.suggestions.is_empty()).then_some(f);
        self.suggest_ix = 0;
        cx.notify();
    }

    fn hide_suggestions(&mut self, cx: &mut Context<Self>) {
        self.suggestions.clear();
        self.suggest_field = None;
        cx.notify();
    }

    /// Put the chosen address in the field.
    pub fn accept_suggestion(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(f), Some(a)) = (self.suggest_field, self.suggestions.get(ix).cloned()) else { return };
        debug!("address suggestion taken");
        let field = self.field(f).clone();
        let text = field.read(cx).text().to_string();
        field.update(cx, |i, cx| i.set_text(complete(&text, &a), cx));
        // A click on the list moves focus away: back to the field to keep typing.
        window.focus(&field.read(cx).focus_handle(cx), cx);
        self.hide_suggestions(cx);
    }

    fn suggest_down(&mut self, _: &SuggestDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            return cx.propagate();
        }
        self.suggest_ix = (self.suggest_ix + 1) % self.suggestions.len();
        cx.notify();
    }

    fn suggest_up(&mut self, _: &SuggestUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            return cx.propagate();
        }
        self.suggest_ix = (self.suggest_ix + self.suggestions.len() - 1) % self.suggestions.len();
        cx.notify();
    }

    fn accept(&mut self, _: &AcceptSuggestion, window: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            // Enter in the "Send later" box schedules.
            if self.later.as_ref().is_some_and(|l| l.read(cx).focus_handle(cx).is_focused(window)) {
                return self.schedule_typed(cx);
            }
            return cx.propagate();
        }
        self.accept_suggestion(self.suggest_ix, window, cx);
    }

    fn render_suggestions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .debug_selector(|| "suggestions".into())
            .ml(px(68.))
            .flex()
            .flex_col()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::sidebar())
            .text_sm();
        for (ix, a) in self.suggestions.iter().enumerate() {
            let chosen = ix == self.suggest_ix;
            list = list.child(
                div()
                    .id(("suggestion", ix))
                    .debug_selector(move || format!("suggestion-{ix}"))
                    .flex()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(Theme::selected()))
                    .hover(|s| s.bg(Theme::hover()))
                    .child(div().text_color(Theme::bright()).child(a.name.clone().unwrap_or_default()))
                    .child(div().text_color(Theme::muted()).child(a.email.clone()))
                    .on_click(cx.listener(move |t, _, window, cx| t.accept_suggestion(ix, window, cx))),
            );
        }
        list
    }

    fn touched(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard = false;
        // After a change the check runs again at the next Send.
        self.warned_attachment = false;
        if self.error.as_deref() == Some(FORGOT_ATTACHMENT) {
            self.error = None;
        }
        self.save_soon(cx);
        cx.notify();
    }

    /// True once the user changed anything from how the screen started.
    pub fn is_edited(&self, cx: &App) -> bool {
        let s = &self.seed;
        let start = Typed {
            to: s.to.clone(),
            cc: s.cc.clone(),
            bcc: s.bcc.clone(),
            subject: s.subject.clone(),
            body: s.body.clone(),
            marks: Spans::default(),
        };
        !self.files.is_empty() || self.typed(cx) != start
    }

    /// Everything the user filled in.
    pub fn typed(&self, cx: &App) -> Typed {
        Typed {
            to: self.to.read(cx).text().to_string(),
            cc: self.cc.read(cx).text().to_string(),
            bcc: self.bcc.read(cx).text().to_string(),
            subject: self.subject.read(cx).text().to_string(),
            body: self.body.read(cx).text().to_string(),
            marks: self.body.read(cx).spans().clone(),
        }
    }

    /// The B, I and U buttons: mark the selected text, or what is typed next.
    pub fn format(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        self.body.update(cx, |a, cx| a.toggle_mark(mark, cx));
        // The click took the cursor out of the text: put it back to keep typing.
        window.focus(&self.body.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// The List button: bullets in front of the selected lines, or off again.
    pub fn format_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.body.update(cx, |a, cx| a.toggle_list(cx));
        window.focus(&self.body.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn render_format_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.body.read(cx).marks_now();
        let key = |label: &'static str, name: &'static str, on: bool| {
            div()
                .id(name)
                .debug_selector(move || name.to_string())
                .h(scaled(24.))
                .min_w(scaled(26.))
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .border_1()
                .border_color(if on { Theme::accent() } else { Theme::border() })
                .when(on, |d| d.bg(Theme::accent_soft()).text_color(Theme::bright()))
                .text_xs()
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()))
                .child(label)
        };
        div()
            .debug_selector(|| "format-bar".into())
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px(px(20.))
            .py(px(6.))
            .border_b_1()
            .border_color(Theme::border())
            .child(
                key("B", "format-bold", now.bold)
                    .font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Bold, w, cx))),
            )
            .child(
                key("I", "format-italic", now.italic)
                    .italic()
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Italic, w, cx))),
            )
            .child(
                key("U", "format-underline", now.underline)
                    .underline()
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Underline, w, cx))),
            )
            .child(key("• List", "format-list", false).on_click(cx.listener(|t, _, w, cx| t.format_list(w, cx))))
            .child(
                div()
                    .ml_2()
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("Ctrl+B  Ctrl+I  Ctrl+U"),
            )
    }

    /// Show the Bcc line and put the cursor in it.
    pub fn open_bcc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_bcc = true;
        window.focus(&self.bcc.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn bcc_shown(&self, cx: &App) -> bool {
        self.show_bcc || !self.bcc.read(cx).text().is_empty()
    }

    /// Attach files. Folders, missing files and files already attached are skipped.
    pub fn add_files(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    if !self.files.iter().any(|(p, _)| *p == path) {
                        self.files.push((path, meta.len()));
                    }
                }
                Ok(_) => debug!("skipped a folder dropped on compose"),
                Err(e) => warn!(error = %e, "could not attach a file"),
            }
        }
        debug!(files = self.files.len(), "attachments changed");
        self.touched(cx);
    }

    pub fn remove_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.files.len() {
            self.files.remove(ix);
            self.touched(cx);
        }
    }

    #[cfg(test)]
    pub fn files(&self) -> Vec<PathBuf> {
        self.files.iter().map(|(p, _)| p.clone()).collect()
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| match picked.await {
            Ok(Ok(Some(paths))) => {
                let _ = this.update(cx, |t, cx| t.add_files(paths, cx));
            }
            Ok(Err(e)) => {
                let _ = this.update(cx, |t, cx| t.set_error(format!("Could not open the file picker: {e}"), cx));
            }
            _ => {}
        })
        .detach();
    }

    #[cfg(test)]
    pub fn set_body_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.body.update(cx, |a, cx| a.set_text(text.to_string(), 0, cx));
    }

    #[cfg(test)]
    pub fn to_text(&self, cx: &App) -> String {
        self.to.read(cx).text().to_string()
    }

    /// Where the cursor goes first: the body for replies, To otherwise.
    #[cfg(test)]
    pub fn body_line_px(&self, cx: &App) -> f32 {
        self.body.read(cx).line_px()
    }

    /// Room between the lines of the message text (from Settings).
    pub fn set_line_px(&mut self, line_px: f32, cx: &mut Context<Self>) {
        self.body.update(cx, |b, cx| b.set_line_px(line_px, cx));
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        match self.kind {
            ComposeKind::Reply | ComposeKind::ReplyAll => self.body.read(cx).focus_handle(cx),
            _ => self.to.read(cx).focus_handle(cx),
        }
    }

    pub fn sender(&self) -> Option<&Sender> {
        self.senders.get(self.sender_ix)
    }

    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(error);
        cx.notify();
    }

    #[cfg(test)]
    pub fn fields(&self, cx: &App) -> (String, String, String, String) {
        (
            self.to.read(cx).text().to_string(),
            self.cc.read(cx).text().to_string(),
            self.subject.read(cx).text().to_string(),
            self.body.read(cx).text().to_string(),
        )
    }

    /// Send: now, or at the time it was already set for when that is still ahead.
    pub fn send(&mut self, _: &SendMessage, _: &mut Window, cx: &mut Context<Self>) {
        let now = chrono::Utc::now().timestamp_millis();
        self.send_at(self.scheduled.filter(|at| *at > now), cx);
    }

    /// Forget the time it was set for: Send sends it now again.
    pub fn forget_schedule(&mut self) {
        self.scheduled = None;
    }

    /// "Send now" on a message that was set to go out later.
    pub fn send_now(&mut self, cx: &mut Context<Self>) {
        self.scheduled = None;
        self.send_at(None, cx);
    }

    /// The "Send later" button: show the choices, or hide them again.
    pub fn toggle_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.later.take().is_none() {
            let input = cx.new(|cx| TextInput::new("2026-12-24 08:30, or 14:00", 7, cx));
            let focus = input.read(cx).focus_handle(cx);
            self.later = Some(input);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// "Schedule": send at the time typed in the box.
    pub fn schedule_typed(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.later else { return };
        let text = input.read(cx).text().to_string();
        match parse_send_time(&text, &chrono::Local::now()) {
            Ok(at) => self.send_at(Some(at.timestamp_millis()), cx),
            Err(e) => self.set_error(e, cx),
        }
    }

    /// Put the message in the outbox, to go out now or at `at` (Unix milliseconds).
    pub fn send_at(&mut self, at: Option<i64>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(sender) = self.sender().cloned() else {
            return self.set_error("Add an account first.".into(), cx);
        };
        let typed = self.typed(cx);
        match to_draft(&self.seed, &typed) {
            Ok(_) if self.forgot_attachment(&typed) => {
                self.warned_attachment = true;
                debug!("send held: the text mentions an attachment and none is added");
                self.set_error(FORGOT_ATTACHMENT.into(), cx);
            }
            Ok(mut draft) => {
                draft.files = self.files.iter().map(|(p, _)| p.clone()).collect();
                draft.send_at = at;
                draft.from = sender.alias_address();
                if at.is_some() {
                    debug!("message sent for later");
                }
                self.busy = true;
                self.error = None;
                let source = Some(Box::new(self.content(cx)));
                cx.emit(ComposeEvent::Send(Box::new(Command::Send { account: sender.account, draft, source })));
                cx.notify();
            }
            Err(e) => self.set_error(e, cx),
        }
    }

    /// The text speaks of an attachment, nothing is attached and the user wasn't told yet.
    fn forgot_attachment(&self, typed: &Typed) -> bool {
        // A subject that came with a reply or forward ("Re: invoice attached") is not the user's words.
        let given = self.kind != ComposeKind::New && typed.subject.trim() == self.seed.subject.trim();
        let subject = if given { "" } else { typed.subject.as_str() };
        !self.warned_attachment
            && self.files.is_empty()
            && self.seed.attachment_names.is_empty()
            && mentions_attachment(subject, &typed.body, &self.tail)
    }

    /// Esc: close the screen. What was typed is kept as a draft.
    pub fn close(&mut self, _: &CloseCompose, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if !self.suggestions.is_empty() {
            return self.hide_suggestions(cx);
        }
        let kept = self.save_draft(cx);
        self.save_round += 1;
        cx.emit(ComposeEvent::Close { kept });
    }

    /// The Discard button: throw the message away, also its saved draft. Asks first if there is text to lose.
    pub fn discard(&mut self, _: &DiscardMessage, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if (self.is_edited(cx) || self.draft_id.is_some()) && !self.confirm_discard {
            self.confirm_discard = true;
            cx.notify();
            return;
        }
        self.drop_draft();
        cx.emit(ComposeEvent::Discard);
    }

    fn next_sender(&mut self, cx: &mut Context<Self>) {
        if self.senders.is_empty() {
            return;
        }
        let old = self.sender().map(|s| s.signature.clone()).unwrap_or_default();
        self.sender_ix = (self.sender_ix + 1) % self.senders.len();
        self.save_soon(cx);
        let new = self.sender().map(|s| s.signature.clone()).unwrap_or_default();
        // The other account's signature takes the place of this one's.
        let body = self.body.read(cx).text().to_string();
        let swapped = swap_signature(&body, &self.tail, &old, &new);
        if swapped != body {
            let untouched = body == self.seed.body;
            let cursor = self.body.read(cx).cursor_offset();
            // Only the part that differs is replaced, so bold and italic text stays as it is.
            let (range, put) = changed_part(&body, &swapped);
            self.body.update(cx, |a, cx| a.replace_part(range, put, cursor, cx));
            if untouched {
                self.seed.body = swapped;
            }
        }
        cx.notify();
    }

    fn next_field(&mut self, _: &NextField, window: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestions.is_empty() {
            return self.accept_suggestion(self.suggest_ix, window, cx);
        }
        window.focus_next(cx);
    }

    fn prev_field(&mut self, _: &PrevField, window: &mut Window, cx: &mut Context<Self>) {
        window.focus_prev(cx);
    }

    fn title(&self) -> &'static str {
        match self.kind {
            ComposeKind::New => "New message",
            ComposeKind::Reply => "Reply",
            ComposeKind::ReplyAll => "Reply all",
            ComposeKind::Forward => "Forward",
        }
    }
}

/// The part of `old` that differs from `new`, and what stands there in `new`.
fn changed_part<'a>(old: &str, new: &'a str) -> (std::ops::Range<usize>, &'a str) {
    let mut front = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(front) && new.is_char_boundary(front)) {
        front -= 1;
    }
    let most = old.len().min(new.len()) - front;
    let mut back = old.bytes().rev().zip(new.bytes().rev()).take_while(|(a, b)| a == b).count().min(most);
    while !(old.is_char_boundary(old.len() - back) && new.is_char_boundary(new.len() - back)) {
        back -= 1;
    }
    (front..old.len() - back, &new[front..new.len() - back])
}

fn row(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(div().w(scaled(56.)).flex_none().text_xs().text_color(Theme::muted()).child(label))
        .child(div().flex_1().min_w_0().child(field))
}

impl Render for ComposeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let from = self
            .sender()
            .map(|s| {
                if s.name.is_empty() || s.name == s.email {
                    s.email.clone()
                } else {
                    format!("{} <{}>", s.name, s.email)
                }
            })
            .unwrap_or_else(|| "(no account)".into());
        let many = self.senders.len() > 1;
        let bcc_shown = self.bcc_shown(cx);

        let mut fields = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .px(px(20.))
            .py(px(14.))
            .border_b_1()
            .border_color(Theme::border())
            .child(row(
                "From",
                div()
                    .id("compose-from")
                    .debug_selector(|| "compose-from".into())
                    .text_sm()
                    .text_color(Theme::text())
                    .when(many, |d| d.cursor_pointer().hover(|s| s.text_color(Theme::bright())))
                    .on_click(cx.listener(|t, _, _, cx| t.next_sender(cx)))
                    .child(if many { format!("{from}  ▾") } else { from }),
            ))
            .child(row("To", self.to.clone()))
            .when(self.suggest_field == Some(Field::To), |d| d.child(self.render_suggestions(cx)))
            .child(row(
                "Cc",
                div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(self.cc.clone())).when(
                    !bcc_shown,
                    |d| {
                        d.child(
                            div()
                                .id("compose-show-bcc")
                                .debug_selector(|| "compose-show-bcc".into())
                                .flex_none()
                                .text_xs()
                                .text_color(Theme::muted())
                                .cursor_pointer()
                                .hover(|s| s.text_color(Theme::bright()))
                                .on_click(cx.listener(|t, _, window, cx| t.open_bcc(window, cx)))
                                .child("Bcc"),
                        )
                    },
                ),
            ))
            .when(self.suggest_field == Some(Field::Cc), |d| d.child(self.render_suggestions(cx)))
            .when(bcc_shown, |d| {
                d.child(div().debug_selector(|| "compose-bcc".into()).child(row("Bcc", self.bcc.clone())))
            })
            .when(self.suggest_field == Some(Field::Bcc), |d| d.child(self.render_suggestions(cx)))
            .child(row("Subject", self.subject.clone()));
        if !self.seed.attachment_names.is_empty() || !self.files.is_empty() {
            let chip = || {
                div()
                    .h(scaled(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(3.))
                    .border_1()
                    .border_color(Theme::border())
                    .bg(Theme::sidebar())
                    .text_xs()
            };
            let mut chips = div().flex().flex_wrap().gap_2();
            for name in &self.seed.attachment_names {
                chips = chips.child(chip().child(name.clone()));
            }
            for (ix, (path, size)) in self.files.iter().enumerate() {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                chips = chips.child(
                    chip()
                        .debug_selector(move || format!("compose-file-{ix}"))
                        .child(name)
                        .child(div().text_color(Theme::muted()).child(crate::view::human_size(*size as usize)))
                        .child(
                            div()
                                .id(("remove-file", ix))
                                .debug_selector(move || format!("compose-remove-file-{ix}"))
                                .cursor_pointer()
                                .text_color(Theme::muted())
                                .hover(|s| s.text_color(Theme::error()))
                                .on_click(cx.listener(move |t, _, _, cx| t.remove_file(ix, cx)))
                                .child("×"),
                        ),
                );
            }
            fields = fields.child(row("Attached", chips));
        }

        let mut footer = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(scaled(52.))
            .px(px(20.))
            .border_t_1()
            .border_color(Theme::border())
            .child(
                button("compose-send", if self.busy { "Sending…" } else { "Send" }, true)
                    .when(self.busy, |d| d.opacity(0.6))
                    .on_click(cx.listener(|t, _, w, cx| t.send(&SendMessage, w, cx))),
            )
            .child(div().font_family(Theme::mono_family()).text_xs().text_color(Theme::muted()).child("Ctrl+Enter"))
            .child(
                button("compose-later", "Send later", false)
                    .debug_selector(|| "compose-later".into())
                    .when(self.later.is_some(), |d| d.bg(Theme::selected()))
                    .on_click(cx.listener(|t, _, w, cx| t.toggle_later(w, cx))),
            )
            .child(
                button("compose-attach", "Attach file", false)
                    .debug_selector(|| "compose-attach".into())
                    .on_click(cx.listener(|t, _, _, cx| t.pick_files(cx))),
            )
            .when(self.store.is_some(), |d| {
                d.child(
                    button("compose-templates", if self.templates_open() { "Templates ▴" } else { "Templates" }, false)
                        .on_click(cx.listener(|t, _, _, cx| t.toggle_templates(cx))),
                )
            })
            .child(div().flex_1());
        if let Some(err) = &self.error {
            footer = footer.child(
                div()
                    .debug_selector(|| "compose-error".into())
                    .text_xs()
                    .text_color(Theme::error())
                    .truncate()
                    .child(err.clone()),
            );
        }
        if self.draft_id.is_some() && self.error.is_none() {
            footer = footer.child(
                div()
                    .debug_selector(|| "compose-draft-saved".into())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("Draft saved"),
            );
        }
        footer = footer
            .child(
                button("compose-close", "Close", false)
                    .debug_selector(|| "compose-close".into())
                    .on_click(cx.listener(|t, _, w, cx| t.close(&CloseCompose, w, cx))),
            )
            .child(div().font_family(Theme::mono_family()).text_xs().text_color(Theme::muted()).child("Esc"))
            .child(
                button("compose-discard", if self.confirm_discard { "Discard? Press again" } else { "Discard" }, false)
                    .debug_selector(|| "compose-discard".into())
                    .when(self.confirm_discard, |d| d.text_color(Theme::error()))
                    .on_click(cx.listener(|t, _, w, cx| t.discard(&DiscardMessage, w, cx))),
            );

        div()
            .id("compose")
            .key_context("Compose")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::discard))
            .on_action(cx.listener(Self::next_field))
            .on_action(cx.listener(Self::prev_field))
            .on_action(cx.listener(Self::suggest_down))
            .on_action(cx.listener(Self::suggest_up))
            .on_action(cx.listener(Self::accept))
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(Theme::accent_soft()))
            .on_drop(cx.listener(|t, paths: &ExternalPaths, _, cx| t.add_files(paths.paths().to_vec(), cx)))
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(scaled(36.))
                    .px(px(20.))
                    .border_b_1()
                    .border_color(Theme::border())
                    .text_sm()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Theme::bright())
                            .child(SharedString::from(self.title())),
                    ),
            )
            .child(fields)
            .children(self.render_later(cx))
            .child(self.render_format_bar(cx))
            .child(
                div()
                    .id("compose-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(20.))
                    .py(px(14.))
                    .child(self.body.clone()),
            )
            .children(self.render_templates(cx))
            .child(footer)
    }
}

const LATER_IDS: [&str; 3] = ["compose-later-0", "compose-later-1", "compose-later-2"];

impl ComposeView {
    /// The "Send later" row: quick choices and a box for a time of your own.
    fn render_later(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let row = || {
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px(px(20.))
                .py(px(8.))
                .border_b_1()
                .border_color(Theme::border())
        };
        let Some(input) = self.later.clone() else {
            // Taken back from the outbox: Send keeps the time it was set for.
            let at = self.scheduled.filter(|at| *at > chrono::Utc::now().timestamp_millis())?;
            return Some(
                row()
                    .debug_selector(|| "compose-scheduled".into())
                    .child(
                        div()
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(SharedString::from(format!("Set to go out {}", local_time(at)))),
                    )
                    .child(
                        button("compose-send-now", "Send now", false)
                            .debug_selector(|| "compose-send-now".into())
                            .on_click(cx.listener(|t, _, _, cx| t.send_now(cx))),
                    ),
            );
        };
        let mut row = row()
            .debug_selector(|| "compose-later-row".into())
            .child(div().text_xs().text_color(Theme::muted()).child("Send at"));
        for (id, (label, at)) in LATER_IDS.into_iter().zip(later_choices(&chrono::Local::now())) {
            let ms = at.timestamp_millis();
            row = row.child(
                button(id, label, false)
                    .debug_selector(move || id.into())
                    .on_click(cx.listener(move |t, _, _, cx| t.send_at(Some(ms), cx))),
            );
        }
        Some(
            row.child(div().w(scaled(200.)).child(input)).child(
                button("compose-later-go", "Schedule", true)
                    .debug_selector(|| "compose-later-go".into())
                    .on_click(cx.listener(|t, _, _, cx| t.schedule_typed(cx))),
            ),
        )
    }
}

impl Focusable for ComposeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::changed_part;

    #[test]
    fn only_the_part_that_differs_is_replaced() {
        let old = "Hi\n\n-- \nJeroen\n\n> quote";
        let new = "Hi\n\n-- \nWork name\n\n> quote";
        let (range, put) = changed_part(old, new);
        assert_eq!((&old[range.clone()], put), ("Jeroen", "Work name"));
        // Nothing in common, one empty, and letters of more than one byte.
        assert_eq!(changed_part("abc", "xyz"), (0..3, "xyz"));
        assert_eq!(changed_part("", "new"), (0..0, "new"));
        assert_eq!(changed_part("aa", "aaa"), (2..2, "a"));
        let (range, put) = changed_part("één", "eén");
        assert_eq!((&"één"[range], put), ("é", "e"));
    }
}
