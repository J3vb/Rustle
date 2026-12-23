//! Unsubscribe: a mail from a mailing list gets a small bar with an Unsubscribe button.
//! A card says what will happen, and only then Rustle acts: a one-click request
//! (RFC 8058) through the engine, a short mail through the outbox, or the list's web
//! page in the browser (through `open_link`, with its link checks). Not offered for mail in Junk:
//! answering spam tells the sender the address is read.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_domain::{Address, FolderRole, MessageBody, MessageId, OutgoingDraft};
use rustle_engine::Command;
use rustle_protocol::unsubscribe::{MailtoParts, mailto, one_click_target};

use super::{MailView, hint_button};
use crate::account_form::button;
use crate::state::Status;
use crate::theme::{Theme, scaled};

/// How Rustle will unsubscribe, best way first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Way {
    /// One POST to this address; the name is the site that gets it.
    OneClick { url: String, site: String },
    /// A short mail to the list.
    Mail(MailtoParts),
    /// The list's own page, opened in the browser. The name is its site.
    Web { url: String, site: String },
}

/// The longest subject of an unsubscribe mail: the mail chooses it, the user sees it.
const MAX_SUBJECT: usize = 120;
/// The text of every unsubscribe mail. The mail's own `body=` is not used: it could
/// make the user's account send words the user never read.
const MAIL_TEXT: &str = "unsubscribe";

/// The best way a mail offers, if any.
pub(crate) fn way_of(body: &MessageBody) -> Option<Way> {
    let u = body.unsubscribe.as_ref()?;
    if let Some(url) = &u.one_click
        && let Some(site) = one_click_target(url)
    {
        return Some(Way::OneClick { url: url.clone(), site });
    }
    if let Some(mut parts) = u.mail.as_deref().and_then(mailto) {
        parts.subject = parts.subject.chars().take(MAX_SUBJECT).collect();
        parts.body = MAIL_TEXT.into();
        return Some(Way::Mail(parts));
    }
    let url = u.web.clone()?;
    let site = url::Url::parse(&url).ok()?.host_str()?.to_string();
    Some(Way::Web { url, site })
}

impl Way {
    fn explain(&self) -> String {
        match self {
            Way::OneClick { site, .. } => {
                format!("Rustle tells {site} that you want no more mail from this list. Nothing else is sent.")
            }
            Way::Mail(parts) => format!(
                "Rustle sends a short mail from your account to {}, with the subject \"{}\" and the text \"{}\".",
                parts.to, parts.subject, parts.body
            ),
            Way::Web { site, .. } => format!("The list's page on {site} opens in your browser. Finish there."),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Way::OneClick { .. } => "one_click",
            Way::Mail(_) => "mail",
            Way::Web { .. } => "web",
        }
    }
}

// Match a DNS name in its Unicode or ASCII form without changing the address
// configured for sending. Keep the existing case-insensitive local-part rule.
fn same_delivery_address(alias: &str, recipient: &str) -> bool {
    let alias = alias.trim().to_lowercase();
    let recipient = recipient.trim().to_lowercase();
    if alias == recipient {
        return true;
    }
    let (Some((a, first)), Some((b, second))) = (alias.rsplit_once('@'), recipient.rsplit_once('@')) else {
        return false;
    };
    if a != b || first.contains('%') || second.contains('%') {
        return false;
    }
    matches!(
        (url::Host::parse(first), url::Host::parse(second)),
        (Ok(url::Host::Domain(x)), Ok(url::Host::Domain(y))) if x == y
    )
}

fn delivery_alias(aliases: &[Address], to: &[Address], cc: &[Address]) -> Option<Address> {
    to.iter().chain(cc).find_map(|r| aliases.iter().find(|a| same_delivery_address(&a.email, &r.email))).cloned()
}

impl MailView {
    fn in_junk(&self, id: MessageId) -> bool {
        let folder = self.message_summary(id).map(|m| m.folder_id);
        folder.and_then(|f| self.state.folder(f)).is_some_and(|f| f.role == Some(FolderRole::Junk))
    }

    /// The bar above the text of a list mail.
    pub(super) fn render_unsubscribe_bar(
        &self,
        id: MessageId,
        body: &MessageBody,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let way = way_of(body)?;
        if self.in_junk(id) {
            return None;
        }
        if let Way::OneClick { site, .. } = &way
            && self.state.pending_unsubscribe.contains(&id)
        {
            return Some(
                div()
                    .debug_selector(|| "unsubscribe-wait".into())
                    .mb_3()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(format!("Asking {site} to unsubscribe you…")),
            );
        }
        Some(
            div()
                .debug_selector(|| "unsubscribe-bar".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .mb_3()
                .text_xs()
                .text_color(Theme::muted())
                .child("This mail comes from a mailing list.")
                .child(hint_button("unsubscribe", "Unsubscribe", "").debug_selector(|| "unsubscribe".into()).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.unsubscribe_ask = Some((id, way.clone()));
                        this.pending_focus = Some(this.focus.clone());
                        cx.notify();
                    }),
                )),
        )
    }

    /// The user answered the card. `go`: unsubscribe now.
    pub(super) fn close_unsubscribe(&mut self, go: bool, cx: &mut Context<Self>) {
        let Some((id, way)) = self.unsubscribe_ask.take() else { return };
        cx.notify();
        if !go {
            return;
        }
        tracing::info!(mail = id.0, way = way.kind(), "unsubscribe asked");
        match way {
            Way::OneClick { url, .. } => {
                if !self.state.begin_unsubscribe(id) {
                    return;
                }
                if !self.engine.unsubscribe(id, url) {
                    self.state.apply_event(&rustle_engine::Event::Unsubscribed {
                        message: id,
                        error: Some("could not start the request".into()),
                    });
                }
            }
            Way::Mail(parts) => {
                let Some(account) = self.account_of_message(id).map(|a| a.id) else {
                    self.state.status =
                        Status::Error("Could not unsubscribe: the account of this mail is gone.".into());
                    return;
                };
                let Some(message) = self.message_summary(id) else { return };
                let aliases = match self.state.store().aliases(account) {
                    Ok(aliases) => aliases,
                    Err(e) => {
                        self.state.status = Status::Error(format!("Could not read send-as addresses: {e}"));
                        return;
                    }
                };
                let cc = match &self.state.body {
                    crate::state::BodyView::Ready(open, body) if *open == id => body.cc.as_slice(),
                    _ => {
                        self.state.status = Status::Error("Reopen the original mail to unsubscribe.".into());
                        return;
                    }
                };
                let draft = OutgoingDraft {
                    from: delivery_alias(&aliases, &message.to, cc),
                    to: vec![parts.to],
                    subject: parts.subject,
                    body: parts.body,
                    ..Default::default()
                };
                if self.offer_direct_send(Command::Send { account, draft, source: None }, cx) {
                    self.state.status = Status::Ok("Unsubscribe mail is in the outbox.".into());
                }
            }
            Way::Web { url, .. } => self.open_link(&url, cx),
        }
    }

    pub(super) fn render_unsubscribe_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (_, way) = self.unsubscribe_ask.as_ref()?;
        let go_label = if matches!(way, Way::Web { .. }) { "Open the page" } else { "Unsubscribe" };
        let card = div()
            .id("unsubscribe-card")
            .debug_selector(|| "unsubscribe-card".into())
            .w(scaled(440.))
            .max_w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(6.))
            .border_1()
            .border_color(Theme::border())
            .bg(Theme::sidebar())
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child("Unsubscribe from this list?"),
            )
            .child(div().text_sm().child(way.explain()))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("unsubscribe-cancel", "Cancel", false)
                            .on_click(cx.listener(|this, _, _, cx| this.close_unsubscribe(false, cx))),
                    )
                    .child(
                        button("unsubscribe-go", go_label, true)
                            .on_click(once(cx.listener(|this, _, _, cx| this.close_unsubscribe(true, cx)))),
                    ),
            );
        Some(
            div()
                .id("unsubscribe-overlay")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsubscribe_matches_the_ascii_and_unicode_forms_of_a_domain() {
        let aliases = crate::compose_logic::parse_aliases("Info <info@müller.de>", "me@example.org").unwrap();
        let delivered = [Address { name: None, email: "info@xn--mller-kva.de".into() }];
        assert_eq!(delivery_alias(&aliases, &delivered, &[]), Some(aliases[0].clone()));
        assert_eq!(delivery_alias(&delivered, &[], &aliases), Some(delivered[0].clone()));
    }

    #[test]
    fn unsubscribe_matches_unicode_case_in_delivery_aliases() {
        let aliases = crate::compose_logic::parse_aliases("Info <info@müller.de>", "me@example.org").unwrap();
        let delivered = [Address { name: None, email: "info@MÜLLER.de".into() }];
        assert_eq!(delivery_alias(&aliases, &delivered, &[]), Some(aliases[0].clone()));
        assert_eq!(delivery_alias(&aliases, &[], &delivered), Some(aliases[0].clone()));
    }

    #[test]
    fn unsubscribe_uses_only_configured_aliases_and_prefers_to_over_cc() {
        let addr = |email: &str| Address { name: None, email: email.to_string() };
        let aliases = [addr("shop@example.org"), addr("info@example.org")];
        let cc = [addr("SHOP@example.org")];
        assert_eq!(delivery_alias(&aliases, &[], &cc), Some(aliases[0].clone()));
        assert_eq!(delivery_alias(&aliases, &aliases[1..], &cc), Some(aliases[1].clone()));
        assert_eq!(delivery_alias(&aliases, &[addr("other@example.org")], &[]), None);
    }
}
