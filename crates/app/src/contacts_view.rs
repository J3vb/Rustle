//! The contacts screen: a list of people on the left, the selected person on
//! the right. Address books of accounts are read-only (they are changed where
//! they live: Google, Outlook, a CardDAV server); contacts and groups made in
//! Rustle are changed here (`contacts_edit.rs`).

use gpui::prelude::*;
use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use rustle_domain::AccountId;
use rustle_storage::{Person, Store};

use crate::contacts_state::{ContactsState, Show};
use crate::input::{Changed, TextInput};
use crate::theme::{Theme, scaled};

actions!(contacts, [PersonUp, PersonDown, WriteToPerson]);

pub fn key_bindings() -> Vec<KeyBinding> {
    // Not while typing in the contact form or a group box: there Enter saves.
    let ctx = Some("ContactsView && !ContactForm");
    vec![
        KeyBinding::new("up", PersonUp, ctx),
        KeyBinding::new("down", PersonDown, ctx),
        KeyBinding::new("enter", WriteToPerson, ctx),
    ]
}

/// What the main window is asked to do.
pub enum ContactsEvent {
    /// Start a new mail to this recipient (`Name <address>`).
    Write(String),
    /// Show the mail that went back and forth with this address.
    ShowMail(String),
}

const LIST_W: f32 = 380.;
const ROW_H: f32 = 46.;

/// The line under the name: which address books have this person, and whether
/// several entries were joined into this one.
pub(crate) fn source_line(p: &Person, accounts: &[(AccountId, String)]) -> String {
    let books: Vec<&str> = p
        .books
        .iter()
        .filter_map(|id| accounts.iter().find(|(a, _)| a == id).map(|(_, email)| email.as_str()))
        .collect();
    let mut line = match (p.in_book(), books.as_slice()) {
        (false, _) => "Not in an address book. Rustle knows this address from your mail.".to_string(),
        (true, []) if p.books.is_empty() => "Made in Rustle, kept on this PC.".to_string(),
        (true, []) => "In an address book.".to_string(),
        (true, [one]) => format!("In the address book of {one}."),
        (true, many) => format!("In the address books of {}.", many.join(" and ")),
    };
    if p.own.is_some() && !p.books.is_empty() {
        line.push_str(" You also made it in Rustle: that part can be changed here.");
    }
    if p.entries > 1 {
        line.push_str(&format!(" Shown once: {} entries of the same person are joined here.", p.entries));
    }
    line
}

/// A recipient as the To field takes it.
pub fn recipient(name: &str, email: &str) -> String {
    let name: String = name.chars().filter(|c| !matches!(c, '"' | '<' | '>' | '\\' | '\r' | '\n')).collect();
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case(email) {
        email.to_string()
    } else if name.contains([',', ';', '@', ':', '(', ')']) {
        format!("\"{name}\" <{email}>")
    } else {
        format!("{name} <{email}>")
    }
}

pub struct ContactsView {
    pub state: ContactsState,
    pub(crate) search: Entity<TextInput>,
    pub(crate) own: crate::contacts_edit::OwnContacts,
    _search_sub: Subscription,
    scroll: UniformListScrollHandle,
    /// Account id → its mail address, for "in the address book of …".
    accounts: Vec<(AccountId, String)>,
    /// The address that was copied last, to say so next to it.
    copied: Option<String>,
}

impl EventEmitter<ContactsEvent> for ContactsView {}

impl ContactsView {
    pub fn new(store: Store, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search by name or address", 0, cx));
        let search_sub = cx.subscribe(&search, |this: &mut Self, input, _: &Changed, cx| {
            let query = input.read(cx).text().to_string();
            this.state.set_query(&query);
            this.own.snap_group(&query);
            this.copied = None;
            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        });
        let accounts = Self::read_accounts(&store);
        let own = crate::contacts_edit::OwnContacts::new(store.clone(), cx);
        Self {
            own,
            state: ContactsState::new(store),
            search,
            _search_sub: search_sub,
            scroll: UniformListScrollHandle::new(),
            accounts,
            copied: None,
        }
    }

    fn read_accounts(store: &Store) -> Vec<(AccountId, String)> {
        store.list_accounts().unwrap_or_default().into_iter().map(|a| (a.id, a.config.email)).collect()
    }

    /// Typing goes to the search box; the arrow keys still move through the list.
    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }

    /// Contacts or mail changed: read everybody again.
    pub fn reload(&mut self, store: &Store, cx: &mut Context<Self>) {
        self.accounts = Self::read_accounts(store);
        self.state.reload();
        self.own.reload_groups();
        self.own.snap_group(self.state.query());
        cx.notify();
    }

    fn moved(&mut self, cx: &mut Context<Self>) {
        self.copied = None;
        self.own.error = None;
        if let Some(ix) = self.state.selected {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn person_up(&mut self, _: &PersonUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_groups() {
            return self.move_group(-1, cx);
        }
        self.state.move_selection(-1);
        self.moved(cx);
    }

    fn person_down(&mut self, _: &PersonDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_groups() {
            return self.move_group(1, cx);
        }
        self.state.move_selection(1);
        self.moved(cx);
    }

    fn write_to_person(&mut self, _: &WriteToPerson, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_groups() {
            return self.write_to_group(cx);
        }
        if let Some(p) = self.state.selected()
            && let Some(email) = p.emails.first()
        {
            cx.emit(ContactsEvent::Write(recipient(&p.name, email)));
        }
    }

    /// A click took the keyboard away from the search box: give it back, so
    /// typing and the arrow keys keep working.
    fn keep_typing(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.search.focus_handle(cx), cx);
    }

    fn set_show(&mut self, show: Show, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_typing(window, cx);
        self.state.set_show(show);
        self.own.form = None;
        self.own.confirm = None;
        self.own.error = None;
        if show == Show::Groups {
            self.own.reload_groups();
            self.own.snap_group(self.state.query());
        }
        self.copied = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn copy(&mut self, email: String, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_typing(window, cx);
        cx.write_to_clipboard(ClipboardItem::new_string(email.clone()));
        self.copied = Some(email);
        cx.notify();
    }

    #[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
    fn render_list(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (book, mail) = self.state.counts();
        let chip = |name: &'static str, label: String, show: Show, now: Show| {
            let chosen = show == now;
            div()
                .id(name)
                .debug_selector(move || name.to_string())
                .flex()
                .flex_none()
                .items_center()
                .h(scaled(26.))
                .px_2()
                .rounded(px(4.))
                .border_1()
                .text_xs()
                .cursor_pointer()
                .when(chosen, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
                .when(!chosen, |d| {
                    d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover()))
                })
                .child(label)
        };
        let now = self.state.show;
        let rows = self.state.len();
        let mut col = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(scaled(LIST_W))
            .h_full()
            .border_r_1()
            .border_color(Theme::border())
            .child(
                div()
                    .debug_selector(|| "contacts-search".into())
                    .flex_none()
                    .mx(px(10.))
                    .mt(px(10.))
                    .px_2()
                    .h(scaled(30.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(Theme::input_border())
                    .bg(Theme::bg())
                    .text_sm()
                    .child(self.search.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_1()
                    .px(px(10.))
                    .py(px(8.))
                    .child(
                        chip("contacts-show-book", format!("Address book ({book})"), Show::Book, now)
                            .on_click(cx.listener(|this, _, window, cx| this.set_show(Show::Book, window, cx))),
                    )
                    .child(
                        chip("contacts-show-mail", format!("From mail ({mail})"), Show::Mail, now)
                            .on_click(cx.listener(|this, _, window, cx| this.set_show(Show::Mail, window, cx))),
                    )
                    .child(
                        chip("contacts-show-all", "Everybody".to_string(), Show::All, now)
                            .on_click(cx.listener(|this, _, window, cx| this.set_show(Show::All, window, cx))),
                    )
                    .child(
                        chip("contacts-show-groups", format!("Groups ({})", self.groups_count()), Show::Groups, now)
                            .on_click(cx.listener(|this, _, window, cx| this.set_show(Show::Groups, window, cx))),
                    )
                    .child(
                        chip("contacts-new", "+ New contact".to_string(), Show::Groups, Show::All)
                            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx))),
                    ),
            );
        if now == Show::Groups {
            return col.child(self.render_group_list(cx));
        }
        if rows == 0 {
            let text = if self.state.has_query() {
                "Nobody fits what you typed."
            } else if now == Show::Book {
                "No address book yet. Gmail, Outlook and CardDAV address books come in by themselves after a sync."
            } else {
                "Nobody here yet."
            };
            return col.child(
                div()
                    .debug_selector(|| "contacts-empty".into())
                    .px(px(14.))
                    .py(px(10.))
                    .text_sm()
                    .text_color(Theme::muted())
                    .child(text),
            );
        }
        col = col.child(
            uniform_list(
                "contacts",
                rows,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|ix| {
                            let p = this.state.row(ix)?;
                            let selected = this.state.selected == Some(ix);
                            let more = p.emails.len().saturating_sub(1);
                            let address = match (p.emails.first(), more) {
                                (Some(first), 0) => first.clone(),
                                (Some(first), n) => format!("{first}  +{n}"),
                                (None, _) => String::new(),
                            };
                            let named = !p.name.trim().is_empty();
                            Some(
                                div()
                                    .id(("contact", ix))
                                    .debug_selector(move || format!("contact-{ix}"))
                                    .flex()
                                    .flex_col()
                                    .justify_center()
                                    .h(scaled(ROW_H))
                                    .px(px(14.))
                                    .border_b_1()
                                    .border_color(Theme::row_border())
                                    .cursor_pointer()
                                    .when(selected, |d| d.bg(Theme::selected()))
                                    .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.keep_typing(window, cx);
                                        this.state.select(ix);
                                        this.copied = None;
                                        this.own.error = None;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_sm()
                                            .text_color(Theme::bright())
                                            .child(p.label().to_string()),
                                    )
                                    .when(named, |d| {
                                        d.child(div().truncate().text_xs().text_color(Theme::muted()).child(address))
                                    }),
                            )
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0(),
        );
        col
    }

    fn render_person(&self, p: &Person, cx: &mut Context<Self>) -> gpui::Div {
        let link = |name: String, label: &'static str| {
            div()
                .id(SharedString::from(name.clone()))
                .debug_selector(move || name.clone())
                .flex_none()
                .px_2()
                .h(scaled(26.))
                .flex()
                .items_center()
                .rounded(px(3.))
                .border_1()
                .border_color(Theme::input_border())
                .text_xs()
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()))
                .child(label)
        };
        let source = source_line(p, &self.accounts);
        let mut pane = div()
            .debug_selector(|| "contact-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_2()
            .px(px(24.))
            .py(px(18.))
            .text_sm()
            .child(
                div()
                    .debug_selector(|| "contact-name".into())
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child(p.label().to_string()),
            )
            .child(
                div()
                    .debug_selector(|| "contact-source".into())
                    .pb_2()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(source),
            );
        for (n, email) in p.emails.iter().enumerate() {
            let to = recipient(&p.name, email);
            let (for_copy, for_mail) = (email.clone(), email.clone());
            let copied = self.copied.as_deref() == Some(email.as_str());
            pane = pane.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(move || format!("contact-address-{n}"))
                            .min_w(scaled(220.))
                            .text_color(Theme::text())
                            .child(email.clone()),
                    )
                    .child(
                        link(format!("contact-write-{n}"), "Write mail")
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::Write(to.clone())))),
                    )
                    .child(
                        link(format!("contact-mail-{n}"), "Show mail").on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::ShowMail(for_mail.clone()))),
                        ),
                    )
                    .child(
                        link(format!("contact-copy-{n}"), if copied { "Copied" } else { "Copy address" })
                            .on_click(cx.listener(move |this, _, window, cx| this.copy(for_copy.clone(), window, cx))),
                    ),
            );
        }
        let help = if p.books.is_empty() {
            "↑ ↓ move through the list, Enter writes a mail."
        } else {
            "↑ ↓ move through the list, Enter writes a mail. Names and addresses from an account's address book are \
             changed in the address book itself (Google, Outlook or your CardDAV server); Rustle shows them."
        };
        pane.child(self.render_person_extras(p, cx))
            .child(div().pt_3().text_xs().text_color(Theme::muted()).child(help))
    }
}

impl Render for ContactsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let person = self.state.selected().cloned();
        div()
            .id("contacts-view")
            .key_context("ContactsView")
            .on_action(cx.listener(Self::person_up))
            .on_action(cx.listener(Self::person_down))
            .on_action(cx.listener(Self::write_to_person))
            // A click anywhere on this screen leaves the keyboard in the search box
            // (without this the window itself would take it).
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.keep_typing(window, cx);
                    window.prevent_default();
                }),
            )
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.render_list(cx))
            .child(match (&self.own.form, person) {
                (Some(form), _) => self.render_form(form, cx),
                (None, _) if self.is_groups() => self.render_group(cx),
                (None, Some(p)) => self.render_person(&p, cx),
                (None, None) => div().flex_1(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_says_which_address_books_and_that_entries_were_joined() {
        let accounts =
            vec![(AccountId(1), "me@example.com".to_string()), (AccountId(2), "work@example.com".to_string())];
        let person = |books: &[i64], entries| Person {
            name: "Ann".into(),
            emails: vec!["ann@example.net".into()],
            books: books.iter().map(|b| AccountId(*b)).collect(),
            entries,
            score: 0,
            own: None,
        };
        assert_eq!(source_line(&person(&[1], 1), &accounts), "In the address book of me@example.com.");
        assert_eq!(
            source_line(&person(&[1, 2], 3), &accounts),
            "In the address books of me@example.com and work@example.com. \
             Shown once: 3 entries of the same person are joined here."
        );
        assert_eq!(source_line(&person(&[9], 1), &accounts), "In an address book.", "an account that is gone");
        assert!(source_line(&person(&[], 0), &accounts).starts_with("Not in an address book."));
        let own = Person { own: Some(4), ..person(&[], 1) };
        assert_eq!(source_line(&own, &accounts), "Made in Rustle, kept on this PC.");
    }

    #[test]
    fn a_recipient_is_written_so_the_to_field_reads_it_back() {
        assert_eq!(recipient("Ann Janssens", "ann@example.net"), "Ann Janssens <ann@example.net>");
        assert_eq!(recipient("", "bob@example.org"), "bob@example.org");
        assert_eq!(recipient("BOB@example.org", "bob@example.org"), "bob@example.org", "a name that is the address");
        assert_eq!(recipient("Peeters, Bob", "bob@example.org"), "\"Peeters, Bob\" <bob@example.org>");
        assert_eq!(recipient("Bob \"the <b>\" Peeters", "bob@example.org"), "Bob the b Peeters <bob@example.org>");
        assert_eq!(
            recipient("Smith, J\\", "j@example.org"),
            "\"Smith, J\" <j@example.org>",
            "a backslash cannot open the quote"
        );
        for (name, email) in
            [("Ann Janssens", "ann@example.net"), ("Peeters, Bob", "bob@example.org"), ("", "c@example.org")]
        {
            let parsed = rustle_protocol::smtp::parse_recipient(&recipient(name, email)).unwrap();
            assert_eq!(parsed.email.to_string(), email);
            assert_eq!(parsed.name.as_deref().unwrap_or(""), name);
        }
    }
}
