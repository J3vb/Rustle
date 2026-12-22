//! One page of a PDF attachment at its full size, over the whole window.
//!
//! While it shows it holds the keyboard: ← and → go through the pages, Esc closes it,
//! and the keys of the mail under it (Delete, Reply and the others) do nothing.
//! Ctrl and the wheel (or Ctrl and + / - / 0) zoom the page.

use gpui::{Context, KeyBinding, Pixels, Point, ScrollEvent, Window, actions, div, point, px};

use super::zoom::Zoom;
use super::*;

actions!(rustle_pdf, [PreviousPage, NextPage, ClosePage]);

const KEYS: &str = "PdfBig";
/// Room kept around the page.
const MARGIN: f32 = 16.;

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("left", PreviousPage, Some(KEYS)),
        KeyBinding::new("pageup", PreviousPage, Some(KEYS)),
        KeyBinding::new("right", NextPage, Some(KEYS)),
        KeyBinding::new("pagedown", NextPage, Some(KEYS)),
        KeyBinding::new("escape", ClosePage, Some(KEYS)),
        KeyBinding::new("ctrl-=", ZoomIn, Some(KEYS)),
        KeyBinding::new("ctrl-+", ZoomIn, Some(KEYS)),
        KeyBinding::new("ctrl--", ZoomOut, Some(KEYS)),
        KeyBinding::new("ctrl-0", ZoomReset, Some(KEYS)),
    ]
}

/// Which PDF page is shown big: the place of the page among the drawn ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PdfBig {
    pub(super) message: MessageId,
    pub(super) attachment: usize,
    pub(super) page: usize,
    /// On top of the fitted size. Stays from page to page until the view closes.
    pub(super) zoom: Zoom,
}

/// The size to draw a page of `width` × `height` in a window `window_w` wide: its own
/// size, or smaller when the window is narrower than the page.
pub(super) fn fitted_page(width: f32, height: f32, window_w: f32) -> (f32, f32) {
    let room = (window_w - 2. * MARGIN).max(80.);
    if width <= room { (width, height) } else { (room, height * room / width.max(1.)) }
}

/// Where to scroll so the spot of the page under `at` stays there when the page goes
/// from size `old` to size `new`. `at` is counted from the corner of the scroll area,
/// which is `view_w` wide.
fn anchored(at: Point<Pixels>, offset: Point<Pixels>, view_w: f32, old: (f32, f32), new: (f32, f32)) -> Point<Pixels> {
    // The corner of a page `w` wide: centred, or at the margin when it does not fit.
    let left = |w: f32| ((view_w - w) / 2.).max(MARGIN);
    let grown = new.0 / old.0.max(1.);
    let on_page = |at: Pixels, offset: Pixels, start: f32| (f32::from(at - offset) - start) * grown;
    let x = f32::from(at.x) - left(new.0) - on_page(at.x, offset.x, left(old.0));
    let y = f32::from(at.y) - MARGIN - on_page(at.y, offset.y, MARGIN);
    // An offset is how far the content is moved, so it is never above zero.
    point(px(x.min(0.)), px(y.min(0.)))
}

impl MailView {
    pub(super) fn show_pdf_big(&mut self, message: MessageId, attachment: usize, page: usize, cx: &mut Context<Self>) {
        tracing::debug!(message_id = message.0, attachment, page, "PDF page shown big");
        self.pdf_big = Some(PdfBig { message, attachment, page, zoom: Zoom::default() });
        self.pdf_big_scroll.set_offset(Point::default());
        self.pending_focus = Some(self.pdf_big_focus.clone());
        cx.notify();
    }

    /// The other page of the PDF that is shown big: `by` is -1 or +1.
    fn step_pdf_big(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(big) = &mut self.pdf_big else { return };
        let Some(PdfView::Ready { pages, .. }) = self.pdfs.get(&(big.message, big.attachment)) else { return };
        let next = big.page as isize + by;
        if next >= 0 && (next as usize) < pages.len() {
            big.page = next as usize;
            // Another page starts at its top.
            self.pdf_big_scroll.set_offset(Point::default());
            cx.notify();
        }
    }

    /// The size the big page is drawn at now, zoom and all.
    fn pdf_big_size(&self, window_w: f32) -> Option<(f32, f32)> {
        let big = self.pdf_big?;
        let PdfView::Ready { pages, .. } = self.pdfs.get(&(big.message, big.attachment))? else { return None };
        let page = pages.get(big.page)?;
        let (width, height) = fitted_page(page.width, page.height, window_w);
        Some((width * big.zoom.factor(), height * big.zoom.factor()))
    }

    /// Change the zoom of the big page, keeping what is under `at` (or else the middle
    /// of the view) where it is.
    fn zoom_pdf(
        &mut self,
        at: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Zoom) -> bool,
    ) {
        let window_w = f32::from(window.viewport_size().width);
        let Some(old) = self.pdf_big_size(window_w) else { return };
        let Some(big) = &mut self.pdf_big else { return };
        if !change(&mut big.zoom) {
            return;
        }
        let (message, attachment, percent) = (big.message, big.attachment, big.zoom.percent());
        let Some(new) = self.pdf_big_size(window_w) else { return };
        let view = self.pdf_big_scroll.bounds();
        let at = at.unwrap_or_else(|| view.center()) - view.origin;
        let offset = self.pdf_big_scroll.offset();
        self.pdf_big_scroll.set_offset(anchored(at, offset, f32::from(view.size.width), old, new));
        tracing::debug!(message_id = message.0, attachment, percent, "PDF page zoom");
        cx.notify();
    }

    /// Ctrl and the wheel zoom the page; the wheel alone scrolls it.
    fn zoom_pdf_by_wheel(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !e.modifiers.control {
            return;
        }
        cx.stop_propagation();
        self.zoom_pdf(Some(e.position), window, cx, |zoom| zoom.wheel(e.delta));
    }

    /// Close the big PDF page and give the keyboard back to the mail.
    fn close_pdf_big(&mut self) {
        if self.pdf_big.take().is_some() {
            self.pending_focus = Some(self.focus.clone());
        }
    }

    fn click_closes_pdf_big(&mut self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.close_pdf_big();
        cx.notify();
    }

    /// Before a frame is drawn: a big page whose mail is not what the window shows
    /// any more (another mail, the calendar, a reply being written) is closed. The
    /// keyboard goes to what took the mail's place when that asked for it, else to
    /// the mail. While the page stays, the keyboard stays with it.
    pub(super) fn check_pdf_big(&mut self) {
        let Some(big) = self.pdf_big else { return };
        let mail_is_open = matches!(&self.state.body, BodyView::Ready(id, _) if *id == big.message);
        let page_is_there = matches!(
            self.pdfs.get(&(big.message, big.attachment)),
            Some(PdfView::Ready { pages, .. }) if big.page < pages.len()
        );
        if !mail_is_open || !page_is_there || !self.shows_actions() {
            self.pdf_big = None;
            if self.pending_focus.as_ref().is_none_or(|asked| *asked == self.pdf_big_focus) {
                self.pending_focus = Some(self.focus.clone());
            }
        } else if self.pending_focus.as_ref() == Some(&self.focus) {
            // Something gave the keyboard back to the mail (a dialog that closed),
            // but the page still lies over it.
            self.pending_focus = Some(self.pdf_big_focus.clone());
        }
    }

    pub(super) fn render_pdf_big(&self, window_w: f32, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let big = self.pdf_big?;
        let PdfView::Ready { pages, total, .. } = self.pdfs.get(&(big.message, big.attachment))? else { return None };
        let page = pages.get(big.page)?;
        let BodyView::Ready(id, body) = &self.state.body else { return None };
        let att = body.attachments.iter().find(|a| a.index == big.attachment)?.clone();
        let id = *id;
        let place = match super::pdf_preview::pages_shown(pages, *total) {
            Some(which) => format!("Page {} of {total} ({} shown here)", page.number, which.to_lowercase()),
            None => format!("Page {} of {total}", page.number),
        };
        let (width, height) = self.pdf_big_size(window_w)?;
        let action = super::save_as::PreviewAction::for_name(&att.filename, "pdf", "Open in PDF app");
        let bar = div()
            .id("pdf-big-bar")
            .flex()
            .flex_none()
            // In a narrow window the buttons go to a second line.
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .w_full()
            .min_h(scaled(40.))
            .px_3()
            .py_1()
            .bg(Theme::bar())
            .border_b_1()
            .border_color(Theme::border())
            .text_xs()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .min_w_0()
                    .text_sm()
                    .text_color(Theme::bright())
                    .truncate()
                    .child(crate::attachments::display_name(&att.filename)),
            )
            .child(div().debug_selector(|| "pdf-big-place".into()).flex_none().text_color(Theme::muted()).child(place))
            .child(div().flex_1())
            .when(big.page > 0, |d| {
                d.child(
                    hint_button("pdf-big-previous", "‹ Previous", "←")
                        .flex_none()
                        .debug_selector(|| "pdf-big-previous".into())
                        .on_click(cx.listener(|this, _, _, cx| this.step_pdf_big(-1, cx))),
                )
            })
            .when(big.page + 1 < pages.len(), |d| {
                d.child(
                    hint_button("pdf-big-next", "Next ›", "→")
                        .flex_none()
                        .debug_selector(|| "pdf-big-next".into())
                        .on_click(cx.listener(|this, _, _, cx| this.step_pdf_big(1, cx))),
                )
            })
            .child(
                hint_button("pdf-big-open", action.label(), "")
                    .flex_none()
                    .debug_selector(|| "pdf-big-open".into())
                    .on_click(cx.listener(move |this, _, _, cx| action.run(this, id, att.clone(), cx))),
            )
            .child(
                hint_button("pdf-big-close", "Close", "Esc")
                    .flex_none()
                    .debug_selector(|| "pdf-big-close".into())
                    .on_click(cx.listener(Self::click_closes_pdf_big)),
            );
        Some(
            div()
                .id("pdf-big")
                .role(gpui::Role::Dialog)
                .aria_label("PDF preview")
                .debug_selector(|| "pdf-big".into())
                .key_context(KEYS)
                .track_focus(&self.pdf_big_focus)
                .on_action(cx.listener(|this, _: &PreviousPage, _, cx| this.step_pdf_big(-1, cx)))
                .on_action(cx.listener(|this, _: &NextPage, _, cx| this.step_pdf_big(1, cx)))
                .on_action(cx.listener(|this, _: &ClosePage, _, cx| {
                    this.close_pdf_big();
                    cx.notify();
                }))
                .on_action(
                    cx.listener(|this, _: &ZoomIn, window, cx| this.zoom_pdf(None, window, cx, |z| z.step(true))),
                )
                .on_action(
                    cx.listener(|this, _: &ZoomOut, window, cx| this.zoom_pdf(None, window, cx, |z| z.step(false))),
                )
                .on_action(cx.listener(|this, _: &ZoomReset, window, cx| this.zoom_pdf(None, window, cx, Zoom::reset)))
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .bg(gpui::hsla(0., 0., 0., 0.75))
                .on_click(cx.listener(Self::click_closes_pdf_big))
                .child(bar)
                .child(
                    div()
                        .id("pdf-big-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .track_scroll(&self.pdf_big_scroll)
                        .child(
                            // Fills the view and grows with the page, so that Ctrl and the
                            // wheel zoom anywhere in it and a wide page can be scrolled to.
                            div()
                                .id("pdf-big-canvas")
                                .flex()
                                .flex_col()
                                .items_center()
                                .w_full()
                                .min_w(px(width + 2. * MARGIN + 2.))
                                .min_h_full()
                                .py(px(MARGIN))
                                .on_scroll(cx.listener(Self::zoom_pdf_by_wheel))
                                .child(
                                    div()
                                        .id("pdf-big-page")
                                        .debug_selector(|| "pdf-big-page".into())
                                        .flex_none()
                                        .border_1()
                                        .border_color(Theme::border())
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .child(
                                            gpui::img(page.image.clone())
                                                .w(px(width))
                                                .h(px(height))
                                                .object_fit(gpui::ObjectFit::Contain),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_drawn_at_its_own_size_or_smaller_in_a_narrow_window() {
        assert_eq!(fitted_page(640., 905., 1280.), (640., 905.));
        assert_eq!(fitted_page(640., 905., 672.), (640., 905.), "it just fits");
        assert_eq!(fitted_page(640., 900., 352.), (320., 450.), "half the width, half the height");
        assert_eq!(fitted_page(640., 900., 10.), (80., 112.5), "never thinner than a strip");
    }

    #[test]
    fn zooming_keeps_the_spot_under_the_mouse() {
        let (small, big) = ((640., 900.), (1280., 1800.));
        // View 1000 wide: the page starts at x = 180. The mouse is 420 in and 200 down it.
        let at = point(px(600.), px(216.));
        // Twice as big the page starts at the margin, so that spot is 840 in and 400 down.
        let offset = anchored(at, Point::default(), 1000., small, big);
        assert_eq!(offset, point(px(-256.), px(-200.)));
        assert_eq!(anchored(at, offset, 1000., big, small), Point::default(), "and back again");
    }
}
