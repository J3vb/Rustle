//! The fake calendar and address book servers of [`FakeBackend`] (see `fake.rs`).

use async_trait::async_trait;
use rustle_protocol::caldav::{DavObject, RemoteCalendar};
use rustle_protocol::contacts::RemoteContact;

use super::{FakeBackend, FakeDav};
use crate::EngineError;
use crate::calendar::DavSession;
use crate::contacts::FetchedContacts;

impl FakeBackend {
    fn dav_state<T>(&self, f: impl FnOnce(&mut FakeDav) -> Result<T, EngineError>) -> Result<T, EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.dav.reject {
            return Err(EngineError::Auth("fake calendar server said 403".into()));
        }
        f(&mut st.dav)
    }
}

impl FakeBackend {
    /// Saving or deleting events is refused the way a read-only calendar refuses it.
    pub fn make_calendars_read_only(&self, read_only: bool) {
        self.state.lock().unwrap().dav.read_only = read_only;
    }

    /// This contact stays listed, but a download leaves it out (or not any more).
    pub fn withhold_contact(&self, source: &str, withhold: bool) {
        let mut st = self.state.lock().unwrap();
        if withhold {
            st.contacts.withheld.insert(source.into())
        } else {
            st.contacts.withheld.remove(source)
        };
    }

    /// This contact comes as something Rustle cannot read (or as a contact again).
    pub fn spoil_contact(&self, source: &str, spoil: bool) {
        let mut st = self.state.lock().unwrap();
        if spoil {
            st.contacts.spoiled.insert(source.into())
        } else {
            st.contacts.spoiled.remove(source)
        };
    }
}

impl FakeDav {
    fn check_writes(&self) -> Result<(), EngineError> {
        if self.read_only {
            return Err(EngineError::Server(rustle_protocol::caldav::READ_ONLY.into()));
        }
        if self.fail_writes {
            return Err(EngineError::Server("fake calendar server said 500".into()));
        }
        Ok(())
    }
}

#[async_trait]
impl DavSession for FakeBackend {
    async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, EngineError> {
        self.dav_state(|d| {
            d.starts.push(start.into());
            Ok(d.home.clone())
        })
    }

    async fn find_calendar_homes(&self, start: &str, cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        let homes = self.state.lock().unwrap().dav.homes.clone();
        if !homes.is_empty() {
            return Ok(homes);
        }
        // stop_serving_calendars simulates empty discovery. The engine can
        // still try its cached home independently of that result.
        if let Some(home) = cached
            && self.state.lock().unwrap().dav.home.is_some()
        {
            return Ok(vec![home.to_owned()]);
        }
        Ok(self.find_calendar_home(start).await?.into_iter().collect())
    }

    async fn list_calendars(&self, home: &str) -> Result<Vec<RemoteCalendar>, EngineError> {
        let hook = self.during_calendar_list.lock().unwrap().take();
        if let Some(f) = hook {
            f();
        }
        self.dav_state(|d| {
            if d.broken_homes.contains(home) {
                return Err(EngineError::Server("503: calendar home temporarily unavailable".into()));
            }
            Ok(d.calendars
                .iter()
                .filter(|(url, _)| d.homes.is_empty() || url.starts_with(home))
                .map(|(url, c)| RemoteCalendar {
                    url: url.clone(),
                    name: c.name.clone(),
                    color: None,
                    ctag: Some(c.ctag.to_string()),
                    can_edit: !c.read_only,
                    is_default: c.is_default,
                })
                .collect())
        })
    }

    async fn list_events(&self, calendar: &str) -> Result<Vec<DavObject>, EngineError> {
        self.dav_state(|d| {
            d.lists += 1;
            if d.broken.contains(calendar) {
                return Err(EngineError::Server("500 broken calendar".into()));
            }
            let cal = d.calendars.get(calendar).ok_or_else(|| EngineError::Server("404".into()))?;
            Ok(cal
                .events
                .iter()
                .map(|(url, (etag, _))| DavObject { url: url.clone(), etag: etag.clone(), ics: None })
                .collect())
        })
    }

    async fn fetch_events(&self, calendar: &str, urls: &[String]) -> Result<Vec<DavObject>, EngineError> {
        self.dav_state(|d| {
            let cal = d.calendars.get(calendar).cloned().ok_or_else(|| EngineError::Server("404".into()))?;
            let out: Vec<DavObject> = urls
                .iter()
                .filter(|u| !d.withheld.contains(*u))
                .filter_map(|u| {
                    cal.events.get(u).map(|(etag, ics)| DavObject {
                        url: u.clone(),
                        etag: etag.clone(),
                        ics: Some(ics.clone()),
                    })
                })
                .collect();
            d.fetched += out.len() as u32;
            Ok(out)
        })
    }

    async fn save_event(
        &self,
        calendar: &str,
        existing: Option<&DavObject>,
        fields: &rustle_calendar::EventFields,
        change_times: bool,
    ) -> Result<DavObject, EngineError> {
        self.dav_state(|d| {
            d.check_writes()?;
            let now = chrono::Utc::now();
            let cal = d.calendars.get_mut(calendar).ok_or_else(|| EngineError::Server("404".into()))?;
            let (url, ics) = match existing {
                Some(old) => {
                    let current = cal.events.get(&old.url).map(|(etag, _)| etag);
                    if current != Some(&old.etag) {
                        return Err(EngineError::Server("this event was changed somewhere else".into()));
                    }
                    let ics = rustle_calendar::update_event_ics(
                        old.ics.as_deref().unwrap_or_default(),
                        fields,
                        change_times,
                        now,
                    );
                    (old.url.clone(), ics)
                }
                None => {
                    let uid = crate::calendar::new_uid();
                    (crate::calendar::event_url(calendar, &uid), rustle_calendar::new_event_ics(&uid, fields, now))
                }
            };
            d.next_etag += 1;
            d.writes += 1;
            let etag = format!("\"{}\"", d.next_etag);
            let cal = d.calendars.get_mut(calendar).expect("checked above");
            cal.ctag += 1;
            cal.events.insert(url.clone(), (etag.clone(), ics.clone()));
            Ok(DavObject { url, etag, ics: Some(ics) })
        })
    }

    async fn put_ics(&self, url: &str, ics: &str, etag: Option<&str>) -> Result<DavObject, EngineError> {
        let saved = self.dav_state(|d| {
            d.check_writes()?;
            let current =
                d.calendars.iter().find_map(|(c, cal)| cal.events.get(url).map(|(e, _)| (c.clone(), e.clone())));
            let calendar = match (current, etag) {
                (Some((c, now)), Some(tag)) if now == tag => c,
                (None, None) => d
                    .calendars
                    .keys()
                    .find(|c| url.starts_with(c.as_str()))
                    .cloned()
                    .ok_or_else(|| EngineError::Server("404".into()))?,
                _ => return Err(EngineError::Server("412: the event file changed or is there already".into())),
            };
            d.next_etag += 1;
            d.writes += 1;
            let etag = format!("\"{}\"", d.next_etag);
            let cal = d.calendars.get_mut(&calendar).expect("found above");
            cal.ctag += 1;
            cal.events.insert(url.into(), (etag.clone(), ics.into()));
            Ok(DavObject { url: url.into(), etag, ics: Some(ics.into()) })
        })?;
        let held = self.state.lock().unwrap().dav.held_put.take();
        if let Some((wrote, resume)) = held {
            let _ = wrote.send(());
            // Dropping the confirmation simulates a timeout after the server saved the file.
            resume.await.map_err(|_| EngineError::Server("calendar PUT timed out".into()))?;
        }
        Ok(saved)
    }

    async fn remove_event(&self, url: &str, etag: &str) -> Result<(), EngineError> {
        self.dav_state(|d| {
            d.check_writes()?;
            if d.calendars.values().any(|c| c.events.get(url).is_some_and(|(current, _)| current != etag)) {
                return Err(EngineError::Server("this event was changed somewhere else".into()));
            }
            d.writes += 1;
            for cal in d.calendars.values_mut() {
                if cal.events.remove(url).is_some() {
                    cal.ctag += 1;
                }
            }
            Ok(())
        })
    }
}

#[async_trait]
impl crate::contacts::ContactSession for FakeBackend {
    async fn find_home(&self, _start: &str) -> Result<Option<String>, EngineError> {
        let st = self.state.lock().unwrap();
        if st.contacts.reject {
            return Err(EngineError::Auth("fake address book said 403".into()));
        }
        Ok(st.contacts.home.clone())
    }

    async fn find_homes(&self, start: &str, cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        let homes = self.state.lock().unwrap().contacts.homes.clone();
        if !homes.is_empty() {
            return Ok(homes);
        }
        if let Some(home) = cached {
            return Ok(vec![home.to_owned()]);
        }
        Ok(self.find_home(start).await?.into_iter().collect())
    }

    async fn contact_versions(&self, home: &str) -> Result<Vec<(String, String)>, EngineError> {
        let st = self.state.lock().unwrap();
        if st.contacts.reject {
            return Err(EngineError::Auth("fake address book said 403".into()));
        }
        if st.contacts.broken_homes.contains(home) {
            return Err(EngineError::Server("503: address book home temporarily unavailable".into()));
        }
        if st.contacts.home.as_deref() != Some(home) && !st.contacts.homes.iter().any(|url| url == home) {
            if st.contacts.deny_old_home {
                return Err(EngineError::Auth("403: old address book".into()));
            }
            return Err(EngineError::Server("404: address book moved".into()));
        }
        Ok(st
            .contacts
            .cards
            .values()
            .filter(|card| st.contacts.homes.is_empty() || card.source.starts_with(home))
            .map(|card| (card.source.clone(), card.etag.clone()))
            .collect())
    }

    async fn fetch_contacts(&self, sources: &[String]) -> Result<FetchedContacts, EngineError> {
        let mut st = self.state.lock().unwrap();
        let book = &st.contacts;
        let asked = || sources.iter().filter(|s| !book.withheld.contains(*s));
        let contacts: Vec<RemoteContact> =
            asked().filter(|s| !book.spoiled.contains(*s)).filter_map(|s| book.cards.get(s).cloned()).collect();
        let unreadable =
            asked().filter(|s| book.spoiled.contains(*s) && book.cards.contains_key(*s)).cloned().collect();
        st.contacts.fetched += contacts.len() as u32;
        Ok(FetchedContacts { contacts, unreadable })
    }
}
