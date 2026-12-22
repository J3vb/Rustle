//! Contacts and groups made in Rustle (on this PC only): the form to add or
//! change a contact, the group list, and the group buttons on a person.

use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton, SharedString, Window,
    div, px,
};
use rustle_storage::vault::ContactEdits;
use rustle_storage::{Group, Person, Store, clean_email};
use tracing::{info, warn};

use crate::contacts_sources::avatar;
use crate::contacts_state::Show;
use crate::contacts_view::{ContactsEvent, ContactsView, recipient};
use crate::icons::{Icon, icon};
use crate::input::TextInput;
use crate::theme::{Theme, scaled};

/// The form for a new contact (`id` None) or one made in Rustle.
pub struct ContactForm {
    pub id: Option<i64>,
    name: Entity<TextInput>,
    emails: Entity<TextInput>,
    original_name: SharedString,
    original_emails: SharedString,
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
    member_group: Option<i64>,
    pub error: Option<String>,
    pub confirm: Option<Confirm>,
    /// The name box for a new group is open on the left.
    pub naming_group: bool,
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

/// A display name can contain quoted words. Delimiters outside quotes
/// must never swallow a second recipient.
fn member_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let mut quoted = false;
    let mut chars = raw.chars();
    let mut name = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => name.push(chars.next()?),
            '<' | '>' | '@' | ';' if !quoted => return None,
            _ => name.push(c),
        }
    }
    (!quoted).then(|| name.trim().to_string())
}

/// A member typed as `Name <address>` or only an address.
pub fn parse_member(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    match (text.rfind('<'), text.ends_with('>')) {
        (Some(open), true) => {
            let name = member_name(&text[..open])?;
            let email = clean_email(&text[open + 1..text.len() - 1])?;
            Some((name, email))
        }
        _ => clean_email(text).map(|e| (String::new(), e)),
    }
}

/// Everyone in a group, as the To field takes them.
fn group_recipients(group: &Group) -> Option<String> {
    if !group.unconfirmed.is_empty() || group.members.is_empty() {
        return None;
    }
    Some(group.members.iter().map(|(name, email)| recipient(name, email)).collect::<Vec<_>>().join(", "))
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

/// A text box at full width. The box itself draws its border (a second one around it
/// cut the first one off, and the text with it).
fn field(selector: &'static str, input: &Entity<TextInput>, cx: &gpui::App) -> gpui::Div {
    let focus = input.focus_handle(cx);
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .flex_none()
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
            member_group: None,
            error: None,
            confirm: None,
            naming_group: false,
        };
        own.reload_groups(cx);
        own
    }

    pub fn select_group(&mut self, ix: Option<usize>, cx: &mut Context<ContactsView>) {
        self.group_selected = ix;
        let id = self.group().map(|g| g.id);
        if id != self.member_group {
            self.member_group = id;
            self.member.update(cx, |i, cx| i.set_text("", cx));
        }
    }

    pub fn reload_groups(&mut self, cx: &mut Context<ContactsView>) {
        match self.store.groups() {
            Ok(groups) => self.groups = groups,
            Err(e) => {
                warn!(error = %e, "could not read the groups");
                self.error = Some(format!("Could not read the groups: {e}"));
            }
        }
        let keep = self.member_group.and_then(|id| self.groups.iter().position(|g| g.id == id));
        let next = keep.or_else(|| self.groups.len().checked_sub(1).map(|n| self.group_selected.unwrap_or(0).min(n)));
        self.select_group(next, cx);
    }

    pub fn group(&self) -> Option<&Group> {
        self.group_selected.and_then(|ix| self.groups.get(ix))
    }

    fn failed(&mut self, what: &str, e: rustle_storage::StoreError) {
        warn!(error = %e, "{what} failed");
        self.error = Some(format!("{what} failed: {e}"));
    }
}

impl ContactsView {
    /// Compare with the values used to fill the form without reading the store during a lock.
    pub(crate) fn has_unsaved_contact(&self, cx: &gpui::App) -> bool {
        let Some(form) = &self.own.form else { return false };
        let changed = |input: &Entity<TextInput>, initial: &str| input.read(cx).text() != initial;
        changed(&form.name, &form.original_name) || changed(&form.emails, &form.original_emails)
    }

    pub(crate) fn has_unsaved_group_input(&self, cx: &gpui::App) -> bool {
        !self.own.new_group.read(cx).text().trim().is_empty()
            || self.own.group().is_some() && !self.own.member.read(cx).text().trim().is_empty()
    }

    pub(crate) fn finish_edits_before_exit(&mut self, cx: &mut Context<Self>) -> Option<FocusHandle> {
        let group_pending = self.has_unsaved_group_input(cx);
        if self.has_unsaved_contact(cx) || group_pending && self.own.form.is_some() {
            self.finish_contact_first(cx);
            return self.own.form.as_ref().map(|form| form.name.focus_handle(cx));
        }
        if !group_pending {
            return None;
        }
        self.own.naming_group = !self.own.new_group.read(cx).text().trim().is_empty();
        let input = if self.own.naming_group {
            &self.own.new_group
        } else {
            self.state.set_show(Show::Groups);
            &self.own.member
        };
        self.own.error = Some("Press Enter to save the group input, or Esc to cancel it before closing.".into());
        cx.notify();
        Some(input.focus_handle(cx))
    }

    /// Drop the form and clear the group inputs and their undo history even if sealing fails.
    pub(crate) fn take_contact_edits(
        &mut self,
        key: Option<&rustle_storage::DbKey>,
        cx: &mut Context<Self>,
    ) -> (Option<rustle_storage::vault::LockedContact>, bool) {
        let dirty = self.has_unsaved_contact(cx);
        let form = self.own.form.take().filter(|_| dirty).map(|f| {
            let name = f.name.read(cx).text().to_owned();
            let addresses = f.emails.read(cx).text().to_owned();
            (f.id, name, addresses)
        });
        let new_group = self.own.new_group.read(cx).text().to_owned();
        let addr = self.own.member.read(cx).text();
        let member = self.own.group().filter(|_| !addr.is_empty()).map(|g| (g.id, g.name.clone(), addr.to_owned()));
        self.own.new_group.update(cx, |input, cx| input.set_text("", cx));
        self.own.member.update(cx, |input, cx| input.set_text("", cx));
        if form.is_none() && new_group.is_empty() && member.is_none() {
            return (None, false);
        }
        let edits = ContactEdits { form, new_group, member };
        let saved = key.and_then(|key| key.lock_contact_edits(&edits).ok());
        let lost = saved.is_none();
        (saved, lost)
    }

    pub(crate) fn restore_contact_edits(&mut self, edits: ContactEdits, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((id, group, address)) = edits.member {
            self.state.set_show(Show::Groups);
            if let Some(ix) = self.own.groups.iter().position(|g| g.id == id && g.name == group) {
                self.own.select_group(Some(ix), cx);
                self.own.member.update(cx, |input, cx| input.set_text(address, cx));
                window.focus(&self.own.member.focus_handle(cx), cx);
            } else {
                self.own.error = Some(format!("Group {group} changed. Add {address} again to the correct group."));
            }
        }
        if !edits.new_group.is_empty() {
            self.own.new_group.update(cx, |input, cx| input.set_text(edits.new_group, cx));
            self.own.naming_group = true;
            window.focus(&self.own.new_group.focus_handle(cx), cx);
        }
        let Some((id, name, addresses)) = edits.form else { return cx.notify() };
        self.open_form(id, window, cx);
        if self.own.form.is_none() {
            // Keep the text accessible even if the original contact is no longer available.
            self.open_form(None, window, cx);
        }
        if let Some(form) = &mut self.own.form {
            form.name.update(cx, |input, cx| input.set_text(name, cx));
            form.emails.update(cx, |input, cx| input.set_text(addresses, cx));
            if form.id != id {
                form.error = Some("The original contact is unavailable. Save to create a new contact.".into());
            }
        }
        cx.notify();
    }

    pub(crate) fn finish_contact_first(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(form) = &mut self.own.form else { return false };
        form.error = Some("Save or cancel this contact first.".into());
        cx.notify();
        true
    }

    /// Open the form, empty or filled with a contact made in Rustle.
    pub(crate) fn open_form(&mut self, id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_contact_first(cx) {
            return;
        }
        self.own.naming_group = false;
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
        let original_name = SharedString::from(name);
        let original_emails = SharedString::from(emails.join(", "));
        let name_input = cx.new(|cx| {
            let mut i = TextInput::new("Name", 1, cx);
            i.set_text(original_name.clone(), cx);
            i
        });
        let emails_input = cx.new(|cx| {
            let mut i = TextInput::new("Addresses, separated by commas", 2, cx);
            i.set_text(original_emails.clone(), cx);
            i
        });
        window.focus(&name_input.focus_handle(cx), cx);
        self.own.form = Some(ContactForm {
            id,
            name: name_input,
            emails: emails_input,
            original_name,
            original_emails,
            error: None,
        });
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
            Ok(saved) => {
                info!(new = id.is_none(), "contact saved from the form");
                self.state.reload();
                self.state.select_own(saved);
                cx.emit(ContactsEvent::BookChanged);
                self.own.reload_groups(cx);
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
        let row = self.state.selected;
        match self.own.store.delete_own_contact(id) {
            Ok(()) => {
                self.state.reload();
                // The user deleted this one: the next row takes its place.
                if let Some(row) = row
                    && self.state.selected.is_none()
                    && let Some(last) = self.state.len().checked_sub(1)
                {
                    self.state.select(row.min(last));
                }
                self.own.reload_groups(cx);
                cx.emit(ContactsEvent::BookChanged);
            }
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
                "Enter saves, Esc closes. Contacts stay on this PC. Groups follow address changes. Removing an \
                 address removes its linked group memberships.",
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
            // A shared address can be linked to a different local card.
            let contact = p.own;
            let inside: Vec<String> = g
                .members
                .iter()
                .filter(|(_, e)| p.emails.contains(&e.to_lowercase()) && g.linked.get(e).copied() == contact)
                .map(|(_, e)| e.clone())
                .collect();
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
                                this.toggle_member(group, contact, &name, e, true, cx);
                            }
                        } else {
                            this.toggle_member(group, contact, &name, &email, false, cx);
                        }
                    })),
            );
        }
        col.child(div().text_xs().text_color(Theme::muted()).child("In groups")).child(chips)
    }

    fn toggle_member(
        &mut self,
        group: i64,
        contact: Option<i64>,
        name: &str,
        email: &str,
        member: bool,
        cx: &mut Context<Self>,
    ) {
        let r = if member {
            self.own.store.remove_group_member(group, email, contact).map(|()| true)
        } else if let Some(id) = contact {
            self.own.store.add_contact_to_group(group, id, email)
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
        self.own.reload_groups(cx);
        cx.notify();
    }

    pub(crate) fn move_group(&mut self, rows: i64, cx: &mut Context<Self>) {
        let count = self.own.groups.len();
        if count == 0 {
            return;
        }
        let now = self.own.group_selected.unwrap_or(0) as i64;
        self.own.select_group(Some((now + rows).clamp(0, count as i64 - 1) as usize), cx);
        self.own.confirm = None;
        cx.notify();
    }

    pub(crate) fn write_to_group(&mut self, cx: &mut Context<Self>) {
        if let Some(to) = self.own.group().and_then(group_recipients) {
            cx.emit(ContactsEvent::Write(to, None));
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
                        self.own.naming_group = false;
                        self.own.new_group.update(cx, |i, cx| i.set_text("", cx));
                        self.state.set_show(Show::Groups);
                        self.own.reload_groups(cx);
                        let next = self.own.groups.iter().position(|g| g.id == id);
                        self.own.select_group(next, cx);
                        self.own.confirm = None;
                        window.focus(&self.own.member.focus_handle(cx), cx);
                    }
                    Ok(None) if name.trim().is_empty() => {}
                    Ok(None) => self.own.error = Some("There is already a group with that name.".into()),
                    Err(e) => self.own.failed("Making the group", e),
                }
            }
            "escape" => {
                self.own.naming_group = false;
                self.own.new_group.update(cx, |i, cx| i.set_text("", cx));
                self.own.error = None;
                window.focus(&self.search.focus_handle(cx), cx);
            }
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
                    None => self.own.error = Some("Add one address at a time, optionally as Name <address>.".into()),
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
                self.own.reload_groups(cx);
            }
            "escape" => {
                self.own.member.update(cx, |i, cx| i.set_text("", cx));
                self.own.error = None;
                window.focus(&self.search.focus_handle(cx), cx);
            }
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
            Ok(()) => self.own.reload_groups(cx),
            Err(e) => self.own.failed("Deleting the group", e),
        }
        cx.notify();
    }

    fn start_new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_contact_first(cx) {
            return;
        }
        self.own.naming_group = true;
        self.own.error = None;
        window.focus(&self.own.new_group.focus_handle(cx), cx);
        cx.notify();
    }

    /// Under the groups on the left: "New group", or the box to type its name.
    pub(crate) fn render_new_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        if !self.own.naming_group {
            return div().flex_none().child(
                div()
                    .id("contacts-new-group")
                    .debug_selector(|| "contacts-new-group".into())
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(scaled(30.))
                    .px(px(10.))
                    .rounded(px(5.))
                    .text_color(Theme::muted())
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .on_click(cx.listener(|this, _, window, cx| this.start_new_group(window, cx)))
                    .child(icon(Icon::Plus, 14., Theme::muted()))
                    .child("New group"),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .pt_1()
            .key_context("ContactForm")
            .on_key_down(cx.listener(Self::new_group_key))
            .child(field("group-new", &self.own.new_group, cx))
            .child(div().px(px(2.)).text_xs().text_color(Theme::muted()).child("Enter makes it, Esc stops."))
            .when_some(self.own.error.clone(), |d, e| {
                d.child(
                    div()
                        .debug_selector(|| "groups-error".into())
                        .px(px(2.))
                        .text_xs()
                        .text_color(Theme::error())
                        .child(e),
                )
            })
    }

    fn review_address(&self, group: i64, n: usize, email: &str, cx: &mut Context<Self>) -> gpui::Div {
        let keep = email.to_string();
        let keep_button = button(format!("group-keep-{n}"), "Keep fixed address");
        let keep_button = keep_button.on_click(cx.listener(move |this, ev, _, cx| {
            if single(ev) {
                this.confirm_address(group, &keep, None, cx);
            }
        }));
        let mut choices = div().flex().flex_none().flex_wrap().gap_1().px(px(14.)).pb(px(10.)).child(keep_button);
        for (i, (id, person)) in self.state.local_contacts(email).enumerate() {
            let address = email.to_string();
            let label = format!("Follow {} (#{id})", person.label());
            let follow = button(format!("group-follow-{n}-{i}"), label);
            choices = choices.child(follow.on_click(cx.listener(move |this, ev, _, cx| {
                if single(ev) {
                    this.confirm_address(group, &address, Some(id), cx);
                }
            })));
        }
        choices
    }

    fn confirm_address(&mut self, group: i64, email: &str, contact: Option<i64>, cx: &mut Context<Self>) {
        let result = match contact {
            Some(id) => self.own.store.add_contact_to_group(group, id, email),
            None => self.own.store.keep_group_address(group, email).map(|()| true),
        };
        match result {
            Ok(true) => self.own.error = None,
            Ok(false) => self.own.error = Some("The group changed. Check this address again.".into()),
            Err(e) => self.own.failed("Confirming the address", e),
        }
        self.own.reload_groups(cx);
        cx.notify();
    }

    /// The middle column when a group is open: who is in it.
    pub(crate) fn render_group_members(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut list = div().id("group-members").flex().flex_col().flex_1().min_h_0().overflow_y_scroll();
        let Some(g) = self.own.group() else { return list };
        if g.members.is_empty() {
            return list.child(
                div()
                    .debug_selector(|| "group-members-empty".into())
                    .px(px(14.))
                    .py(px(12.))
                    .text_sm()
                    .text_color(Theme::muted())
                    .child("Nobody in this group yet. Add people on the right, or with the group buttons on a person."),
            );
        }
        let id = g.id;
        for (n, (name, email)) in g.members.iter().enumerate() {
            let label = if name.is_empty() { email.clone() } else { name.clone() };
            let remove = email.clone();
            let contact = g.linked.get(email).copied();
            list = list.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .h(scaled(52.))
                    .px(px(14.))
                    .border_b_1()
                    .border_color(Theme::row_border())
                    .child(avatar(&label, 32.))
                    .child(
                        div()
                            .debug_selector(move || format!("group-member-{n}"))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().text_color(Theme::text()).child(label))
                            .when(!name.is_empty(), |d| {
                                d.child(div().truncate().text_xs().text_color(Theme::muted()).child(email.clone()))
                            }),
                    )
                    .child(
                        div()
                            .id(("group-remove", n))
                            .debug_selector(move || format!("group-remove-{n}"))
                            .role(gpui::Role::Button)
                            .aria_label("Take out of the group")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(scaled(26.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(Theme::hover()))
                            .child(icon(Icon::WinClose, 12., Theme::muted()))
                            .on_click(cx.listener(move |this, ev, _, cx| {
                                if single(ev) {
                                    this.toggle_member(id, contact, "", &remove, true, cx);
                                }
                            })),
                    ),
            );
            if g.unconfirmed.contains(email) {
                list = list.child(self.review_address(id, n, email, cx));
            }
        }
        list
    }

    /// The right side when a group is open: its name, writing to it, adding to it, deleting it.
    pub(crate) fn render_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(g) = self.own.group() else {
            return div()
                .debug_selector(|| "groups-empty".into())
                .flex_1()
                .px(px(32.))
                .py(px(26.))
                .text_sm()
                .text_color(Theme::muted())
                .child("No groups yet. New group, on the left, makes one.")
                .when_some(self.own.error.clone(), |d, e| d.child(div().text_color(Theme::error()).child(e)));
        };
        let (id, empty) = (g.id, g.members.is_empty());
        let sure = self.own.confirm == Some(Confirm::Group(id));
        let count = match g.members.len() {
            1 => "1 address".to_string(),
            n => format!("{n} addresses"),
        };
        div()
            .debug_selector(|| "group-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(16.))
            .px(px(32.))
            .py(px(26.))
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(scaled(64.))
                            .rounded_full()
                            .bg(Theme::accent_soft())
                            .child(icon(Icon::Group, 30., Theme::accent())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .debug_selector(|| "group-name".into())
                                    .text_size(scaled(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::bright())
                                    .child(g.name.clone()),
                            )
                            .child(div().text_xs().text_color(Theme::muted()).child(count)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .when(!empty && g.unconfirmed.is_empty(), |d| {
                        d.child(
                            button("group-write".into(), "Write mail to the group")
                                .bg(Theme::accent())
                                .border_color(Theme::accent())
                                .text_color(Theme::bg())
                                .font_weight(FontWeight::SEMIBOLD)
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
            .when(!g.unconfirmed.is_empty(), |d| {
                d.child(div().text_sm().text_color(Theme::bright()).child(
                    "Review the old addresses before writing. Keep each address fixed, follow a local contact, \
                     or remove it and add the correct address.",
                ))
            })
            .child(div().pt_2().text_xs().text_color(Theme::muted()).child("Add someone"))
            .child(
                div()
                    .key_context("ContactForm")
                    .on_key_down(cx.listener(Self::member_key))
                    .max_w(scaled(420.))
                    .child(field("group-add", &self.own.member, cx)),
            )
            .when(!self.own.naming_group, |d| {
                d.when_some(self.own.error.clone(), |d, e| {
                    d.child(
                        div().debug_selector(|| "groups-error".into()).text_xs().text_color(Theme::error()).child(e),
                    )
                })
            })
            .child(div().mt_auto().pt_3().text_xs().text_color(Theme::muted()).child(
                "Groups stay on this PC. Add people here or with the group buttons on a person. \
                 ↑ ↓ move through the groups, Enter writes to the whole group, typing searches people again.",
            ))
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
    fn a_quoted_group_member_can_include_an_at_sign_or_semicolon() {
        for name in ["Shop @ Work", "Peeters; Bob", "Sales @ Work; East"] {
            let text = recipient(name, "shop@example.org");
            assert_eq!(parse_member(&text), Some((name.to_string(), "shop@example.org".into())));
        }
        assert_eq!(parse_member(r#""Shop @ Work" <a@example.org>, "Bob" <b@example.org>"#), None);
        assert_eq!(parse_member(r#""Shop @ Work" a@example.org; "Bob" <b@example.org>"#), None);
        assert_eq!(parse_member(r#""Unclosed @ name <b@example.org>"#), None);
    }

    #[test]
    fn one_group_member_can_have_a_quoted_nickname() {
        let member = parse_member(r#"Jan "JJ" Janssens <jan@example.org>"#);
        assert_eq!(member, Some(("Jan JJ Janssens".into(), "jan@example.org".into())));
        assert!(parse_member(r#"Jan "JJ Janssens <jan@example.org>"#).is_none());
        assert!(parse_member(r#"Jan "JJ" a@example.org, Bob <b@example.org>"#).is_none());
        assert!(parse_member(r#"Jan "JJ" <a@example.org>; Bob <b@example.org>"#).is_none());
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
        assert_eq!(parse_member("Ann <ann@example.org>, Bob <bob@example.org>"), None);
        assert_eq!(parse_member("ann@example.org, Bob <bob@example.org>"), None);
        assert_eq!(parse_member("just a name"), None);
        let mut g = Group {
            id: 1,
            name: "Family".into(),
            linked: Default::default(),
            unconfirmed: Vec::new(),
            members: vec![("Peeters, Bob".into(), "bob@example.org".into()), (String::new(), "c@example.org".into())],
        };
        let recipients = "\"Peeters, Bob\" <bob@example.org>, c@example.org";
        assert_eq!(group_recipients(&g).as_deref(), Some(recipients));
        g.unconfirmed.push("c@example.org".into());
        assert_eq!(group_recipients(&g), None, "never silently send to a partial or unreviewed group");
    }
}
