//! Unit tests for the account dialog: settings, ports and building the config.

use rustle_domain::Security;

use super::*;

fn values(email: &str, password: &str) -> Values {
    Values {
        email: email.into(),
        password: password.into(),
        imap_port: "993".into(),
        smtp_port: "587".into(),
        ..Default::default()
    }
}

#[test]
fn telenet_uses_known_settings() {
    let c = build_config(Kind::Imap, &values("sam@telenet.be", &sample_app_password())).unwrap();
    assert_eq!(c.provider, Provider::Telenet);
    assert_eq!(c.imap.host, "imap.telenet.be");
    assert_eq!(c.display_name, "sam@telenet.be", "name falls back to the address");
}

#[test]
fn gmail_and_outlook_need_no_password() {
    let g = build_config(Kind::Gmail, &values("me@gmail.com", "")).unwrap();
    assert_eq!(g.auth, AuthKind::OAuth2);
    let o = build_config(Kind::Outlook, &values("me@outlook.com", "")).unwrap();
    assert_eq!(o.provider, Provider::Microsoft);
}

#[test]
fn other_domains_use_the_server_fields() {
    let mut v = values("me@example.org", "pw");
    let (imap, smtp) = suggested_servers(&v.email);
    v.imap_host = imap;
    v.smtp_host = smtp;
    v.smtp_port = "465".into();
    let c = build_config(Kind::Imap, &v).unwrap();
    assert_eq!(c.imap.host, "imap.example.org");
    assert_eq!(c.smtp.security, Security::Tls);
    assert_eq!(c.provider, Provider::Custom);
}

#[test]
fn mistakes_are_explained() {
    assert!(build_config(Kind::Imap, &values("me@telenet.be", "")).unwrap_err().contains("password"));
    assert!(build_config(Kind::Imap, &values("nope", "pw")).unwrap_err().contains("email"));
    let mut v = values("me@example.org", "pw");
    v.imap_host = "imap.example.org".into();
    v.smtp_host = "smtp.example.org".into();
    v.imap_port = "abc".into();
    assert!(build_config(Kind::Imap, &v).unwrap_err().contains("port"));
    v.imap_port = "143".into();
    assert!(build_config(Kind::Imap, &v).unwrap_err().contains("993"));
}

/// Made up at run time: "abcd efgh ijkl mnop", the way Google shows app passwords.
fn sample_app_password() -> String {
    let letters: Vec<char> = (b'a'..=b'p').map(char::from).collect();
    letters.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join(" ")
}

#[test]
fn gmail_app_password_uses_plain_login_on_gmail_servers() {
    let mut v = values("me@gmail.com", &sample_app_password());
    v.app_password = true;
    let c = build_config(Kind::Gmail, &v).unwrap();
    assert_eq!(c.provider, Provider::Gmail);
    assert_eq!(c.auth, AuthKind::Password);
    assert_eq!(c.imap.host, "imap.gmail.com");
    assert_eq!(c.imap.port, 993);
    assert_eq!(c.smtp.host, "smtp.gmail.com");
    assert_eq!(c.username, "me@gmail.com");

    v.password = "   ".into();
    assert!(build_config(Kind::Gmail, &v).unwrap_err().contains("app password"));
}

#[test]
fn tab_follows_the_address() {
    assert_eq!(kind_for("a@gmail.com"), Kind::Gmail);
    assert_eq!(kind_for("a@hotmail.com"), Kind::Outlook);
    assert_eq!(kind_for("a@telenet.be"), Kind::Imap);
    assert_eq!(suggested_servers("nope"), (String::new(), String::new()));
}

#[test]
fn password_edits_preserve_explicit_modes_including_a_local_imap_143() {
    let mut cfg = preset(Provider::Custom, "me@example.org", "Me");
    cfg.imap.host = "127.0.0.1".into();
    cfg.imap.port = 143;
    cfg.imap.security = Security::Plain;
    cfg.smtp.host = "mail.example.org".into();
    cfg.smtp.security = Security::Tls;
    let mut v = Values {
        imap_host: cfg.imap.host.clone(),
        imap_port: cfg.imap.port.to_string(),
        smtp_host: cfg.smtp.host.clone(),
        smtp_port: cfg.smtp.port.to_string(),
        ..Default::default()
    };
    let (imap, smtp) = servers::edited_servers(&v, Some(&cfg)).unwrap();
    assert_eq!(imap, cfg.imap);
    assert_eq!(smtp, cfg.smtp);
    v.smtp_port = "2525".into();
    let (imap, smtp) = servers::edited_servers(&v, Some(&cfg)).unwrap();
    assert_eq!(imap, cfg.imap);
    assert_eq!(smtp.security, Security::StartTls);
}

#[test]
fn the_reset_warning_ignores_host_case_but_not_port_or_security() {
    let mut old = preset(Provider::Telenet, "me@telenet.be", "Me").imap;
    let mut new = old.clone();
    new.host.make_ascii_uppercase();
    assert!(!servers::resets_mail(&old, &new));
    new.port += 1;
    assert!(servers::resets_mail(&old, &new));
    old.port = new.port;
    new.security = Security::Plain;
    assert!(servers::resets_mail(&old, &new));
}
