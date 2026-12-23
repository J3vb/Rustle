//! Known server settings, so adding an account only needs an email address.

use rustle_domain::{AccountConfig, AuthKind, Provider, Security, ServerConfig};

/// Build an account config for a known provider. For `Custom` the servers are
/// left empty and must be filled in by the caller.
pub fn preset(provider: Provider, email: &str, display_name: &str) -> AccountConfig {
    let server = |host: &str, port, security| ServerConfig { host: host.into(), port, security };
    let (imap, smtp, auth) = match provider {
        Provider::Telenet => (
            server("imap.telenet.be", 993, Security::Tls),
            server("smtp.telenet.be", 587, Security::StartTls),
            AuthKind::Password,
        ),
        Provider::Gmail => (
            server("imap.gmail.com", 993, Security::Tls),
            server("smtp.gmail.com", 587, Security::StartTls),
            AuthKind::OAuth2,
        ),
        Provider::Microsoft => (
            server("outlook.office365.com", 993, Security::Tls),
            server("smtp.office365.com", 587, Security::StartTls),
            AuthKind::OAuth2,
        ),
        Provider::Custom => (server("", 993, Security::Tls), server("", 587, Security::StartTls), AuthKind::Password),
    };
    AccountConfig {
        display_name: display_name.into(),
        email: email.into(),
        provider,
        username: email.into(),
        auth,
        imap,
        smtp,
    }
}

/// Guess the provider from the email domain.
pub fn guess_provider(email: &str) -> Provider {
    let domain = email.rsplit('@').next().unwrap_or("").to_ascii_lowercase();
    match domain.as_str() {
        "telenet.be" => Provider::Telenet,
        "gmail.com" | "googlemail.com" => Provider::Gmail,
        _ if is_microsoft(&domain) => Provider::Microsoft,
        _ => Provider::Custom,
    }
}

/// The country endings of Microsoft's own mail names, after Thunderbird's provider list
/// (`thunderbird/autoconfig`, `ispdb/hotmail.com.xml`).
const MICROSOFT: [(&str, &str); 3] = [
    (
        "outlook",
        "com at be cl cz de dk es fr hu ie in it jp kr lv my ph pt sa sg sk co.id co.il co.th com.ar com.au \
         com.br com.gr com.tr com.vn",
    ),
    (
        "hotmail",
        "com be ca cl cz de dk es fi fr gr hu it lt lv my nl no ph rs se sg sk co.id co.il co.in co.jp co.kr \
         co.th co.uk co.za com.ar com.au com.br com.hk com.tr com.tw com.vn",
    ),
    (
        "live",
        "com at be ca cl cn de dk fi fr hk ie in it jp nl no ru se co.jp co.kr co.uk co.za com.ar com.au \
         com.mx com.my com.ph com.pt com.sg",
    ),
];

/// Is this a personal mail domain of Microsoft (Outlook.com)?
fn is_microsoft(domain: &str) -> bool {
    matches!(domain, "msn.com" | "windowslive.com" | "livemail.tw")
        || domain.split_once('.').is_some_and(|(name, ending)| {
            MICROSOFT.iter().any(|(n, endings)| *n == name && endings.split_whitespace().any(|e| e == ending))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_providers_use_oauth() {
        assert_eq!(preset(Provider::Gmail, "a@gmail.com", "A").auth, AuthKind::OAuth2);
        assert_eq!(preset(Provider::Microsoft, "a@outlook.com", "A").auth, AuthKind::OAuth2);
        assert_eq!(preset(Provider::Telenet, "a@telenet.be", "A").auth, AuthKind::Password);
    }

    #[test]
    fn telenet_servers() {
        let c = preset(Provider::Telenet, "a@telenet.be", "A");
        assert_eq!(c.imap.host, "imap.telenet.be");
        assert_eq!(c.imap.port, 993);
        assert_eq!(c.smtp.security, Security::StartTls);
        assert_eq!(c.username, "a@telenet.be");
    }

    #[test]
    fn guesses_provider_from_domain() {
        assert_eq!(guess_provider("x@Gmail.com"), Provider::Gmail);
        assert_eq!(guess_provider("x@telenet.be"), Provider::Telenet);
        assert_eq!(guess_provider("x@hotmail.com"), Provider::Microsoft);
        assert_eq!(guess_provider("x@example.org"), Provider::Custom);
    }

    /// A live.be address was shown the IMAP tab, with `imap.live.be`.
    #[test]
    fn microsoft_country_domains_are_known() {
        for domain in ["live.be", "Live.NL", "hotmail.nl", "outlook.fr", "hotmail.co.uk", "live.com.pt", "msn.com"] {
            assert_eq!(guess_provider(&format!("x@{domain}")), Provider::Microsoft, "{domain}");
        }
        // Only the names Microsoft has, not anything that looks like one.
        for domain in ["live.example.org", "outlook.example", "hotmail.zz", "mylive.be", "live", "msn.be.example"] {
            assert_eq!(guess_provider(&format!("x@{domain}")), Provider::Custom, "{domain}");
        }
    }
}
