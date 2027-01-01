//! The window shown when Rustle cannot open the mail at start: why, what to do, the log
//! folder and "Try again". Without it a release build just ends, with nothing to see.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, FocusHandle, Focusable, FontWeight, SharedString, Task, Window, div, px};

use crate::account_form::button;
use crate::icons::Icon;
use crate::theme::{Theme, scaled};
use crate::view::card_tile;

/// Why the mail could not be opened, and what the user can do, in plain words.
pub fn reason(e: &anyhow::Error) -> (String, &'static str) {
    let text = format!("{e:#}").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    let (why, do_this) = if has(&["disk is full", "disk full", "no space", "not enough space"]) {
        ("The disk is full.", "Free some space, then try again.")
    } else if has(&["database is locked", "database is busy"]) {
        ("Another program is using your mail.", "Close other copies of Rustle, or restart the PC.")
    } else if has(&["newer than this version"]) {
        ("A newer Rustle opened your mail last.", "Install the newest version of Rustle.")
    } else if has(&["malformed", "not a database", "corrupt"]) {
        ("The mail database is damaged.", "Keep the files. The log folder says more.")
    } else if has(&["database key is damaged"]) {
        ("The saved key to your mail is damaged.", "Restart the PC, then try again.")
    } else if has(&["database key could not be read"]) {
        if cfg!(windows) {
            ("Windows did not give Rustle the key to your mail.", "Sign out of Windows and in again.")
        } else {
            // The keyring is only looked for once per run, so "Try again" is not enough.
            (
                "The system keyring did not give Rustle the key to your mail.",
                "Unlock GNOME Keyring or KWallet, then close Rustle and open it again.",
            )
        }
    } else if has(&["access is denied", "permission denied", "readonly database", "unable to open database"]) {
        ("Rustle may not use its folder.", "Check your antivirus and folder access, then try again.")
    } else {
        return (e.root_cause().to_string(), "Try again. The log folder says more.");
    };
    (why.into(), do_this)
}

/// Opens the mail again; the task ends once a window is open, or with why not.
pub type Retry = Rc<dyn Fn(&mut App) -> Task<anyhow::Result<()>>>;

pub struct StartFailedView {
    why: SharedString,
    do_this: &'static str,
    log_dir: PathBuf,
    retry: Retry,
    busy: bool,
    focus: FocusHandle,
}

impl StartFailedView {
    pub fn new(error: &anyhow::Error, log_dir: PathBuf, retry: Retry, cx: &mut Context<Self>) -> Self {
        let (why, do_this) = reason(error);
        Self { why: why.into(), do_this, log_dir, retry, busy: false, focus: cx.focus_handle() }
    }

    fn try_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let opening = (self.retry)(cx);
        cx.spawn_in(window, async move |this, cx| {
            let opened = opening.await;
            let _ = this.update_in(cx, |view, window, cx| match opened {
                Ok(()) => window.remove_window(),
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "Rustle still cannot start");
                    let (why, do_this) = reason(&e);
                    (view.why, view.do_this, view.busy) = (why.into(), do_this, false);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_logs(&self) {
        if let Err(e) = crate::support_bundle::open_folder(&self.log_dir) {
            tracing::warn!(error = %e, "could not open the log folder");
        }
    }
}

impl Focusable for StartFailedView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for StartFailedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line = |label: &'static str, text: SharedString| {
            div()
                .flex()
                .gap_2()
                .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(label))
                .child(div().flex_1().min_w_0().child(text))
        };
        let card = div()
            .w(scaled(440.))
            .max_w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(8.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::hover())
            .text_sm()
            .child(
                div().flex().items_center().gap_3().child(card_tile(Icon::Warning, Theme::error())).child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Theme::bright())
                        .child("Rustle cannot open your mail"),
                ),
            )
            .child(
                div()
                    .debug_selector(|| "start-failed-why".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(line("Why:", self.why.clone()))
                    .child(line("Your mail:", "Not deleted.".into()))
                    .child(line("Do this:", self.do_this.into())),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("start-failed-logs", "Open log folder", false)
                            .on_click(cx.listener(|this, _, _, _| this.open_logs())),
                    )
                    .child(button("start-failed-close", "Close", false).on_click(|_, _, cx| cx.quit()))
                    .child(
                        button("start-failed-retry", if self.busy { "Opening…" } else { "Try again" }, true)
                            .on_click(cx.listener(|this, _, window, cx| this.try_again(window, cx))),
                    ),
            );
        div()
            .id("start-failed")
            .role(gpui::Role::AlertDialog)
            .aria_label("Rustle cannot open your mail")
            .debug_selector(|| "start-failed".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(Theme::bg())
            .font_family(Theme::font_family())
            .text_color(Theme::text())
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    /// Review 22 Dec 2026 (D1): a start that failed showed nothing at all.
    #[test]
    fn each_kind_of_failure_says_why_in_plain_words() {
        let why = |text: &str| reason(&anyhow::anyhow!("{text}").context("could not open the mail")).0;
        assert_eq!(why("database error: database or disk is full"), "The disk is full.");
        assert_eq!(why("database error: database is locked"), "Another program is using your mail.");
        assert_eq!(
            why("file error: database schema version 70 is newer than this version of Rustle supports"),
            "A newer Rustle opened your mail last."
        );
        assert_eq!(why("database error: database disk image is malformed"), "The mail database is damaged.");
        assert_eq!(why("the saved database key is damaged: short"), "The saved key to your mail is damaged.");
        assert_eq!(why("something odd"), "something odd");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_missing_keyring_does_not_give_windows_advice() {
        let (why, do_this) = reason(&anyhow::anyhow!("the database key could not be read or saved"));
        assert!(!format!("{why} {do_this}").contains("Windows"), "{why} {do_this}");
        assert!(do_this.contains("keyring") || do_this.contains("Keyring"), "{do_this}");
    }

    #[gpui::test]
    fn try_again_shows_the_new_reason(cx: &mut TestAppContext) {
        let retry: Retry = Rc::new(|_| Task::ready(Err(anyhow::anyhow!("database is locked"))));
        let (view, cx) =
            cx.add_window_view(|_, cx| StartFailedView::new(&anyhow::anyhow!("disk full"), PathBuf::new(), retry, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("start-failed-why").is_some());
        view.update_in(cx, |view, window, cx| view.try_again(window, cx));
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert_eq!(view.why, "Another program is using your mail.");
            assert!(!view.busy);
        });
    }
}
