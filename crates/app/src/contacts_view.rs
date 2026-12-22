//! The contacts screen: where people come from on the left (`contacts_sources.rs`),
//! the list of people in the middle, the selected person on the right. Address
//! books of accounts are read-only (they are changed where they live: Google,
//! Outlook, a CardDAV server); contacts and groups made in Rustle are changed
//! here (`contacts_edit.rs`).

use gpui::prelude::*;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, KeyDownEvent, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use rustle_domain::AccountId;
use rustle_storage::{Person, Store};

use crate::account_colour::AccountColours;
use crate::contacts_sources::avatar;
use crate::contacts_state::{ContactsState, Show};
use crate::icons::{Icon, icon};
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
    /// A local card was saved or deleted.
    BookChanged,
    /// Start a new mail to this recipient (`Name <address>`).
    Write(String, Option<AccountId>),
    /// Show the mail that went back and forth with this address.
    ShowMail(String),
}

const LIST_W: f32 = 360.;
const ROW_H: f32 = 52.;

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

/// A row of the list: round initials, the name (and "Yours" for a contact made
/// in Rustle) and the first address with how many more there are.
fn person_row(p: &Person, ix: usize, selected: bool) -> gpui::Stateful<gpui::Div> {
    let more = p.emails.len().saturating_sub(1);
    let address = match (p.emails.first(), more) {
        (Some(first), 0) => first.clone(),
        (Some(first), n) => format!("{first}  +{n}"),
        (None, _) => String::new(),
    };
    let named = !p.name.trim().is_empty();
    div()
        .id(("contact", ix))
        .debug_selector(move || format!("contact-{ix}"))
        .flex()
        .items_center()
        .gap_3()
        .h(scaled(ROW_H))
        .px(px(14.))
        .border_b_1()
        .border_color(Theme::row_border())
        .cursor_pointer()
        .when(selected, |d| d.bg(Theme::selected()))
        .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
        .child(avatar(p.label(), 32.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(if selected { Theme::bright() } else { Theme::text() })
                                .child(p.label().to_string()),
                        )
                        .when(p.own.is_some(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(Theme::input_border())
                                    .text_xs()
                                    .text_color(Theme::muted())
                                    .child("Yours"),
                            )
                        }),
                )
                .when(named, |d| d.child(div().truncate().text_xs().text_color(Theme::muted()).child(address))),
        )
}

pub struct ContactsView {
    pub state: ContactsState,
    pub(crate) search: Entity<TextInput>,
    pub(crate) own: crate::contacts_edit::OwnContacts,
    _search_sub: Subscription,
    scroll: UniformListScrollHandle,
    /// Account id → its mail address, for "in the address book of …" and the list on the left.
    pub(crate) accounts: Vec<(AccountId, String)>,
    /// The colours chosen for accounts.
    pub(crate) colours: AccountColours,
    /// The address that was copied last, to say so next to it.
    copied: Option<String>,
}

impl EventEmitter<ContactsEvent> for ContactsView {}

impl ContactsView {
    pub fn new(store: Store, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search by name or address", 0, cx).bare());
        let search_sub = cx.subscribe(&search, |this: &mut Self, input, _: &Changed, cx| {
            let query = input.read(cx).text().to_string();
            this.state.set_query(&query);
            // The search box finds people: typing while a group is open goes back to the address books.
            if this.is_groups() && this.state.has_query() {
                this.state.set_show(Show::Book);
            }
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
            colours: AccountColours::default(),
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
        self.own.reload_groups(cx);
        cx.notify();
    }

    pub(crate) fn set_colours(&mut self, colours: AccountColours, cx: &mut Context<Self>) {
        self.colours = colours;
        cx.notify();
    }

    pub(crate) fn set_write_blocked_by_draft(&mut self, blocked: bool, cx: &mut Context<Self>) {
        const CLOSE_DRAFT: &str = "Close the open draft in Mail before writing a new message.";
        if blocked {
            self.own.error = Some(CLOSE_DRAFT.into());
        } else if self.own.error.as_deref() == Some(CLOSE_DRAFT) {
            self.own.error = None;
        } else {
            return;
        }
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
            cx.emit(ContactsEvent::Write(recipient(&p.name, email), p.book_for(email)));
        }
    }

    /// A click took the keyboard away from the search box: give it back, so
    /// typing and the arrow keys keep working.
    fn keep_typing(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.search.focus_handle(cx), cx);
    }

    pub(crate) fn set_show(&mut self, show: Show, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_contact_first(cx) {
            return;
        }
        self.keep_typing(window, cx);
        self.state.set_show(show);
        self.own.confirm = None;
        self.own.error = None;
        self.own.naming_group = false;
        if show == Show::Groups {
            self.own.reload_groups(cx);
        }
        self.copied = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn copy(&mut self, email: String, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_typing(window, cx);
        crate::view::write_clipboard(email.clone(), cx);
        self.copied = Some(email);
        cx.notify();
    }

    /// Esc empties the search box (and does nothing else when it is empty already).
    fn search_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "escape" && !self.search.read(cx).text().is_empty() {
            self.search.update(cx, |s, cx| s.set_text("", cx));
            cx.stop_propagation();
        }
    }

    /// One box: a magnifier, the text, and while typing how many were found and a button that empties it.
    fn render_search(&self, focused: bool, cx: &mut Context<Self>) -> gpui::Div {
        let typed = !self.search.read(cx).text().is_empty();
        div()
            .debug_selector(|| "contacts-search".into())
            .on_key_down(cx.listener(Self::search_key))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(scaled(34.))
            .pl(px(10.))
            .pr(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(if focused { Theme::accent() } else { Theme::input_border() })
            .bg(Theme::bg())
            .text_color(Theme::muted())
            .child(icon(Icon::Search, 15., Theme::muted()))
            .child(
                div()
                    .debug_selector(|| "contacts-search-text".into())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .child(self.search.clone()),
            )
            .when(typed && !self.is_groups(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "contacts-found".into())
                        .flex_none()
                        .text_xs()
                        .child(format!("{} found", self.state.len())),
                )
            })
            .when(typed, |d| {
                d.child(
                    div()
                        .id("contacts-search-clear")
                        .debug_selector(|| "contacts-search-clear".into())
                        .role(gpui::Role::Button)
                        .aria_label("Empty the search box")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(scaled(22.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .child(icon(Icon::WinClose, 12., Theme::muted()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search.update(cx, |s, cx| s.set_text("", cx));
                            this.keep_typing(window, cx);
                        })),
                )
            })
            .when(!typed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(Theme::input_border())
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .child("Ctrl E"),
                )
            })
    }

    fn render_list(&self, focused: bool, cx: &mut Context<Self>) -> gpui::Div {
        let now = self.state.show;
        let rows = self.state.len();
        let col = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(scaled(LIST_W))
            .h_full()
            .border_r_1()
            .border_color(Theme::border())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .p(px(12.))
                    .border_b_1()
                    .border_color(Theme::border())
                    .child(self.render_search(focused, cx)),
            );
        if now == Show::Groups {
            return col.child(self.render_group_members(cx));
        }
        if rows == 0 {
            let text = if self.state.has_query() {
                "Nobody fits what you typed."
            } else if now == Show::Own {
                "No contacts made in Rustle yet. New contact, top left, makes one."
            } else if matches!(now, Show::Book | Show::Account(_)) {
                "No address book yet. Gmail, Outlook and CardDAV address books come in by themselves after a sync."
            } else {
                "Nobody here yet."
            };
            return col.child(
                div()
                    .debug_selector(|| "contacts-empty".into())
                    .px(px(14.))
                    .py(px(12.))
                    .text_sm()
                    .text_color(Theme::muted())
                    .child(text),
            );
        }
        col.child(
            uniform_list(
                "contacts",
                rows,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|ix| {
                            let p = this.state.row(ix)?;
                            let selected = this.state.selected == Some(ix);
                            Some(person_row(p, ix, selected).on_click(cx.listener(move |this, _, window, cx| {
                                this.keep_typing(window, cx);
                                this.state.select(ix);
                                this.copied = None;
                                this.own.error = None;
                                cx.notify();
                            })))
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0(),
        )
    }

    fn render_person(&self, p: &Person, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let source = source_line(p, &self.accounts);
        let many = p.emails.len() > 1;
        let mut addresses = div()
            .flex()
            .flex_col()
            .max_w(scaled(760.))
            .rounded(px(8.))
            .border_1()
            .border_color(Theme::border())
            .overflow_hidden()
            .child(
                div()
                    .px(px(14.))
                    .py(px(7.))
                    .bg(Theme::sidebar())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::muted())
                    .child(if many { "Addresses" } else { "Address" }),
            );
        for (n, email) in p.emails.iter().enumerate() {
            let account = p.book_for(email);
            let to = recipient(&p.name, email);
            let (for_copy, for_mail) = (email.clone(), email.clone());
            let copied = self.copied.as_deref() == Some(email.as_str());
            addresses =
                addresses.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .px(px(14.))
                        .py(px(9.))
                        .border_t_1()
                        .border_color(Theme::row_border())
                        .child(icon(Icon::Envelope, 15., Theme::muted()))
                        .child(
                            div()
                                .debug_selector(move || format!("contact-address-{n}"))
                                .flex_1()
                                .min_w(scaled(200.))
                                .text_color(Theme::text())
                                .child(email.clone()),
                        )
                        .child(card_button(format!("contact-write-{n}"), Icon::Drafts, "Write mail", n == 0).on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::Write(to.clone(), account))),
                        ))
                        .child(card_button(format!("contact-mail-{n}"), Icon::Inbox, "Show mail", false).on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::ShowMail(for_mail.clone()))),
                        ))
                        .child(
                            card_button(
                                format!("contact-copy-{n}"),
                                Icon::Copy,
                                if copied { "Copied" } else { "Copy" },
                                false,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| this.copy(for_copy.clone(), window, cx))),
                        ),
                );
        }
        let help = if p.books.is_empty() {
            "↑ ↓ move through the list, Enter writes a mail, Esc empties the search box."
        } else {
            "↑ ↓ move through the list, Enter writes a mail, Esc empties the search box. Names and addresses from \
             an account's address book are changed in the address book itself (Google, Outlook or your CardDAV \
             server); Rustle shows them."
        };
        div()
            .id("contact-pane")
            .debug_selector(|| "contact-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .gap(px(18.))
            .px(px(32.))
            .py(px(26.))
            .text_sm()
            .child(
                div().flex().items_center().gap(px(18.)).child(avatar(p.label(), 64.)).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .debug_selector(|| "contact-name".into())
                                .text_size(scaled(22.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Theme::bright())
                                .child(p.label().to_string()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "contact-source".into())
                                .text_xs()
                                .text_color(Theme::muted())
                                .child(source),
                        ),
                ),
            )
            .child(addresses)
            .child(self.render_person_extras(p, cx))
            .child(div().mt_auto().pt_3().text_xs().text_color(Theme::muted()).child(help))
    }
}

/// A button on the card: an icon and a word; the first Write mail is orange.
fn card_button(name: String, glyph: Icon, label: &'static str, main: bool) -> gpui::Stateful<gpui::Div> {
    let color = if main { Theme::bg() } else { Theme::text() };
    div()
        .id(SharedString::from(name.clone()))
        .debug_selector(move || name.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(scaled(28.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .text_xs()
        .cursor_pointer()
        .when(main, |d| d.bg(Theme::accent()).border_color(Theme::accent()).font_weight(FontWeight::SEMIBOLD))
        .when(!main, |d| d.border_color(Theme::input_border()).hover(|s| s.bg(Theme::hover())))
        .text_color(color)
        .child(icon(glyph, 14., color))
        .child(label)
}

impl Render for ContactsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let person = self.state.selected().cloned();
        let focused = self.search.focus_handle(cx).is_focused(window);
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
            .child(self.render_sources(cx))
            .child(self.render_list(focused, cx))
            .child(match (&self.own.form, person) {
                (Some(form), _) => self.render_form(form, cx).into_any_element(),
                (None, _) if self.is_groups() => self.render_group(cx).into_any_element(),
                (None, Some(p)) => self.render_person(&p, cx).into_any_element(),
                (None, None) => div().flex_1().into_any_element(),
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
            sources: Vec::new(),
            email_books: Vec::new(),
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
