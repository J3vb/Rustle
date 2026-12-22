//! Gmail contacts through the Google People API: the address book
//! ("connections") and the people Gmail saved because you mailed them
//! ("other contacts"). Read-only.

use std::time::Duration;

use reqwest::{StatusCode, header};
use serde_json::Value;
use tracing::{debug, instrument};
use url::Url;

use crate::ProtocolError;
use crate::contacts::RemoteContact;

pub const PEOPLE_BASE: &str = "https://people.googleapis.com/v1";
/// Pages followed at most per list (1000 contacts each).
const MAX_PAGES: usize = 1000;

pub struct PeopleClient {
    http: reqwest::Client,
    token: String,
    base: Url,
}

impl PeopleClient {
    /// `base` is [`PEOPLE_BASE`] except in tests. The token only goes to its host.
    pub fn new(access_token: &str, base: &str) -> Result<Self, ProtocolError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Rustle")
            .build()
            .map_err(|e| ProtocolError::Http(e.to_string()))?;
        let base =
            Url::parse(base.trim_end_matches('/')).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        if !matches!(base.scheme(), "http" | "https") || base.cannot_be_a_base() {
            return Err(ProtocolError::Http("bad Google contacts address".into()));
        }
        Ok(Self { http, token: access_token.to_string(), base })
    }

    fn same_origin(&self, url: &Url) -> bool {
        url.scheme() == self.base.scheme()
            && url.host_str() == self.base.host_str()
            && url.port_or_known_default() == self.base.port_or_known_default()
    }

    async fn get_json(&self, url: Url) -> Result<Value, ProtocolError> {
        if !self.same_origin(&url) {
            return Err(ProtocolError::Http("Google contacts pointed to another server; not following".into()));
        }
        let resp = self
            .http
            .get(url.clone())
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| ProtocolError::Http(e.without_url().to_string()))?;
        let status = resp.status();
        debug!(path = url.path(), status = status.as_u16(), "people request");
        if status == StatusCode::FORBIDDEN {
            let body = crate::answer::error_text(resp).await;
            return Err(crate::forbidden("Google contacts", &body));
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(ProtocolError::Auth(format!("Google contacts said {}", status.as_u16())));
        }
        // Even valid JSON in a partial response cannot establish which contacts were removed.
        if status != StatusCode::OK {
            return Err(ProtocolError::HttpStatus(status.as_u16()));
        }
        let text = crate::answer::text_up_to(resp, crate::answer::MAX_ANSWER).await?;
        serde_json::from_str(&text).map_err(|e| ProtocolError::Http(format!("bad Google reply: {e}")))
    }

    async fn all(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        list_key: &str,
    ) -> Result<Vec<RemoteContact>, ProtocolError> {
        let mut out = Vec::new();
        let mut progress = ListProgress::default();
        let mut seen_tokens = std::collections::HashSet::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url = self.base.clone();
            url.path_segments_mut().map_err(|_| ProtocolError::Http("bad address".into()))?.extend(path);
            url.query_pairs_mut().extend_pairs(query);
            if let Some(t) = &token {
                url.query_pairs_mut().append_pair("pageToken", t);
            }
            let page = self.get_json(url).await?;
            token = read_page(&page, list_key, &mut out, &mut progress)?;
            match &token {
                None => break,
                // A list that is not read to its end must not count as the whole list: the
                // caller deletes what is missing from it.
                Some(t) if !seen_tokens.insert(t.clone()) => {
                    tracing::warn!(list_key, "people contact list repeated pageToken; not using a partial list");
                    return Err(ProtocolError::Http("the server's list never ended".into()));
                }
                Some(_) => {}
            }
        }
        if token.is_some() {
            tracing::warn!(max_pages = MAX_PAGES, list_key, "people contact list too long; not using a partial list");
            return Err(ProtocolError::Http("the server's list is too long".into()));
        }
        Ok(out)
    }

    /// Address book and "other contacts", those without an address left out.
    #[instrument(skip_all)]
    pub async fn list_contacts(&self) -> Result<Vec<RemoteContact>, ProtocolError> {
        let (mut people, other) = tokio::try_join!(
            self.all(
                &["people", "me", "connections"],
                &[("personFields", "names,emailAddresses"), ("pageSize", "1000")],
                "connections",
            ),
            self.all(
                &["otherContacts"],
                &[("readMask", "names,emailAddresses"), ("pageSize", "1000")],
                "otherContacts",
            ),
        )?;
        people.extend(other);
        Ok(people)
    }
}

/// Count unique people before filtering out contacts that lack an email address.
#[derive(Default)]
struct ListProgress {
    expected: Option<u64>,
    sources: std::collections::HashSet<String>,
}

fn read_page(
    page: &Value,
    key: &str,
    out: &mut Vec<RemoteContact>,
    progress: &mut ListProgress,
) -> Result<Option<String>, ProtocolError> {
    let incomplete = || ProtocolError::Http("incomplete Google contacts response, sync again".into());
    for field in ["totalItems", "totalPeople", "totalSize"] {
        if let Some(value) = page.get(field) {
            let count = value.as_u64().ok_or_else(incomplete)?;
            if progress.expected.is_some_and(|n| n != count) {
                return Err(incomplete());
            }
            progress.expected = Some(count);
        }
    }
    let items = match page.get(key) {
        Some(Value::Array(items)) => items.as_slice(),
        // Google leaves an empty list out, and its zero count with it: `{}` is
        // an empty address book. A count above zero must still be met below.
        None => &[],
        _ => return Err(incomplete()),
    };
    for person in items {
        let source = person.get("resourceName").and_then(Value::as_str).ok_or_else(incomplete)?;
        if source.trim().is_empty() || !progress.sources.insert(source.to_owned()) {
            return Err(incomplete());
        }
        // An address entry without a value is skipped by `to_contact`; the person stays.
        if person.get("emailAddresses").is_some_and(|addresses| !addresses.is_array()) {
            return Err(incomplete());
        }
        if let Some(contact) = to_contact(person) {
            out.push(contact);
        }
    }
    let seen = progress.sources.len() as u64;
    if progress.expected.is_some_and(|n| seen > n) {
        return Err(incomplete());
    }
    match page.get("nextPageToken") {
        None if progress.expected.is_none_or(|n| seen == n) => Ok(None),
        Some(Value::String(t)) if !t.trim().is_empty() => Ok(Some(t.clone())),
        _ => Err(incomplete()),
    }
}

fn to_contact(p: &Value) -> Option<RemoteContact> {
    let emails: Vec<String> = p
        .get("emailAddresses")?
        .as_array()?
        .iter()
        .filter_map(|e| e.get("value").and_then(Value::as_str).map(|v| v.trim().to_string()))
        .filter(|e| e.contains('@'))
        .collect();
    if emails.is_empty() {
        return None;
    }
    let name = crate::headers::one_line(
        p.get("names")
            .and_then(Value::as_array)
            .and_then(|n| n.first())
            .and_then(|n| n.get("displayName"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    Some(RemoteContact {
        source: p.get("resourceName")?.as_str()?.to_string(),
        etag: p.get("etag").and_then(Value::as_str).unwrap_or("").to_string(),
        name,
        emails,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_without_an_address_are_skipped() {
        let p: Value = serde_json::from_str(
            r#"{"resourceName":"people/c1","etag":"%E1","names":[{"displayName":"Ann Janssens"}],
                "emailAddresses":[{"value":"ann@example.net"},{"value":"nope"}]}"#,
        )
        .unwrap();
        let c = to_contact(&p).unwrap();
        assert_eq!((c.source.as_str(), c.etag.as_str(), c.name.as_str()), ("people/c1", "%E1", "Ann Janssens"));
        assert_eq!(c.emails, vec!["ann@example.net"]);
        let none: Value =
            serde_json::from_str(r#"{"resourceName":"people/c2","names":[{"displayName":"X"}]}"#).unwrap();
        assert_eq!(to_contact(&none), None);
    }

    #[test]
    fn incomplete_pages_cannot_be_used_to_remove_contacts() {
        for page in [
            r#"{"connections":{}}"#,
            r#"{"connections":[{}]}"#,
            r#"{"connections":[{"resourceName":"people/1","emailAddresses":{}}]}"#,
            r#"{"connections":[],"nextPageToken":2}"#,
            r#"{"connections":[],"totalItems":1}"#,
            r#"{"connections":[],"totalPeople":1}"#,
            r#"{"connections":[],"totalItems":0,"totalPeople":1}"#,
            r#"{"connections":[{"resourceName":"people/1"}],"totalItems":2}"#,
        ] {
            let page = serde_json::from_str(page).unwrap();
            assert!(read_page(&page, "connections", &mut vec![], &mut ListProgress::default()).is_err());
        }
        let empty = serde_json::json!({"totalItems":0});
        assert!(read_page(&empty, "connections", &mut vec![], &mut ListProgress::default()).is_ok());
    }

    /// Review of 22 December 2026, C2: Google leaves an empty list and a zero
    /// count out, so an account without contacts answers `{}`. That failed the
    /// whole contact sync, every time.
    #[test]
    fn an_empty_answer_is_an_empty_list_and_an_odd_address_is_skipped() {
        let mut out = Vec::new();
        let empty = serde_json::json!({});
        assert!(read_page(&empty, "otherContacts", &mut out, &mut ListProgress::default()).unwrap().is_none());
        assert!(out.is_empty());

        let odd = serde_json::json!({"connections": [
            {"resourceName": "people/1", "emailAddresses": [{}, {"value": "ann@example.net"}]},
            {"resourceName": "people/2", "emailAddresses": [{"type": "work"}]},
        ]});
        assert!(read_page(&odd, "connections", &mut out, &mut ListProgress::default()).unwrap().is_none());
        assert_eq!(out.len(), 1);
        assert_eq!(
            (out[0].source.as_str(), out[0].emails.as_slice()),
            ("people/1", &["ann@example.net".to_string()][..])
        );
    }

    #[test]
    fn totals_cover_every_page_including_people_without_addresses() {
        let first = serde_json::json!({
            "connections": [{"resourceName": "people/1"}], "totalItems": 2, "nextPageToken": "two"
        });
        let mut progress = ListProgress::default();
        let mut out = Vec::new();
        assert_eq!(read_page(&first, "connections", &mut out, &mut progress).unwrap().as_deref(), Some("two"));
        assert!(out.is_empty());
        for last in [
            serde_json::json!({}),
            serde_json::json!({"connections": []}),
            serde_json::json!({"connections": [{"resourceName": "people/1"}]}),
            serde_json::json!({"connections": [{"resourceName": "people/2"}], "totalItems": 1}),
        ] {
            assert!(read_page(&last, "connections", &mut out, &mut progress).is_err());
        }
        let last = serde_json::json!({"connections": [{"resourceName": "people/2"}]});
        assert!(read_page(&last, "connections", &mut out, &mut progress).unwrap().is_none());
        let other = serde_json::json!({"otherContacts": [], "totalSize": 1});
        assert!(read_page(&other, "otherContacts", &mut out, &mut ListProgress::default()).is_err());
    }

    #[test]
    fn rejects_cross_origin_people_urls() {
        let client = PeopleClient::new("t", PEOPLE_BASE).unwrap();
        assert!(client.same_origin(&Url::parse("https://people.googleapis.com:443/v1/people/me").unwrap()));
        assert!(!client.same_origin(&Url::parse("http://people.googleapis.com/v1/people/me").unwrap()));
        assert!(!client.same_origin(&Url::parse("https://evil.example/v1/people/me").unwrap()));
    }
}
