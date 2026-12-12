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
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" | "outlook.be" | "hotmail.be" => Provider::Microsoft,
        _ => Provider::Custom,
    }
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
}
