//! A mail in its own window: double-click a row in the list, or right-click and pick
//! "Open in its own window". The window shows that one mail with the same buttons as the
//! reading pane. Only the main window listens to the engine; it passes every event on.

use gpui::{Bounds, Context, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions, div, px, size};
use rustle_domain::MessageId;
use rustle_engine::Event;
use rustle_storage::Store;

use super::*;

/// The main window's view, for what has to reach it from anywhere (Quit).
struct MainWindow(gpui::WeakEntity<MailView>);

impl gpui::Global for MainWindow {}

pub(super) enum Submission {
    /// The chosen Send later time, before adding any automatic Undo delay.
    Reply(Option<i64>),
    /// Invitation answers and unsubscribe mail have their own success text.
    Direct,
}

pub fn set_main_window(view: &Entity<MailView>, cx: &mut gpui::App) {
    cx.set_global(MainWindow(view.downgrade()));
}

/// The mail window, while there is one.
pub fn main_view(cx: &gpui::App) -> Option<Entity<MailView>> {
    cx.try_global::<MainWindow>().and_then(|main| main.0.upgrade())
}

/// Ctrl+Q, in whatever window: the main window stops the app, so that every web view is
/// let go before its window.
pub fn quit_from_anywhere(cx: &mut gpui::App) {
    if crate::lock::warn_before_quit(cx) {
        return;
    }
    let main = cx.try_global::<MainWindow>().and_then(|main| main.0.upgrade());
    match main {
        // After this key press is done with: until then the window it was pressed in
        // cannot be reached, and a one-mail window would be skipped.
        Some(main) => cx.defer(move |cx| main.update(cx, |view, cx| view.quit_app(cx))),
        None => cx.quit(),
    }
}

/// The small windows a window opened, other than mails and messages being written.
#[derive(Default)]
pub(super) struct SmallWindows {
    /// A mail's source or an opened mail file.
    pub(super) text: Vec<gpui::WindowHandle<super::mail_file::TextWindow>>,
    pub(super) print: Vec<gpui::WindowHandle<super::print::PrintView>>,
    pub(super) phone: super::phone_host::PhoneHost,
}

impl MailView {
    /// A hidden window may not draw again, so cancel its read timer synchronously.
    pub fn tray_visibility_changed(cx: &mut gpui::App) {
        if let Some(main) = cx.try_global::<MainWindow>().and_then(|main| main.0.upgrade()) {
            main.update(cx, |view, cx| {
                view.read_timer = None;
                cx.notify();
            });
        }
    }

    /// The view of a window that shows one mail. It has no folder list, saves no layout
    /// or settings and shows no notices or reminders: the main window does all that.
    /// `settings` are the main window's, so the text looks the same in both.
    pub fn reader(
        store: Store,
        engine: EngineLink,
        logs: LogBuffer,
        message: MessageId,
        settings: Settings,
        main: WeakEntity<MailView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::build(store, engine, logs, LayoutFile::default(), Some(message), cx);
        let cmds = view.state.set_ask_before_web_pictures(settings.ask_before_web_pictures);
        view.send_all(cmds);
        view.settings = settings;
        // Check the cache first. If the main window is still fetching this mail, its result
        // will reach both windows, even when the user has left the editor by then.
        let mut cmds = view.state.open_selected();
        if main.upgrade().is_some_and(|v| v.read(cx).state.body == BodyView::Loading(message)) {
            cmds.retain(|cmd| !matches!(cmd, Command::FetchBody(id) if *id == message));
        }
        view.send_all(cmds);
        view.main = Some(main);
        // However the window closes, its Undo buttons stay reachable.
        cx.on_release(|view, cx| view.hand_over_undo(cx)).detach();
        view
    }

    /// Open a mail in its own window. A mail that already has one gets that window in front.
    pub(super) fn pop_out(&mut self, message: MessageId, cx: &mut Context<Self>) {
        self.open_reader(message, false, cx);
    }

    /// A notice needs the mail itself. Leave a reply covering it in its own window.
    pub(super) fn open_reader(&mut self, message: MessageId, show_body: bool, cx: &mut Context<Self>) {
        if self.reader {
            return;
        }
        let mut activated = false;
        self.readers.retain(|(id, w)| {
            w.update(cx, |reader, window, _| {
                if *id == message && !activated && (!show_body || reader.compose.is_none()) {
                    window.activate_window();
                    activated = true;
                }
            })
            .is_ok()
        });
        if activated {
            return;
        }
        let mail = match self.state.store().message_summary(message) {
            Ok(Some(mail)) => mail,
            Ok(None) => return,
            Err(e) => {
                tracing::error!(error = %e, "could not read the mail for its own window");
                return;
            }
        };
        let subject = if mail.subject.trim().is_empty() { "(no subject)" } else { mail.subject.trim() };
        let title: SharedString = format!("{subject} - Rustle").into();
        let (store, engine) = (self.state.store().clone(), self.engine.commands_only());
        let (logs, settings, web_maker) = (self.logs.clone(), self.settings.clone(), self.web_maker());
        let dismissed = self.scam_dismissed.clone();
        let bounds = Bounds::centered(None, size(px(900.), px(720.)), cx);
        // The window is made after this click is done, not in the middle of it.
        cx.spawn(async move |this, cx| {
            let main = this.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some(title), ..Default::default() }),
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| {
                        let mut view = MailView::reader(store, engine, logs, message, settings, main, cx);
                        view.observe_mail_window(window, cx);
                        view.scam_dismissed = dismissed;
                        if let Some(maker) = web_maker {
                            view.use_web(maker, cx);
                        }
                        view
                    });
                    window.focus(&view.read(cx).focus_handle_clone(), cx);
                    // Closed with the X in the middle of a reply: the reply is kept as a draft.
                    let closing = view.downgrade();
                    window.on_window_should_close(cx, move |_, cx| {
                        let closing = closing.update(cx, |view, cx| {
                            if !view.keep_draft(cx) {
                                return false;
                            }
                            view.close_readers(cx);
                            view.ready_to_close(cx)
                        });
                        closing.unwrap_or(true)
                    });
                    view
                },
            );
            match opened.await {
                Ok(window) => {
                    let kept = this.update(cx, |main, cx| {
                        let keep = !main.away.away.locking;
                        if keep {
                            tracing::info!(mail = message.0, "mail opened in its own window");
                            main.readers.push((message, window));
                        }
                        cx.notify();
                        keep
                    });
                    if !kept.unwrap_or(false) {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
                Err(e) => {
                    let _ = this.update(cx, |main, cx| {
                        tracing::error!(error = %e, "could not open a window for the mail");
                        main.state.status = Status::Error(format!("Could not open the window: {e}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// The main window passes an engine event on to every one-mail window that is still open.
    pub(super) fn readers_see(&mut self, event: &Event, cx: &mut Context<Self>) {
        self.readers.retain(|(_, w)| w.update(cx, |reader, window, cx| reader.reader_sees(event, window, cx)).is_ok());
    }

    /// New settings of the main window also count in the one-mail windows.
    pub(super) fn readers_take_settings(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        self.readers.retain(|(_, w)| {
            let settings = settings.clone();
            w.update(cx, |reader, _, cx| {
                let cmds = reader.state.set_ask_before_web_pictures(settings.ask_before_web_pictures);
                reader.send_all(cmds);
                if let Some(compose) = &reader.compose {
                    let line_px = settings.line_spacing.line_px();
                    compose.update(cx, |v, cx| v.set_line_px(line_px, cx));
                }
                if settings.mail_look != reader.settings.mail_look {
                    reader.look_choice = None;
                }
                reader.settings = settings;
                cx.notify();
            })
            .is_ok()
        });
    }

    /// The main window closes: the one-mail windows go with it. A reply being written there is kept as a draft.
    /// One whose web view is being made at this moment stays on the list: it closes by itself
    /// right after and then says so ([`Self::a_reader_closed`]).
    pub fn close_readers(&mut self, cx: &mut Context<Self>) {
        // Messages being written in windows of their own are kept as drafts and close too.
        self.close_popped_all(cx);
        self.close_phone_window(cx);
        for w in self.small.text.drain(..) {
            let _ = w.update(cx, |_, window, _| window.remove_window());
        }
        self.small.print.retain(|w| {
            let waits = w.update(cx, |view, window, cx| {
                let ready = view.ready_to_close(cx);
                if ready {
                    window.remove_window();
                }
                !ready
            });
            waits.unwrap_or(false)
        });
        self.readers.retain(|(_, w)| {
            let waits = w.update(cx, |reader, window, cx| {
                reader.keep_draft(cx);
                reader.close_readers(cx);
                let ready = reader.ready_to_close(cx);
                if ready {
                    window.remove_window();
                }
                !ready
            });
            waits.unwrap_or(false)
        });
    }

    /// Stop the app (Ctrl+Q, the restart after an update). Every web view goes before its
    /// window; one that is being made at this moment is waited for, a fraction of a second.
    pub fn quit_app(&mut self, cx: &mut Context<Self>) {
        self.quit_wanted = true;
        self.quit_if_ready(cx);
    }

    fn quit_if_ready(&mut self, cx: &mut Context<Self>) {
        if !self.quit_wanted || self.away.away.locking {
            return;
        }
        if !self.keep_drafts_before_closing(cx) || self.holds_close(cx) {
            self.quit_wanted = false;
            // Also when this quit was the restart for an update: the button works again.
            self.updating = false;
            self.installing.restarting = false;
            crate::installer::cancel_restart();
            self.ask_again_before_closing();
            // Quit can come from the tray: what stopped it must be seen.
            Self::bring_main_forward(cx);
            return;
        }
        // Like closing with X, a veto leaves the delete and its Undo timer intact.
        self.send_held_delete();
        self.close_readers(cx);
        if self.readers.is_empty() && self.small.print.is_empty() && self.ready_to_close(cx) {
            self.save_before_closing();
            super::remove_taskbar_badge();
            self.stop_engine_in_background();
            #[cfg(test)]
            {
                self.has_quit = true;
            }
            cx.quit();
        }
    }

    /// A one-mail or print window that waited for its web view has closed now.
    pub(super) fn a_reader_closed(&mut self, cx: &mut Context<Self>) {
        self.readers.retain(|(_, w)| w.update(cx, |_, _, _| ()).is_ok());
        self.small.print.retain(|w| w.is_active(cx).is_some());
        self.quit_if_ready(cx);
    }

    /// The web view this window waited for is there (and dropped): now the window closes,
    /// or the whole app when that was asked.
    pub(super) fn close_after_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit_wanted && !self.away.away.locking {
            self.quit_if_ready(cx);
            return;
        }
        // The window stayed usable while it waited. Keep what was typed since, too.
        if !self.away.away.locking && !self.keep_drafts_before_closing(cx) {
            return;
        }
        self.close_readers(cx);
        window.remove_window();
        if self.main.is_none() {
            // The main window: closing it ends the engine, as when it closes at once.
            super::remove_taskbar_badge();
            self.stop_engine_in_background();
        }
        if let Some(main) = self.main.clone() {
            cx.defer(move |cx| {
                let _ = main.update(cx, |main, cx| main.a_reader_closed(cx));
            });
        }
    }

    /// The app is about to stop, or this window is about to close: the one-mail windows
    /// close first, and every web view is let go before the window it sits in.
    pub fn before_quit(&mut self, cx: &mut Context<Self>) {
        self.send_held_delete();
        self.close_readers(cx);
        self.let_go_of_web(cx);
    }

    /// How many one-mail windows are open.
    #[cfg(test)]
    pub fn reader_windows(&self) -> Vec<(MessageId, gpui::WindowHandle<MailView>)> {
        self.readers.clone()
    }

    pub(super) fn keep_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(compose) = self.compose.as_deref().cloned() else { return true };
        let saved = compose.update(cx, |c, cx| c.can_close(cx));
        if saved {
            self.refresh_drafts(cx);
        }
        saved && !compose.read(cx).busy
    }

    /// Only one submission can await admission across all windows. A later delivery
    /// or Outbox retry has no such owner and belongs on the main window's status line.
    fn apply_reader_event(&mut self, event: &Event) {
        match event {
            Event::SendQueued { account, id } => {
                let sent = self.reader_send.take_if(|(owner, _)| *owner == *account);
                let Some((_, Submission::Reply(at))) = sent else { return };
                let rejection = self.reader_rejection.take();
                if matches!(self.state.status, Status::Error(_)) && rejection.as_ref() != Some(&self.state.status) {
                    return;
                }
                let queued = at
                    .and_then(|_| self.state.scheduled_status(*id))
                    .unwrap_or_else(|| self.state.queued_status(*id, "Your message was queued."));
                if matches!(&queued, Status::Error(_)) {
                    self.reader_rejection = Some(queued.clone());
                }
                if let Some(previous) = &mut self.before_print
                    && !matches!(self.state.status, Status::Error(_))
                {
                    *previous = queued;
                } else {
                    self.state.status = queued;
                }
            }
            Event::SendFailed { account, kept: rustle_engine::Kept::No, .. } => {
                if self.reader_send.take_if(|(owner, _)| *owner == *account).is_some() {
                    self.state.apply_event(event);
                    self.reader_rejection = Some(self.state.status.clone());
                }
            }
            Event::MessageSent { .. } | Event::SendFailed { .. } => {}
            _ => {
                let previous = self.state.status.clone();
                self.state.apply_event(event);
                if matches!(self.state.status, Status::Ok(_)) && !matches!(event, Event::Unsubscribed { .. }) {
                    self.state.status = previous;
                }
            }
        }
    }

    fn reader_sees(&mut self, event: &Event, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_reader_event(event);
        // Not every event reads the list again, and this window must notice when its mail is gone.
        self.state.look_for_single_again();
        let cmds = self.state.take_pending();
        self.send_all(cmds);
        self.compose_sees(event, cx);
        self.undo_send_sees(event, cx);
        self.invite_sees(event);
        if self.reader_is_done() && self.ready_to_close(cx) {
            window.remove_window();
        }
        cx.notify();
    }

    /// A vanished original must not take its reply's Undo button with it.
    /// Expiring the last button notifies the view and lets render_reader close it.
    fn reader_is_done(&self) -> bool {
        self.reader && self.compose.is_none() && !self.undo_send_showing() && self.state.single_is_gone()
    }

    /// This window deleted or moved its mail: the main window takes the row off its list
    /// at once, as it does after a delete of its own.
    pub(super) fn tell_main_when_gone(&mut self, cx: &mut Context<Self>) {
        if !self.reader || !self.state.single_is_gone() {
            return;
        }
        if std::mem::replace(&mut self.told_main, true) {
            return;
        }
        // The link to the main window stays: this window still tells it when it has closed.
        let (Some(main), Some(id)) = (self.main.clone(), self.state.single_id()) else { return };
        cx.defer(move |cx| {
            let _ = main.update(cx, |main, cx| {
                main.refresh_snoozed();
                cx.notify();
                if main.state.removed_elsewhere(&[id]) {
                    main.after_selection(main.state.selected_message, cx);
                }
            });
        });
    }

    /// Esc: close what is open on top; with nothing open, close the window.
    fn reader_escape(&mut self, _: &CloseMenu, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_warning.is_some() {
            self.close_link_warning(false, cx);
        } else if self.unsubscribe_ask.is_some() {
            self.close_unsubscribe(false, cx);
        } else if self.menu.take().is_some()
            || std::mem::take(&mut self.move_menu)
            || std::mem::take(&mut self.snooze_menu)
            || self.text_sel.take().is_some()
        {
            cx.notify();
        } else if self.compose.is_none() && self.ready_to_close(cx) {
            window.remove_window();
        }
    }

    pub(super) fn render_reader(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.reader_is_done() && self.ready_to_close(cx) {
            window.remove_window();
        }
        self.state.settle_delete_question();
        let trouble = match &self.state.status {
            Status::Error(text) => Some((text.clone(), Theme::error())),
            Status::Ok(text) => Some((text.clone(), Theme::ok())),
            _ => None,
        };
        let name: SharedString = match self.state.selected().map(|m| m.subject.trim()) {
            Some(subject) if !subject.is_empty() => subject.to_string().into(),
            _ => "Mail".into(),
        };
        let main = Self::tag_actions(div(), cx)
            .id("reader")
            .role(gpui::Role::Document)
            .aria_label(name)
            .key_context(self.key_context())
            .on_action(cx.listener(Self::answer_delete_yes))
            .on_action(cx.listener(Self::answer_delete_no))
            .track_focus(&self.focus)
            .debug_selector(|| "reader".into())
            .on_action(cx.listener(Self::toggle_read))
            .on_action(cx.listener(Self::toggle_flag))
            .on_action(cx.listener(Self::reply))
            .on_action(cx.listener(Self::reply_all))
            .on_action(cx.listener(Self::forward))
            .on_action(cx.listener(Self::delete_message))
            .on_action(cx.listener(Self::archive_message))
            .on_action(cx.listener(Self::open_move_menu))
            .on_action(cx.listener(Self::open_snooze_menu))
            .on_action(cx.listener(Self::view_source))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .on_action(cx.listener(Self::reader_escape))
            .on_action(cx.listener(Self::copy_text))
            .on_action(cx.listener(Self::read_aloud_key))
            .flex()
            .flex_col()
            .size_full()
            .bg(Theme::bg())
            .child(div().flex().flex_1().min_h_0().child(self.render_reading_pane(cx)))
            .children(self.render_undo_send(cx))
            .when_some(trouble, |d, (text, color)| {
                let message = div().truncate();
                #[cfg(test)]
                let message = {
                    let label = text.clone();
                    message.debug_selector(move || format!("reader-status-{label}"))
                };
                d.child(
                    div()
                        .debug_selector(|| "reader-status".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .h(scaled(STATUS_BAR_H))
                        .px_3()
                        .bg(Theme::bar())
                        .border_t_1()
                        .border_color(Theme::border())
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .text_color(Theme::muted())
                        .child(div().text_color(color).child("●"))
                        .child(message.child(text)),
                )
            });
        div()
            .relative()
            .size_full()
            .font_family(self.font_family())
            .text_color(Theme::text())
            .child(main)
            .children(self.render_pdf_big(f32::from(window.viewport_size().width), cx))
            .when_some(self.menu, |d, menu| d.child(self.render_menu(menu, cx)))
            .children(self.render_link_warning(cx))
            .children(self.render_delete_question(cx))
            .children(self.render_unsubscribe_card(cx))
            .into_any_element()
    }
}
