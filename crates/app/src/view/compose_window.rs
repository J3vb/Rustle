//! "Own window": a message being written moves out of the main window, so mail can be read beside it.

use gpui::{
    Bounds, Context, Entity, Subscription, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, px,
    size,
};

use super::*;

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
                        let kept = closing.update(cx, |c, cx| !c.busy && c.save_draft(cx));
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
                        }
                    }
                    Err(e) => {
                        // No window: it goes back into the main window, nothing is lost.
                        tracing::error!(error = %e, "could not open a window for the message");
                        view.state.status = Status::Error(format!("Could not open the window: {e}"));
                        view.popped.retain(|p| p.compose != compose);
                        view.show_compose(compose, cx);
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
