//! "Own window": a message being written moves out of the main window, so mail can be read beside it.

use gpui::{
    Bounds, Context, Entity, Subscription, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, px,
    size,
};

use super::*;

const SEND_REFUSED: &str = "The mail engine did not accept the message. Please try again.";

/// When a message was handed to the engine and its answer has not come yet, in any window.
/// The answer does not say which message it is about, so one goes at a time.
struct SendingNow {
    pending: bool,
    editor: Option<gpui::WeakEntity<ComposeView>>,
}

impl gpui::Global for SendingNow {}

pub(super) fn sending_now(cx: &App) -> bool {
    cx.try_global::<SendingNow>().is_some_and(|s| s.pending)
}

pub(super) fn set_sending(on: bool, cx: &mut App) {
    cx.set_global(SendingNow { pending: on, editor: None });
}

/// The window around a message that is written on its own.
pub struct ComposeWindow {
    compose: Entity<ComposeView>,
    base_px: f32,
}

impl ComposeWindow {
    /// Save the draft held by this window when a lock closes it before tracking catches up.
    pub(super) fn save_draft(&self, cx: &mut App) {
        self.compose.update(cx, |c, cx| {
            c.save_draft(cx);
        });
    }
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
    /// No new window and no successful save. Stay in the lock and quit checks until shown again.
    waiting: bool,
    _sub: Subscription,
}

impl MailView {
    /// A message handed to the engine has no answer yet (other than `except`, the one
    /// asking). The answer does not say which message it is about, so every Send waits.
    pub(super) fn a_send_is_waiting(&self, except: Option<&Entity<ComposeView>>, cx: &App) -> bool {
        sending_now(cx)
            || self
                .compose
                .as_deref()
                .into_iter()
                .chain(self.popped.iter().map(|p| &p.compose))
                .any(|c| Some(c) != except && c.read(cx).busy)
    }

    /// Send an invitation answer or unsubscribe mail. Only an accepted command will get a reply.
    pub(super) fn offer_direct_send(&mut self, cmd: Command, cx: &mut Context<Self>) -> bool {
        if self.a_send_is_waiting(None, cx) {
            self.state.status = Status::Error("Another message is being sent. Try again in a moment.".into());
            cx.notify();
            return false;
        }
        let sender = match &cmd {
            Command::Send { account, .. } | Command::WriteInviteAnswer { account, .. } => Some(*account),
            _ => None,
        };
        if !self.engine.offer(cmd) {
            self.state.status = Status::Error(SEND_REFUSED.into());
            cx.notify();
            return false;
        }
        if self.reader {
            self.reader_send = sender.map(|account| (account, reader::Submission::Direct));
        }
        set_sending(true, cx);
        true
    }

    /// A slow attachment check still owns its answer. Only its host window can consume it.
    pub(super) fn finish_send(&self, cx: &mut App) -> Option<Entity<ComposeView>> {
        let sending = cx.try_global::<SendingNow>()?;
        let editor = sending.editor.as_ref().and_then(|owner| owner.upgrade());
        if let Some(view) = &editor
            && self.compose.as_deref() != Some(view)
            && !self.popped.iter().any(|p| &p.compose == view)
        {
            return None;
        }
        if sending.pending {
            set_sending(false, cx);
        }
        editor
    }

    /// What a message being written asks for, in the main window or in its own.
    pub(super) fn compose_event(&mut self, from: &Entity<ComposeView>, ev: &ComposeEvent, cx: &mut Context<Self>) {
        match ev {
            ComposeEvent::Send(cmd) => {
                // One at a time: the engine's answer does not say which message it is about.
                // Also across windows: a reply in a one-mail window counts too.
                if self.a_send_is_waiting(Some(from), cx) {
                    from.update(cx, |c, cx| {
                        c.set_error("Another message is being sent. Press Send again in a moment.".into(), cx)
                    });
                    return;
                }
                if let Command::Send { draft, .. } = &**cmd
                    && let Some(original) = draft.attachments_from
                    && let Some(why) = self.forward_not_cleared(original, cx)
                {
                    from.update(cx, |c, cx| c.set_error(why, cx));
                    return;
                }
                if self.offer_with_undo_delay((**cmd).clone()) {
                    if self.reader
                        && let Command::Send { account, draft, .. } = &**cmd
                    {
                        self.reader_send = Some((*account, reader::Submission::Reply(draft.send_at)));
                    }
                    cx.set_global(SendingNow { pending: true, editor: Some(from.downgrade()) });
                } else {
                    from.update(cx, |c, cx| c.set_error(SEND_REFUSED.into(), cx));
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
            ComposeEvent::Engine(cmd) => self.engine.send((**cmd).clone()),
        }
    }

    pub(super) fn close_compose_of(&mut self, compose: &Entity<ComposeView>, cx: &mut Context<Self>) {
        let forwarded = compose.read(cx).forwards_from();
        if self.compose.as_deref() == Some(compose) {
            self.close_compose(cx);
        } else {
            self.close_popped(compose, cx);
        }
        if let Some(original) = forwarded {
            self.release_forwarded(original, cx);
        }
    }

    pub(super) fn detach_compose(&mut self, cx: &mut Context<Self>) -> Option<Entity<ComposeView>> {
        let compose = self.compose.take()?.into_view();
        self.contacts.update(cx, |c, cx| c.set_write_blocked_by_draft(false, cx));
        self.pending_focus = Some(self.focus.clone());
        compose.update(cx, |c, cx| c.set_popped(true, cx));
        let sub =
            cx.subscribe(&compose, |this: &mut Self, from, ev: &ComposeEvent, cx| this.compose_event(&from, ev, cx));
        self.popped.push(Popped { compose: compose.clone(), window: None, waiting: false, _sub: sub });
        self.show_waiting_compose(cx);
        cx.notify();
        Some(compose)
    }

    /// Move the message being written to a window of its own.
    pub(super) fn pop_out_compose(&mut self, cx: &mut Context<Self>) {
        let Some(compose) = self.detach_compose(cx) else { return };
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
                        let Some((kept, cmds)) = closing.update(cx, |c, cx| c.save_draft_for_close(cx)) else {
                            return false;
                        };
                        let _ = main.update(cx, |view, cx| {
                            view.send_all(cmds);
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
            match opened.await {
                Ok(window) => {
                    let kept = this.update(cx, |view, cx| {
                        let keep = !view.away.away.locking
                            && if let Some(p) = view.popped.iter_mut().find(|p| p.compose == compose) {
                                p.window = Some(window);
                                true
                            } else {
                                false
                            };
                        cx.notify();
                        keep
                    });
                    if !kept.unwrap_or(false) {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
                Err(e) => {
                    let _ = this.update(cx, |view, cx| view.pop_out_failed(&compose, e.to_string(), cx));
                }
            }
        })
        .detach();
    }

    pub(super) fn pop_out_failed(&mut self, compose: &Entity<ComposeView>, error: String, cx: &mut Context<Self>) {
        // A lock or a completed send may already have taken care of this editor.
        let Some(at) = self.popped.iter().position(|p| &p.compose == compose) else { return };
        tracing::error!(%error, "could not open a window for the message");
        if self.compose.is_some() && compose.update(cx, |c, cx| !c.busy && c.save_draft(cx)) {
            self.popped.remove(at);
            self.state.status = Status::Error(format!("Could not open the window: {error}. Saved in Drafts."));
            self.refresh_drafts(cx);
            return;
        }
        self.popped[at].waiting = true;
        self.state.status = Status::Error(if self.compose.is_some() {
            "Another unsaved message will open when you close this one.".into()
        } else {
            format!("Could not open the window: {error}")
        });
        self.show_waiting_compose(cx);
        cx.notify();
    }

    /// Several recovered editors may need the same space when a full disk prevents both saves and new windows.
    pub(super) fn show_waiting_compose(&mut self, cx: &mut Context<Self>) {
        if self.compose.is_none()
            && !self.away.away.locking
            && let Some(at) = self.popped.iter().position(|p| p.waiting)
        {
            let editor = self.popped.remove(at).compose;
            self.show_compose(editor, cx);
        }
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
        for (_, reader) in &self.readers {
            let open = reader
                .read(cx)
                .is_ok_and(|r| r.compose.as_deref().is_some_and(|compose| compose.read(cx).draft_id() == Some(draft)));
            if open {
                let _ = reader.update(cx, |_, window, _| window.activate_window());
                self.show_drafts = false;
                cx.notify();
                return true;
            }
        }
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
                c.save_draft(cx);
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
