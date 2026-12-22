//! The contacts screen without the drawing: who is listed, in which order,
//! and who is selected.

use rustle_domain::AccountId;
use rustle_storage::{ContactLists, Person, Store};
use tracing::warn;

/// Which people the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    /// Address books and people from mail, by name.
    #[default]
    All,
    /// Every address book: those of your accounts and the contacts made in Rustle.
    Book,
    /// The address book of one account.
    Account(AccountId),
    /// The contacts made in Rustle.
    Own,
    /// People you only know from mail, the ones you mail with most first.
    Mail,
    /// The groups made in Rustle instead of people.
    Groups,
}

pub struct ContactsState {
    store: Store,
    people: ContactLists,
    /// Display copies put the matching address first without changing the saved order.
    shown: Vec<Person>,
    pub show: Show,
    query: String,
    /// The selected row of the list.
    pub selected: Option<usize>,
}

/// Whether a person belongs in a list (Groups lists groups, not people).
fn fits(p: &Person, show: Show) -> bool {
    match show {
        Show::All => true,
        Show::Book => p.in_book(),
        Show::Account(id) => p.books.contains(&id),
        Show::Own => p.own.is_some(),
        Show::Mail => !p.in_book(),
        Show::Groups => false,
    }
}

/// Every word typed must be part of the name or of an address.
fn matches(p: &Person, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let name = p.name.to_lowercase();
    p.emails.iter().any(|e| words.iter().all(|w| name.contains(w) || e.contains(w)))
}

impl ContactsState {
    pub fn new(store: Store) -> Self {
        let mut s = Self {
            store,
            people: ContactLists::default(),
            shown: Vec::new(),
            show: Show::All,
            query: String::new(),
            selected: None,
        };
        s.reload();
        // With an address book that is what you come for; people from mail are one click away.
        if s.counts().0 > 0 {
            s.set_show(Show::Book);
        }
        s
    }

    /// Read everybody again (after a contact sync or new mail). The selected person stays selected.
    pub fn reload(&mut self) {
        let keep = self.selected().cloned();
        let unselected = keep.is_none() && !self.shown.is_empty();
        self.people = self.store.contact_lists().unwrap_or_else(|e| {
            warn!(error = %e, "could not read the contacts");
            ContactLists::default()
        });
        self.refresh();
        if unselected {
            self.selected = None;
        }
        if let Some(old) = keep {
            self.selected = self.find_again(&old);
        }
    }

    /// The row that is `old` after a reload, or none: a neighbour must never take its place,
    /// because Enter writes to the selected person.
    fn find_again(&self, old: &Person) -> Option<usize> {
        let only = |same: &dyn Fn(&Person) -> bool| {
            let mut rows = self.shown.iter().enumerate().filter(|(_, p)| same(p));
            match (rows.next(), rows.next()) {
                (Some((ix, _)), None) => Some(ix),
                _ => None,
            }
        };
        if !old.sources.is_empty() {
            let whole = |p: &Person| old.sources.iter().all(|source| p.sources.contains(source));
            if let Some(ix) = self.shown.iter().position(whole) {
                return Some(ix);
            }
            // A joined person can lose a card. Keep the remaining part only when the row is unique.
            let overlaps = |p: &Person| p.sources.iter().any(|source| old.sources.contains(source));
            if self.people.all.iter().any(overlaps) {
                return only(&overlaps);
            }
        } else {
            let same = |p: &Person| match old.own {
                Some(id) => p.own == Some(id),
                None => p.own.is_none() && p.books.is_empty() && p.emails == old.emails,
            };
            let rows = self.shown.iter().enumerate().filter(|(_, p)| same(p));
            if let Some((ix, _)) = rows.min_by_key(|(_, p)| p.name != old.name) {
                return Some(ix);
            }
            // Still there but filtered out: nobody else takes the selection.
            if self.people.all.iter().any(same) {
                return None;
            }
        }
        // The card is new or has a new identity: follow the addresses. When a card is gone, a
        // person with another name at the same address (a family, a shop) is somebody else.
        let had_card = !old.sources.is_empty() || old.own.is_some();
        only(&|p: &Person| old.emails.iter().all(|e| p.emails.contains(e)) && (!had_card || p.name == old.name))
    }

    fn clamp(&mut self) {
        self.selected = match (self.selected, self.shown.len()) {
            (_, 0) => None,
            (Some(ix), n) => Some(ix.min(n - 1)),
            (None, _) => Some(0),
        };
    }

    fn refresh(&mut self) {
        let words: Vec<String> = self.query.split_whitespace().map(str::to_lowercase).collect();
        let people: &[Person] = match self.show {
            Show::Account(id) => self.people.books.get(&id).map(Vec::as_slice).unwrap_or_default(),
            _ => &self.people.all,
        };
        self.shown = people.iter().filter(|p| fits(p, self.show) && matches(p, &words)).cloned().collect();
        if !words.is_empty() {
            for p in &mut self.shown {
                let name = p.name.to_lowercase();
                let rank = |e: &String| {
                    let exact = words.contains(e);
                    let matched = words.iter().all(|w| name.contains(w) || e.contains(w));
                    (!exact, !matched)
                };
                p.emails.sort_by_key(rank);
            }
        }
        if self.show == Show::Mail {
            // Stable: equal scores stay in name order.
            self.shown.sort_by_key(|p| std::cmp::Reverse(p.score));
        }
        if words.iter().any(|w| w.contains('@')) {
            self.shown.sort_by_key(|p| !p.emails.iter().any(|e| words.contains(e)));
        }
        self.clamp();
    }

    pub fn set_query(&mut self, query: &str) {
        if query != self.query {
            self.query = query.to_string();
            self.selected = None;
            self.refresh();
        }
    }

    pub fn set_show(&mut self, show: Show) {
        if show != self.show {
            self.show = show;
            self.selected = None;
            self.refresh();
        }
    }

    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn row(&self, ix: usize) -> Option<&Person> {
        self.shown.get(ix)
    }

    pub fn selected(&self) -> Option<&Person> {
        self.selected.and_then(|ix| self.row(ix))
    }

    pub fn select(&mut self, ix: usize) {
        if ix < self.shown.len() {
            self.selected = Some(ix);
        }
    }

    /// Arrow keys: move by `rows`, stopping at the ends.
    pub fn move_selection(&mut self, rows: i64) {
        if self.shown.is_empty() {
            return;
        }
        let now = self.selected.unwrap_or(0) as i64;
        self.selected = Some((now + rows).clamp(0, self.shown.len() as i64 - 1) as usize);
    }

    /// How many people are in an address book, and how many are only known from mail.
    pub fn counts(&self) -> (usize, usize) {
        let book = self.people.all.iter().filter(|p| p.in_book()).count();
        (book, self.people.all.len() - book)
    }

    /// How many people a list holds, without what is typed in the search box.
    pub fn count(&self, show: Show) -> usize {
        match show {
            Show::Account(id) => self.people.books.get(&id).map_or(0, Vec::len),
            Show::All => self.people.all.len(),
            Show::Groups => 0,
            _ => self.people.all.iter().filter(|p| fits(p, show)).count(),
        }
    }

    /// Keep a saved contact selected even when another person has the same address.
    pub fn select_own(&mut self, id: i64) {
        let find = |s: &Self| s.shown.iter().position(|p| p.own == Some(id));
        if find(self).is_none() {
            self.query.clear();
            self.show = Show::Book;
            self.refresh();
        }
        if let Some(ix) = find(self) {
            self.selected = Some(ix);
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Offer every local card for a shared address, independent of the current list filter.
    pub fn local_contacts(&self, email: &str) -> impl Iterator<Item = (i64, &Person)> {
        let email = email.to_lowercase();
        self.people.all.iter().filter_map(move |p| {
            let id = p.own?;
            p.emails.contains(&email).then_some((id, p))
        })
    }

    pub fn has_query(&self) -> bool {
        !self.query.trim().is_empty()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use rustle_domain::{Address, AuthKind, FolderRole, MessageHeaders, Provider};

    use super::*;

    /// Two people in the address book (Ann with two addresses, Bob), and three only known
    /// from mail: a shop (2 mails received), Zoe (written to once) and Carl (wrote once).
    pub(crate) fn store_with_people() -> Store {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&rustle_accounts::preset(Provider::Custom, "me@example.com", "Me")).unwrap();
        assert_eq!(store.get_account(acc).unwrap().config.auth, AuthKind::Password);
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
        let addr = |name: &str, email: &str| Address {
            name: (!name.is_empty()).then(|| name.to_string()),
            email: email.into(),
        };
        let mail = |uid: u32, from: Address, to: Address| MessageHeaders {
            uid,
            subject: format!("Subject {uid}"),
            from: Some(from),
            to: vec![to],
            cc: Vec::new(),
            date: 1_797_000_000 + uid as i64,
            flags: Default::default(),
            size: 100,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        let me = || addr("Me", "me@example.com");
        store
            .upsert_messages(
                inbox,
                &[
                    mail(1, addr("Shop News", "news@shop.example"), me()),
                    mail(2, addr("Shop News", "news@shop.example"), me()),
                    mail(3, addr("Carl", "carl@example.org"), me()),
                ],
            )
            .unwrap();
        store.upsert_messages(sent, &[mail(4, me(), addr("Zoe Maes", "zoe@example.org"))]).unwrap();
        store
            .upsert_contact(acc, "c1", "e", "Ann Janssens", &["ann.j@example.net".into(), "ann@home.example".into()])
            .unwrap();
        store.upsert_contact(acc, "c2", "e", "Bob Peeters", &["bob@example.org".into()]).unwrap();
        store
    }

    #[test]
    fn a_deleted_card_does_not_hand_the_selection_to_a_namesake_address() {
        // Ann and Tom share one address. With Ann's card gone only Tom has it.
        let store = store_with_people();
        let acc = store.list_accounts().unwrap()[0].id;
        store.upsert_contact(acc, "ann-home", "e", "Ann Home", &["home@example.org".into()]).unwrap();
        store.upsert_contact(acc, "tom", "e", "Tom Home", &["home@example.org".into()]).unwrap();
        let mut s = ContactsState::new(store.clone());
        s.set_query("Ann Home");
        assert_eq!(s.selected().unwrap().name, "Ann Home");
        s.set_query("home@example.org");
        s.selected = s.shown.iter().position(|p| p.name == "Ann Home");
        store.delete_contacts(acc, &["ann-home".into()]).unwrap();
        s.reload();
        assert_eq!(s.selected().map(|p| p.name.clone()), None, "Enter would write to Tom");
    }

    #[test]
    fn search_and_account_filter_use_the_matching_address() {
        let store = store_with_people();
        let other = rustle_accounts::preset(Provider::Custom, "work@example.com", "Work");
        let work = store.insert_account(&other).unwrap();
        store.upsert_contact(work, "c1", "e", "Ann Janssens", &["ann@work.example".into()]).unwrap();
        let mut s = ContactsState::new(store);
        s.set_query("ANN@WORK.EXAMPLE");
        assert_eq!(s.selected().unwrap().emails[0], "ann@work.example");
        s.set_query("");
        assert_eq!(s.selected().unwrap().emails[0], "ann.j@example.net");
        s.set_show(Show::Account(work));
        assert_eq!(s.selected().unwrap().emails, ["ann@work.example"]);
        s.set_query("home.example");
        assert!(s.selected().is_none());
    }

    #[test]
    fn contact_search_and_suggestions_match_unicode_names_and_addresses() {
        let store = store_with_people();
        let acc = store.list_accounts().unwrap()[0].id;
        let emails = ["first@example.net".into(), "info@MÜLLER.de".into()];
        store.upsert_contact(acc, "unicode", "e", "Élodie", &emails).unwrap();
        let mut s = ContactsState::new(store.clone());
        for query in ["info@müller.de", "INFO@MÜLLER.DE", "mÜll"] {
            s.set_query(query);
            assert_eq!(names(&s), ["Élodie"]);
            assert_eq!(s.selected().unwrap().emails[0], "info@müller.de");
            let found = store.suggest_addresses(query).unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].email, "info@müller.de");
        }
        s.set_show(Show::Account(acc));
        s.set_query("élodie");
        assert_eq!(s.selected().unwrap().emails[0], "first@example.net");
        assert_eq!(store.suggest_addresses("ÉLODIE").unwrap().len(), 2);
        s.set_query("ÉLODIE müll");
        assert_eq!(s.selected().unwrap().emails[0], "info@müller.de");
    }

    #[test]
    fn account_counts_match_their_own_rows_even_when_another_book_joins_them() {
        let store = Store::open_in_memory().unwrap();
        let work = store.insert_account(&rustle_accounts::preset(Provider::Custom, "work@x.be", "Work")).unwrap();
        let home = store.insert_account(&rustle_accounts::preset(Provider::Custom, "home@x.be", "Home")).unwrap();
        let emails = ["ann@one.example".into(), "ann@two.example".into()];
        store.upsert_contact(work, "one", "e", "Ann", &emails[..1]).unwrap();
        store.upsert_contact(work, "two", "e", "Ann", &emails[1..]).unwrap();
        store.upsert_contact(home, "both", "e", "Ann", &emails).unwrap();

        let mut s = ContactsState::new(store.clone());
        assert_eq!((s.count(Show::Book), s.len()), (1, 1));
        assert_eq!(s.count(Show::Account(work)), 2);
        assert_eq!(s.count(Show::Account(home)), 1);
        s.set_show(Show::Account(work));
        assert_eq!(s.len(), 2);
        assert_eq!(s.row(0).unwrap().emails, ["ann@one.example"]);
        assert_eq!(s.row(1).unwrap().emails, ["ann@two.example"]);
        s.set_query("two");
        assert_eq!((s.count(Show::Account(work)), s.len()), (2, 1));

        store.upsert_contact(work, "both", "e", "Ann", &emails).unwrap();
        s.reload();
        s.set_query("");
        assert_eq!((s.count(Show::Account(work)), s.len()), (1, 1));
        assert_eq!(s.selected().unwrap().entries, 3);
        s.set_show(Show::Account(home));
        assert_eq!(s.count(Show::Account(home)), s.len());
        assert_eq!(s.selected().unwrap().entries, 1);
    }

    #[test]
    fn namesakes_have_separate_edit_and_delete_targets() {
        let store = store_with_people();
        let first = store.save_own_contact(None, "Alex Doe", &["a@example.org".into()], 1).unwrap();
        let other = store.save_own_contact(None, "Alex Doe", &["b@example.org".into()], 1).unwrap();
        let mut s = ContactsState::new(store.clone());
        s.set_query("b@example.org");
        assert_eq!(s.selected().unwrap().own, Some(other));
        store.delete_own_contact(s.selected().unwrap().own.unwrap()).unwrap();
        assert!(store.own_contact(first).unwrap().is_some());
        assert!(store.own_contact(other).unwrap().is_none());
    }

    fn names(s: &ContactsState) -> Vec<&str> {
        (0..s.len()).map(|ix| s.row(ix).unwrap().label()).collect()
    }

    /// Review: "Contacts screen: contacts are only used for suggestions."
    #[test]
    fn the_list_starts_on_the_address_book_and_can_show_people_from_mail() {
        let mut s = ContactsState::new(store_with_people());
        assert_eq!(s.show, Show::Book);
        assert_eq!(names(&s), vec!["Ann Janssens", "Bob Peeters"]);
        assert_eq!(s.counts(), (2, 3));
        assert_eq!(s.selected().unwrap().label(), "Ann Janssens", "the first one is selected");

        s.set_show(Show::All);
        assert_eq!(names(&s), vec!["Ann Janssens", "Bob Peeters", "Carl", "Shop News", "Zoe Maes"]);
        s.set_show(Show::Mail);
        assert_eq!(names(&s), vec!["Zoe Maes", "Shop News", "Carl"], "most mail first: written to counts three times");

        // Without an address book the screen starts on everybody.
        let empty = ContactsState::new(Store::open_in_memory().unwrap());
        assert_eq!((empty.show, empty.len(), empty.selected), (Show::All, 0, None));
    }

    #[test]
    fn the_list_can_show_one_account_or_the_contacts_made_in_rustle() {
        let store = store_with_people();
        let acc = store.list_accounts().unwrap()[0].id;
        store.save_own_contact(None, "Dirk", &["dirk@example.org".into()], 1).unwrap();
        let mut s = ContactsState::new(store);
        assert_eq!(names(&s), vec!["Ann Janssens", "Bob Peeters", "Dirk"], "all address books, Rustle's too");
        s.set_show(Show::Account(acc));
        assert_eq!(names(&s), vec!["Ann Janssens", "Bob Peeters"]);
        s.set_show(Show::Own);
        assert_eq!(names(&s), vec!["Dirk"]);
        s.set_show(Show::Account(AccountId(99)));
        assert_eq!((s.len(), s.selected), (0, None), "an account that is gone has nobody");
        assert_eq!(
            [s.count(Show::Book), s.count(Show::Account(acc)), s.count(Show::Own), s.count(Show::Mail)],
            [3, 2, 1, 3]
        );
        assert_eq!(s.count(Show::All), 6);
        assert_eq!(s.count(Show::Groups), 0);
        s.set_query("ann");
        assert_eq!(s.count(Show::Book), 3, "the count ignores the search box");
    }

    #[test]
    fn typing_narrows_the_list_by_name_or_address() {
        let mut s = ContactsState::new(store_with_people());
        s.set_show(Show::All);
        s.set_query("example.org");
        assert_eq!(names(&s), vec!["Bob Peeters", "Carl", "Zoe Maes"]);
        s.set_query("PEET bob");
        assert_eq!(names(&s), vec!["Bob Peeters"], "every word must fit, case does not matter");
        s.set_query("home.example");
        assert_eq!(names(&s), vec!["Ann Janssens"], "her second address finds her too");
        s.set_query("nobody");
        assert_eq!((s.len(), s.selected), (0, None));
        assert!(s.selected().is_none());
        s.set_query("");
        assert_eq!(s.len(), 5);
        assert!(!s.has_query());
    }

    #[test]
    fn the_selection_moves_stops_at_the_ends_and_survives_a_reload() {
        let store = store_with_people();
        let mut s = ContactsState::new(store.clone());
        s.set_show(Show::All);
        s.move_selection(-1);
        assert_eq!(s.selected, Some(0));
        s.move_selection(2);
        assert_eq!(s.selected().unwrap().label(), "Carl");
        s.move_selection(99);
        assert_eq!(s.selected().unwrap().label(), "Zoe Maes");
        s.select(1);
        assert_eq!(s.selected().unwrap().label(), "Bob Peeters");
        s.select(99);
        assert_eq!(s.selected, Some(1), "a row that is not there changes nothing");

        // A contact sync adds somebody in front: Bob stays the selected one.
        let acc = store.list_accounts().unwrap()[0].id;
        store.upsert_contact(acc, "c0", "e", "Aaron", &["aaron@example.org".into()]).unwrap();
        s.reload();
        assert_eq!(names(&s)[0], "Aaron");
        assert_eq!(s.selected().unwrap().label(), "Bob Peeters");
        // The selected person is deleted: nobody else is selected in their place.
        store.delete_contacts(acc, &["c2".to_string()]).unwrap();
        s.reload();
        assert!(s.selected().is_none());
        assert!(!names(&s).contains(&"Bob Peeters"));
    }

    #[test]
    fn a_person_from_mail_who_gets_a_card_stays_selected() {
        let store = store_with_people();
        let mut s = ContactsState::new(store.clone());
        s.set_show(Show::All);
        let zoe = names(&s).iter().position(|n| *n == "Zoe Maes").unwrap();
        s.select(zoe);
        let acc = store.list_accounts().unwrap()[0].id;
        store.upsert_contact(acc, "c0", "e", "Ada", &["ada@example.org".into()]).unwrap();
        store.upsert_contact(acc, "z", "e", "Zoe Maes", &["zoe@example.org".into()]).unwrap();
        s.reload();
        assert_eq!(s.selected().unwrap().label(), "Zoe Maes");

        // The server makes the card again with another id.
        store.delete_contacts(acc, &["z".to_string()]).unwrap();
        store.upsert_contact(acc, "z2", "e", "Zoe Maes", &["zoe@example.org".into()]).unwrap();
        store.upsert_contact(acc, "c00", "e", "Abe", &["abe@example.org".into()]).unwrap();
        s.reload();
        assert_eq!(s.selected().unwrap().label(), "Zoe Maes");
    }

    #[test]
    fn a_legacy_group_address_offers_the_matching_local_contact() {
        let store = Store::open_in_memory().unwrap();
        let id = store.save_own_contact(None, "Team", &["team@müller.de".into()], 1).unwrap();
        let state = ContactsState::new(store);
        let matches: Vec<_> = state.local_contacts("team@mÜller.de").map(|(id, _)| id).collect();
        assert_eq!(matches, [id]);
    }
}
