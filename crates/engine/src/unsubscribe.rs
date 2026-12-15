//! One-click unsubscribe (RFC 8058): one POST to the address the mail names.
//!
//! The mail chooses the address, so it is checked hard: `https` only, a real public
//! name (see `rustle_protocol::unsubscribe::one_click_target`), every address the name
//! resolves to must be on the public internet, and the request goes to the address that
//! was checked. No redirects, no cookies, no referrer.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use rustle_protocol::unsubscribe::{ONE_CLICK_BODY, one_click_target};

use crate::EngineError;

impl crate::runtime::Engine {
    /// `Command::Unsubscribe`: the one-click request, then `Event::Unsubscribed`.
    pub(crate) fn spawn_unsubscribe(self: &std::sync::Arc<Self>, message: rustle_domain::MessageId, url: String) {
        let me = self.clone();
        tokio::spawn(async move {
            let error = match me.cfg.backend.unsubscribe_one_click(&url).await {
                Ok(()) => {
                    tracing::info!(message_id = message.0, "one-click unsubscribe sent");
                    None
                }
                Err(e) => {
                    tracing::warn!(message_id = message.0, error = %e, "one-click unsubscribe failed");
                    Some(e.to_string())
                }
            };
            let _ = me.events.send(crate::Event::Unsubscribed { message, error }).await;
        });
    }
}

pub async fn post_one_click(url: &str) -> Result<(), EngineError> {
    let (host, target) =
        request_address(url).ok_or_else(|| EngineError::Server("not an address Rustle may contact".into()))?;
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 443))
        .await
        .map_err(|e| EngineError::Server(format!("could not find the site: {e}")))?
        .collect();
    if found.is_empty() || !found.iter().all(|a| is_public(a.ip())) {
        return Err(EngineError::Server("the site is not on the public internet".into()));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        // A proxy would look the name up again itself, past the check above.
        .no_proxy()
        .user_agent("Mozilla/5.0 (compatible; Rustle mail client)")
        .resolve(&host, found[0])
        .build()
        .map_err(|e| EngineError::Server(e.to_string()))?;
    let resp = client
        .post(&target)
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(ONE_CLICK_BODY)
        .send()
        .await
        .map_err(|e| EngineError::Server(e.without_url().to_string()))?;
    answer(resp.status().as_u16())
}

/// The checked name, and the address the request goes to. That address is built here:
/// always `https`, the checked name, then the mail's path and query. Nothing else of
/// the mail's text decides where the request goes.
fn request_address(url: &str) -> Option<(String, String)> {
    let host = one_click_target(url)?;
    let parsed = url::Url::parse(url).ok()?;
    let target = format!("https://{host}{}", &parsed[url::Position::BeforePath..]);
    Some((host, target))
}

/// Only a 2xx answer means the list took it. Redirects are not followed, so a 3xx
/// means nothing happened yet.
fn answer(status: u16) -> Result<(), EngineError> {
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(EngineError::Server(format!("the list answered HTTP {status}")))
    }
}

/// An address on the public internet: not this computer, not the home or office
/// network, not link-local, multicast or reserved.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..20).contains(&b)))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            if seg[..6].iter().all(|s| *s == 0) && (seg[6] != 0 || seg[7] > 1) {
                // "::a.b.c.d", the old IPv4-compatible form.
                let [a, b] = seg[6].to_be_bytes();
                let [c, d] = seg[7].to_be_bytes();
                return is_public(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)));
            }
            let first = seg[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || (first & 0xffc0) == 0xfec0
                || first == 0x2001 && v6.segments()[1] == 0x0db8
                || first == 0x0064 && v6.segments()[1] == 0xff9b)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_goes_to_an_https_address_built_from_the_checked_name() {
        assert_eq!(
            request_address("https://List.Example.com/u/abc?id=1&x=%20"),
            Some(("list.example.com".into(), "https://list.example.com/u/abc?id=1&x=%20".into()))
        );
        assert_eq!(request_address("https://list.example.com").unwrap().1, "https://list.example.com/");
        for bad in ["http://list.example.com/u", "https://user@list.example.com/u", "https://list.example.com:8443/u"] {
            assert_eq!(request_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_public_addresses_count() {
        for no in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "198.18.0.1",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.1",
            "2001:db8::1",
            "64:ff9b::a00:1",
            "fec0::1",
            "::192.168.1.1",
            "::127.0.0.1",
        ] {
            assert!(!is_public(no.parse().unwrap()), "{no}");
        }
        for yes in ["93.184.216.34", "1.1.1.1", "2606:4700:4700::1111", "::ffff:8.8.8.8"] {
            assert!(is_public(yes.parse().unwrap()), "{yes}");
        }
    }

    #[test]
    fn only_a_2xx_answer_counts() {
        assert!(answer(200).is_ok() && answer(204).is_ok());
        for no in [301, 302, 303, 307, 400, 404, 500] {
            assert!(answer(no).is_err(), "{no}");
        }
    }

    #[tokio::test]
    async fn addresses_into_your_own_network_are_refused_before_any_request() {
        for no in [
            "https://localhost/u",
            "https://127.0.0.1/u",
            "http://shop.example/u",
            "https://router.lan/u",
            "https://shop.example./u",
        ] {
            assert!(post_one_click(no).await.is_err(), "{no}");
        }
    }
}
