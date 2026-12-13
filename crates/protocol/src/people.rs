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
const MAX_PAGES: usize = 50;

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
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Rustle")
            .build()
            .map_err(|e| ProtocolError::Http(e.to_string()))?;
        let base =
            Url::parse(base.trim_end_matches('/')).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        Ok(Self { http, token: access_token.to_string(), base })
    }

    async fn get_json(&self, url: Url) -> Result<Value, ProtocolError> {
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
            let body = resp.text().await.unwrap_or_default();
            return Err(crate::forbidden("Google contacts", &body));
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(ProtocolError::Auth(format!("Google contacts said {}", status.as_u16())));
        }
        if !status.is_success() {
            return Err(ProtocolError::HttpStatus(status.as_u16()));
        }
        let text = resp.text().await.map_err(|e| ProtocolError::Http(e.without_url().to_string()))?;
        serde_json::from_str(&text).map_err(|e| ProtocolError::Http(format!("bad Google reply: {e}")))
    }

    async fn all(&self, path: &[&str], query: &[(&str, &str)], list_key: &str) -> Result<Vec<Value>, ProtocolError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url = self.base.clone();
            url.path_segments_mut().map_err(|_| ProtocolError::Http("bad address".into()))?.extend(path);
            url.query_pairs_mut().extend_pairs(query);
            if let Some(t) = &token {
                url.query_pairs_mut().append_pair("pageToken", t);
            }
            let page = self.get_json(url).await?;
            if let Some(items) = page.get(list_key).and_then(Value::as_array) {
                out.extend(items.iter().cloned());
            }
            token = page.get("nextPageToken").and_then(Value::as_str).map(str::to_string);
            if token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Address book and "other contacts", those without an address left out.
    #[instrument(skip_all)]
    pub async fn list_contacts(&self) -> Result<Vec<RemoteContact>, ProtocolError> {
        let mut people = self
            .all(
                &["people", "me", "connections"],
                &[("personFields", "names,emailAddresses"), ("pageSize", "1000")],
                "connections",
            )
            .await?;
        people.extend(
            self.all(
                &["otherContacts"],
                &[("readMask", "names,emailAddresses"), ("pageSize", "1000")],
                "otherContacts",
            )
            .await?,
        );
        Ok(people.iter().filter_map(to_contact).collect())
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
    let name = p
        .get("names")
        .and_then(Value::as_array)
        .and_then(|n| n.first())
        .and_then(|n| n.get("displayName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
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
}
