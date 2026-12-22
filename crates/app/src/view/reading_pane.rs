//! The reading pane: the open mail with its header, buttons and text.

use super::*;

impl MailView {
    pub(super) fn render_reading_pane(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let pane = match &self.compose {
            Some(c) => div().flex().flex_col().flex_1().min_w_0().h_full().child(Entity::clone(c)).into_any_element(),
            None if self.show_drafts => self.render_drafts(cx).into_any_element(),
            None if self.show_outbox => self.render_outbox(cx).into_any_element(),
            None if self.show_snoozed => self.render_snoozed(cx).into_any_element(),
            None => self.render_message_pane(cx).into_any_element(),
        };
        self.invite_confirm.pane_drawn();
        pane
    }

    fn message_buttons(&self, id: MessageId, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.state.selected().is_some() {
            return self.render_actions("message-actions", cx).into_any_element();
        }
        // The voice follows the visible body. Row actions are available in the dedicated reader.
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                hint_button("open-filtered-mail", "Open in its own window", "")
                    .debug_selector(|| "open-filtered-mail".into())
                    .on_click(cx.listener(move |this, _, _, cx| this.pop_out(id, cx))),
            )
            .when_some(self.read_aloud_button(), |row, button| {
                row.child(
                    hint_button(button.name, button.label, "Ctrl Shift U")
                        .debug_selector(move || button.name.into())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_read_aloud(cx))),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_message_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = div()
            .id("reading")
            .debug_selector(|| "reading".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.reading_scroll);
        let count = self.state.selection_len();
        if count > 1 {
            return pane
                .items_center()
                .justify_center()
                .gap_4()
                .child(
                    div()
                        .debug_selector(|| "selection-count".into())
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Theme::bright())
                        .child(format!("{} messages selected", self.state.selection().len())),
                )
                .child(self.render_actions("selection-actions", cx))
                .when(self.move_menu, |d| d.child(self.render_move_menu(cx)))
                .when(self.snooze_menu, |d| d.child(self.render_snooze_menu(cx)))
                .child(
                    div()
                        .text_xs()
                        .text_color(Theme::muted())
                        .child("Ctrl+click adds a message, Shift+click selects a range, Esc goes back to one."),
                );
        }
        let Some(m) = self.state.reading() else {
            return pane.items_center().justify_center().text_sm().text_color(Theme::muted()).child("Select a message");
        };

        let (name, email) = match &m.from {
            Some(a) => (one_line(a.display()), a.email.clone()),
            None => ("(unknown sender)".to_string(), String::new()),
        };
        let account = self
            .state
            .accounts
            .iter()
            .find(|t| t.folders.iter().any(|f| f.id == m.folder_id))
            .map(|t| t.account.config.display_name.clone())
            .unwrap_or_default();
        let mut recipients = Vec::new();
        let names = |list: &[rustle_domain::Address]| {
            one_line(&list.iter().map(|a| a.display().to_string()).collect::<Vec<_>>().join(", "))
        };
        if !m.to.is_empty() {
            recipients.push(format!("to {}", names(&m.to)));
        }
        if let BodyView::Ready(id, body) = &self.state.body
            && *id == m.id
            && !body.cc.is_empty()
        {
            recipients.push(format!("cc {}", names(&body.cc)));
        }
        if recipients.is_empty() {
            recipients.push("no visible recipients".to_string());
        }
        let to = recipients.join(" · ");
        let details = div()
            .flex()
            .gap_1()
            .text_xs()
            .text_color(Theme::muted())
            .child(format!("{to} · {account} ·"))
            .child(div().font_family(Theme::mono_family()).child(format_date_long(m.date)));
        #[cfg(test)]
        let details = details.debug_selector(move || format!("mail-recipients-{to}"));

        let head = div()
            .flex()
            .flex_col()
            .gap_4()
            .px(px(28.))
            .py(px(22.))
            .child(self.render_subject(m, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_sm()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(scaled(32.))
                            .rounded(px(4.))
                            .bg(Theme::initials_bg())
                            .text_color(Theme::initials_text())
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(initials(&name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .debug_selector(|| "mail-from".into())
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(name),
                                    )
                                    .child(div().text_color(Theme::muted()).child(email)),
                            )
                            .child(details),
                    ),
            )
            .child(self.message_buttons(m.id, cx))
            .when(count == 1 && self.move_menu, |d| d.child(self.render_move_menu(cx)))
            .when(count == 1 && self.snooze_menu, |d| d.child(self.render_snooze_menu(cx)))
            .children(self.render_thread_note(cx))
            .children(self.render_plain_text_note(m.id))
            .child(self.render_body(m.id, cx));
        if !self.shows_page(m.id) {
            return pane.child(head);
        }
        // The original look: the header keeps its place at the top (it scrolls by itself
        // when it is long) and the page of the mail fills the rest and scrolls in itself.
        div()
            .id("reading")
            .debug_selector(|| "reading".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id("reading-top")
                    .debug_selector(|| "reading-top".into())
                    .flex()
                    .flex_col()
                    .flex_none()
                    .max_h(gpui::relative(0.6))
                    .overflow_y_scroll()
                    .track_scroll(&self.reading_scroll)
                    .child(head.pb(px(6.))),
            )
            .child(self.render_page_slot(m.id))
    }

    /// Says why a mail the user wants to see in its original look is shown as text.
    fn render_plain_text_note(&self, id: MessageId) -> Option<gpui::Div> {
        if self.web_maker.is_none()
            || self.look_of(id) != crate::settings::MailLook::Original
            || !self.state.original_refused(id)
        {
            return None;
        }
        let note = "Shown as plain text. The original look could not be shown safely.";
        Some(
            div()
                .debug_selector(|| "plain-text-note".into())
                .flex()
                .items_center()
                .gap_2()
                .px(px(12.))
                .py_2()
                .rounded(px(6.))
                .border_1()
                .border_color(Theme::input_border())
                .text_sm()
                .child(div().flex_none().child(icon(Icon::Warning, 16., Theme::accent())))
                .child(div().min_w_0().child(note)),
        )
    }
}
