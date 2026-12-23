//! The mail list: moving the selection, conversations, paging, and drawing the rows.

use super::*;
use crate::click::once;

/// How long an unread message must stay open before it counts as read.
pub(super) const READ_DELAY: Duration = Duration::from_millis(1500);
/// The row under the last message: more mail here, or older mail on the server.
pub(super) fn footer_row(ix: usize, footer: ListFooter) -> gpui::Stateful<gpui::Div> {
    let (text, clickable) = match footer {
        ListFooter::None => (String::new(), false),
        ListFooter::MoreHere => ("Loading more messages…".to_string(), false),
        ListFooter::LoadingOlder => ("Getting older mail from the server…".to_string(), false),
        ListFooter::OlderOnServer(1) => ("1 older message on the server. Click to load it.".to_string(), true),
        ListFooter::OlderOnServer(n) => (format!("{n} older messages on the server. Click to load more."), true),
    };
    div()
        .id(ix)
        .debug_selector(|| "list-footer".into())
        .w_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .h(scaled(32.))
        .px_3()
        .text_xs()
        .text_color(if clickable { Theme::accent() } else { Theme::muted() })
        .when(clickable, |d| d.cursor_pointer().hover(|s| s.bg(Theme::hover())))
        .child(div().truncate().child(text))
}

impl MailView {
    pub(super) fn after_selection(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        if let Some(ix) = ix {
            self.list_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        let cmds = self.state.open_selected();
        self.send_all(cmds);
        // A key at the end of the list can select the same visible message again.
        if self.read_timer.as_ref().map(|(id, _)| *id) != self.visible_unread() {
            self.read_timer = None;
        }
        self.tell_main_when_gone(cx);
        cx.notify();
    }

    fn visible_unread(&self) -> Option<MessageId> {
        let id = self.state.read_later?;
        if self.minimized || (!self.reader && crate::tray::hidden()) {
            return None;
        }
        if self.away.away.locking || self.page_is_covered(id) || self.state.selection_len() != 1 {
            return None;
        }
        matches!(&self.state.body, BodyView::Ready(open, _) if *open == id).then_some(id)
    }

    /// Dropping the task cancels it. Returning to the same mail starts a fresh interval.
    pub(super) fn sync_read_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.visible_unread().filter(|_| !Self::is_minimized(window));
        if self.read_timer.as_ref().map(|(id, _)| *id) == next {
            return;
        }
        self.read_timer = next.map(|id| {
            let timer = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(READ_DELAY).await;
                let _ = this.update_in(cx, |view, window, cx| {
                    // A native minimize may have preceded GPUI's move notification.
                    if Self::is_minimized(window) {
                        view.set_minimized(true, cx);
                    } else if view.visible_unread() == Some(id) {
                        let cmds = view.state.mark_read_if_still_open(id);
                        view.send_all(cmds);
                        cx.notify();
                    }
                });
            });
            (id, timer)
        });
    }

    pub(super) fn mail_focus_label(&self) -> String {
        if self.screen == Screen::Mail
            && let Some(ix) = self.state.selected_message
            && let Some(m) = self.state.selected()
        {
            let status = match self.state.thread_row(ix) {
                ThreadRow::Lead { unread, .. } if unread > 0 => "Unread",
                _ if !m.flags.seen => "Unread",
                _ => "Read",
            };
            return format!("Rustle, selected, {status}, {}", m.subject);
        }
        "Rustle".into()
    }

    pub(super) fn extend_down(&mut self, _: &ExtendDown, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.extend_selection(1);
        self.after_selection(ix, cx);
    }

    pub(super) fn extend_up(&mut self, _: &ExtendUp, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.extend_selection(-1);
        self.after_selection(ix, cx);
    }

    pub(super) fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.state.select_all();
        self.after_selection(None, cx);
    }

    /// A click on a message row: plain selects it, Ctrl adds or removes it, Shift selects up to it.
    pub(super) fn click_row(
        &mut self,
        ix: usize,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.move_menu = false;
        self.quiet_suggestions(cx);
        if self.state.search.is_some() {
            // A result was worth opening: the search goes in the recent ones.
            self.remember_search(cx);
        }
        if modifiers.shift {
            self.state.select_range_to(ix);
        } else if modifiers.secondary(cx) {
            self.state.toggle_marked(ix);
        } else {
            self.state.select_message(ix);
        }
        self.after_selection(None, cx);
    }

    pub(super) fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.move_selection(1);
        self.after_selection(ix, cx);
    }

    /// N: the next unread message, from the top again after the last one.
    pub(super) fn next_unread(&mut self, _: &NextUnread, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.select_next_unread();
        if ix.is_none() {
            self.state.status = Status::Ok("No unread mail in this list".into());
            cx.notify();
            return;
        }
        self.after_selection(ix, cx);
    }

    /// ? or F1: show or hide the list of keys.
    pub(super) fn show_keys(&mut self, _: &ShowKeys, window: &mut Window, cx: &mut Context<Self>) {
        self.keys_open = !self.keys_open;
        if self.keys_open {
            self.pending_focus = Some(self.focus.clone());
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub(super) fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.move_selection(-1);
        self.after_selection(ix, cx);
    }

    /// Right arrow: show every mail of the selected conversation.
    pub(super) fn open_thread(&mut self, _: &OpenThread, _: &mut Window, cx: &mut Context<Self>) {
        self.set_thread_open(self.state.selected_message, true, cx);
    }

    /// Left arrow: fold the selected conversation back into one row.
    pub(super) fn close_thread(&mut self, _: &CloseThread, _: &mut Window, cx: &mut Context<Self>) {
        self.set_thread_open(self.state.selected_message, false, cx);
    }

    pub(super) fn set_thread_open(&mut self, row: Option<usize>, open: bool, cx: &mut Context<Self>) {
        let Some(row) = row else { return };
        if self.state.set_thread_open(row, open) {
            self.after_selection(self.state.selected_message, cx);
        }
    }

    /// Click on the arrow in front of a conversation.
    pub(super) fn toggle_thread(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.state.toggle_thread(row) {
            self.after_selection(self.state.selected_message, cx);
        }
    }

    pub(super) fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.select_first();
        self.after_selection(ix, cx);
    }

    pub(super) fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.select_last();
        self.after_selection(ix, cx);
    }

    pub(super) fn next_folder(&mut self, _: &NextFolder, _: &mut Window, cx: &mut Context<Self>) {
        // A folder key leaves the search, also one still waiting for a pause in typing.
        if self.state.move_folder(1) {
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.clear_search_box(cx);
        cx.notify();
    }

    pub(super) fn prev_folder(&mut self, _: &PrevFolder, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.move_folder(-1) {
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.clear_search_box(cx);
        cx.notify();
    }

    /// The next page of stored mail, asked for when the end of the list came into view.
    pub(super) fn show_more_messages(&mut self, cx: &mut Context<Self>) {
        self.more_scheduled = false;
        // A refresh can shrink the list or replace it with a load error too.
        self.state.show_more();
        cx.notify();
    }

    pub(super) fn load_older(&mut self, cx: &mut Context<Self>) {
        let cmds = self.state.load_older();
        self.send_all(cmds);
        cx.notify();
    }

    pub(super) fn render_message_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Rows on screen; a closed conversation is one row for several messages.
        let rows = self.state.messages.len();
        let count = self.state.loaded_len();
        let footer = self.state.footer();
        let rows = rows + usize::from(footer != ListFooter::None);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .h(scaled(34.))
            .px_3()
            .border_b_1()
            .border_color(Theme::border())
            .text_xs()
            .text_color(Theme::muted())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(Theme::text())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.folder_title()),
            )
            .child(div().flex_1())
            .when(self.state.can_mark_all_read(), |d| {
                d.child(
                    hint_button("mark-all-read", "Mark all read", "")
                        .flex_none()
                        .debug_selector(|| "mark-all-read".into())
                        .on_click(cx.listener(|this, _, w, cx| this.mark_all_read(&MarkAllRead, w, cx))),
                )
            })
            .when(self.state.can_empty_folder(), |d| {
                d.child(
                    hint_button("empty-folder", "Empty", "")
                        .flex_none()
                        .debug_selector(|| "empty-folder".into())
                        .on_click(once(cx.listener(|this, _, _, cx| this.empty_folder(cx)))),
                )
            })
            .child(div().debug_selector(|| "message-count".into()).font_family(Theme::mono_family()).child(
                match (count, footer) {
                    (_, ListFooter::MoreHere) => format!("{count}+ messages"),
                    (1, _) => "1 message".to_string(),
                    _ => format!("{count} messages"),
                },
            ));

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.fitted.1))
            .h_full()
            .child(header)
            .children(self.render_quick_filter(cx))
            .children(self.render_search_bar(cx))
            .child(self.render_columns_row(cx))
            .children((rows == 0).then(|| self.render_empty_list()))
            .when(rows > 0, |d| {
                d.child(
                    uniform_list(
                        "messages",
                        rows,
                        cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                            range
                                .map(|ix| {
                                    // The row after the last message offers more mail.
                                    if ix >= this.state.messages.len() {
                                        let footer = this.state.footer();
                                        if footer == ListFooter::MoreHere && !this.more_scheduled {
                                            this.more_scheduled = true;
                                            cx.defer_in(window, |this, _, cx| this.show_more_messages(cx));
                                        }
                                        return footer_row(ix, footer)
                                            .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)));
                                    }
                                    let m = &this.state.messages[ix];
                                    let ids = this.state.drag_ids(ix);
                                    let dragged = DraggedMessage {
                                        subject: if ids.len() > 1 {
                                            format!("{} messages", ids.len()).into()
                                        } else {
                                            shown_subject(&m.subject).into()
                                        },
                                        ids,
                                    };
                                    message_row(this, ix, cx)
                                        .on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
                                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                            this.click_row(ix, ev.modifiers(), window, cx);
                                            let plain = !ev.modifiers().shift && !ev.modifiers().secondary(cx);
                                            if ev.click_count() == 2 && plain {
                                                this.pop_out_selected(cx);
                                            }
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                                this.row_menu(ix, ev.position, window, cx)
                                            }),
                                        )
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.list_scroll)
                    .flex_1(),
                )
            })
    }

    /// A closed conversation can include sent replies outside the current list.
    /// Show both the full conversation size and the number affected by the buttons.
    pub(super) fn render_thread_note(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let row = self.state.selected_message?;
        let ThreadRow::Lead { count, open: false, .. } = self.state.thread_row(row) else { return None };
        let targets = self.state.selection().len();
        let note = format!(
            "This conversation has {count} messages. Delete, Move, Flag and Mark read affect {targets} in this list."
        );
        #[cfg(test)]
        let note = div().child(note.clone()).debug_selector(move || format!("thread-note-{note}"));
        Some(
            div()
                .debug_selector(|| "thread-note".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(Theme::muted())
                .child(note)
                .child(
                    hint_button("thread-show-all", "Show all", "→")
                        .debug_selector(|| "thread-show-all".into())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_thread_open(Some(row), true, cx))),
                ),
        )
    }
}
