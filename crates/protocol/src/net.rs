//! Shared SSRF, DNS-rebinding, and local-network checks for outbound HTTP requests.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

/// True for an address on the public internet: refuses loopback, private,
/// link-local (cloud metadata `169.254.169.254`), CGNAT, multicast, benchmarking,
/// documentation, and non-public IPv4-embedded IPv6 forms.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            let embedded = |hi: u16, lo: u16| IpAddr::V4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
            // Well-known NAT64 (64:ff9b::/96) embeds an IPv4 address in the low 32 bits.
            if seg[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
                return is_public_ip(embedded(seg[6], seg[7]));
            }
            // Local-use NAT64 (64:ff9b:1::/48) or anything else inside 64:ff9b::/32.
            if seg[0] == 0x0064 && seg[1] == 0xff9b {
                return false;
            }
            // 6to4 (2002::/16) carries an IPv4 address in segments 1 and 2.
            if seg[0] == 0x2002 {
                return is_public_ip(embedded(seg[1], seg[2]));
            }
            // IPv4-translated (::ffff:0:0/96, RFC 2765) and discard-only (100::/64, RFC 6666).
            if seg[..6] == [0, 0, 0, 0, 0xffff, 0] || seg[..4] == [0x0100, 0, 0, 0] {
                return false;
            }
            !(seg[..6] == [0; 6]
                || v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] == 0x2001 && seg[1] <= 0x01ff)
                || (seg[0] == 0x2001 && seg[1] == 0x0db8)
                || (seg[0] == 0x3fff && (seg[1] & 0xf000) == 0)
                || seg[0] == 0x5f00
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xffc0) == 0xfec0)
        }
    }
}

/// True for a DNS name that does not refer to this computer or a private network suffix.
pub fn is_public_host_name(domain: &str) -> bool {
    if domain.is_empty() || !domain.contains('.') || domain.ends_with('.') {
        return false;
    }
    let lower = domain.to_ascii_lowercase();
    if lower == "localhost" {
        return false;
    }
    ![
        ".localhost",
        ".local",
        ".localdomain",
        ".internal",
        ".intranet",
        ".lan",
        ".home",
        ".corp",
        ".home.arpa",
        ".invalid",
        ".test",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

/// True when `url` uses HTTPS (or HTTP if `!https_only`), has no userinfo, and points
/// to a public host name or public IP address.
pub fn is_public_url(url: &Url, https_only: bool) -> bool {
    let scheme_ok = url.scheme() == "https" || (!https_only && url.scheme() == "http");
    if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.host() {
        Some(Host::Ipv4(v4)) => is_public_ip(IpAddr::V4(v4)),
        Some(Host::Ipv6(v6)) => is_public_ip(IpAddr::V6(v6)),
        Some(Host::Domain(d)) => is_public_host_name(d),
        None => false,
    }
}

/// DNS resolver for outbound requests that refuses hostnames resolving to any private or
/// local IP address (blocking DNS rebinding).
#[derive(Debug, Clone, Copy, Default)]
pub struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "host resolves to a non-public address",
                )
                .into());
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Like [`PublicOnly`], but the name `localhost` may resolve to this computer (and only to
/// it), for a calendar server that runs here, such as a mail bridge. Every other name must
/// still resolve to public addresses, so DNS rebinding cannot reach the local network.
#[derive(Debug, Clone, Copy, Default)]
pub struct PublicOrLocalhost;

impl Resolve for PublicOrLocalhost {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let local = name.as_str().trim_end_matches('.').eq_ignore_ascii_case("localhost");
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            let fine = |a: &SocketAddr| if local { a.ip().is_loopback() } else { is_public_ip(a.ip()) };
            if addrs.is_empty() || !addrs.iter().all(fine) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "host resolves to a non-public address",
                )
                .into());
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_public_ipv4_and_ipv6_ranges_are_refused() {
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "0.0.0.0",
            "::",
            "::1",
            "::192.168.1.1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "64:ff9b::10.0.0.1",
            "64:ff9b:1::1",
            "2002:0a00:0001::1",
            "2001::1",
            "2001:db8::1",
            "2001:2::1",
            "2001:20::1",
            "fc00::1",
            "fd00::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "::ffff:0:127.0.0.1",
            "100::1",
            "3fff::1",
            "5f00::1",
        ] {
            assert!(!is_public_ip(blocked.parse().unwrap()), "{blocked}");
        }
        for allowed in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:0808:0808::1",
        ] {
            assert!(is_public_ip(allowed.parse().unwrap()), "{allowed}");
        }
    }

    #[test]
    fn host_names_and_urls_enforce_public_destinations() {
        for bad in [
            "https://localhost/a",
            "https://intranet/a",
            "https://printer.local/a",
            "https://api.internal/a",
            "https://box.lan/a",
            "https://nas.home/a",
            "https://svc.corp/a",
            "https://host.localdomain/a",
            "https://wiki.intranet/a",
            "https://router.home.arpa/a",
            "https://example.org./a",
            "https://user:pw@example.org/a",
            "http://example.org/a",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "ftp://example.org/a",
        ] {
            let u = Url::parse(bad).unwrap();
            assert!(!is_public_url(&u, true), "{bad}");
        }
        assert!(is_public_url(&Url::parse("http://example.org/a").unwrap(), false));
        assert!(is_public_url(&Url::parse("https://example.org/a").unwrap(), true));
    }
}
