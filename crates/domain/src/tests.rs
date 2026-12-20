//! Unit tests for `rustle-domain` types, flags, folder names, and [`Secret`].

use super::*;

#[test]
fn every_mix_of_recovered_and_disk_files_preserves_order_and_allows_appending() {
    for mask in 0..64 {
        let mut saved = Vec::new();
        let mut files = Vec::new();
        let mut placements = Vec::new();
        for i in 0..6 {
            if mask & (1 << i) == 0 {
                saved.push(i);
            } else {
                placements.push(FilePlacement { saved_before: saved.len(), older_copy: None });
                files.push(i);
            }
        }
        files.push(6);
        assert_eq!(merge_attachments(saved, files, &placements), [0, 1, 2, 3, 4, 5, 6]);
    }
}

#[test]
fn flags_roundtrip_through_bits() {
    for bits in 0..32 {
        assert_eq!(Flags::from_bits(bits).to_bits(), bits);
    }
}

#[test]
fn tags_roundtrip_through_bits_and_keywords() {
    let f = Flags::default().with_tag(0, true).with_tag(8, true);
    assert_eq!(Flags::from_bits(f.to_bits()), f);
    assert!(f.has_tag(0) && f.has_tag(8) && !f.has_tag(1));
    assert_eq!(f.tag_list().map(|(_, t)| t.name).collect::<Vec<_>>(), vec!["Urgent", "Travel"]);
    let parsed = Flags::from_imap(["\\Seen", "work", "Money"]);
    assert!(parsed.seen && parsed.has_tag(1) && parsed.has_tag(7));
    assert_eq!(parsed.with_tag(1, false).with_tag(99, true).tag_list().count(), 1);
    for t in TAGS {
        assert!(t.name.chars().all(|c| c.is_ascii_alphanumeric()), "{} must be a plain IMAP atom", t.name);
    }
    let search = any_tag_search();
    assert!(search.starts_with("OR KEYWORD Urgent OR KEYWORD Work "), "{search}");
    assert!(search.ends_with("OR KEYWORD Money KEYWORD Travel"), "{search}");
    assert_eq!(search.matches("OR ").count(), 8);
}

#[test]
fn flags_parse_imap_case_insensitive() {
    let f = Flags::from_imap(["\\Seen", "\\FLAGGED", "$Junk"]);
    assert_eq!(f.tags, 0, "an unknown keyword is no tag");
    assert!(f.seen && f.flagged && !f.answered);
}

#[test]
fn enum_strings_roundtrip() {
    for p in [Provider::Telenet, Provider::Gmail, Provider::Microsoft, Provider::Custom] {
        assert_eq!(Provider::parse(p.as_str()), Some(p));
    }
    for s in [Security::Tls, Security::StartTls, Security::Plain] {
        assert_eq!(Security::parse(s.as_str()), Some(s));
    }
    for a in [AuthKind::Password, AuthKind::OAuth2] {
        assert_eq!(AuthKind::parse(a.as_str()), Some(a));
    }
    for r in [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Trash,
        FolderRole::Junk,
        FolderRole::Archive,
        FolderRole::All,
    ] {
        assert_eq!(FolderRole::parse(r.as_str()), Some(r));
    }
}

#[test]
fn folder_display_name_uses_last_segment() {
    let f = Folder {
        id: FolderId(1),
        account_id: AccountId(1),
        path: "[Gmail]/Sent Mail".into(),
        delimiter: Some("/".into()),
        role: Some(FolderRole::Sent),
        uid_validity: None,
        unread: 0,
        total: 0,
        selectable: true,
    };
    assert_eq!(f.display_name(), "Sent Mail");
}

#[test]
fn folder_names_with_accents_are_decoded() {
    assert_eq!(decode_folder_name("Verk&APY-ft"), "Verköft");
    assert_eq!(decode_folder_name("Envoy&AOk-s"), "Envoyés");
    assert_eq!(decode_folder_name("&AMk-l&AOk-ments envoy&AOk-s"), "Éléments envoyés");
    assert_eq!(decode_folder_name("&ZeVnLIqe-"), "日本語");
    assert_eq!(decode_folder_name("&2D3eAA-"), "😀");
    assert_eq!(decode_folder_name("Tom &- Jerry"), "Tom & Jerry");
    assert_eq!(decode_folder_name("INBOX"), "INBOX");
}

#[test]
fn folder_names_that_are_not_valid_utf7_stay_as_they_are() {
    assert_eq!(decode_folder_name("R&D"), "R&D");
    assert_eq!(decode_folder_name("a&b-c"), "a&b-c");
    assert_eq!(decode_folder_name("x&!!-y"), "x&!!-y");
    assert_eq!(decode_folder_name("x&AOk"), "x&AOk");
    assert_eq!(decode_folder_name("x&2D0-y"), "x&2D0-y");
    assert_eq!(decode_folder_name("x&AOkB-y"), "x&AOkB-y");
    assert_eq!(decode_folder_name("x&AOl-y"), "x&AOl-y");
}

#[test]
fn display_name_decodes_only_the_last_part_and_keeps_the_path() {
    let f = Folder {
        id: FolderId(1),
        account_id: AccountId(1),
        path: "Archief/Verk&APY-ft".into(),
        delimiter: Some("/".into()),
        role: None,
        uid_validity: None,
        unread: 0,
        total: 0,
        selectable: true,
    };
    assert_eq!(f.display_name(), "Verköft");
    assert_eq!(f.path, "Archief/Verk&APY-ft");
}

#[test]
fn a_subject_without_its_reply_marks_is_the_same_for_the_whole_conversation() {
    for subject in [
        "Offerte maart",
        "Re: Offerte maart",
        "RE: re: FW: Offerte  maart ",
        "Antw: Fwd: offerte MAART",
        "Re[2]: Offerte maart",
        "AW: Doorst: Offerte maart",
    ] {
        assert_eq!(subject_key(subject), "offerte maart", "{subject}");
    }
    assert_eq!(subject_key("Meeting: tomorrow"), "meeting: tomorrow", "only reply marks are taken off");
    assert_eq!(subject_key("Re: Re:"), "");
    assert_eq!(subject_key("Regarding: x"), "regarding: x");
    assert_ne!(subject_key("Re: Offerte april"), subject_key("Offerte maart"));
}

#[test]
fn folder_names_are_packed_for_imap_and_come_back_the_same() {
    assert_eq!(encode_folder_name("Invoices 2026"), "Invoices 2026");
    assert_eq!(encode_folder_name("Verköft"), "Verk&APY-ft");
    assert_eq!(encode_folder_name("Tom & Jerry"), "Tom &- Jerry");
    assert_eq!(encode_folder_name("日本語"), "&ZeVnLIqe-");
    for name in ["Café", "Privé & werk", "été", "Ünïcödé 🎉 done", "a", "éé", "ééé", "", "&", "x&-y"] {
        assert_eq!(decode_folder_name(&encode_folder_name(name)), name);
    }
}

#[test]
fn address_display_prefers_name() {
    let a = Address { name: Some("Jan".into()), email: "jan@example.com".into() };
    assert_eq!(a.display(), "Jan");
    let b = Address { name: Some(String::new()), email: "jan@example.com".into() };
    assert_eq!(b.display(), "jan@example.com");
}

#[test]
fn debug_hides_the_value() {
    let s = Secret::new("hunter2");
    assert_eq!(format!("{s:?}"), "Secret(***)");
    assert_eq!(s.expose(), "hunter2");
}
