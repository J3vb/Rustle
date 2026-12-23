//! The activity panel, the update offer and the notices in the status bar.

use super::*;

pub(super) const ACTIVITY_ROWS: usize = 400;

/// How an update is put in place of the running program.
pub(super) struct Installing {
    /// `None` in tests: replacing the test program is not what they are after.
    pub(super) replace: Option<fn(&std::path::Path, &str) -> anyhow::Result<std::path::PathBuf>>,
    /// The new program that is in place already and its version, when the restart was called off.
    pub(super) replaced: Option<(std::path::PathBuf, String)>,
    /// The quit that is under way is the restart into the new version.
    pub(super) restarting: bool,
}

impl Default for Installing {
    fn default() -> Self {
        let replace: fn(&std::path::Path, &str) -> _ = crate::installer::replace_binary;
        Self { replace: (!cfg!(test)).then_some(replace), replaced: None, restarting: false }
    }
}

pub(super) fn log_row(e: &LogEntry) -> impl IntoElement {
    let color = match e.level {
        Level::ERROR => Theme::error(),
        Level::WARN => Theme::warn(),
        Level::INFO => Theme::text(),
        _ => Theme::debug(),
    };
    let mut line = format!("{} {:>5} {}", e.time.format("%H:%M:%S%.3f"), e.level, e.message);
    if !e.fields.is_empty() {
        line.push_str("  ");
        line.push_str(&e.fields);
    }
    if !e.spans.is_empty() {
        line.push_str("  [");
        line.push_str(&e.spans);
        line.push(']');
    }
    div().text_xs().text_color(color).font_family(Theme::mono_family()).child(SharedString::from(line))
}

impl MailView {
    pub(super) fn toggle_activity(&mut self, _: &ToggleActivity, _: &mut Window, cx: &mut Context<Self>) {
        self.layout.show_activity = !self.layout.show_activity;
        self.layout_dirty = true;
        cx.notify();
    }

    /// New mail: show the system's notice (on Windows a toast).
    pub(super) fn notice_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        let rustle_engine::Event::NewMail { account, mail } = event else { return };
        if !self.settings.notify_new_mail {
            return;
        }
        let hidden = self.hide_notice_details();
        let notice = if hidden {
            crate::notify::private_notice(*account, mail.len())
        } else {
            let label = (self.state.accounts.len() > 1).then(|| self.state.account_email(*account));
            crate::notify::notice(*account, label.as_deref(), mail)
        };
        let Some(notice) = notice else { return };
        let serial = self.next_notice_serial();
        let can_delete = !hidden && matches!(mail.as_slice(), [one] if self.state.can_delete_from_notice(one.folder));
        let prefix = format!("{}:", notice.tag);
        if let Some(old) = self.notice_mail.keys().find(|tag| tag.starts_with(&prefix)).cloned() {
            self.notice_mail.remove(&old);
            self.noticed.remove(&old);
            cx.dismiss_system_notification(&old).detach();
        }
        let notice = crate::notify::with_buttons(notice, serial, can_delete);
        if let Some(newest) = mail.last() {
            self.noticed.insert(notice.tag.to_string(), newest.clone());
        }
        self.notice_mail.insert(notice.tag.to_string(), (serial, mail.iter().map(|m| m.message).collect()));
        tracing::info!(account = account.0, count = mail.len(), "new mail notice shown");
        cx.show_system_notification(notice);
    }

    /// Sender, subject and event titles stay out of notices (see `NoticeDetails`).
    pub(super) fn hide_notice_details(&self) -> bool {
        let password_set = self.security.as_ref().is_some_and(Security::may_have_password);
        self.settings.notice_details.hide(password_set)
    }

    /// The user clicked a "new mail" notice: show that mail.
    pub fn open_from_notice(&mut self, tag: &str, action: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_locked(cx) {
            return;
        }
        if self.reminder_notice_clicked(tag, action, cx) || self.mail_notice_button(tag, action, cx) {
            return;
        }
        self.notice_mail.remove(tag);
        let Some(mail) = self.noticed.remove(tag) else { return };
        // Leave dialogs and overlays intact, including their keyboard focus.
        // Otherwise the newly selected mail would be hidden behind the overlay.
        if self.has_blocking_dialog()
            || self.keys_open
            || self.unsubscribe_ask.is_some()
            || self.link_warning.is_some()
            || self.state.delete_question().is_some()
            || self.close_question_open()
        {
            self.open_reader(mail.message, true, cx);
            return;
        }
        let pending_focus = self.pending_focus.take();
        self.show_screen(Screen::Mail, cx);
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_snoozed = false;
        self.confirm_draft_delete = None;
        if !self.search.read(cx).text().is_empty() {
            self.search.update(cx, |input, cx| input.set_text("", cx));
        }
        self.clear_quick_filter_for(cx);
        self.state.reload();
        if self.state.show_message(mail.folder, mail.message) {
            let ix = self.state.selected_message;
            self.list_scroll.scroll_to_item(ix.unwrap_or(0), ScrollStrategy::Top);
            self.after_selection(ix, cx);
            if self.compose.is_some() {
                // Leave the live editor in place, even mid-send. Its pane covers the selected mail.
                self.open_reader(mail.message, true, cx);
            }
        } else {
            // Nothing selected, and the list may be another one now: start at its top.
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        if self.compose.is_none() && self.form.is_none() {
            window.focus(&self.focus, cx);
        } else {
            // Do not let show_screen move the keyboard out of the editor on the next frame.
            self.pending_focus = pending_focus;
        }
        cx.notify();
    }

    pub(super) fn render_activity(&self) -> impl IntoElement {
        let (entries, total) = self.logs.tail(ACTIVITY_ROWS);
        let mut list = div().id("activity-list").flex().flex_col().flex_1().overflow_y_scroll().px_3().py_1();
        for e in entries.iter().rev() {
            list = list.child(log_row(e));
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(self.layout.activity_h))
            .bg(Theme::sidebar())
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(format!("Activity · newest first · {total} lines kept")),
            )
            .child(list)
    }

    /// The small update line in the status bar, once the card in the corner was closed
    /// with Later: download, progress, or restart.
    pub(super) fn render_update(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.state.update_card().is_some() {
            return None;
        }
        let shown = self.state.update.clone();
        let (label, clickable) = match &shown {
            crate::state::Update::None => return None,
            crate::state::Update::Available(v) => (format!("Rustle {v} is available · Download"), true),
            crate::state::Update::Downloading(v) => (format!("Downloading Rustle {v}…"), false),
            crate::state::Update::Ready { version, .. } => (format!("Restart to update to {version}"), true),
        };
        Some(
            div()
                .id("update")
                .debug_selector(|| "update".into())
                .px_2()
                .rounded(px(3.))
                .text_color(Theme::accent())
                .when(clickable, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .on_click(cx.listener(move |this, _, _, cx| this.update_clicked(&shown, cx)))
                })
                .child(label)
                .into_any_element(),
        )
    }

    /// Binary swap succeeded: the restart runs in `main.rs` only after GPUI drops every
    /// window/Store/WebView2, tray/badge/COM workers stop, and stopping engines release
    /// `rustle.db`.
    pub(super) fn restart_into(&mut self, exe: std::path::PathBuf, version: String, cx: &mut Context<Self>) {
        self.updating = true;
        self.installing.restarting = true;
        crate::installer::schedule_restart(exe, version);
        // Asks first when mail is not out yet, like any other close.
        self.quit_app(cx);
    }

    pub(super) fn update_install_failed(&mut self, version: &str, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.updating = false;
        if error.is::<crate::installer::InvalidDownload>()
            && matches!(&self.state.update, crate::state::Update::Ready { version: v, .. } if v == version)
        {
            self.state.update = crate::state::Update::Available(version.into());
            self.state.update_check.card_closed = None;
            self.settings_see_update(cx);
        }
        self.state.status = Status::Error(format!("Update: {error}"));
        cx.notify();
    }

    pub(super) fn update_clicked(&mut self, shown: &crate::state::Update, cx: &mut Context<Self>) {
        // A release may change between painting a button and handling its click.
        if shown != &self.state.update || self.updating {
            return;
        }
        match shown.clone() {
            crate::state::Update::Available(_) => {
                let cmds = self.state.download_update();
                self.send_all(cmds);
            }
            crate::state::Update::Ready { path, version } => {
                if self.contact_blocks_exit(cx) {
                    return;
                }
                let reader_editing = self.readers.iter().any(|(_, w)| {
                    w.read(cx).is_ok_and(|r| {
                        r.compose.as_deref().is_some_and(|c| {
                            let c = c.read(cx);
                            c.busy || c.is_edited(cx)
                        })
                    })
                });
                if reader_editing
                    || self.compose.as_deref().into_iter().chain(self.popped.iter().map(|p| &p.compose)).any(|c| {
                        let c = c.read(cx);
                        c.busy || c.is_edited(cx)
                    })
                {
                    self.state.status = Status::Error("Send or discard your message first, then restart.".into());
                } else if let Some((exe, _)) = self.installing.replaced.clone().filter(|(_, v)| *v == version) {
                    // Replaced already, the restart was called off: only restart. A newer
                    // version that came out since still has to be put in place.
                    self.restart_into(exe, version, cx);
                } else if let Some(replace) = self.installing.replace {
                    self.updating = true;
                    // Verify and replace the executable BEFORE stopping the engine or closing
                    // child windows, so a failure (e.g. non-writable install directory) leaves
                    // the running app and engine intact.
                    cx.spawn(async move |this, cx| {
                        let replaced = cx
                            .background_spawn({
                                let version = version.clone();
                                async move { replace(&path, &version) }
                            })
                            .await;
                        let exe = match replaced {
                            Ok(exe) => exe,
                            Err(e) => {
                                tracing::error!(error = %e, "update install failed");
                                let _ = this.update(cx, |view, cx| view.update_install_failed(&version, &e, cx));
                                return;
                            }
                        };
                        // With the window gone (locked), do not quit: the unlock window may hold
                        // drafts in memory. The new version starts with the next launch.
                        let _ = this.update(cx, |view, cx| {
                            view.installing.replaced = Some((exe.clone(), version.clone()));
                            view.restart_into(exe, version, cx);
                        });
                    })
                    .detach();
                } else {
                    tracing::info!("update install skipped in tests");
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// "⚠ 3" in the status bar when problems were noted; a click opens the list above it.
    pub(super) fn render_notices_chip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let notices = &self.state.notices;
        if notices.is_empty() {
            return None;
        }
        let unseen = notices.unseen();
        let label = if unseen > 0 { format!("⚠ {unseen} new") } else { format!("⚠ {}", notices.len()) };
        let chip = div()
            .id("notices")
            .debug_selector(|| "notices".into())
            .relative()
            .px_1()
            .rounded_sm()
            .cursor_pointer()
            .hover(|s| s.bg(Theme::selected()))
            .text_color(if unseen > 0 { Theme::error() } else { Theme::muted() })
            .child(label)
            .on_click(cx.listener(|view, _, _, cx| {
                view.notices_open = !view.notices_open;
                view.state.notices.mark_seen();
                cx.notify();
            }));
        Some(chip.when(self.notices_open, |chip| {
            chip.child(
                div().absolute().left_0().bottom(scaled(STATUS_BAR_H)).child(gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(self.render_notices_list(cx)),
                )),
            )
        }))
    }

    pub(super) fn render_notices_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.state.notices.iter().map(|n| {
            div()
                .flex()
                .gap_2()
                .py_1()
                .child(div().flex_none().text_color(Theme::muted()).child(n.at.format("%H:%M").to_string()))
                .child(div().text_color(Theme::text()).child(n.text.clone()))
        });
        div()
            .id("notices-list")
            .debug_selector(|| "notices-list".into())
            .occlude()
            .w(px(460.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p_2()
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::border())
            .rounded_md()
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .pb_1()
                    .child(div().flex_1().text_color(Theme::bright()).child("Recent problems"))
                    .child(
                        div()
                            .id("notices-clear")
                            .debug_selector(|| "notices-clear".into())
                            .px_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(Theme::selected()))
                            .child("Clear")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.notices.clear();
                                if matches!(view.state.status, Status::Error(_)) {
                                    view.state.status = Status::Ok("Problems cleared".into());
                                }
                                view.notices_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
    }
}
