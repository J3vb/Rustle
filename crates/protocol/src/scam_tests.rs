//! Tests for the scam checks. Every address here is made up.

use super::*;
use crate::mime::parse_body;

fn mail(headers: &str, html: &str) -> Vec<u8> {
    format!("{headers}\r\nSubject: Hello\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n").into_bytes()
}

const GOOD_AUTH: &str = "Authentication-Results: mx.example.org; dkim=pass header.i=@bank.example; spf=pass smtp.mailfrom=bank.example; dmarc=pass header.from=bank.example\r\n";

#[test]
fn a_clean_mail_has_no_signs() {
    let raw = mail(
        &format!("{GOOD_AUTH}From: Bank <news@bank.example>"),
        r#"<p>See <a href="https://www.bank.example/offer">www.bank.example</a> or <a href="https://x.example/">click here</a></p>"#,
    );
    assert_eq!(parse_body(&raw).scam, vec![]);
}

#[test]
fn dmarc_fail_on_top_flags_the_sender() {
    let raw = mail(
        "Authentication-Results: mx.example.org; spf=pass smtp.mailfrom=evil.example; dkim=none; dmarc=fail (p=REJECT) header.from=bank.example\r\nFrom: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&raw).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
}

#[test]
fn only_the_top_result_counts() {
    // A pass the sender wrote lower down cannot hide the server's fail, and the other way round.
    let raw = mail(
        "Authentication-Results: mx.example.org; dmarc=pass header.from=bank.example\r\nReceived: from x\r\nAuthentication-Results: evil.example; dmarc=fail\r\nFrom: <a@bank.example>",
        "<p>Hi</p>",
    );
    assert!(parse_body(&raw).scam.is_empty());
}

#[test]
fn auth_results_are_read_as_written() {
    assert!(auth_failed("mx; dmarc=fail header.from=x.example"));
    assert!(auth_failed("mx; spf=fail smtp.mailfrom=x.example; dkim=none"));
    assert!(auth_failed("mx;\tspf=FAIL; dkim=fail"));
    assert!(!auth_failed("mx; spf=fail; dkim=pass header.i=@x.example"), "a list that forwards: DKIM still passes");
    assert!(!auth_failed("mx; spf=softfail; dkim=none"));
    assert!(!auth_failed("mx; dmarc=pass; spf=fail"));
    assert!(!auth_failed("mx (dmarc=fail looks like a result); dmarc=pass"), "comments are no results");
    assert!(!auth_failed("dmarc=fail"), "the first part is the server's name, not a result");
    assert!(!auth_failed("mx; none"));
}

#[test]
fn microsofts_results_without_a_server_name_are_read_whole() {
    // Outlook.com and Microsoft 365 leave out the server's name, so SPF comes first.
    let headers = "Authentication-Results: spf=fail (sender IP is 203.0.113.9)\r\n smtp.mailfrom=bank.example; dkim=none (message not signed)\r\n header.d=none;dmarc=none action=none header.from=bank.example;compauth=fail reason=001\r\nFrom: <alerts@bank.example>";
    assert!(auth_failed("spf=fail (sender IP is 203.0.113.9) smtp.mailfrom=bank.example; dkim=none"));
    assert!(!auth_failed("spf=pass smtp.mailfrom=bank.example; dkim=none"));
    assert!(!auth_failed("spf=fail smtp.mailfrom=list.example; dkim=pass header.d=bank.example"));
    let raw = mail(headers, "<p>Hi</p>");
    assert_eq!(parse_body(&raw).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
}

#[test]
fn a_domain_without_dmarc_is_still_checked_by_spf() {
    assert!(auth_failed("mx; spf=fail smtp.mailfrom=x.example; dkim=none; dmarc=none header.from=x.example"));
    assert!(!auth_failed("mx; spf=pass; dkim=none; dmarc=none"));
    assert!(!auth_failed("mx; spf=fail; dkim=pass header.i=@x.example; dmarc=none"));
}

#[test]
fn a_name_that_shows_another_address_is_named() {
    assert_eq!(name_shows_other("service@bank.example", "evil.example").as_deref(), Some("service@bank.example"));
    assert_eq!(name_shows_other("Bank (www.bank.example)", "evil.example").as_deref(), Some("www.bank.example"));
    assert_eq!(name_shows_other("Support <help@bank.example>", "mail.bank.example"), None);
    assert_eq!(name_shows_other("Bank.example", "bank.example"), None);
    for name in ["Your Bank", "Jan de Vries", "Version 1.2", "invoice.pdf", "@team", ""] {
        assert_eq!(name_shows_other(name, "evil.example"), None, "{name}");
    }
    let raw = mail("From: \"service@bank.example\" <x@evil.example>", "<p>Hi</p>");
    assert_eq!(
        parse_body(&raw).scam,
        vec![ScamSign::NameShowsOther { shown: "service@bank.example".into(), real: "x@evil.example".into() }]
    );
}

#[test]
fn a_look_alike_sender_is_named() {
    let raw = mail("From: <info@xn--pypal-4ve.com>", "<p>Hi</p>");
    assert_eq!(parse_body(&raw).scam, vec![ScamSign::LookAlikeSender { domain: "xn--pypal-4ve.com".into() }]);
}

#[test]
fn links_that_trick_are_named_each_once() {
    let raw = mail(
        "From: <a@bank.example>",
        r#"<p><a href="https://bank-login.example/x">www.bank.example</a>
        <a href="https://bank-login.example/x">www.bank.example</a>
        <a href="https://www.bank.example@evil.example/">log in</a>
        <a href="http://203.0.113.7/pay">pay</a>
        <a href="http://192.168.1.10/">my NAS</a></p>"#,
    );
    assert_eq!(
        parse_body(&raw).scam,
        vec![
            ScamSign::LinkMismatch { shown: "www.bank.example".into(), site: "bank-login.example".into() },
            ScamSign::HiddenSiteLink { site: "evil.example".into() },
            ScamSign::IpLink { site: "203.0.113.7".into() },
        ]
    );
}

#[test]
fn picture_links_are_checked_by_their_alt_text() {
    let raw = mail(
        "From: <a@bank.example>",
        r#"<p><a href="https://evil.example/"><img src="https://x.example/b.png" alt="www.bank.example"></a></p>"#,
    );
    let signs = parse_body(&raw).scam;
    assert!(signs.iter().all(|s| matches!(s, ScamSign::LinkMismatch { .. })), "{signs:?}");
}

#[test]
fn many_bad_links_give_a_short_list() {
    let links: String =
        (0..20).map(|i| format!(r#"<a href="https://evil{i}.example/">www.bank.example</a> "#)).collect();
    let raw = mail("From: <a@bank.example>", &format!("<p>{links}</p>"));
    assert_eq!(parse_body(&raw).scam.len(), MAX_LINK_SIGNS);
}

#[test]
fn own_network_addresses_are_no_sign() {
    for site in ["192.168.1.1", "10.0.0.5", "127.0.0.1", "[::1]", "[fd00::1]", "[fe80::1]", "169.254.1.1"] {
        assert!(is_own_network(site), "{site}");
    }
    for site in ["203.0.113.7", "8.8.8.8", "[2001:db8::1]", "bank.example"] {
        assert!(!is_own_network(site), "{site}");
    }
}

#[test]
fn unreadable_and_plain_mail_has_no_signs() {
    assert!(parse_body(b"not a mail at all").scam.is_empty());
    let raw = b"From: <a@bank.example>\r\nContent-Type: text/plain\r\n\r\nSee https://www.bank.example/x\r\n";
    assert!(parse_body(raw).scam.is_empty());
}

#[test]
fn a_link_text_split_by_styling_is_read_whole() {
    let raw = mail("From: <a@bank.example>", r#"<p><a href="https://evil.example/">www.bank.<b>example</b></a></p>"#);
    assert_eq!(
        parse_body(&raw).scam,
        vec![ScamSign::LinkMismatch { shown: "www.bank.example".into(), site: "evil.example".into() }]
    );
    let raw =
        mail("From: <a@bank.example>", r#"<p><a href="https://www.bank.example/">www.bank.<b>example</b></a></p>"#);
    assert!(parse_body(&raw).scam.is_empty(), "no mismatch against a part of the name");
}

#[test]
fn quoted_auth_results_and_multiple_milter_headers_are_not_bypassed() {
    assert!(auth_failed(r#"mx.example; spf=pass smtp.mailfrom="a; dmarc=pass "@evil.example; dmarc=fail"#));
    assert!(auth_failed(r#"mx.example; spf=pass smtp.mailfrom="a("@evil.example; dmarc=fail"#));
    let raw = mail(
        "Authentication-Results: mx.example.org; dkim=pass\r\n\
         Authentication-Results: mx.example.org; dmarc=fail header.from=bank.example\r\n\
         Received: from mx.example.org\r\n\
         Authentication-Results: attacker.example; dmarc=pass\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&raw).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
}

#[test]
fn unaligned_dkim_below_top_received_empty_wrapper_and_prefixed_name_are_caught() {
    // Authentication-Results below top Received: still evaluated, and unaligned DKIM does not hide SPF fail.
    let unaligned = mail(
        "Received: from edge.mx.example\r\n\
         Authentication-Results: edge.mx.example; spf=fail; dkim=pass header.d=attacker.example\r\n\
         Received: from attacker.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&unaligned).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);

    // Aligned DKIM pass still clears an SPF fail.
    let aligned = mail(
        "Received: from edge.mx.example\r\n\
         Authentication-Results: edge.mx.example; spf=fail; dkim=pass header.d=bank.example\r\n\
         Received: from sender.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert!(parse_body(&aligned).scam.is_empty(), "{:?}", parse_body(&aligned).scam);

    // Empty-text redirect wrapper (e.g. linked image without visible alt) must not be skipped
    // just because another empty-text link shares the wrapper host.
    let body = MessageBody {
        lines: vec![
            rustle_domain::BodyLine {
                image: Some(rustle_domain::BodyImage {
                    src: "https://x.example/1.png".into(),
                    alt: String::new(),
                    link: Some("https://www.google.com/url?q=https://example.com/".into()),
                }),
                ..Default::default()
            },
            rustle_domain::BodyLine {
                image: Some(rustle_domain::BodyImage {
                    src: "https://x.example/2.png".into(),
                    alt: String::new(),
                    link: Some("https://www.google.com/url?q=https://bank.be/&url=https://evil.example/".into()),
                }),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let signs = link_signs(&body);
    assert!(signs.iter().any(|s| matches!(s, ScamSign::HiddenSiteLink { .. })), "{signs:?}");

    // Prefix punctuation before a domain in From display name must still be caught.
    let prefixed = mail("From: Login:https://bank.be <phish@evil.example>", "<p>Hi</p>");
    assert!(
        parse_body(&prefixed).scam.iter().any(|s| matches!(s, ScamSign::NameShowsOther { .. })),
        "{:?}",
        parse_body(&prefixed).scam
    );
}

#[test]
fn a_result_the_sender_wrote_or_a_dkim_pass_for_no_domain_does_not_clear_a_failure() {
    // The sender's own field sits right under the receiving server's, with no Received between.
    let forged = mail(
        "Received: from attacker.example by mx.victim.example\r\n\
         Authentication-Results: mx.victim.example; spf=fail smtp.mailfrom=bank.example\r\n\
         Authentication-Results: forged.invalid; dmarc=pass header.from=bank.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&forged).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
    // The same, with the receiving server's own name copied into the sender's field.
    let copied = mail(
        "Received: from attacker.example by mx.victim.example\r\n\
         Authentication-Results: mx.victim.example; spf=fail smtp.mailfrom=bank.example\r\n\
         Authentication-Results: mx.victim.example; dmarc=pass header.from=bank.example; dkim=pass header.d=bank.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&copied).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
    // Fields above the first Received are all the server's own (one per mail filter):
    // a DKIM pass in the second one still clears the SPF failure in the first.
    let milters = mail(
        "Authentication-Results: mx.victim.example; spf=fail smtp.mailfrom=bank.example\r\n\
         Authentication-Results: mx.victim.example; dkim=pass header.d=bank.example\r\n\
         Received: from relay.example by mx.victim.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert!(parse_body(&milters).scam.is_empty(), "{:?}", parse_body(&milters).scam);
    // A failure in a later field of the server's still counts.
    let later_fail = mail(
        "Authentication-Results: mx.victim.example; dmarc=none\r\n\
         Authentication-Results: mx.victim.example; dmarc=fail header.from=bank.example\r\n\
         Received: from relay.example by mx.victim.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&later_fail).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
    // With no Received line at all, nothing shows which fields are the server's.
    let no_received = mail(
        "Authentication-Results: mx.victim.example; spf=fail smtp.mailfrom=bank.example\r\n\
         Authentication-Results: mx.victim.example; dkim=pass header.d=bank.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&no_received).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);
    // Other fields the server adds between its results do not matter.
    let interleaved = mail(
        "Return-Path: <alerts@bank.example>\r\n\
         Authentication-Results: mx.victim.example; spf=fail smtp.mailfrom=bank.example\r\n\
         X-Spam-Status: No\r\n\
         Authentication-Results: mx.victim.example; dkim=pass header.d=bank.example\r\n\
         Received: from relay.example by mx.victim.example\r\n\
         From: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert!(parse_body(&interleaved).scam.is_empty(), "{:?}", parse_body(&interleaved).scam);

    let no_domain = mail(
        "Authentication-Results: mx.example.org; spf=fail; dkim=pass\r\nFrom: Bank <alerts@bank.example>",
        "<p>Hi</p>",
    );
    assert_eq!(parse_body(&no_domain).scam, vec![ScamSign::SenderNotVerified { domain: "bank.example".into() }]);

    // Space around `=` is allowed: an aligned pass written that way still counts, an unaligned one not.
    let spaced = |d: &str| {
        mail(
            &format!(
                "Authentication-Results: mx.example.org; spf=fail; dkim=pass header.d = {d}\r\nFrom: Bank <alerts@bank.example>"
            ),
            "<p>Hi</p>",
        )
    };
    assert!(parse_body(&spaced("bank.example")).scam.is_empty());
    assert!(!parse_body(&spaced("attacker.example")).scam.is_empty());
}

#[test]
fn a_tab_in_the_scheme_or_a_dot_after_the_site_does_not_hide_a_link() {
    let tab = mail(
        &format!("{GOOD_AUTH}From: Bank <news@bank.example>"),
        r#"<p><a href="ht&#9;tp://203.0.113.7/pay">Pay here</a></p>"#,
    );
    assert!(parse_body(&tab).scam.iter().any(|s| matches!(s, ScamSign::IpLink { .. })), "{:?}", parse_body(&tab).scam);
    let dot = mail(
        &format!("{GOOD_AUTH}From: Bank <news@bank.example>"),
        r#"<p><a href="https://evil.example/login">https://www.bank.example./login</a></p>"#,
    );
    assert!(
        parse_body(&dot).scam.iter().any(|s| matches!(s, ScamSign::LinkMismatch { .. })),
        "{:?}",
        parse_body(&dot).scam
    );
}

#[test]
fn links_only_the_page_shows_are_checked_too() {
    // A picture button with a `data:` picture and an image map: the text view has neither.
    let raw = mail(
        &format!("{GOOD_AUTH}From: Bank <news@bank.example>"),
        r##"<p>Hi</p><a href="http://203.0.113.7/pay"><img src="data:image/png;base64,AAAA"></a>
<img usemap="#m" src="cid:x"><map name="m"><area href="https://evil.example/login" alt="www.bank.example"></map>"##,
    );
    let signs = crate::mime::open_mail(&raw, 0).body.scam;
    assert!(signs.contains(&ScamSign::IpLink { site: "203.0.113.7".into() }), "{signs:?}");
    assert!(
        signs.contains(&ScamSign::LinkMismatch { shown: "www.bank.example".into(), site: "evil.example".into() }),
        "{signs:?}"
    );
}

#[test]
fn page_links_do_not_repeat_signs_or_pass_the_limit() {
    let many: String = (1..=9)
        .map(|n| format!(r#"<a href="http://203.0.113.{n}/"><img src="data:image/png;base64,AA"></a>"#))
        .collect();
    let raw = mail(
        &format!("{GOOD_AUTH}From: Bank <news@bank.example>"),
        &format!(r#"<a href="http://203.0.113.1/">203.0.113.1</a>{many}"#),
    );
    let signs = crate::mime::open_mail(&raw, 0).body.scam;
    assert_eq!(signs.len(), MAX_LINK_SIGNS, "{signs:?}");
    assert_eq!(signs.iter().filter(|s| **s == ScamSign::IpLink { site: "203.0.113.1".into() }).count(), 1);
}

#[test]
fn decoy_links_in_front_do_not_hide_the_one_that_lies() {
    let mut html: String = (0..1500).map(|i| format!(r#"<a href="https://d{i}.example/">x</a>"#)).collect();
    html.push_str(r#"<a href="https://evil.example/">www.bank.example</a>"#);
    let raw = mail("From: a@news.example", &html);
    let signs = parse_body(&raw).scam;
    assert!(signs.iter().any(|sign| format!("{sign:?}").contains("evil.example")), "{signs:?}");
}

/// Review finding: `dmarc=none` (the domain has no DMARC rule) counted as "fine" and hid a
/// failed SPF, so a forged From line on such a domain got no warning.
#[test]
fn no_dmarc_rule_does_not_clear_a_failed_spf() {
    assert!(auth_failed("mx; spf=fail; dkim=none; dmarc=none"));
    assert!(auth_failed("mx; dmarc=permerror; spf=fail"));
    assert!(!auth_failed("mx; spf=fail; dkim=pass; dmarc=none"), "a DKIM pass still clears it");
    assert!(!auth_failed("mx; spf=softfail; dkim=none; dmarc=none"), "a soft fail alone is no warning");
    assert!(!auth_failed("mx; dmarc=bestguesspass; spf=fail"), "Microsoft's pass for a domain without a rule");
}

/// Review finding: "Always show pictures from this sender" trusted any From line the
/// server had not outright failed. It now needs a real pass, when the server checks at all.
#[test]
fn a_sender_is_confirmed_by_a_pass_for_its_own_domain() {
    let unconfirmed = |results: &str| {
        let raw = format!(
            "Authentication-Results: mx.example.org; {results}\r\nReceived: from relay.example by mx.example.org\r\n\
             From: News <news@allowed.example>\r\nSubject: x\r\n\r\nHi"
        );
        sender_unconfirmed(raw.as_bytes())
    };
    for confirmed in [
        "dmarc=pass header.from=allowed.example",
        "dmarc=bestguesspass",
        "dkim=pass header.d=allowed.example; spf=softfail; dmarc=none",
        "dkim=pass header.i=@mail.allowed.example",
        "spf=pass smtp.mailfrom=bounce@send.allowed.example; dkim=none; dmarc=none",
    ] {
        assert!(!unconfirmed(confirmed), "{confirmed}");
    }
    for forged in [
        "spf=fail; dkim=none; dmarc=none",
        "spf=softfail smtp.mailfrom=allowed.example; dkim=none; dmarc=none",
        "spf=none; dkim=none; dmarc=none",
        // A pass for the forger's own domain says nothing about allowed.example.
        "spf=pass smtp.mailfrom=evil.example; dkim=pass header.d=evil.example; dmarc=none",
        "dkim=pass; dmarc=none",
        "dmarc=fail; dkim=pass header.d=allowed.example",
        // The part before the @ is the sender's to choose. Between quotes it is not a result.
        "dkim=pass header.i=\"x header.d=allowed.example y\"@evil.example; dmarc=none",
        "spf=pass smtp.mailfrom=\"x smtp.mailfrom=allowed.example y\"@evil.example; dmarc=none",
        "spf=pass smtp.mailfrom=\"smtp.mailfrom=allowed.example y\"@evil.example; dmarc=none",
    ] {
        assert!(unconfirmed(forged), "{forged}");
    }
    // A server that says nothing gives nothing to go by: the From line is all there is.
    assert!(!sender_unconfirmed(b"Received: from x by y\r\nFrom: News <news@allowed.example>\r\n\r\nHi"));
    assert!(!sender_unconfirmed(
        b"Authentication-Results: mx.example.org; none\r\nFrom: <news@allowed.example>\r\n\r\nHi"
    ));
    let opened = crate::mime::open_mail(
        b"Authentication-Results: mx.example.org; spf=softfail; dmarc=none\r\nFrom: <news@allowed.example>\r\n\r\nHi",
        0,
    );
    assert!(opened.sender_unconfirmed && opened.body.scam.is_empty(), "no warning, only no trust for pictures");
}

#[test]
fn a_company_name_on_a_free_mail_address_is_named_with_its_link() {
    let raw = mail(
        "Authentication-Results: smtp.free.example; auth=pass (plain)\r\nFrom: LastPass <someone@free.example>",
        r#"<p>MFA settings modified</p><p><a href="https://account.unrelated.example/login?x">See details</a></p>"#,
    );
    let signs = parse_body(&raw).scam;
    assert_eq!(
        signs,
        vec![
            ScamSign::NameClaimsBrand { brand: "LastPass".into(), real: "someone@free.example".into() },
            ScamSign::LinkOutsideBrand { brand: "LastPass".into(), site: "account.unrelated.example".into() },
        ]
    );
    assert_eq!(signs[0].explain(), "The sender calls itself LastPass, but the mail comes from someone@free.example.");
    assert_eq!(signs[1].explain(), "A link goes to account.unrelated.example, which is not LastPass.");
}

#[test]
fn a_companys_own_mail_may_link_anywhere() {
    let raw = mail("From: LastPass <news@lastpass.com>", r#"<p><a href="https://partner.example/">Read more</a></p>"#);
    assert_eq!(parse_body(&raw).scam, vec![]);
}

#[test]
fn initials_in_a_name_are_not_a_web_address() {
    for name in ["J.De Smet", "A.De Clercq", "J.P.De Smet", "Dr.De Vos", "Mr.Be", "(J.DE SMET)", "Smet, J.De"] {
        assert_eq!(name_shows_other(name, "bedrijf-x.be"), None, "{name}");
        assert_eq!(safelink::shown_sites(name), Vec::<String>::new(), "{name}");
    }
    // Real addresses still count.
    for (name, shown) in [
        ("j.de", "j.de"),
        ("X.com", "x.com"),
        ("T.co Support", "t.co"),
        ("www.J.De", "www.j.de"),
        ("https://J.De", "j.de"),
        ("J.De/login", "j.de"),
        ("PayPal.Be", "paypal.be"),
        // "ing." is a title, but before "be" or "nl" it is the bank.
        ("ING.BE", "ing.be"),
        ("Ing.Be", "ing.be"),
        ("ING.NL", "ing.nl"),
        ("jan@J.De", "jan@j.de"),
    ] {
        assert_eq!(name_shows_other(name, "evil.example").as_deref(), Some(shown), "{name}");
    }
}
