//! The left column of the contacts screen: New contact, then where people come
//! from (all address books, one per account, the ones made in Rustle, people
//! from mail, everybody) and the groups made in Rustle. Also the round initials
//! the list and the card show for a person.

use gpui::prelude::*;
use gpui::{Context, FontWeight, Hsla, SharedString, Window, div, px, rgb};

use crate::contacts_state::Show;
use crate::contacts_view::ContactsView;
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};
use crate::view::initials;

const SOURCES_W: f32 = 220.;

/// The same person always gets the same colour.
fn avatar_color(label: &str) -> Hsla {
    const COLOURS: [u32; 6] = [0x3d59a1, 0x8a4b20, 0x4f6b2e, 0x6b4f9e, 0x1f6f7a, 0x8c3d52];
    let sum = label.chars().fold(0u32, |sum, c| sum.wrapping_mul(31).wrapping_add(c as u32));
    rgb(COLOURS[sum as usize % COLOURS.len()]).into()
}

/// A round badge with the person's initials, `size` pixels across.
pub fn avatar(label: &str, size: f32) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(scaled(size))
        .rounded_full()
        .bg(avatar_color(label))
        .text_color(rgb(0xffffff))
        .text_size(scaled(size * 0.36))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials(label))
}

/// One line on the left: an icon, a name and a count.
fn source_row(
    name: String,
    glyph: Icon,
    tint: Hsla,
    label: impl Into<SharedString>,
    count: Option<usize>,
    chosen: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(name.clone()))
        .debug_selector(move || name.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(9.))
        .h(scaled(30.))
        .px(px(10.))
        .rounded(px(5.))
        .cursor_pointer()
        .when(chosen, |d| d.bg(Theme::selected()).text_color(Theme::bright()))
        .when(!chosen, |d| d.text_color(Theme::text()).hover(|s| s.bg(Theme::hover())))
        .child(icon(glyph, 15., tint))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .when_some(count, |d, n| d.child(div().flex_none().text_xs().text_color(Theme::muted()).child(n.to_string())))
}

fn heading(text: &'static str) -> gpui::Div {
    div()
        .flex_none()
        .px(px(10.))
        .pt(px(14.))
        .pb(px(4.))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(Theme::muted())
        .child(text)
}

impl ContactsView {
    fn pick(&mut self, show: Show, window: &mut Window, cx: &mut Context<Self>) {
        self.set_show(show, window, cx);
    }

    fn pick_group(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_contact_first(cx) {
            return;
        }
        let Some(id) = self.own.groups.get(ix).map(|g| g.id) else { return };
        self.set_show(Show::Groups, window, cx);
        let next = self.own.groups.iter().position(|g| g.id == id);
        self.own.select_group(next, cx);
        cx.notify();
    }

    pub(crate) fn render_sources(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let now = self.state.show;
        let group_open = now == Show::Groups && self.own.form.is_none();
        let shows = |show: Show| now == show && self.own.form.is_none();
        let books: Vec<(usize, &(rustle_domain::AccountId, String), usize)> = self
            .accounts
            .iter()
            .enumerate()
            .map(|(ix, account)| (ix, account, self.state.count(Show::Account(account.0))))
            .filter(|(_, _, n)| *n > 0)
            .collect();
        let own = self.state.count(Show::Own);
        // A single populated book still identifies a sender when there are several accounts.
        let split = !books.is_empty() && (self.accounts.len() > 1 || own > 0);

        let mut col = div()
            .id("contacts-sources")
            .debug_selector(|| "contacts-sources".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(scaled(SOURCES_W))
            .h_full()
            .overflow_y_scroll()
            .px(px(8.))
            .pb(px(10.))
            .bg(Theme::sidebar())
            .border_r_1()
            .border_color(Theme::border())
            .text_sm()
            .child(
                div().flex_none().pt(px(12.)).pb(px(4.)).child(
                    div()
                        .id("contacts-new")
                        .debug_selector(|| "contacts-new".into())
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .h(scaled(32.))
                        .rounded(px(5.))
                        .bg(Theme::accent())
                        .text_color(Theme::bg())
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)))
                        .child(icon(Icon::Plus, 14., Theme::bg()))
                        .child("New contact"),
                ),
            )
            .child(heading("Address books"))
            .child(
                source_row(
                    "contacts-show-book".into(),
                    Icon::Book,
                    Theme::accent(),
                    if split { "All address books" } else { "Address book" },
                    Some(self.state.count(Show::Book)),
                    shows(Show::Book),
                )
                .on_click(cx.listener(|this, _, window, cx| this.pick(Show::Book, window, cx))),
            );
        if split {
            for (n, (ix, (id, email), count)) in books.into_iter().enumerate() {
                let id = *id;
                col = col.child(
                    source_row(
                        format!("contacts-show-account-{n}"),
                        Icon::Book,
                        Theme::account_tint(self.colours.of(email, ix)),
                        email.clone(),
                        Some(count),
                        shows(Show::Account(id)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.pick(Show::Account(id), window, cx))),
                );
            }
            if own > 0 {
                col = col.child(
                    source_row(
                        "contacts-show-own".into(),
                        Icon::Person,
                        Theme::muted(),
                        "Made in Rustle",
                        Some(own),
                        shows(Show::Own),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.pick(Show::Own, window, cx))),
                );
            }
        }
        col = col
            .child(heading("Other people"))
            .child(
                source_row(
                    "contacts-show-mail".into(),
                    Icon::Inbox,
                    Theme::muted(),
                    "From mail",
                    Some(self.state.count(Show::Mail)),
                    shows(Show::Mail),
                )
                .on_click(cx.listener(|this, _, window, cx| this.pick(Show::Mail, window, cx))),
            )
            .child(
                source_row(
                    "contacts-show-all".into(),
                    Icon::Globe,
                    Theme::muted(),
                    "Everybody",
                    Some(self.state.count(Show::All)),
                    shows(Show::All),
                )
                .on_click(cx.listener(|this, _, window, cx| this.pick(Show::All, window, cx))),
            )
            .child(heading("Groups"));
        for (ix, g) in self.own.groups.iter().enumerate() {
            let chosen = group_open && self.own.group_selected == Some(ix);
            col = col.child(
                source_row(
                    format!("contacts-group-{ix}"),
                    Icon::Group,
                    Theme::muted(),
                    g.name.clone(),
                    Some(g.members.len()),
                    chosen,
                )
                .on_click(cx.listener(move |this, _, window, cx| this.pick_group(ix, window, cx))),
            );
        }
        col.child(self.render_new_group(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_name_always_gets_the_same_colour() {
        assert_eq!(avatar_color("Ann Janssens"), avatar_color("Ann Janssens"));
        let colours: std::collections::HashSet<String> =
            ["Ann", "Bob", "Carl", "Dirk", "Els", "Femke", "Geert", "Hanna"]
                .iter()
                .map(|n| format!("{:?}", avatar_color(n)))
                .collect();
        assert!(colours.len() > 2, "names are spread over the colours");
    }
}
