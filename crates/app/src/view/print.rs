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
use crate::state::BodyView;
use crate::theme::Theme;

/// The print window opens when the page had a moment to load.
const SETTLE: Duration = Duration::from_millis(700);

impl MailView {
    /// The Print button for the open mail.
    pub(super) fn print_button(&self) -> Option<Button> {
        self.web_maker()?;
        let BodyView::Ready(..) = &self.state.body else { return None };
        Some(Button::new(Act::Print, "print", Icon::Printer, "Print", ""))
    }

    pub(super) fn print_open_mail(&mut self, cx: &mut Context<Self>) {
        if let BodyView::Ready(id, _) = &self.state.body {
            let id = *id;
            self.print_mail(id, cx);
        }
    }

    /// The page to print for the open mail `id`, and its window title.
    fn print_page(&self, id: MessageId) -> Option<(Page, SharedString)> {
        let BodyView::Ready(open, body) = &self.state.body else { return None };
        let m = self.state.selected().filter(|m| m.id == id && *open == id)?;
        let address = |a: &rustle_domain::Address| match &a.name {
            Some(name) if !name.trim().is_empty() => format!("{} <{}>", name.trim(), a.email),
            _ => a.email.clone(),
        };
        let header = [
            ("From", m.from.as_ref().map(address).unwrap_or_default()),
            ("To", m.to.iter().map(address).collect::<Vec<_>>().join(", ")),
            ("Date", format_date_long(m.date)),
        ];
        let subject = if m.subject.trim().is_empty() { "(no subject)" } else { m.subject.trim() };
        let original = self.state.original_page().filter(|(of, _)| *of == id).map(|(_, html)| html.clone());
        let html = rustle_protocol::original::print_page(subject, &header, original.as_deref(), &body.text);
        let files = if original.is_some() {
            self.state
                .page_picture_names()
                .iter()
                .filter_map(|src| {
                    let pic = self.state.pictures.get(src)?;
                    Some((rustle_protocol::original::picture_address(src), (pic.mime.clone(), pic.data.clone())))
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
        let bounds = Bounds::centered(None, size(px(820.), px(900.)), cx);
        // The window is made after this click is done, not in the middle of it.
        cx.spawn(async move |_, cx| {
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some(title), ..Default::default() }),
                    ..Default::default()
                },
                move |window, cx| {
                    let parent = HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw());
                    cx.new(|cx| PrintView::new(page, maker, parent, cx))
                },
            );
            if let Err(e) = opened.await {
                tracing::error!(error = %e, "could not open the print window");
            }
        })
        .detach();
    }
}

pub(super) struct PrintView {
    page: Page,
    pane: Option<Rc<RefCell<Box<dyn WebPane>>>>,
    note: SharedString,
}

impl PrintView {
    fn new(page: Page, maker: WebMaker, parent: Option<RawWindowHandle>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            // Making the web view lets window messages through; step out of this update first.
            cx.background_executor().spawn(async {}).await;
            // Links are not followed in the print window: nobody listens.
            let (links, _) = async_channel::bounded::<rustle_webpane::FromPage>(1);
            let made = maker(parent, links);
            let ready = this.update(cx, |view, cx| {
                match made {
                    Ok(mut pane) => match pane.show(&view.page) {
                        Ok(()) => {
                            view.pane = Some(Rc::new(RefCell::new(pane)));
                            view.note = "".into();
                        }
                        Err(e) => view.failed(e),
                    },
                    Err(e) => view.failed(e),
                }
                cx.notify();
                view.pane.is_some()
            });
            if !matches!(ready, Ok(true)) {
                return;
            }
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |view, cx| view.print(cx));
        })
        .detach();
        Self { page, pane: None, note: "Getting the page ready…".into() }
    }

    fn failed(&mut self, error: String) {
        tracing::warn!(%error, "no web view for printing");
        self.note = format!("Printing does not work on this computer ({error}).").into();
    }

    fn print(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = &self.pane else { return };
        if let Err(e) = pane.borrow_mut().print() {
            tracing::warn!(error = %e, "could not open the print window");
            self.note = format!("Could not print: {e}").into();
            cx.notify();
        }
    }
}

impl Render for PrintView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane.clone();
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
            .child(
                hint_button("print-close", "Close", "")
                    .debug_selector(|| "print-close".into())
                    .on_click(|_, window, _| window.remove_window()),
            );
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
