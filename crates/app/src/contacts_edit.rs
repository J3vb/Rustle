//! Contacts and groups made in Rustle (on this PC only): the form to add or
//! change a contact, the group list, and the group buttons on a person.

use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, Entity, Focusable, FontWeight, KeyDownEvent, MouseButton, SharedString, Window, div, px,
};
use rustle_storage::{Group, Person, Store, clean_email};
use tracing::{info, warn};

use crate::contacts_state::Show;
use crate::contacts_view::{ContactsEvent, ContactsView, recipient};
use crate::input::TextInput;
use crate::theme::{Theme, scaled};

/// The form for a new contact (`id` None) or one made in Rustle.
pub struct ContactForm {
    pub id: Option<i64>,
    name: Entity<TextInput>,
    emails: Entity<TextInput>,
    pub error: Option<String>,
}

/// What may be deleted after a second click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Contact(i64),
    Group(i64),
}

pub struct OwnContacts {
    store: Store,
    pub groups: Vec<Group>,
    pub group_selected: Option<usize>,
    pub form: Option<ContactForm>,
    new_group: Entity<TextInput>,
    member: Entity<TextInput>,
    pub error: Option<String>,
    pub confirm: Option<Confirm>,
}

/// The addresses typed in the form: split on commas, semicolons and spaces.
/// The first one that is not a mail address comes back as the error.
pub fn parse_emails(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in text.split([',', ';', ' ', '\t', '\n']).map(str::trim).filter(|p| !p.is_empty()) {
        match clean_email(part) {
            Some(e) if !out.contains(&e) => out.push(e),
            Some(_) => {}
            None => return Err(part.chars().take(80).collect()),
        }
    }
    Ok(out)
}

/// A member typed as `Name <address>` or only an address.
pub fn parse_member(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    match (text.rfind('<'), text.ends_with('>')) {
        (Some(open), true) => {
            let email = clean_email(&text[open + 1..text.len() - 1])?;
            let name = text[..open].trim().trim_matches('"').trim().to_string();
            Some((name, email))
        }
        _ => clean_email(text).map(|e| (String::new(), e)),
    }
}

/// Everyone in a group, as the To field takes them.
pub fn group_recipients(group: &Group) -> String {
    group.members.iter().map(|(name, email)| recipient(name, email)).collect::<Vec<_>>().join(", ")
}

fn button(name: String, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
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
        .child(label.into())
}

fn field(selector: &'static str, input: &Entity<TextInput>, cx: &gpui::App) -> gpui::Div {
    let focus = input.focus_handle(cx);
    div()
        .debug_selector(move || selector.into())
        .px_2()
        .h(scaled(30.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(Theme::input_border())
        .bg(Theme::bg())
        .text_sm()
        // Clicks here keep the keys in this box (the screen gives them to the search box otherwise).
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            cx.stop_propagation();
        })
        .child(input.clone())
}

fn single(ev: &ClickEvent) -> bool {
    ev.click_count() <= 1
}

impl OwnContacts {
    pub fn new(store: Store, cx: &mut Context<ContactsView>) -> Self {
        let new_group = cx.new(|cx| TextInput::new("New group name, then Enter", 0, cx));
        let member = cx.new(|cx| TextInput::new("Add: name <address>, then Enter", 0, cx));
        let mut own = Self {
            store,
            groups: Vec::new(),
            group_selected: None,
            form: None,
            new_group,
            member,
            error: None,
            confirm: None,
        };
        own.reload_groups();
        own
    }

    pub fn reload_groups(&mut self) {
        match self.store.groups() {
            Ok(groups) => self.groups = groups,
            Err(e) => {
                warn!(error = %e, "could not read the groups");
                self.error = Some(format!("Could not read the groups: {e}"));
            }
        }
        self.group_selected = match (self.group_selected, self.groups.len()) {
            (_, 0) => None,
            (Some(ix), n) => Some(ix.min(n - 1)),
            (None, _) => Some(0),
        };
    }

    /// Keep the selection on a group the list shows (the search box filters groups too).
    pub fn snap_group(&mut self, query: &str) {
        let shown = self.shown_groups(query);
        if self.group_selected.is_none_or(|g| !shown.contains(&g)) {
            self.group_selected = shown.first().copied();
            self.confirm = None;
        }
    }

    pub fn group(&self) -> Option<&Group> {
        self.group_selected.and_then(|ix| self.groups.get(ix))
    }

    /// Groups whose name has every word typed in the search box.
    pub fn shown_groups(&self, query: &str) -> Vec<usize> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        (0..self.groups.len())
            .filter(|ix| {
                let name = self.groups[*ix].name.to_lowercase();
                words.iter().all(|w| name.contains(w))
            })
            .collect()
    }

    fn failed(&mut self, what: &str, e: rustle_storage::StoreError) {
        warn!(error = %e, "{what} failed");
        self.error = Some(format!("{what} failed: {e}"));
    }
}

impl ContactsView {
    /// Open the form, empty or filled with a contact made in Rustle.
    pub(crate) fn open_form(&mut self, id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let (name, emails) = match id.map(|id| self.own.store.own_contact(id)) {
            None => (String::new(), Vec::new()),
            Some(Ok(Some(found))) => found,
            Some(Ok(None)) => {
                self.own.error = Some("That contact is gone.".into());
                return cx.notify();
            }
            Some(Err(e)) => {
                self.own.failed("Reading the contact", e);
                return cx.notify();
            }
        };
        let name_input = cx.new(|cx| {
            let mut i = TextInput::new("Name", 1, cx);
            i.set_text(name, cx);
            i
        });
        let emails_input = cx.new(|cx| {
            let mut i = TextInput::new("Addresses, separated by commas", 2, cx);
            i.set_text(emails.join(", "), cx);
            i
        });
        window.focus(&name_input.focus_handle(cx), cx);
        self.own.form = Some(ContactForm { id, name: name_input, emails: emails_input, error: None });
        self.own.confirm = None;
        cx.notify();
    }

    pub(crate) fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.own.form = None;
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    pub(crate) fn save_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.own.form else { return };
        let name = form.name.read(cx).text().to_string();
        let emails = match parse_emails(form.emails.read(cx).text()) {
            Ok(e) if e.is_empty() => {
                form.error = Some("Type at least one mail address.".into());
                return cx.notify();
            }
            Ok(e) => e,
            Err(bad) => {
                form.error = Some(format!("This is not a mail address: {bad}"));
                return cx.notify();
            }
        };
        let id = form.id;
        match self.own.store.save_own_contact(id, &name, &emails, chrono::Utc::now().timestamp()) {
            Ok(_) => {
                info!(new = id.is_none(), "contact saved from the form");
                self.state.reload();
                self.state.select_email(&emails[0]);
                if self.state.query().is_empty() && !self.search.read(cx).text().is_empty() {
                    self.search.update(cx, |s, cx| s.set_text("", cx));
                }
                self.close_form(window, cx);
            }
            Err(e) => {
                warn!(error = %e, "contact not saved");
                form.error = Some(format!("Not saved: {e}"));
                cx.notify();
            }
        }
    }

    fn delete_contact(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.own.confirm != Some(Confirm::Contact(id)) {
            self.own.confirm = Some(Confirm::Contact(id));
            return cx.notify();
        }
        self.own.confirm = None;
        match self.own.store.delete_own_contact(id) {
            Ok(()) => self.state.reload(),
            Err(e) => self.own.failed("Deleting the contact", e),
        }
        cx.notify();
    }

    fn form_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" => self.save_form(window, cx),
            "escape" => self.close_form(window, cx),
            // Two boxes: Tab (and Shift+Tab) goes to the other one.
            "tab" => {
                let Some(form) = &self.own.form else { return };
                let name = form.name.focus_handle(cx);
                let other = if name.is_focused(window) { form.emails.focus_handle(cx) } else { name };
                window.focus(&other, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn render_form(&self, form: &ContactForm, cx: &mut Context<Self>) -> gpui::Div {
        let title = if form.id.is_some() { "Change contact" } else { "New contact" };
        div()
            .debug_selector(|| "contact-form".into())
            .key_context("ContactForm")
            .on_key_down(cx.listener(Self::form_key))
            // A click on a label or blank space keeps the keys in the form, not the list below.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .max_w(scaled(560.))
            .gap_2()
            .px(px(24.))
            .py(px(18.))
            .text_sm()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(title))
            .child(div().text_xs().text_color(Theme::muted()).child("Name"))
            .child(field("contact-form-name", &form.name, cx))
            .child(div().text_xs().text_color(Theme::muted()).child("Mail addresses"))
            .child(field("contact-form-emails", &form.emails, cx))
            .when_some(form.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "contact-form-error".into()).text_color(Theme::error()).child(e))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .child(
                        button("contact-form-save".into(), "Save")
                            .on_click(cx.listener(|this, _, window, cx| this.save_form(window, cx))),
                    )
                    .child(
                        button("contact-form-cancel".into(), "Cancel")
                            .on_click(cx.listener(|this, _, window, cx| this.close_form(window, cx))),
                    ),
            )
            .child(div().pt_2().text_xs().text_color(Theme::muted()).child(
                "Enter saves, Esc closes. Contacts you make here stay on this PC; they are not sent to Google, \
                 Outlook or your mail server.",
            ))
    }

    /// Below a person: change or delete (only contacts made in Rustle) and the group buttons.
    pub(crate) fn render_person_extras(&self, p: &Person, cx: &mut Context<Self>) -> gpui::Div {
        let mut col = div().flex().flex_col().gap_2().pt_3();
        if let Some(id) = p.own {
            let sure = self.own.confirm == Some(Confirm::Contact(id));
            col = col.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("contact-edit".into(), "Change")
                            .on_click(cx.listener(move |this, _, window, cx| this.open_form(Some(id), window, cx))),
                    )
                    .child(
                        button("contact-delete".into(), if sure { "Click again to delete" } else { "Delete" })
                            .when(sure, |d| d.text_color(Theme::error()).border_color(Theme::error()))
                            .on_click(cx.listener(move |this, ev, _, cx| {
                                if single(ev) {
                                    this.delete_contact(id, cx)
                                }
                            })),
                    ),
            );
        }
        if let Some(e) = &self.own.error {
            col = col.child(
                div().debug_selector(|| "contact-error".into()).text_xs().text_color(Theme::error()).child(e.clone()),
            );
        }
        let Some(email) = p.emails.first().cloned() else { return col };
        if self.own.groups.is_empty() {
            return col;
        }
        let mut chips = div().flex().flex_wrap().gap_1();
        for (ix, g) in self.own.groups.iter().enumerate() {
            // In the group under any of their addresses.
            let inside: Vec<String> =
                g.members.iter().filter(|(_, e)| p.emails.contains(e)).map(|(_, e)| e.clone()).collect();
            let member = !inside.is_empty();
            let (group, name, email) = (g.id, p.name.clone(), email.clone());
            chips = chips.child(
                button(format!("contact-group-{ix}"), if member { format!("✓ {}", g.name) } else { g.name.clone() })
                    .when(member, |d| {
                        d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright())
                    })
                    .on_click(cx.listener(move |this, ev, _, cx| {
                        if !single(ev) {
                            return;
                        }
                        if member {
                            for e in &inside {
                                this.toggle_member(group, &name, e, true, cx);
                            }
                        } else {
                            this.toggle_member(group, &name, &email, false, cx);
                        }
                    })),
            );
        }
        col.child(div().text_xs().text_color(Theme::muted()).child("In groups")).child(chips)
    }

    fn toggle_member(&mut self, group: i64, name: &str, email: &str, member: bool, cx: &mut Context<Self>) {
        let r = if member {
            self.own.store.remove_from_group(group, email).map(|()| true)
        } else {
            self.own.store.add_to_group(group, name, email)
        };
        match r {
            Ok(true) => {
                info!(added = !member, "group member changed");
                self.own.error = None;
            }
            Ok(false) if clean_email(email).is_none() => {
                self.own.error = Some(format!("{email} cannot go in a group: it is not a full mail address."))
            }
            Ok(false) => self.own.error = Some("The group is full (500 addresses).".into()),
            Err(e) => self.own.failed("Changing the group", e),
        }
        self.own.reload_groups();
        cx.notify();
    }

    pub(crate) fn move_group(&mut self, rows: i64, cx: &mut Context<Self>) {
        let shown = self.own.shown_groups(self.state.query());
        if shown.is_empty() {
            return;
        }
        let now = self.own.group_selected.and_then(|g| shown.iter().position(|ix| *ix == g)).unwrap_or(0) as i64;
        let to = (now + rows).clamp(0, shown.len() as i64 - 1) as usize;
        self.own.group_selected = Some(shown[to]);
        self.own.confirm = None;
        cx.notify();
    }

    pub(crate) fn write_to_group(&mut self, cx: &mut Context<Self>) {
        if let Some(g) = self.own.group()
            && !g.members.is_empty()
        {
            cx.emit(ContactsEvent::Write(group_recipients(g)));
        }
    }

    fn new_group_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" => {
                let name = self.own.new_group.read(cx).text().to_string();
                match self.own.store.add_group(&name) {
                    Ok(Some(id)) => {
                        info!("group made from the contacts screen");
                        self.own.error = None;
                        self.own.new_group.update(cx, |i, cx| i.set_text("", cx));
                        // The new group must be on screen: the search box is emptied.
                        if !self.state.query().is_empty() || !self.search.read(cx).text().is_empty() {
                            self.state.set_query("");
                            self.search.update(cx, |i, cx| i.set_text("", cx));
                        }
                        self.own.reload_groups();
                        self.own.group_selected = self.own.groups.iter().position(|g| g.id == id);
                        self.own.confirm = None;
                        window.focus(&self.own.member.focus_handle(cx), cx);
                    }
                    Ok(None) if name.trim().is_empty() => {}
                    Ok(None) => self.own.error = Some("There is already a group with that name.".into()),
                    Err(e) => self.own.failed("Making the group", e),
                }
            }
            "escape" => window.focus(&self.search.focus_handle(cx), cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn member_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" => {
                let Some(group) = self.own.group().map(|g| g.id) else { return cx.stop_propagation() };
                let text = self.own.member.read(cx).text().to_string();
                if text.trim().is_empty() {
                    return cx.stop_propagation();
                }
                match parse_member(&text) {
                    None => self.own.error = Some("Type a mail address, or a name and <address>.".into()),
                    Some((name, email)) => match self.own.store.add_to_group(group, &name, &email) {
                        Ok(true) => {
                            info!("group member added");
                            self.own.error = None;
                            self.own.member.update(cx, |i, cx| i.set_text("", cx));
                        }
                        Ok(false) => self.own.error = Some("The group is full (500 addresses).".into()),
                        Err(e) => self.own.failed("Changing the group", e),
                    },
                }
                self.own.reload_groups();
                self.own.snap_group(self.state.query());
            }
            "escape" => window.focus(&self.search.focus_handle(cx), cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn delete_group(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.own.confirm != Some(Confirm::Group(id)) {
            self.own.confirm = Some(Confirm::Group(id));
            return cx.notify();
        }
        self.own.confirm = None;
        match self.own.store.delete_group(id) {
            Ok(()) => {
                self.own.reload_groups();
                self.own.snap_group(self.state.query());
            }
            Err(e) => self.own.failed("Deleting the group", e),
        }
        cx.notify();
    }

    /// The left side when Groups is chosen.
    pub(crate) fn render_group_list(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut col = div().flex().flex_col().flex_1().min_h_0().child(
            div()
                .key_context("ContactForm")
                .on_key_down(cx.listener(Self::new_group_key))
                .mx(px(10.))
                .mb(px(8.))
                .child(field("group-new", &self.own.new_group, cx)),
        );
        if let Some(e) = &self.own.error {
            col = col.child(
                div()
                    .debug_selector(|| "groups-error".into())
                    .px(px(14.))
                    .text_xs()
                    .text_color(Theme::error())
                    .child(e.clone()),
            );
        }
        let shown = self.own.shown_groups(self.state.query());
        if shown.is_empty() {
            let text = if self.own.groups.is_empty() {
                "No groups yet. Type a name above and press Enter."
            } else {
                "No group fits what you typed."
            };
            return col.child(
                div()
                    .debug_selector(|| "groups-empty".into())
                    .px(px(14.))
                    .py(px(10.))
                    .text_sm()
                    .text_color(Theme::muted())
                    .child(text),
            );
        }
        let mut list = div().id("groups").flex().flex_col().flex_1().min_h_0().overflow_y_scroll();
        for (row, ix) in shown.into_iter().enumerate() {
            let g = &self.own.groups[ix];
            let selected = self.own.group_selected == Some(ix);
            let count = match g.members.len() {
                1 => "1 address".to_string(),
                n => format!("{n} addresses"),
            };
            list = list.child(
                div()
                    .id(("group", row))
                    .debug_selector(move || format!("group-{row}"))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .h(scaled(46.))
                    .px(px(14.))
                    .border_b_1()
                    .border_color(Theme::row_border())
                    .cursor_pointer()
                    .when(selected, |d| d.bg(Theme::selected()))
                    .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.own.group_selected = Some(ix);
                        this.own.confirm = None;
                        cx.notify();
                    }))
                    .child(div().truncate().text_sm().text_color(Theme::bright()).child(g.name.clone()))
                    .child(div().text_xs().text_color(Theme::muted()).child(count)),
            );
        }
        col.child(list)
    }

    /// The right side when Groups is chosen: the selected group.
    pub(crate) fn render_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(g) = self.own.group() else { return div().flex_1() };
        let (id, empty) = (g.id, g.members.is_empty());
        let sure = self.own.confirm == Some(Confirm::Group(id));
        let mut pane = div()
            .debug_selector(|| "group-pane".into())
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
                    .debug_selector(|| "group-name".into())
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child(g.name.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pb_2()
                    .when(!empty, |d| {
                        d.child(
                            button("group-write".into(), "Write mail to the group")
                                .on_click(cx.listener(|this, _, _, cx| this.write_to_group(cx))),
                        )
                    })
                    .child(
                        button("group-delete".into(), if sure { "Click again to delete" } else { "Delete group" })
                            .when(sure, |d| d.text_color(Theme::error()).border_color(Theme::error()))
                            .on_click(cx.listener(move |this, ev, _, cx| {
                                if single(ev) {
                                    this.delete_group(id, cx)
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .key_context("ContactForm")
                    .on_key_down(cx.listener(Self::member_key))
                    .max_w(scaled(420.))
                    .child(field("group-add", &self.own.member, cx)),
            );
        for (n, (name, email)) in g.members.iter().enumerate() {
            let label = if name.is_empty() { email.clone() } else { format!("{name} <{email}>") };
            let email = email.clone();
            pane = pane.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(move || format!("group-member-{n}"))
                            .min_w(scaled(260.))
                            .text_color(Theme::text())
                            .child(label),
                    )
                    .child(button(format!("group-remove-{n}"), "✕").on_click(cx.listener(move |this, ev, _, cx| {
                        if single(ev) {
                            this.toggle_member(id, "", &email, true, cx);
                        }
                    }))),
            );
        }
        pane.child(div().pt_3().text_xs().text_color(Theme::muted()).child(
            "Groups stay on this PC. Add people here or with the group buttons on a person. \
             ↑ ↓ move through the groups, Enter writes to the whole group.",
        ))
    }

    pub(crate) fn groups_count(&self) -> usize {
        self.own.groups.len()
    }

    pub(crate) fn is_groups(&self) -> bool {
        self.state.show == Show::Groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_are_split_and_checked() {
        assert_eq!(
            parse_emails("Ann@example.org, bob@example.org;ann@example.org  c@example.org"),
            Ok(vec!["ann@example.org".into(), "bob@example.org".into(), "c@example.org".into()])
        );
        assert_eq!(parse_emails("  "), Ok(vec![]));
        assert_eq!(parse_emails("ann@example.org, Ann <x@example.org>"), Err("Ann".into()));
    }

    #[test]
    fn a_member_is_a_name_and_an_address() {
        assert_eq!(
            parse_member("Ann Janssens <Ann@example.org>"),
            Some(("Ann Janssens".into(), "ann@example.org".into()))
        );
        assert_eq!(
            parse_member("\"Peeters, Bob\" <bob@example.org>"),
            Some(("Peeters, Bob".into(), "bob@example.org".into()))
        );
        assert_eq!(parse_member(" c@example.org "), Some((String::new(), "c@example.org".into())));
        assert_eq!(parse_member("Ann <nope>"), None);
        assert_eq!(parse_member("just a name"), None);
        let g = Group {
            id: 1,
            name: "Family".into(),
            members: vec![("Peeters, Bob".into(), "bob@example.org".into()), (String::new(), "c@example.org".into())],
        };
        assert_eq!(group_recipients(&g), "\"Peeters, Bob\" <bob@example.org>, c@example.org");
    }
}
