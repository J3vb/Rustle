//! "Own window": a message being written moves out of the main window, so mail can be read beside it.

use gpui::{
    Bounds, Context, Entity, Subscription, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, px,
    size,
};

use super::*;

/// When a message was handed to the engine and its answer has not come yet, in any window.
/// The answer does not say which message it is about, so one goes at a time.
struct SendingNow(Option<std::time::Instant>);

impl gpui::Global for SendingNow {}

/// No answer within this time: do not block sending any longer.
const SEND_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) fn sending_now(cx: &App) -> bool {
    cx.try_global::<SendingNow>().and_then(|s| s.0).is_some_and(|at| at.elapsed() < SEND_ANSWER_WAIT)
}

pub(super) fn set_sending(on: bool, cx: &mut App) {
    cx.set_global(SendingNow(on.then(std::time::Instant::now)));
}

/// The window around a message that is written on its own.
pub struct ComposeWindow {
    compose: Entity<ComposeView>,
    base_px: f32,
}

impl Render for ComposeWindow {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = px(self.base_px);
        if window.rem_size() != base {
            window.set_rem_size(base);
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(Theme::bg())
            .text_color(Theme::text())
            .font_family(Theme::font_family())
            .child(self.compose.clone())
    }
}

/// A message written in its own window, as the main window keeps track of it.
pub(super) struct Popped {
    pub(super) compose: Entity<ComposeView>,
    window: Option<WindowHandle<ComposeWindow>>,
    _sub: Subscription,
}

impl MailView {
    /// What a message being written asks for, in the main window or in its own.
    pub(super) fn compose_event(&mut self, from: &Entity<ComposeView>, ev: &ComposeEvent, cx: &mut Context<Self>) {
        match ev {
            ComposeEvent::Send(cmd) => {
                // One at a time: the engine's answer does not say which message it is about.
                // Also across windows: a reply in a one-mail window counts too.
                let other_busy = sending_now(cx)
                    || self
                        .compose
                        .iter()
                        .chain(self.popped.iter().map(|p| &p.compose))
                        .any(|c| c != from && c.read(cx).busy);
                if other_busy {
                    from.update(cx, |c, cx| {
                        c.set_error("Another message is being sent. Press Send again in a moment.".into(), cx)
                    });
                    return;
                }
                set_sending(true, cx);
                let cmd = (**cmd).clone();
                match &cmd {
                    Command::Send { draft, .. } if let Some(original) = draft.attachments_from => {
                        self.send_after_virus_check(from.clone(), cmd.clone(), original, cx)
                    }
                    _ => {
                        let cmd = self.with_undo_delay(cmd);
                        self.engine.send(cmd)
                    }
                }
            }
            ComposeEvent::Close { kept } => {
                if *kept {
                    self.state.status =
                        Status::Ok("Kept as a draft. The Drafts button at the top opens it again.".into());
                }
                self.close_compose_of(from, cx);
            }
            ComposeEvent::Discard => self.close_compose_of(from, cx),
            ComposeEvent::DraftSaved => self.refresh_drafts(cx),
            ComposeEvent::PopOut => self.pop_out_compose(cx),
        }
    }

    /// A forward carries the original mail's attachments along: they get the same
    /// virus check as a save, and a flagged one stops the send.
    pub(super) fn send_after_virus_check(
        &mut self,
        from: Entity<ComposeView>,
        cmd: Command,
        original: MessageId,
        cx: &mut Context<Self>,
    ) {
        let raw = match self.state.store().get_body(original) {
            Ok(Some(raw)) => raw,
            // Refused, not sent unchecked: the engine would download it and send
            // attachments nobody checked. Opening the mail downloads it.
            other => {
                if let Err(e) = other {
                    tracing::warn!(error = %e, "could not read the forwarded mail");
                }
                set_sending(false, cx);
                from.update(cx, |c, cx| {
                    c.set_error("The forwarded mail is not on this PC any more, so its attachments could not be checked. Open it once and try again.".into(), cx)
                });
                return;
            }
        };
        let span = self.attachment_span("forward_check", original, None);
        let task = crate::scan::on_own_thread(move || {
            let _span = span.entered();
            crate::scan::forwarded_in_time(raw)
        });
        cx.spawn(async move |this, cx| {
            let checked = task.await.unwrap_or_else(|| Err("the virus check stopped".into()));
            let _ = this.update(cx, |view, cx| match checked {
                // Closed or discarded while the check ran: it must not go out.
                Ok(_) if !view.still_sending(&from, cx) => {
                    tracing::info!("forward closed during its virus check; not sent");
                    set_sending(false, cx);
                }
                Ok(checked) => {
                    if !checked {
                        tracing::warn!("forwarded attachments not virus checked: no scanner answered");
                    }
                    let cmd = view.with_undo_delay(cmd);
                    view.engine.send(cmd);
                }
                Err(why) => {
                    set_sending(false, cx);
                    from.update(cx, |c, cx| c.set_error(why, cx));
                }
            });
        })
        .detach();
    }

    /// True while `compose` is still open (here or in its own window) and waits
    /// for its send.
    fn still_sending(&self, compose: &Entity<ComposeView>, cx: &App) -> bool {
        let open = self.compose.as_ref() == Some(compose) || self.popped.iter().any(|p| &p.compose == compose);
        open && compose.read(cx).busy
    }

    pub(super) fn close_compose_of(&mut self, compose: &Entity<ComposeView>, cx: &mut Context<Self>) {
        if self.compose.as_ref() == Some(compose) {
            self.close_compose(cx);
        } else {
            self.close_popped(compose, cx);
        }
    }

    /// Move the message being written to a window of its own.
    pub(super) fn pop_out_compose(&mut self, cx: &mut Context<Self>) {
        let Some(compose) = self.compose.take() else { return };
        self._compose_sub = None;
        self.pending_focus = Some(self.focus.clone());
        compose.update(cx, |c, cx| c.set_popped(cx));
        let sub =
            cx.subscribe(&compose, |this: &mut Self, from, ev: &ComposeEvent, cx| this.compose_event(&from, ev, cx));
        self.popped.push(Popped { compose: compose.clone(), window: None, _sub: sub });
        tracing::info!("message moved to its own window");

        let base_px = self.settings.text_size.base_px();
        let bounds = Bounds::centered(None, size(px(820.), px(720.)), cx);
        let title = compose.read(cx).window_title(cx);
        cx.spawn(async move |this, cx| {
            let main = this.clone();
            let shown = compose.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some(title.into()), ..Default::default() }),
                    ..Default::default()
                },
                move |window, cx| {
                    let focus = shown.read(cx).first_field(cx);
                    window.focus(&focus, cx);
                    // Closed with the X: what was written is kept as a draft.
                    let closing = shown.clone();
                    window.on_window_should_close(cx, move |_, cx| {
                        // While it is being handed to the Outbox the window stays; it closes itself after.
                        if closing.read(cx).busy {
                            return false;
                        }
                        let kept = closing.update(cx, |c, cx| c.save_draft(cx));
                        let _ = main.update(cx, |view, cx| {
                            view.forget_popped(&closing, cx);
                            if kept {
                                view.refresh_drafts(cx);
                            }
                        });
                        true
                    });
                    cx.new(|_| ComposeWindow { compose: shown, base_px })
                },
            );
            let opened = opened.await;
            let _ = this.update(cx, |view, cx| {
                match opened {
                    Ok(window) => {
                        if let Some(p) = view.popped.iter_mut().find(|p| p.compose == compose) {
                            p.window = Some(window);
                        } else {
                            // Sent or closed before its window was there.
                            let _ = window.update(cx, |_, window, _| window.remove_window());
                        }
                    }
                    Err(e) => {
                        // No window: it goes back into the main window, nothing is lost.
                        tracing::error!(error = %e, "could not open a window for the message");
                        view.state.status = Status::Error(format!("Could not open the window: {e}"));
                        view.popped.retain(|p| p.compose != compose);
                        if view.compose.is_some() {
                            // Another message is open there now: this one is kept as a draft.
                            if compose.update(cx, |c, cx| c.save_draft(cx)) {
                                view.state.status = Status::Error(format!(
                                    "Could not open the window: {e}. The message is kept as a draft."
                                ));
                            }
                            view.refresh_drafts(cx);
                        } else {
                            view.show_compose(compose, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The message in its own window is done: let go of it and close its window.
    pub(super) fn close_popped(&mut self, compose: &Entity<ComposeView>, cx: &mut Context<Self>) {
        let Some(at) = self.popped.iter().position(|p| &p.compose == compose) else { return };
        let gone = self.popped.remove(at);
        if let Some(window) = gone.window {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        self.refresh_drafts(cx);
    }

    /// A draft that is open in its own window comes to the front instead of opening twice.
    pub(super) fn raise_popped(&mut self, draft: DraftId, cx: &mut Context<Self>) -> bool {
        let Some(p) = self.popped.iter().find(|p| p.compose.read(cx).draft_id() == Some(draft)) else { return false };
        if let Some(window) = p.window {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
        self.show_drafts = false;
        cx.notify();
        true
    }

    /// New settings also count in the messages written in their own windows.
    pub(super) fn popped_take_settings(&mut self, new: &Settings, cx: &mut Context<Self>) {
        let (line_px, base_px) = (new.line_spacing.line_px(), new.text_size.base_px());
        for p in &self.popped {
            p.compose.update(cx, |c, cx| c.set_line_px(line_px, cx));
            if let Some(window) = p.window {
                let _ = window.update(cx, |w, _, cx| {
                    w.base_px = base_px;
                    cx.notify();
                });
            }
        }
    }

    /// Its window was closed with the X.
    fn forget_popped(&mut self, compose: &Entity<ComposeView>, cx: &mut Context<Self>) {
        self.popped.retain(|p| &p.compose != compose);
        cx.notify();
    }

    /// The main window closes: the messages in their own windows are kept as drafts and their windows close.
    pub fn close_popped_all(&mut self, cx: &mut Context<Self>) {
        for p in std::mem::take(&mut self.popped) {
            p.compose.update(cx, |c, cx| {
                if !c.busy {
                    c.save_draft(cx);
                }
            });
            if let Some(window) = p.window {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        }
    }

    /// The messages written in their own windows, with their windows once open.
    #[cfg(test)]
    pub fn popped_windows(&self) -> Vec<(Entity<ComposeView>, Option<WindowHandle<ComposeWindow>>)> {
        self.popped.iter().map(|p| (p.compose.clone(), p.window)).collect()
    }
}
