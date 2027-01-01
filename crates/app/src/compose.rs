//! The compose screen: new message, reply, reply all, forward. Shown in the reading pane.

use gpui::prelude::*;
use std::path::PathBuf;

use gpui::{
    App, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, KeyBinding, Subscription, Task, Window,
    actions, div, px,
};
use rustle_domain::{AccountId, Address, DraftAttachment, DraftContent, DraftId, SavedDraft};
use rustle_engine::Command;
use rustle_storage::Store;
use tracing::{debug, warn};

use crate::compose_logic::{
    ComposeKind, Seed, Typed, changed_part, complete, keep_original, mentions_attachment, swap_signature, to_draft,
    with_signature, worth_suggesting,
};
use crate::input::{Changed, TextInput};
use crate::tab_inside::tab_inside;
use crate::textarea::TextArea;
use crate::theme::{Theme, scaled};
use rustle_protocol::rich::Spans;

mod bars;
mod chips;
mod drafts;
mod editing;
mod later;
mod removal;
mod saved_forward;
mod server_copy;
mod templates;

actions!(
    compose,
    [SendMessage, CloseCompose, DiscardMessage, NextField, PrevField, SuggestDown, SuggestUp, AcceptSuggestion]
);

pub const FORGOT_ATTACHMENT: &str =
    "You mention an attachment, but nothing is attached. Press Send again to send anyway.";

const MISSING_COPIES: &str =
    "Some attachments are unavailable. Remove the unavailable entries and attach any files again.";

const SAVE_FAILED: &str = "Could not save your latest changes. Free some space and try again before closing.";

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
    /// A new or updated draft should be reflected in the list.
    DraftSaved,
    /// "Own window": write it in a window of its own.
    PopOut,
    /// Other work for the engine, like keeping the draft in the server's Drafts folder.
    Engine(Box<Command>),
}

pub struct ComposeView {
    pub kind: ComposeKind,
    senders: Vec<Sender>,
    sender_ix: usize,
    /// Keep a removed alias in the draft until its owner explicitly chooses another sender.
    missing_sender: Option<(AccountId, Option<Address>)>,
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
    files: Vec<(PathBuf, Option<u64>)>,
    file_selection: u64,
    file_tokens: Vec<String>,
    file_placements: Vec<rustle_domain::FilePlacement>,
    saved_attachments: Vec<DraftAttachment>,
    saved_check: saved_forward::Check,
    pub busy: bool,
    sending: Option<DraftContent>,
    /// Shown in a window of its own.
    popped: bool,
    pub error: Option<String>,
    confirm_discard: bool,
    /// "Send later": the time typed in its box, shown while the choices are open.
    later: Option<Entity<TextInput>>,
    /// The time it was set to go out, when it was taken back from the outbox to change it.
    scheduled: Option<i64>,
    /// Marks the draft's copy in the server's Drafts folder, and the account it is kept in.
    server_token: Option<String>,
    server_account: Option<AccountId>,
    /// Send was pressed once while the text speaks of a file that isn't attached.
    warned_attachment: bool,
    /// Where address suggestions come from and drafts go; none in some tests.
    store: Option<Store>,
    /// The saved draft of this message, once there is one.
    draft_id: Option<DraftId>,
    recovered: bool,
    /// A saved draft opened again: its text was typed earlier.
    resumed: bool,
    /// A new message that a mail link or a contact filled in.
    prefilled: bool,
    /// Counts changes, so only the last one in a row saves the draft.
    save_round: u64,
    /// Addresses offered under To or Cc while typing.
    pub suggestions: Vec<Address>,
    suggest_field: Option<Field>,
    pub suggest_ix: usize,
    /// The lookup that runs for the text typed last; `None` once its answer is in.
    lookup: Option<(Field, Task<()>)>,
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
        // A mailto body is message text. Only replies and forwards start with quoted mail.
        let tail = if kind == ComposeKind::New { String::new() } else { std::mem::take(&mut seed.body) };
        let signature = senders.get(sender_ix).map_or("", |s| s.signature.as_str());
        let filled = [&seed.to, &seed.cc, &seed.bcc, &seed.subject, &seed.body].iter().any(|s| !s.is_empty());
        seed.body.push_str(&with_signature(&tail, signature));
        let mut view = Self::build(kind, seed, tail, senders, sender_ix, cx);
        view.prefilled = kind == ComposeKind::New && filled;
        view
    }

    /// The mail a forward takes attachments or pictures from, for the virus check.
    pub fn forwards_from(&self) -> Option<rustle_domain::MessageId> {
        let pictures = || {
            let kept = |id: &_| self.store.as_ref().is_some_and(|s| s.has_forward_source(*id).unwrap_or(false));
            self.seed.quoted.filter(|_| self.kind == ComposeKind::Forward).filter(kept)
        };
        self.seed.attachments_from.or_else(pictures)
    }

    /// The mail this message replies to or forwards, if the send reads it again: kept
    /// while this is open, also when it moves.
    pub fn original(&self) -> Option<rustle_domain::MessageId> {
        self.seed.attachments_from.or(self.seed.quoted)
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
            quoted: c.quoted,
            attachment_names: c.attachment_names.clone(),
        };
        let from = c.from.as_ref().map(|a| a.email.as_str());
        let matched = senders.iter().position(|s| {
            s.account == draft.account && from.is_none_or(|e| s.alias && s.email.eq_ignore_ascii_case(e))
        });
        let sender_ix = matched.or_else(|| senders.iter().position(|s| s.account == draft.account)).unwrap_or(0);
        let mut view = Self::build(ComposeKind::from_name(&c.kind), seed, c.tail.clone(), senders, sender_ix, cx);
        let marks = Spans::from_saved(&c.marks, &c.body);
        view.body.update(cx, |a, cx| a.set_spans(marks, cx));
        view.draft_id = Some(draft.id);
        view.resumed = true;
        view.saved_attachments = c.saved_attachments.clone();
        view.file_selection = c.file_selection;
        view.file_tokens = c.file_tokens.clone();
        view.file_placements = c.file_placements.clone();
        view.scheduled = c.send_at;
        view.server_token = c.server_token.clone();
        view.server_account = c.server_token.as_ref().map(|_| c.server_account.unwrap_or(draft.account));
        let missing_files = view.resume_files(&c.files);
        let mut warnings = Vec::new();
        if view.missing_copies() {
            warnings.push(MISSING_COPIES.into());
        }
        if matched.is_none() {
            view.missing_sender = Some((draft.account, c.from.clone()));
            warnings.push("The original sender is unavailable. Click From to choose a new address.".to_string());
        }
        if !missing_files.is_empty() {
            warnings.push(format!(
                "Unavailable file(s): {}. Restore or remove them before sending.",
                missing_files.join(", ")
            ));
        }
        if !warnings.is_empty() {
            view.error = Some(warnings.join(" "));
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
        let to = cx.new(|cx| TextInput::new("Recipients, separated by commas", 1, cx).named("To").recipients());
        let cc = cx.new(|cx| TextInput::new("", 2, cx).named("Cc").recipients());
        let bcc = cx.new(|cx| TextInput::new("Hidden from the other recipients", 3, cx).named("Bcc").recipients());
        let subject = cx.new(|cx| TextInput::new("Subject", 4, cx));
        let body = cx.new(TextArea::message);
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
            this.save_draft(cx);
            async {}
        }));
        Self {
            kind,
            senders,
            sender_ix,
            missing_sender: None,
            show_bcc: !seed.bcc.is_empty(),
            seed,
            to,
            cc,
            bcc,
            subject,
            body,
            tail,
            files: Vec::new(),
            file_selection: 0,
            file_tokens: Vec::new(),
            file_placements: Vec::new(),
            saved_attachments: Vec::new(),
            saved_check: saved_forward::Check::Waiting,
            busy: false,
            sending: None,
            popped: false,
            error: None,
            confirm_discard: false,
            warned_attachment: false,
            later: None,
            scheduled: None,
            server_token: None,
            server_account: None,
            store: None,
            draft_id: None,
            recovered: false,
            resumed: false,
            prefilled: false,
            save_round: 0,
            suggestions: Vec::new(),
            suggest_field: None,
            suggest_ix: 0,
            lookup: None,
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
            quoted: s.quoted,
            attachment_names: s.attachment_names.clone(),
            saved_attachments: self.saved_attachments.clone(),
            files: self.files.iter().map(|(p, _)| p.clone()).collect(),
            file_selection: self.file_selection,
            file_tokens: self.file_tokens.clone(),
            file_placements: self.file_placements.clone(),
            marks: t.marks.to_saved(),
            links: Vec::new(),
            from: match &self.missing_sender {
                Some((_, address)) => address.clone(),
                None => self.sender().and_then(Sender::alias_address),
            },
            send_at: self.scheduled,
            server_token: self.server_token.clone(),
            server_account: self.server_account,
        }
    }

    /// Start from this address of the account, when it is one of its aliases (a reply to mail sent to it).
    pub fn prefer_sender(mut self, email: Option<&str>) -> Self {
        if let Some(email) = email
            && let Some(account) = self.sender().map(|s| s.account)
            && let Some(ix) =
                self.senders.iter().position(|s| s.account == account && s.alias && s.email.eq_ignore_ascii_case(email))
        {
            self.sender_ix = ix;
        }
        self
    }

    fn field(&self, f: Field) -> &Entity<TextInput> {
        match f {
            Field::To => &self.to,
            Field::Cc => &self.cc,
            Field::Bcc => &self.bcc,
        }
    }

    /// Look up addresses for what is being typed. A big address book takes tens of
    /// milliseconds, so not on the UI thread: that would hold up the next key.
    fn suggest(&mut self, f: Field, cx: &mut Context<Self>) {
        self.lookup = None;
        let Some(store) = self.store.clone() else { return };
        let text = self.field(f).read(cx).text().to_string();
        let term = crate::compose_logic::typed_term(&text).to_string();
        if term.chars().count() < 2 {
            return self.show_suggestions(f, &text, Vec::new(), cx);
        }
        let search = cx.background_spawn(async move { addresses_for(&store, &term) });
        let task = cx.spawn(async move |this, cx| {
            let found = search.await;
            // A newer key drops this task, so the answer is for the text in the field.
            let _ = this.update(cx, |view, cx| {
                view.lookup = None;
                view.show_suggestions(f, &text, found, cx);
            });
        });
        self.lookup = Some((f, task));
    }

    /// A key that acts on the suggestions came before the answer: get it now.
    fn finish_lookup(&mut self, cx: &mut Context<Self>) {
        let Some((f, _)) = self.lookup.take() else { return };
        let Some(store) = &self.store else { return };
        let text = self.field(f).read(cx).text().to_string();
        let found = addresses_for(store, crate::compose_logic::typed_term(&text));
        self.show_suggestions(f, &text, found, cx);
    }

    fn show_suggestions(&mut self, f: Field, text: &str, found: Vec<Address>, cx: &mut Context<Self>) {
        self.suggestions = worth_suggesting(text, found);
        self.suggest_field = (!self.suggestions.is_empty()).then_some(f);
        self.suggest_ix = 0;
        cx.notify();
    }

    fn hide_suggestions(&mut self, cx: &mut Context<Self>) {
        self.lookup = None;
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

    /// For a key: are there suggestions for what is typed in the field with the keyboard?
    fn suggestions_for_key(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.finish_lookup(cx);
        self.active_suggestions(window, cx)
    }

    fn active_suggestions(&self, window: &Window, cx: &App) -> bool {
        self.suggest_field.is_some_and(|field| self.field(field).read(cx).focus_handle(cx).is_focused(window))
    }

    fn suggest_down(&mut self, _: &SuggestDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestions_for_key(window, cx) {
            return cx.propagate();
        }
        self.suggest_ix = (self.suggest_ix + 1) % self.suggestions.len();
        cx.notify();
    }

    fn suggest_up(&mut self, _: &SuggestUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestions_for_key(window, cx) {
            return cx.propagate();
        }
        self.suggest_ix = (self.suggest_ix + self.suggestions.len() - 1) % self.suggestions.len();
        cx.notify();
    }

    fn accept(&mut self, _: &AcceptSuggestion, window: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestions_for_key(window, cx) {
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
                    // Keep the address field focused until the click accepts this suggestion.
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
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
        self.recovered || self.scheduled.is_some() || !self.files.is_empty() || self.typed(cx) != start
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

    #[cfg(test)]
    pub fn set_to_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.to.update(cx, |i, cx| i.set_text(text.to_string(), cx));
    }

    #[cfg(test)]
    pub fn set_body_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.body.update(cx, |a, cx| a.set_text(text.to_string(), 0, cx));
    }

    #[cfg(test)]
    pub fn body_focus_for_test(&self, cx: &App) -> FocusHandle {
        self.body.focus_handle(cx)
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

    /// A failed window open can bring the editor back to the main window.
    pub fn set_popped(&mut self, popped: bool, cx: &mut Context<Self>) {
        self.popped = popped;
        cx.notify();
    }

    #[cfg(test)]
    pub fn is_popped(&self) -> bool {
        self.popped
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        match self.kind {
            ComposeKind::Reply | ComposeKind::ReplyAll => self.body.read(cx).focus_handle(cx),
            _ => self.to.read(cx).focus_handle(cx),
        }
    }

    pub fn sender(&self) -> Option<&Sender> {
        self.senders.get(self.sender_ix).filter(|_| self.missing_sender.is_none())
    }

    pub fn changed_during_send(&self, cx: &App) -> bool {
        self.sending.as_ref().is_some_and(|sent| *sent != self.content(cx))
    }

    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.sending = None;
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

    /// Put the message in the outbox, to go out now or at `at` (Unix milliseconds).
    pub fn send_at(&mut self, at: Option<i64>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // Keep the user's choice across validation errors and the missing attachment warning.
        self.scheduled = at;
        self.later = None;
        self.save_soon(cx);
        if self.missing_sender.is_some() {
            return self.set_error("Choose a new From address before sending.".into(), cx);
        }
        let Some(sender) = self.sender().cloned() else {
            return self.set_error("Add an account first.".into(), cx);
        };
        if self.missing_copies() {
            return self.set_error(MISSING_COPIES.into(), cx);
        }
        // A missing disk selection needs a new pick or an explicit recovery choice.
        // Permit retry when a disconnected volume has become available again.
        if self.files.iter().any(|(path, size)| size.is_none() && !path.is_file()) {
            return self.set_error("Unavailable file(s): restore or remove them before sending.".into(), cx);
        }
        if let Some(reason) = self.saved_forward_blocked(cx) {
            return self.set_error(reason, cx);
        }
        let typed = self.typed(cx);
        match to_draft(&self.seed, &typed) {
            Ok(_) if self.forgot_attachment(&typed, &sender.signature) => {
                self.warned_attachment = true;
                debug!("send held: the text mentions an attachment and none is added");
                self.set_error(FORGOT_ATTACHMENT.into(), cx);
            }
            Ok(mut draft) => {
                keep_original(&mut draft, &self.seed, &typed, &self.tail, self.kind == ComposeKind::Forward);
                draft.files = self.files.iter().map(|(p, _)| p.clone()).collect();
                draft.saved_attachments = self.saved_attachments.clone();
                draft.file_selection = self.file_selection;
                draft.file_placements = self.file_placements.clone();
                draft.send_at = at;
                draft.from = sender.alias_address();
                if at.is_some() {
                    debug!("message sent for later");
                }
                self.busy = true;
                self.error = None;
                self.sending = Some(self.content(cx));
                // Saved as it is sent, so the engine knows which draft the outbox now holds.
                if self.try_save(None, cx) == Some(true) {
                    draft.local_draft = self.draft_id;
                }
                let source = self.sending.clone().map(Box::new);
                cx.emit(ComposeEvent::Send(Box::new(Command::Send { account: sender.account, draft, source })));
                cx.notify();
            }
            Err(e) => self.set_error(e, cx),
        }
    }

    fn missing_copies(&self) -> bool {
        self.seed.attachments_from.is_none() && !self.seed.attachment_names.is_empty()
    }

    /// The text speaks of an attachment, nothing is attached and the user wasn't told yet.
    fn forgot_attachment(&self, typed: &Typed, signature: &str) -> bool {
        // A subject that came with a reply or forward ("Re: invoice attached") is not the user's words.
        let given = self.kind != ComposeKind::New && typed.subject.trim() == self.seed.subject.trim();
        let subject = if given { "" } else { typed.subject.as_str() };
        // Remove only the signature itself, even when a postscript follows directly.
        !self.warned_attachment
            && self.files.is_empty()
            && self.saved_attachments.is_empty()
            && self.seed.attachment_names.is_empty()
            && mentions_attachment(subject, &swap_signature(&typed.body, &self.tail, signature, ""), &self.tail)
    }

    /// Save the draft locally and return `(kept, server_commands)` so closing via Esc
    /// or via the window's X both sync the draft to the server's Drafts folder.
    pub fn save_draft_for_close(&mut self, cx: &mut Context<Self>) -> Option<(bool, Vec<Command>)> {
        if !self.missing_copies() && self.saved_forward_ready() {
            self.server_token.get_or_insert_with(rustle_protocol::smtp::draft_token);
        }
        // Where the copy goes is decided first, so the draft here remembers that account.
        // Even a close with a missing file supersedes an in-flight snapshot.
        let revision = self.server_token.as_ref().map(|_| rustle_protocol::smtp::draft_token());
        let (before, copy) = (self.server_account, self.server_copy(cx, revision.clone()));
        let kept = self.try_save(revision.as_deref(), cx);
        if kept != Some(true) {
            self.server_account = before;
        }
        let kept = kept?;
        self.save_round += 1;
        Some((kept, if kept { copy } else { Vec::new() }))
    }

    /// Esc: close the screen. What was typed is kept as a draft.
    pub fn close(&mut self, _: &CloseCompose, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.suggestions_for_key(window, cx) {
            return self.hide_suggestions(cx);
        }
        let Some((kept, copy)) = self.save_draft_for_close(cx) else { return };
        for cmd in copy {
            cx.emit(ComposeEvent::Engine(Box::new(cmd)));
        }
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
        if let Some(cmd) = self.drop_draft() {
            cx.emit(ComposeEvent::Engine(Box::new(cmd)));
        }
        cx.emit(ComposeEvent::Discard);
    }

    fn next_sender(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.senders.is_empty() {
            return;
        }
        let old = self.senders.get(self.sender_ix).map(|s| s.signature.clone()).unwrap_or_default();
        if self.missing_sender.take().is_some() {
            self.error = None;
        } else {
            self.sender_ix = (self.sender_ix + 1) % self.senders.len();
        }
        self.save_soon(cx);
        let new = self.sender().map(|s| s.signature.clone()).unwrap_or_default();
        self.change_signature(&old, &new, cx);
        cx.notify();
    }

    /// The other account's signature takes the place of this one's.
    fn change_signature(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        let body = self.body.read(cx).text().to_string();
        let swapped = swap_signature(&body, &self.tail, old, new);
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
    }

    fn next_field(&mut self, _: &NextField, window: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions_for_key(window, cx) {
            return self.accept_suggestion(self.suggest_ix, window, cx);
        }
        tab_inside(&self.focus, true, window, cx);
    }

    fn prev_field(&mut self, _: &PrevField, window: &mut Window, cx: &mut Context<Self>) {
        tab_inside(&self.focus, false, window, cx);
    }

    /// The title of its own window: the subject, or what kind of message it is.
    pub fn window_title(&self, cx: &App) -> String {
        let subject = self.subject.read(cx).text().trim().to_string();
        let what = if subject.is_empty() { self.title().to_string() } else { subject };
        format!("{what} - Rustle")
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

fn addresses_for(store: &Store, term: &str) -> Vec<Address> {
    store.suggest_addresses(term).unwrap_or_else(|e| {
        warn!(error = %e, "address suggestions failed");
        Vec::new()
    })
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let from = self
            .sender()
            .map(|s| {
                if s.name.is_empty() || s.name == s.email {
                    s.email.clone()
                } else {
                    format!("{} <{}>", s.name, s.email)
                }
            })
            .unwrap_or_else(|| "Choose a From address".into());
        let many = self.senders.len() > 1 || self.missing_sender.is_some();
        let bcc_shown = self.bcc_shown(cx);
        let suggestions = self.active_suggestions(window, cx);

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
            .children(self.recipient_chips(Field::To, cx))
            .when(suggestions && self.suggest_field == Some(Field::To), |d| d.child(self.render_suggestions(cx)))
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
            .children(self.recipient_chips(Field::Cc, cx))
            .when(suggestions && self.suggest_field == Some(Field::Cc), |d| d.child(self.render_suggestions(cx)))
            .when(bcc_shown, |d| {
                d.child(div().debug_selector(|| "compose-bcc".into()).child(row("Bcc", self.bcc.clone())))
            })
            .children(bcc_shown.then(|| self.recipient_chips(Field::Bcc, cx)).flatten())
            .when(suggestions && self.suggest_field == Some(Field::Bcc), |d| d.child(self.render_suggestions(cx)))
            .child(row("Subject", self.subject.clone()));
        if !self.seed.attachment_names.is_empty() || !self.files.is_empty() || !self.saved_attachments.is_empty() {
            fields = fields.child(row("Attached", self.attachment_chips(cx)));
            if matches!(self.saved_check, saved_forward::Check::Running) {
                fields = fields.child(
                    div()
                        .text_xs()
                        .text_color(Theme::muted())
                        .child("Checking forwarded files. Closing now keeps this draft on this computer only."),
                );
            }
        }

        div()
            .id("compose")
            .role(gpui::Role::Form)
            .aria_label("New message")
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
                    .gap_1()
                    .h(scaled(44.))
                    .pr(px(10.))
                    .border_b_1()
                    .border_color(Theme::border())
                    .text_sm()
                    // The space before Send, which the narrowest window takes for the buttons.
                    .child(div().w(px(16.)).min_w_0().flex_shrink(1.))
                    .child(self.render_header_actions(cx))
                    .child(self.render_title_row()),
            )
            .children(self.render_error())
            .children(self.render_later(cx))
            .child(fields)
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
    }
}

impl Focusable for ComposeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
