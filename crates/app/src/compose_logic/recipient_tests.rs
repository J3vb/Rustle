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
