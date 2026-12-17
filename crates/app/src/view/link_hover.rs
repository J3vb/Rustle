//! The small box under the mouse that says where a link, button or picture in a mail goes.
//!
//! The words come from `rustle_protocol::linktip`: the site in bold, the whole address
//! under it, and an orange warning when the safe-links checks find a trick. In the clean
//! view the box is GPUI's own tooltip. In the original look the web view lies on top of
//! GPUI, so the web view shows the box itself (`rustle_webpane::WebPane::show_tip`).

use gpui::{Context, FontWeight, SharedString, Window, div, px};
use rustle_protocol::linktip::{self, LinkTip};

use super::*;
use crate::theme::is_light;

/// How wide the box gets before its lines wrap, in pixels at Normal text size.
const MAX_WIDTH: f32 = 360.;

/// Colours of the box as `0xRRGGBB`: (background, line, text, address).
fn colors(warning: bool) -> (u32, u32, u32, u32) {
    match (warning, is_light()) {
        (false, false) => (0x23262d, 0x3a3f48, 0xffffff, 0xa3a9b3),
        (false, true) => (0xffffff, 0xb9bfc8, 0x1f2328, 0x646b76),
        (true, false) => (0x3a2710, 0xf59e0b, 0xfbbf4d, 0xb8a68f),
        (true, true) => (0xfff1dc, 0xa85a04, 0x7a3e00, 0x7a6550),
    }
}

/// The box as the web view shows it: one colour for all its text, the title in bold.
pub(super) fn web_tip(tip: &LinkTip) -> rustle_webpane::Tip {
    let (background, _, color, _) = colors(tip.warning.is_some());
    let text = match &tip.warning {
        Some(warning) if !tip.address.is_empty() => format!("{warning}\n{}", tip.address),
        Some(warning) => warning.clone(),
        None => tip.address.clone(),
    };
    rustle_webpane::Tip { title: tip.title.clone(), text, warning: tip.warning.is_some(), background, color }
}

/// The box in the clean view.
pub(super) struct LinkTipView {
    pub(super) tip: LinkTip,
    pub(super) font: SharedString,
}

impl Render for LinkTipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let warning = self.tip.warning.is_some();
        let (background, line, text, address) = colors(warning);
        let title = div()
            .flex()
            .items_center()
            .gap_1()
            .font_weight(FontWeight::BOLD)
            .when(warning, |d| d.child(icon(Icon::Spam, 12., gpui::rgb(text).into())))
            .child(self.tip.title.clone());
        div()
            .debug_selector(|| "link-tip".into())
            .flex()
            .flex_col()
            .gap(px(3.))
            .max_w(scaled(MAX_WIDTH))
            .px_2()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::rgb(line))
            .bg(gpui::rgb(background))
            .text_xs()
            .font_family(self.font.clone())
            .text_color(gpui::rgb(text))
            .child(title)
            .when_some(self.tip.warning.clone(), |d, w| d.child(div().child(w)))
            .when(!self.tip.address.is_empty(), |d| {
                d.child(div().text_color(gpui::rgb(address)).child(self.tip.address.clone()))
            })
    }
}

/// A link that leads nowhere has an empty box: GPUI's tooltip of a picture must be a view.
struct NoTip;

impl Render for NoTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The tooltip for a link in the clean view of `view`, for GPUI's `tooltip` builders.
pub(super) fn link_tip_view(view: &gpui::WeakEntity<MailView>, url: &str, cx: &mut gpui::App) -> Option<gpui::AnyView> {
    let view = view.upgrade()?;
    let mail = view.read(cx);
    let tip = mail.link_tip(url)?;
    let font = mail.font_family();
    Some(cx.new(|_| LinkTipView { tip, font }).into())
}

/// The same for a picture, which must always have a view.
pub(super) fn picture_tip_view(view: &gpui::WeakEntity<MailView>, url: &str, cx: &mut gpui::App) -> gpui::AnyView {
    link_tip_view(view, url, cx).unwrap_or_else(|| cx.new(|_| NoTip).into())
}

impl MailView {
    /// The words of the box for a link in the open mail. `None`: the link leads nowhere.
    pub(super) fn link_tip(&self, url: &str) -> Option<LinkTip> {
        linktip::link_tip(url, &self.shown_texts(url))
    }

    /// The mouse rests on a link in the original look (`None`: on no link any more).
    pub(super) fn page_link_hovered(&mut self, url: Option<&str>) {
        let super::web::Web::Ready(pane) = &self.web else { return };
        let tip = url.and_then(|u| self.link_tip(u)).map(|t| web_tip(&t));
        // Never wait on a web view that is busy: the next move of the mouse tries again.
        match pane.try_borrow_mut() {
            Ok(mut pane) => pane.show_tip(tip.as_ref()),
            Err(_) => tracing::debug!("web view busy, link box skipped"),
        }
    }
}
