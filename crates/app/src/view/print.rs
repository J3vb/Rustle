//! Print a mail: a window of its own shows the mail as it goes on paper (its header
//! on top), and Windows' print window opens over it. The page is the same safe page as
//! the original look (no scripts, nothing from the internet), so printing needs the web
//! view and the button is only there where the web view is.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Bounds, Context, Pixels, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, canvas, div, px, size,
};
use rustle_domain::MessageId;
use rustle_webpane::{HasWindowHandle, Page, RawWindowHandle, WebPane};

use super::actions::{Act, Button};
use super::{MailView, WebMaker, format_date_long, hint_button};
use crate::icons::Icon;
use crate::state::{BodyView, Status};
use crate::theme::Theme;

/// Poll without blocking GPUI or the WebView2 message loop.
const PRINT_POLL: Duration = Duration::from_millis(100);
/// Allow a scanner retry, but a stalled scanner or download must not prevent printing the text.
const PICTURE_WAIT: Duration = Duration::from_secs(20);
const WAITING: &str = "Waiting for pictures before printing…";

impl MailView {
    /// The Print button for the open mail.
    pub(super) fn print_button(&self) -> Option<Button> {
        self.web_maker()?;
        Some(Button::new(Act::Print, "print", Icon::Printer, "Print", ""))
    }

    pub(super) fn print_open_mail(&mut self, cx: &mut Context<Self>) {
        if let BodyView::Ready(id, _) = &self.state.body {
            self.pending_print = Some(*id);
            self.sync_print(cx);
            if self.pending_print.is_some()
                && self.before_print.is_none()
                && !matches!(self.state.status, Status::Error(_))
            {
                self.before_print = Some(std::mem::replace(&mut self.state.status, Status::Ok(WAITING.into())));
                cx.notify();
            }
        }
    }

    /// Wait once per request. A retry or another click must not restart the clock.
    pub(super) fn sync_print(&mut self, cx: &mut Context<Self>) {
        self.try_print(false, cx);
        if self.pending_print.is_some() && self.print_timer.is_none() {
            self.print_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PICTURE_WAIT).await;
                let _ = this.update(cx, |view, cx| {
                    view.try_print(true, cx);
                    cx.notify();
                });
            }));
        }
    }

    /// Take one snapshot with only the pictures that have passed their checks,
    /// even at the deadline. Never fetch blocked pictures just because Print was pressed.
    fn try_print(&mut self, expired: bool, cx: &mut Context<Self>) {
        let Some(id) = self.pending_print else { return };
        let current = matches!(&self.state.body, BodyView::Ready(open, _) if *open == id)
            && self.state.reading().is_some_and(|m| m.id == id)
            && !self.is_locked(cx);
        if current
            && !expired
            && (self.engine.images_pending(id)
                || self.state.page_picture_names().iter().any(|src| self.print_picture_waiting(src)))
        {
            return;
        }
        self.pending_print = None;
        self.print_timer = None;
        if let Some(previous) = self.before_print.take()
            && matches!(&self.state.status, Status::Ok(text) if text == WAITING)
        {
            self.state.status = match previous {
                Status::Idle => Status::Ok("Ready".into()),
                other => other,
            };
        }
        if current {
            self.print_mail(id, cx);
        }
    }

    /// The page to print for the open mail `id`, and its window title.
    fn print_page(&self, id: MessageId) -> Option<(Page, SharedString)> {
        let BodyView::Ready(open, body) = &self.state.body else { return None };
        let m = self.state.reading().filter(|m| m.id == id && *open == id)?;
        let address = |a: &rustle_domain::Address| match &a.name {
            Some(name) if !name.trim().is_empty() => format!("{} <{}>", name.trim(), a.email),
            _ => a.email.clone(),
        };
        let header = [
            ("From", m.from.as_ref().map(address).unwrap_or_default()),
            ("To", m.to.iter().map(address).collect::<Vec<_>>().join(", ")),
            ("Cc", body.cc.iter().map(address).collect::<Vec<_>>().join(", ")),
            ("Date", format_date_long(m.date)),
        ];
        let subject = if m.subject.trim().is_empty() { "(no subject)" } else { m.subject.trim() };
        let original = self.state.original_page().filter(|(of, _)| *of == id).map(|(_, html)| html.clone());
        let html = rustle_protocol::original::print_page(subject, &header, original.as_deref(), &body.text);
        let files = if original.is_some() {
            self.state
                .page_picture_names()
                .iter()
                .filter(|src| self.picture_allowed(src))
                .filter_map(|src| {
                    let pic = self.state.pictures.get(src)?;
                    let mime = rustle_engine::images::drawable(&pic.data)?;
                    Some((rustle_protocol::original::picture_address(src), (mime.to_string(), pic.data.clone())))
                })
                .collect()
        } else {
            Default::default()
        };
        let page = Page {
            id: id.0 as u64,
            html: html.into(),
            policy: rustle_protocol::original::CONTENT_SECURITY_POLICY.to_string(),
            files,
        };
        Some((page, format!("Print: {subject} - Rustle").into()))
    }

    fn print_mail(&mut self, id: MessageId, cx: &mut Context<Self>) {
        let (Some(maker), Some((page, title))) = (self.web_maker(), self.print_page(id)) else { return };
        tracing::info!(mail = id.0, pictures = page.files.len(), "print window opens");
        let main = self.main.clone().unwrap_or_else(|| cx.entity().downgrade());
        let bounds = Bounds::centered(None, size(px(820.), px(900.)), cx);
        // The window is made after this click is done, not in the middle of it.
        cx.spawn(async move |this, cx| {
            let main_for_view = main.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some(title), ..Default::default() }),
                    ..Default::default()
                },
                move |window, cx| {
                    let parent = HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw());
                    let handle = Window::window_handle(window);
                    let view = cx.new(|cx| PrintView::new(page, maker, parent, handle, main_for_view, cx));
                    let closing = view.downgrade();
                    window.on_window_should_close(cx, move |_, cx| {
                        closing.update(cx, |view, cx| view.ready_to_close(cx)).unwrap_or(true)
                    });
                    view
                },
            );
            match opened.await {
                Ok(window) => {
                    let kept = this.update(cx, |view, cx| {
                        if view.store_if_unlocked(cx).is_none() {
                            return false;
                        }
                        view.print_windows.retain(|w| w.is_active(cx).is_some());
                        view.print_windows.push(window);
                        true
                    });
                    if !kept.unwrap_or(false) {
                        let _ = window.update(cx, |view, window, cx| {
                            if view.ready_to_close(cx) {
                                window.remove_window();
                            } else {
                                // The web view is still starting: hide the mail now, close after.
                                super::hide_deferred_window(window);
                            }
                        });
                    }
                }
                Err(e) => tracing::error!(error = %e, "could not open the print window"),
            }
        })
        .detach();
    }
}

enum PrintPane {
    Starting,
    Ready(Rc<RefCell<Box<dyn WebPane>>>),
    Closing,
    Closed,
    Failed,
}

pub(super) struct PrintView {
    page: Page,
    pane: PrintPane,
    note: SharedString,
    waiting_for_paint: bool,
    window: gpui::AnyWindowHandle,
    main: gpui::WeakEntity<MailView>,
}

impl PrintView {
    fn new(
        page: Page,
        maker: WebMaker,
        parent: Option<RawWindowHandle>,
        window: gpui::AnyWindowHandle,
        main: gpui::WeakEntity<MailView>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            // Making the web view lets window messages through; step out of this update first.
            cx.background_executor().spawn(async {}).await;
            let go_on = this.update(cx, |view, cx| {
                if view.is_locked(cx) || matches!(view.pane, PrintPane::Closing | PrintPane::Closed) {
                    view.pane = PrintPane::Closed;
                    let win = view.window;
                    let main = view.main.clone();
                    cx.defer(move |cx| {
                        let _ = win.update(cx, |_, window, _| window.remove_window());
                        let _ = main.update(cx, |main, cx| main.a_reader_closed(cx));
                    });
                    return false;
                }
                true
            });
            if !go_on.unwrap_or(false) {
                return;
            }
            // Links are not followed in the print window: nobody listens.
            let (links, _) = async_channel::bounded::<rustle_webpane::FromPage>(1);
            let made = maker(parent, links);
            let ready = this.update(cx, |view, cx| {
                if view.is_locked(cx) || matches!(view.pane, PrintPane::Closing | PrintPane::Closed) {
                    drop(made);
                    view.pane = PrintPane::Closed;
                    let win = view.window;
                    let main = view.main.clone();
                    cx.defer(move |cx| {
                        let _ = win.update(cx, |_, window, _| window.remove_window());
                        let _ = main.update(cx, |main, cx| main.a_reader_closed(cx));
                    });
                    return false;
                }
                match made {
                    Ok(mut pane) => match pane.show(&view.page) {
                        Ok(()) => {
                            view.pane = PrintPane::Ready(Rc::new(RefCell::new(pane)));
                            view.note = "Preparing print preview…".into();
                        }
                        Err(e) => view.failed(e),
                    },
                    Err(e) => view.failed(e),
                }
                cx.notify();
                matches!(view.pane, PrintPane::Ready(_))
            });
            if !matches!(ready, Ok(true)) {
                return;
            }
            // WebView2 can drop an outstanding callback when the initial blank
            // page is replaced. Retry a lost probe while this preview is open.
            let (send, receive) = async_channel::bounded(1);
            let mut retry_at = 0;
            for tick in 0..150 {
                cx.background_executor().timer(PRINT_POLL).await;
                let pending = this.update(cx, |view, cx| {
                    let PrintPane::Ready(pane) = &view.pane else { return false };
                    if view.is_locked(cx) {
                        return false;
                    }
                    if tick >= retry_at && receive.is_empty() {
                        let _ = pane.borrow().check_print_ready(send.clone());
                        retry_at = tick + 5;
                    }
                    match receive.try_recv() {
                        Ok(true) => {
                            view.waiting_for_paint = false;
                            view.note = "".into();
                            view.print(cx);
                            cx.notify();
                            false
                        }
                        Ok(false) => {
                            retry_at = tick + 1;
                            true
                        }
                        Err(_) => true,
                    }
                });
                if !pending.unwrap_or(false) {
                    return;
                }
            }
            let _ = this.update(cx, |view, cx| {
                if matches!(view.pane, PrintPane::Ready(_)) && !view.is_locked(cx) {
                    view.waiting_for_paint = false;
                    view.note = "Some pictures may be missing. Check the preview before choosing Print.".into();
                    cx.notify();
                }
            });
        })
        .detach();
        Self {
            page,
            pane: PrintPane::Starting,
            note: "Getting the page ready…".into(),
            waiting_for_paint: true,
            window,
            main,
        }
    }

    fn is_locked(&self, cx: &gpui::App) -> bool {
        self.main.upgrade().is_none_or(|m| m.read(cx).away.away.locking)
    }

    /// Drop the web view before the window closes, or defer closing until WebView2 finishes starting.
    pub(super) fn ready_to_close(&mut self, cx: &mut Context<Self>) -> bool {
        match self.pane {
            PrintPane::Closing => false,
            PrintPane::Starting => {
                self.pane = PrintPane::Closing;
                let win = self.window;
                let main = self.main.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(super::web::WAIT_FOR_WEB_BEFORE_CLOSING).await;
                    let _ = this.update(cx, |view, cx| {
                        if matches!(view.pane, PrintPane::Closing) {
                            view.pane = PrintPane::Closed;
                            cx.defer(move |cx| {
                                let _ = win.update(cx, |_, window, _| window.remove_window());
                                let _ = main.update(cx, |main, cx| main.a_reader_closed(cx));
                            });
                        }
                    });
                })
                .detach();
                false
            }
            PrintPane::Ready(_) | PrintPane::Failed | PrintPane::Closed => {
                self.pane = PrintPane::Closed;
                true
            }
        }
    }

    fn failed(&mut self, error: String) {
        tracing::warn!(%error, "no web view for printing");
        self.pane = PrintPane::Failed;
        self.note = format!("Printing does not work on this computer ({error}).").into();
    }

    fn print(&mut self, cx: &mut Context<Self>) {
        if self.waiting_for_paint || self.is_locked(cx) {
            return;
        }
        let PrintPane::Ready(pane) = &self.pane else { return };
        if let Err(e) = pane.borrow_mut().print() {
            tracing::warn!(error = %e, "could not open the print window");
            self.note = format!("Could not print: {e}").into();
            cx.notify();
        }
    }
}

impl Render for PrintView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = match &self.pane {
            PrintPane::Ready(pane) => Some(pane.clone()),
            _ => None,
        };
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(Theme::bar())
            .border_b_1()
            .border_color(Theme::border())
            .child(div().flex_1().text_xs().text_color(Theme::muted()).child(self.note.clone()))
            .child(
                hint_button("print-again", "Print", "")
                    .debug_selector(|| "print-again".into())
                    .on_click(cx.listener(|this, _, _, cx| this.print(cx))),
            )
            .child(hint_button("print-close", "Close", "").debug_selector(|| "print-close".into()).on_click(
                cx.listener(|this, _, window, cx| {
                    if this.ready_to_close(cx) {
                        window.remove_window();
                    }
                }),
            ));
        div().size_full().flex().flex_col().bg(gpui::white()).text_color(Theme::text()).child(bar).child(
            div().debug_selector(|| "print-page".into()).flex_1().child(
                canvas(
                    |_, _, _| (),
                    move |bounds: Bounds<Pixels>, _, _, _| {
                        if let Some(pane) = pane {
                            pane.borrow_mut().place(
                                f32::from(bounds.origin.x),
                                f32::from(bounds.origin.y),
                                f32::from(bounds.size.width),
                                f32::from(bounds.size.height),
                            );
                        }
                    },
                )
                .size_full(),
            ),
        )
    }
}
