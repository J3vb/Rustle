//! What the user made in Rustle and only this PC has, as one file to take along:
//! own contacts and groups, tasks, mail rules, templates, saved searches, signatures and
//! send-as addresses. No passwords and no mail. Importing adds; it never replaces what
//! is already there, so the same file can be read again.

use std::collections::{HashMap, HashSet};

use rusqlite::params;
use rustle_domain::{Address, FolderId, Rule, RuleAction, RuleField};
use serde::{Deserialize, Serialize};
use tracing::{info, instrument};

use crate::{Result, Store, StoreError, clean_email, clean_name};

const FORMAT: &str = "rustle-own-data";
const VERSION: u32 = 1;
/// A file of this size already holds far more than a person makes by hand.
pub const OWN_DATA_MAX: u64 = 10 * 1024 * 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct OwnData {
    format: String,
    version: u32,
    #[serde(default)]
    contacts: Vec<Contact>,
    #[serde(default)]
    groups: Vec<Group>,
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    templates: Vec<Template>,
    #[serde(default)]
    saved_searches: Vec<String>,
    #[serde(default)]
    accounts: Vec<Account>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Contact {
    name: String,
    emails: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Group {
    name: String,
    members: Vec<Member>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Member {
    name: String,
    email: String,
    /// The own contact this address follows, as its place in `contacts`.
    contact: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Task {
    title: String,
    due: Option<String>,
    done_at: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Template {
    name: String,
    body: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Account {
    email: String,
    signature: String,
    send_as: Vec<Address>,
    rules: Vec<SavedRule>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedRule {
    field: String,
    contains: String,
    action: String,
    /// The folder a "move" rule moves to, by its path.
    folder: Option<String>,
    enabled: bool,
}

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Imported {
    /// Things that were not there yet.
    pub added: usize,
    /// Accounts in the file that are not on this PC: their signature and rules wait.
    pub missing_accounts: Vec<String>,
    /// Rules whose folder is not there (yet).
    pub rules_without_folder: usize,
}

impl OwnData {
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|e| StoreError::Io(e.to_string()))
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let not_ours = StoreError::InvalidInput("This is not a file made by Rustle's Export.");
        let Ok(data) = serde_json::from_str::<OwnData>(text) else { return Err(not_ours) };
        if data.format != FORMAT {
            return Err(not_ours);
        }
        if data.version > VERSION {
            return Err(StoreError::InvalidInput("This file is from a newer Rustle. Update Rustle first."));
        }
        Ok(data)
    }
}

fn action_name(action: RuleAction) -> Option<&'static str> {
    match action {
        RuleAction::Move(_) => Some("move"),
        RuleAction::Trash => Some("trash"),
        RuleAction::MarkRead => Some("mark_read"),
        RuleAction::Flag => Some("flag"),
        // Its folder is not known any more.
        RuleAction::DetachedMove => None,
    }
}

impl Store {
    fn own_contacts_all(&self) -> Result<Vec<(i64, String, Vec<String>)>> {
        let ids: Vec<i64> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT id FROM own_contacts ORDER BY id")?;
            stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        let mut out = Vec::new();
        for id in ids {
            if let Some((name, emails)) = self.own_contact(id)? {
                out.push((id, name, emails));
            }
        }
        Ok(out)
    }

    fn all_tasks(&self) -> Result<Vec<Task>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT title, due, done_at FROM tasks ORDER BY created_at, id")?;
        let rows = stmt.query_map(params![], |r| Ok(Task { title: r.get(0)?, due: r.get(1)?, done_at: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    #[instrument(skip_all)]
    pub fn export_own_data(&self) -> Result<OwnData> {
        let mut data = OwnData { format: FORMAT.into(), version: VERSION, ..Default::default() };
        let mut places = HashMap::new();
        for (id, name, emails) in self.own_contacts_all()? {
            places.insert(id, data.contacts.len());
            data.contacts.push(Contact { name, emails });
        }
        for group in self.groups()? {
            let members = group
                .members
                .into_iter()
                .map(|(name, email)| {
                    let contact = group.linked.get(&email).and_then(|id| places.get(id)).copied();
                    Member { name, email, contact }
                })
                .collect();
            data.groups.push(Group { name: group.name, members });
        }
        data.tasks = self.all_tasks()?;
        data.templates = self.list_templates()?.into_iter().map(|t| Template { name: t.name, body: t.body }).collect();
        data.saved_searches = self.list_saved_searches()?.into_iter().map(|s| s.query).collect();
        for account in self.list_accounts()? {
            let folders = self.list_folders(account.id)?;
            let rules = self
                .rules(account.id)?
                .into_iter()
                .filter_map(|r| {
                    let action = action_name(r.action)?.to_string();
                    let folder = match r.action {
                        RuleAction::Move(id) => Some(folders.iter().find(|f| f.id == id)?.path.clone()),
                        _ => None,
                    };
                    let field = r.field.name().to_string();
                    Some(SavedRule { field, contains: r.contains, action, folder, enabled: r.enabled })
                })
                .collect();
            data.accounts.push(Account {
                email: account.config.email,
                signature: self.signature(account.id)?,
                send_as: self.aliases(account.id)?,
                rules,
            });
        }
        info!(
            contacts = data.contacts.len(),
            groups = data.groups.len(),
            tasks = data.tasks.len(),
            "own data gathered for a file"
        );
        Ok(data)
    }

    /// Add what the file has and this PC has not. `now` in Unix seconds.
    #[instrument(skip_all)]
    pub fn import_own_data(&self, data: &OwnData, now: i64) -> Result<Imported> {
        let mut done = Imported::default();
        let contacts = self.import_contacts(data, now, &mut done)?;
        self.import_groups(data, &contacts, &mut done)?;

        let mut have: HashSet<(String, Option<String>)> =
            self.all_tasks()?.into_iter().map(|t| (t.title, t.due)).collect();
        for task in &data.tasks {
            let title = crate::clean_task_title(&task.title);
            if title.is_empty() || !have.insert((title.clone(), task.due.clone())) {
                continue;
            }
            let id = self.add_task(&title, task.due.as_deref().and_then(|d| d.parse().ok()), now)?;
            if task.done_at.is_some() {
                self.set_task_done(id, task.done_at)?;
            }
            done.added += 1;
        }

        let mut names: HashSet<String> = self.list_templates()?.into_iter().map(|t| t.name.to_lowercase()).collect();
        for t in &data.templates {
            if names.insert(t.name.trim().to_lowercase()) && self.save_template(&t.name, &t.body)?.is_some() {
                done.added += 1;
            }
        }

        let before = self.list_saved_searches()?.len();
        for query in &data.saved_searches {
            self.save_search(query)?;
        }
        done.added += self.list_saved_searches()?.len() - before;

        self.import_accounts(data, &mut done)?;
        info!(
            added = done.added,
            missing_accounts = done.missing_accounts.len(),
            rules_without_folder = done.rules_without_folder,
            "own data read from a file"
        );
        Ok(done)
    }

    /// The id on this PC of each contact in the file, in the file's order.
    fn import_contacts(&self, data: &OwnData, now: i64, done: &mut Imported) -> Result<Vec<Option<i64>>> {
        let key = |name: &str, emails: &[String]| {
            let mut emails: Vec<String> = emails.iter().filter_map(|e| clean_email(e)).collect();
            emails.sort();
            emails.dedup();
            (clean_name(name), emails)
        };
        let mut have: HashMap<_, _> =
            self.own_contacts_all()?.into_iter().map(|(id, n, e)| (key(&n, &e), id)).collect();
        let mut ids = Vec::new();
        for c in &data.contacts {
            let new = key(&c.name, &c.emails);
            if new.0.is_empty() && new.1.is_empty() {
                ids.push(None);
                continue;
            }
            let id = match have.get(&new) {
                Some(&id) => id,
                None => {
                    let id = self.save_own_contact(None, &c.name, &c.emails, now)?;
                    have.insert(new, id);
                    done.added += 1;
                    id
                }
            };
            ids.push(Some(id));
        }
        Ok(ids)
    }

    fn import_groups(&self, data: &OwnData, contacts: &[Option<i64>], done: &mut Imported) -> Result<()> {
        for group in &data.groups {
            let name = clean_name(&group.name);
            let existing = self.groups()?.into_iter().find(|g| g.name.to_lowercase() == name.to_lowercase());
            let (id, members) = match existing {
                Some(g) => (g.id, g.members),
                None => {
                    let Some(id) = self.add_group(&name)? else { continue };
                    done.added += 1;
                    (id, Vec::new())
                }
            };
            let have: HashSet<String> = members.iter().filter_map(|(_, e)| clean_email(e)).collect();
            for m in &group.members {
                let Some(email) = clean_email(&m.email) else { continue };
                if have.contains(&email) {
                    continue;
                }
                let added = match m.contact.and_then(|i| contacts.get(i).copied().flatten()) {
                    Some(contact) => self.add_contact_to_group(id, contact, &email)?,
                    None => self.add_to_group(id, &m.name, &email)?,
                };
                done.added += usize::from(added);
            }
        }
        Ok(())
    }

    fn import_accounts(&self, data: &OwnData, done: &mut Imported) -> Result<()> {
        let accounts = self.list_accounts()?;
        for saved in &data.accounts {
            let Some(account) = accounts.iter().find(|a| a.config.email.eq_ignore_ascii_case(&saved.email)) else {
                done.missing_accounts.push(saved.email.clone());
                continue;
            };
            let id = account.id;
            if self.signature(id)?.is_empty() && !saved.signature.trim().is_empty() {
                self.set_signature(id, &saved.signature)?;
                done.added += 1;
            }
            let mut send_as = self.aliases(id)?;
            let before = send_as.len();
            for a in &saved.send_as {
                let known = send_as.iter().any(|b| b.email.eq_ignore_ascii_case(&a.email));
                if !known && clean_email(&a.email).is_some() {
                    let name = a.name.as_deref().map(clean_name).filter(|n| !n.is_empty());
                    send_as.push(Address { name, email: a.email.trim().into() });
                }
            }
            if send_as.len() > before {
                self.set_aliases(id, &send_as)?;
                done.added += send_as.len() - before;
            }

            let folders = self.list_folders(id)?;
            let mut rules = self.rules(id)?;
            for r in &saved.rules {
                let Some(field) = RuleField::from_name(&r.field) else { continue };
                let folder: Option<FolderId> =
                    r.folder.as_ref().and_then(|p| folders.iter().find(|f| &f.path == p)).map(|f| f.id);
                let action = match (r.action.as_str(), folder) {
                    ("move", Some(folder)) => RuleAction::Move(folder),
                    ("move", None) => {
                        done.rules_without_folder += 1;
                        continue;
                    }
                    ("trash", _) => RuleAction::Trash,
                    ("mark_read", _) => RuleAction::MarkRead,
                    ("flag", _) => RuleAction::Flag,
                    _ => continue,
                };
                let contains = r.contains.trim().to_string();
                let known = rules.iter().any(|k| {
                    k.field == field && k.action == action && k.contains.to_lowercase() == contains.to_lowercase()
                });
                if contains.is_empty() || known {
                    continue;
                }
                let rule = Rule { id: None, account: id, field, contains, action, enabled: r.enabled };
                self.save_rule(&rule)?;
                rules.push(rule);
                done.added += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use rustle_domain::FolderRole;

    fn pc() -> (Store, rustle_domain::AccountId, FolderId) {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.com")).unwrap();
        let folder = store.upsert_folder(account, "Jobs", Some("/"), None::<FolderRole>).unwrap();
        (store, account, folder)
    }

    #[test]
    fn what_the_user_made_moves_to_another_pc_once() {
        let (old, account, folder) = pc();
        let bob = old.save_own_contact(None, "Bob", &["bob@example.test".into()], 1).unwrap();
        let group = old.add_group("Team").unwrap().unwrap();
        old.add_contact_to_group(group, bob, "bob@example.test").unwrap();
        old.add_to_group(group, "Ann", "ann@example.test").unwrap();
        let task = old.add_task("Send the figures", "2026-12-31".parse().ok(), 1).unwrap();
        old.set_task_done(task, Some(5)).unwrap();
        old.save_template("Thanks", "Thank you.").unwrap();
        old.save_search("from:bob").unwrap();
        old.set_signature(account, "Kind regards").unwrap();
        old.set_aliases(account, &[Address { name: None, email: "shop@example.com".into() }]).unwrap();
        let action = RuleAction::Move(folder);
        let rule = Rule { id: None, account, field: RuleField::From, contains: "bob".into(), action, enabled: true };
        old.save_rule(&rule).unwrap();

        let file = old.export_own_data().unwrap().to_json().unwrap();
        let data = OwnData::from_json(&file).unwrap();

        let (new, account, folder) = pc();
        let done = new.import_own_data(&data, 2).unwrap();
        assert!(done.missing_accounts.is_empty() && done.rules_without_folder == 0, "{done:?}");
        assert_eq!(new.signature(account).unwrap(), "Kind regards");
        assert_eq!(new.aliases(account).unwrap()[0].email, "shop@example.com");
        assert_eq!(new.rules(account).unwrap()[0].action, RuleAction::Move(folder));
        assert_eq!(new.groups().unwrap()[0].members.len(), 2);
        assert_eq!(new.groups().unwrap()[0].linked.len(), 1, "Bob still follows the contact");
        assert_eq!(new.tasks().unwrap()[0].done_at, Some(5));
        assert_eq!(new.export_own_data().unwrap().to_json().unwrap(), file, "everything came along");

        assert_eq!(new.import_own_data(&data, 3).unwrap().added, 0, "reading it again adds nothing");
    }

    #[test]
    fn a_group_follows_the_same_contact_when_two_share_an_address() {
        let (old, _, _) = pc();
        old.save_own_contact(None, "Front desk", &["info@example.test".into()], 1).unwrap();
        let ann = old.save_own_contact(None, "Ann", &["info@example.test".into()], 1).unwrap();
        let group = old.add_group("Team").unwrap().unwrap();
        old.add_contact_to_group(group, ann, "info@example.test").unwrap();

        let (new, _, _) = pc();
        new.import_own_data(&old.export_own_data().unwrap(), 2).unwrap();
        let group = &new.groups().unwrap()[0];
        assert_eq!(group.members[0].0, "Ann");
        assert_eq!(new.own_contact(group.linked["info@example.test"]).unwrap().unwrap().0, "Ann");
    }

    #[test]
    fn what_cannot_be_placed_is_told_and_what_is_there_stays() {
        let (old, account, folder) = pc();
        old.set_signature(account, "Old").unwrap();
        old.save_template("Thanks", "old text").unwrap();
        let action = RuleAction::Move(folder);
        let rule = Rule { id: None, account, field: RuleField::From, contains: "x".into(), action, enabled: true };
        old.save_rule(&rule).unwrap();
        let data = old.export_own_data().unwrap();

        let new = Store::open_in_memory().unwrap();
        assert_eq!(new.import_own_data(&data, 1).unwrap().missing_accounts, ["me@example.com"]);

        let account = new.insert_account(&sample_config("me@example.com")).unwrap();
        new.set_signature(account, "Mine").unwrap();
        new.save_template("thanks", "my text").unwrap();
        let done = new.import_own_data(&data, 1).unwrap();
        assert_eq!(done.rules_without_folder, 1);
        assert_eq!(new.signature(account).unwrap(), "Mine");
        assert_eq!(new.list_templates().unwrap()[0].body, "my text");

        assert!(OwnData::from_json("{}").is_err());
        assert!(OwnData::from_json("not json").is_err());
        assert!(OwnData::from_json(r#"{"format":"rustle-own-data","version":99}"#).is_err());
    }
}
