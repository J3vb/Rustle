//! Writing mail from the main window: new, reply, forward, and the drafts list.

use super::*;
use crate::click::once;
use crate::open_request::OpenRequest;

impl MailView {
    /// Open the compose screen for a new message, or a reply/forward of the selected one.
    pub fn start_compose(&mut self, kind: ComposeKind, cx: &mut Context<Self>) {
        self.start_compose_to(kind, None, cx);
    }

    /// Read the saved drafts again after one was added, changed or removed.
    pub(super) fn refresh_drafts(&mut self, cx: &mut Context<Self>) {
        self.drafts = self.state.store().list_drafts().unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not read the drafts");
            Vec::new()
        });
        self.local_only_drafts = self.state.store().local_only_drafts().unwrap_or_default();
        if self.drafts.is_empty() {
            self.show_drafts = false;
        }
        self.confirm_draft_delete = None;
        if let Some(main) = self.main.clone() {
            cx.defer(move |cx| {
                let _ = main.update(cx, |main, cx| main.refresh_drafts(cx));
            });
        }
        cx.notify();
    }

    /// The Drafts button: show or hide the list of drafts.
    pub(super) fn toggle_drafts(&mut self, cx: &mut Context<Self>) {
        self.refresh_drafts(cx);
        self.close_pickers();
        self.show_drafts = !self.show_drafts && !self.drafts.is_empty();
        self.show_outbox = false;
        self.show_snoozed = false;
        self.show_screen(Screen::Mail, cx);
    }

    /// Go on writing a saved draft.
    pub(super) fn resume_draft(&mut self, id: DraftId, cx: &mut Context<Self>) {
        if self.compose.is_some() || self.raise_popped(id, cx) {
            return;
        }
        let draft = match self.state.store().resume_draft(id, rustle_protocol::mime::all_attachments) {
            Ok(Some(draft)) => draft,
            Ok(None) => {
                self.refresh_drafts(cx);
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not open draft");
                self.state.status = Status::Error("Could not open this draft. Please try again.".into());
                cx.notify();
                return;
            }
        };
        let senders = self.senders();
        if senders.is_empty() {
            return;
        }
        tracing::info!(draft = id.0, "draft opened again");
        let store = self.state.store().clone();
        let view = cx.new(|cx| ComposeView::resume(&draft, senders, cx).with_store(store));
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_snoozed = false;
        self.show_compose(view, cx);
    }

    /// The × on a draft: the first click asks, the second deletes.
    pub(super) fn delete_draft(&mut self, id: DraftId, cx: &mut Context<Self>) {
        if self.raise_popped(id, cx) {
            // It is being written in its own window: Discard is there.
            self.state.status = Status::Error("That draft is open in its own window. Discard it there.".into());
            return;
        }
        if self.confirm_draft_delete != Some(id) {
            self.confirm_draft_delete = Some(id);
            cx.notify();
            return;
        }
        // Its copy in the server's Drafts folder goes too.
        let copy = self
            .state
            .store()
            .get_draft(id)
            .ok()
            .flatten()
            .and_then(|d| Some((d.content.server_account.unwrap_or(d.account), d.content.server_token?)));
        match self.state.store().delete_draft(id) {
            Ok(()) => {
                if let Some((account, token)) = copy {
                    self.engine.send(Command::DeleteDraftOnServer { account, token });
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not delete the draft");
                self.state.status = Status::Error(format!("Could not delete the draft: {e}"));
            }
        }
        self.refresh_drafts(cx);
    }

    pub(super) fn show_compose(&mut self, view: Entity<ComposeView>, cx: &mut Context<Self>) {
        let events =
            cx.subscribe(&view, |this: &mut Self, from, ev: &ComposeEvent, cx| this.compose_event(&from, ev, cx));
        let line_px = self.settings.line_spacing.line_px();
        view.update(cx, |v, cx| {
            v.set_line_px(line_px, cx);
            v.check_saved_forward(cx);
            // A one-mail window is a window of its own already.
            v.set_popped(self.reader, cx);
        });
        self.pending_focus = Some(view.read(cx).first_field(cx));
        self.check_forwarded(&view, cx);
        self.close_pickers();
        self.compose = Some(Open::new(view, events));
        cx.notify();
    }

    pub(super) fn start_compose_to(&mut self, kind: ComposeKind, to: Option<String>, cx: &mut Context<Self>) {
        self.compose_from(kind, to, None, cx);
    }

    pub(super) fn compose_from(
        &mut self,
        kind: ComposeKind,
        to: Option<String>,
        from: Option<AccountId>,
        cx: &mut Context<Self>,
    ) {
        let initial = to.map(|to| crate::compose_logic::Seed { to, ..Default::default() });
        self.open_editor(kind, initial, from, cx);
    }

    /// A link belongs to the message on screen, even in All inboxes with its row filtered out.
    /// Check the stored location on click so a stale link cannot fall back to another account.
    fn mailto_account(&self) -> Option<AccountId> {
        let BodyView::Ready(id, _) = &self.state.body else { return None };
        let mail = self.state.reading().filter(|m| m.id == *id)?;
        let at = self.state.store().message_location(*id).ok()?;
        (at.folder == mail.folder_id && at.uid == mail.uid).then_some(at.account)
    }

    pub(super) fn start_mailto(&mut self, seed: crate::compose_logic::Seed, cx: &mut Context<Self>) {
        let Some(account) = self.mailto_account() else {
            self.state.status = Status::Error("Could not find the account of this message.".into());
            cx.notify();
            return;
        };
        self.open_editor(ComposeKind::New, Some(seed), Some(account), cx);
    }

    /// Open what Windows asked for, once the window can show it.
    pub fn open_waiting(&mut self, dir: &std::path::Path, cx: &mut Context<Self>) {
        if self.store_if_unlocked(cx).is_none() {
            return;
        }
        for request in crate::open_request::take(dir) {
            self.open_request(request, cx);
        }
    }

    /// A mail link becomes a new message, a mail file gets its own window.
    pub(super) fn open_request(&mut self, request: OpenRequest, cx: &mut Context<Self>) {
        match request {
            OpenRequest::File(path) => {
                self.open_mail_files(vec![path], cx);
            }
            OpenRequest::Link(link) => {
                let problem = match link.get(7..).and_then(super::body::mailto::prefill) {
                    None => "That mail link could not be read.",
                    Some(_) if self.compose.is_some() => {
                        "Finish or close the message you are writing, then click the link again."
                    }
                    Some(seed) => return self.open_editor(ComposeKind::New, Some(seed), None, cx),
                };
                self.state.status = Status::Error(problem.into());
                cx.notify();
            }
        }
    }

    fn open_editor(
        &mut self,
        kind: ComposeKind,
        initial: Option<crate::compose_logic::Seed>,
        from: Option<AccountId>,
        cx: &mut Context<Self>,
    ) {
        if self.compose.is_some() {
            return;
        }
        let senders = self.senders();
        // Reply and forward need exactly one message.
        let message = self.state.selected().filter(|_| self.state.selection_len() == 1).cloned();
        if kind != ComposeKind::New && message.is_none() {
            return;
        }
        let account = from.or_else(|| self.state.sender_account(message.as_ref()));
        let Some(account) = account.filter(|id| senders.iter().any(|s| s.account == *id)) else {
            self.state.status = Status::Error("Add an account first.".into());
            cx.notify();
            return;
        };
        let raw = message
            .as_ref()
            .filter(|_| kind != ComposeKind::New)
            .and_then(|m| self.state.store().get_body(m.id).ok().flatten());
        if kind != ComposeKind::New && raw.as_ref().is_none_or(Vec::is_empty) {
            self.state.status = Status::Error("Wait for the original message to download, then try again.".into());
            cx.notify();
            return;
        }
        let (text, names) = match &raw {
            Some(r) => {
                let b = rustle_protocol::mime::parse_body(r);
                (b.text, b.attachments.into_iter().map(|a| a.filename).collect())
            }
            None => (String::new(), Vec::new()),
        };
        let thread = raw.as_deref().map(rustle_protocol::mime::thread_info).unwrap_or_default();
        // Mail sent to one of the account's other addresses (in To or Cc) is answered from that address,
        // and a follow-up on your own mail goes from the address it was sent from.
        // A brand-new message starts from the account's primary address, not whichever mail happens to be selected.
        let to_alias = (kind != ComposeKind::New)
            .then(|| {
                message.as_ref().and_then(|m| {
                    let got = |e: &str| {
                        let alias = e.trim().to_lowercase();
                        m.to.iter().any(|a| a.email.trim().to_lowercase() == alias)
                            || thread.cc.iter().any(|c| crate::compose_logic::email_of(c) == alias)
                    };
                    let from = m.from.as_ref().map(|a| a.email.trim().to_lowercase());
                    let sent_as = senders.iter().find(|s| s.account == account && Some(s.email.to_lowercase()) == from);
                    let to = || senders.iter().find(|s| s.account == account && s.alias && got(&s.email));
                    sent_as.or_else(to).map(|s| s.email.clone())
                })
            })
            .flatten();
        // All of the account's addresses stay out of reply-all.
        let mine: Vec<&str> = senders.iter().filter(|s| s.account == account).map(|s| s.email.as_str()).collect();
        let seed = initial.unwrap_or_else(|| seed(kind, message.as_ref(), &text, &thread, names, &mine));
        tracing::info!(?kind, %account, "compose opened");
        let store = self.state.store().clone();
        let view = cx.new(|cx| {
            ComposeView::new(kind, seed, senders, account, cx).with_store(store).prefer_sender(to_alias.as_deref())
        });
        if !self.reader && self.screen != Screen::Mail {
            self.show_screen(Screen::Mail, cx);
        }
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_compose(view, cx);
    }

    pub(super) fn close_compose(&mut self, cx: &mut Context<Self>) {
        self.compose = None;
        self.contacts.update(cx, |c, cx| c.set_write_blocked_by_draft(false, cx));
        self.pending_focus = Some(self.focus.clone());
        self.refresh_drafts(cx);
        self.show_waiting_compose(cx);
    }

    pub(super) fn compose_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        if matches!(event, Event::DraftCopyChanged) {
            // The list might be open in the main window while a separate editor closes.
            // Keep selection and any pending delete confirmation intact.
            if let Ok(local) = self.state.store().local_only_drafts() {
                self.local_only_drafts = local;
                cx.notify();
            }
        }
        if matches!(event, Event::DraftCopyFailed | Event::SignedIn { .. }) {
            self.refresh_drafts(cx);
        }
        // The main window does this for every window, so a one-mail window has nothing to do.
        if let Event::AccountRemoved { account } = event
            && !self.reader
        {
            self.editors_lose_account(*account, cx);
        }
        if !matches!(event, Event::SendQueued { .. } | Event::SendFailed { kept: rustle_engine::Kept::No, .. }) {
            return;
        }
        // The main window receives the same answer before it passes it on to every reader.
        let Some(view) = self.finish_send(cx) else { return };
        match event {
            Event::SendQueued { .. } => {
                if view.read(cx).changed_during_send(cx) {
                    view.update(cx, |v, cx| {
                        v.set_error("Queued the earlier version. Your later edits are still open.".into(), cx);
                        v.save_draft(cx);
                    });
                    return;
                }
                // The outbox now has this version.
                if let Some(cmd) = view.update(cx, |v, _| v.drop_draft()) {
                    self.engine.send(cmd);
                }
                self.close_compose_of(&view, cx);
            }
            // It did not pass the checks: the screen stays open to put it right.
            Event::SendFailed { error, kept: rustle_engine::Kept::No, .. } => {
                view.update(cx, |v, cx| v.set_error(error.clone(), cx))
            }
            _ => {}
        }
    }

    pub(super) fn new_message(&mut self, _: &NewMessage, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::New, cx);
    }

    pub(super) fn reply(&mut self, _: &Reply, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::Reply, cx);
    }

    pub(super) fn reply_all(&mut self, _: &ReplyAll, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::ReplyAll, cx);
    }

    pub(super) fn forward(&mut self, _: &Forward, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::Forward, cx);
    }

    /// The list of messages that were started and not sent.
    pub(super) fn render_drafts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let storage = "Saved on this computer. A copy may also be saved in your account’s Drafts folder.";
        let note = div().debug_selector(move || storage.into()).child(storage);
        let mut pane = div()
            .id("drafts")
            .debug_selector(|| "drafts".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(14.))
            .gap_1()
            .text_sm()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child("Drafts"))
            .child(note.pb_2().text_xs().text_color(Theme::muted()));
        if !self.local_only_drafts.is_empty() {
            pane = pane.child(
                div().debug_selector(|| "draft-copy-warning".into()).text_xs().text_color(Theme::error()).child(
                    "Drafts marked ‘Local only’ may be out of date on the server. To upload to your current \
                         server, reopen the draft, check the attachments and close it again.",
                ),
            );
        }
        for (ix, draft) in self.drafts.iter().enumerate() {
            let id = draft.id;
            let c = &draft.content;
            let subject = if c.subject.trim().is_empty() { "(no subject)".to_string() } else { c.subject.clone() };
            let to = if c.to.trim().is_empty() { "(no recipient yet)".to_string() } else { format!("To: {}", c.to) };
            let asking = self.confirm_draft_delete == Some(id);
            pane = pane.child(
                div()
                    .id(("draft", id.0 as u64))
                    .debug_selector(move || format!("draft-{ix}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .h(scaled(46.))
                    .px_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(Theme::border())
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.resume_draft(id, cx)))
                    .when(self.local_only_drafts.contains(&id), |d| {
                        d.child(div().text_xs().text_color(Theme::error()).child("Local only"))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_color(Theme::bright()).child(subject))
                            .child(div().truncate().text_xs().text_color(Theme::muted()).child(to)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(Theme::mono_family())
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(format_date(draft.updated_at)),
                    )
                    .child(
                        div()
                            .id(("draft-delete", id.0 as u64))
                            .debug_selector(move || format!("draft-delete-{ix}"))
                            .flex_none()
                            .px_2()
                            .text_xs()
                            .text_color(if asking { Theme::error() } else { Theme::muted() })
                            .hover(|s| s.text_color(Theme::error()))
                            .on_click(once(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.delete_draft(id, cx);
                            })))
                            .child(if asking { "Delete? Click again" } else { "Delete" }),
                    ),
            );
        }
        pane
    }
}
