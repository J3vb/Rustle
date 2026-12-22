//! Address and signature edge cases shared by sending and draft storage.

use super::*;

#[test]
fn an_unclosed_comment_must_not_erase_a_saved_alias_or_a_later_draft_recipient() {
    let own = "me@example.org";
    let pasted = "Shop (West <shop@example.org>, Me <me@example.org>";
    assert!(parse_aliases(pasted, own).is_err());
    let typed = Typed { to: "Team (Support, other@example.org".into(), ..Default::default() };
    assert_eq!(to_server_draft(&Seed::default(), &typed).to, ["other@example.org"]);
    assert!(to_draft(&Seed::default(), &typed).is_err());
}

#[test]
fn a_quote_in_a_comment_survives_smtp_recipient_parsing() {
    let team = r#"Team (24" monitor) <help@example.org>"#;
    let typed = Typed { to: format!("{team}, other@example.org"), ..Default::default() };
    let seed = Seed::default();
    assert_eq!(to_server_draft(&seed, &typed).to, [team, "other@example.org"]);
    let mail = rustle_protocol::smtp::parse_recipient(team).unwrap();
    assert_eq!(mail.email.to_string(), "help@example.org");
    assert_eq!(mail.name.as_deref(), Some(r#"Team (24" monitor)"#));
}

#[test]
fn a_company_name_on_a_new_signature_paragraph_is_not_a_postscript() {
    assert!(!mentions_attachment("", "Groet\n\n-- \nJan\n\nAttached Ltd.", ""));
}

#[test]
fn an_explicit_postscript_starts_even_without_a_blank_line() {
    assert!(mentions_attachment("", "Groet\n\n-- \nJan\nP.S. zie bijlage", ""));
    assert!(mentions_attachment("", "-- \nCompany\nPS: attached", ""));
}

#[test]
fn unfinished_notes_cannot_add_addresses_to_a_server_draft() {
    let seed = Seed::default();
    let note = "Jan (oud adres, vervallen@example.org, niet gebruiken";
    let typed = Typed {
        to: format!("anna@example.org, {note}"),
        cc: note.into(),
        bcc: note.replace(',', ";"),
        ..Default::default()
    };
    assert!(to_draft(&seed, &typed).is_err());
    let saved = to_server_draft(&seed, &typed);
    let bytes = rustle_protocol::smtp::compose_draft("Test", "me@example.org", &saved, &[], "draft").unwrap();
    let message = String::from_utf8_lossy(&bytes);
    assert!(message.contains("anna@example.org"));
    assert!(!message.contains("vervallen@example.org"));
    assert!(saved.cc.is_empty() && saved.bcc.is_empty());
}

#[test]
fn comments_after_a_mailbox_work_in_aliases_drafts_and_mail() {
    let seed = Seed::default();
    for comment in ["(Support)", r"(West (A, B) \) <ignore@example.org>) (Sales)"] {
        let team = format!("Team <help@example.org> {comment}");
        let typed = Typed { to: format!("{team}, other@example.org"), ..Default::default() };
        let aliases = parse_aliases(&typed.to, "me@example.org").unwrap();
        assert_eq!(aliases.len(), 2);
        assert_eq!(aliases[0].email, "help@example.org");
        assert_eq!(aliases[0].name.as_deref(), Some("Team"));
        assert_eq!(to_draft(&seed, &typed).unwrap().to.len(), 2);
        assert_eq!(to_server_draft(&seed, &typed).to.len(), 2);
        let mail = rustle_protocol::smtp::parse_recipient(&team).unwrap();
        assert_eq!(mail.email.to_string(), "help@example.org");
        assert_eq!(mail.name.as_deref(), Some("Team"));
    }
    for suffix in ["(unfinished", "(HQ) second@example.org", "(HQ))"] {
        let invalid = format!("Team <help@example.org> {suffix}");
        assert!(!is_address(&invalid));
        assert!(parse_aliases(&invalid, "me@example.org").is_err());
    }
}

#[test]
fn postscript_punctuation_restores_the_attachment_warning() {
    for prefix in ["PS. ", "P.S.:", "ps:", "P.S. ", "PS.:"] {
        assert!(mentions_attachment("Hi", &format!("Groet\n-- \nJan\n\n{prefix}Zie bijlage."), ""));
    }
    assert!(!mentions_attachment("Hi", "Groet\n-- \nJan\n\nPS.Attached Ltd", ""));
}

#[test]
fn two_quotes_or_a_comment_cannot_swallow_a_recipient() {
    for to in [r#"Jan 24" <a@x.org>, Piet 12" <b@x.org>"#, "Jan (old <a@x.org>, Piet) <b@x.org>"] {
        assert!(!is_address(to), "{to}");
    }
    for to in [r#""Anna <anna@bank.example>" <a@x.org>"#, r#""Peeters, Jan" <a@x.org>"#] {
        assert!(is_address(to), "{to}");
    }
}

#[test]
fn stray_quotes_cannot_hide_a_bare_address_in_a_name() {
    let send = |to: &str| to_draft(&Seed::default(), &Typed { to: to.into(), ..Default::default() });
    // The two quotes make one name of it: the mail went to b@x.org only.
    assert!(send("Jan 24\" a@x.org, Piet 12\" <b@x.org>").is_err());
    assert!(send("Jan 24\" a@x.org; Piet 12\" <b@x.org>").is_err());
    let quoted = "\"a@x.org, Piet\" <b@x.org>";
    assert_eq!(send(quoted).unwrap().to, [quoted], "a name in quotes may look like an address");
}
