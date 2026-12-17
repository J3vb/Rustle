//! Safe links: a web link from a mail that looks like a trick (it shows one site and goes
//! to another, hides its site, is a bare IP address or uses look-alike letters) is not
//! opened at once. A card says where it really goes, and the user chooses. The checks
//! live in `rustle_protocol::safelink`.

use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_protocol::safelink::{self, LinkCheck};

use super::MailView;
use crate::account_form::button;
use crate::state::BodyView;
use crate::theme::{Theme, scaled};

/// A link that waits for the user's choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkWarning {
    pub(crate) url: String,
    pub(crate) check: LinkCheck,
}

impl MailView {
    /// Open a web link in the browser, as a clean address only.
    pub(super) fn open_web_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(url) = rustle_protocol::safelink::clean_web_address(url) else {
            tracing::info!("a web link that is no clean address was not opened");
            return;
        };
        let url = url.as_str();
        tracing::info!("web link opened in browser");
        #[cfg(test)]
        if let Some(opened) = &mut self.opened_links {
            opened.push(url.to_string());
            return;
        }
        let opened = {
            let _starting = crate::spawn::lock();
            open::that_detached(url)
        };
        if let Err(e) = opened {
            self.state.status = crate::state::Status::Error(format!("Could not open the link: {e}"));
            cx.notify();
        }
    }

    /// The texts the open mail shows for links to `url`: in the clean view and in its own page.
    pub(super) fn shown_texts(&self, url: &str) -> Vec<String> {
        let mut texts: Vec<String> = Vec::new();
        if let BodyView::Ready(_, body) = &self.state.body {
            for line in &body.lines {
                let text: String =
                    line.spans.iter().filter(|s| s.link.as_deref() == Some(url)).map(|s| s.text.as_str()).collect();
                if !text.trim().is_empty() && !texts.contains(&text) {
                    texts.push(text);
                }
            }
        }
        if let Some((_, page)) = self.state.original_page() {
            for text in rustle_protocol::original::link_texts(page, url) {
                if !texts.contains(&text) {
                    texts.push(text);
                }
            }
        }
        texts
    }

    /// Check a web link before it opens. `Some`: the address to open now (the wrapped
    /// one for a wrapper link). `None`: a card asks first.
    pub(super) fn checked_link(&mut self, url: &str, cx: &mut Context<Self>) -> Option<String> {
        let check = safelink::check(url, &self.shown_texts(url));
        if check.is_fine() {
            return Some(check.open);
        }
        // The concern kinds only: no address, it can carry personal tokens.
        tracing::info!(concerns = ?check.concerns.iter().map(concern_name).collect::<Vec<_>>(), "link held back for a check");
        self.link_warning = Some(LinkWarning { url: check.open.clone(), check });
        cx.notify();
        None
    }

    pub(super) fn close_link_warning(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(warning) = self.link_warning.take() else { return };
        if open {
            tracing::info!("held back link opened by the user");
            self.open_web_link(&warning.url, cx);
        } else {
            tracing::info!("held back link not opened");
        }
        cx.notify();
    }

    pub(super) fn render_link_warning(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let warning = self.link_warning.as_ref()?;
        let site = warning.check.site.clone();
        let mut reasons = div().flex().flex_col().gap_1();
        for concern in &warning.check.concerns {
            reasons = reasons.child(div().text_sm().child(concern.explain(&site)));
        }
        let card = div()
            .id("link-warning")
            .debug_selector(|| "link-warning".into())
            .w(scaled(460.))
            .max_w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(6.))
            .border_1()
            .border_color(Theme::warn())
            .bg(Theme::sidebar())
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::warn())
                    .child("This link may not go where it says"),
            )
            .child(reasons)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(Theme::muted()).child("It really goes to"))
                    .child(
                        div()
                            .debug_selector(|| "link-warning-site".into())
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(Theme::bright())
                            .child(site),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("link-warning-open", "Open anyway", false)
                            .on_click(cx.listener(|this, _, _, cx| this.close_link_warning(true, cx))),
                    )
                    .child(
                        button("link-warning-cancel", "Don't open", true)
                            .on_click(cx.listener(|this, _, _, cx| this.close_link_warning(false, cx))),
                    ),
            );
        Some(
            div()
                .id("link-warning-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::hsla(0., 0., 0., 0.55))
                .child(card)
                .into_any_element(),
        )
    }
}

fn concern_name(c: &safelink::Concern) -> &'static str {
    match c {
        safelink::Concern::Mismatch { .. } => "mismatch",
        safelink::Concern::HiddenSite => "hidden_site",
        safelink::Concern::IpAddress => "ip_address",
        safelink::Concern::LookAlike => "look_alike",
    }
}
