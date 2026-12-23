//! Mail in character sets other than UTF-8 is shown with the right letters.

use rustle_protocol::mime::{all_attachments, eml_as_text, every_file_part, parse_body, thread_info};

/// Review 23 Dec 2026 (PROTOCOL-R3-1): Chinese, Japanese and Korean mail that was not
/// UTF-8 showed as rows of replacement marks, or as `$B@A5a` for Japanese mail.
#[test]
fn asian_mail_is_readable() {
    // (charset, the text, its bytes in that charset as base64)
    let cases = [
        ("gb2312", "发票已发送", "t6LGsdLRt6LLzQ=="),
        ("gbk", "发票已发送", "t6LGsdLRt6LLzQ=="),
        ("gb18030", "发票已发送", "t6LGsdLRt6LLzQ=="),
        ("big5", "發票已發送", "tW+yvKR3tW+wZQ=="),
        ("shift_jis", "請求書を送ります", "kL+LgY+RgvCRl4LogtyCtw=="),
        ("euc-jp", "請求書を送ります", "wMG14b3xpPLB96TqpN6kuQ=="),
        ("iso-2022-jp", "請求書を送ります", "GyRCQEE1YT1xJHJBdyRqJF4kORsoQg=="),
        ("euc-kr", "청구서를 보냅니다", "w7uxuLytuKYgurizwLTPtNk="),
        ("ks_c_5601-1987", "청구서를 보냅니다", "w7uxuLytuKYgurizwLTPtNk="),
    ];
    let mut wrong = Vec::new();
    for (charset, text, bytes) in cases {
        let word = format!("=?{charset}?B?{bytes}?=");
        let raw = format!(
            "From: {word} <a@example.org>\r\nSubject: {word}\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=X\r\n\r\n\
             --X\r\nContent-Type: text/plain; charset={charset}\r\nContent-Transfer-Encoding: base64\r\n\r\n{bytes}\r\n\
             --X\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"{word}\"\r\n\r\nx\r\n\
             --X--\r\n"
        );
        let head = rustle_protocol::headers::parse(raw.as_bytes());
        let name = head.from.and_then(|a| a.name).unwrap_or_default();
        let file = all_attachments(raw.as_bytes()).into_iter().next().map(|a| a.filename).unwrap_or_default();
        let body = parse_body(raw.as_bytes()).text;
        for (what, got) in [("subject", head.subject), ("sender", name), ("file name", file), ("text", body)] {
            if got != text {
                wrong.push((charset, what, got));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Review 23 Dec 2026: old mail programs send 8-bit Western European text and name no
/// character set. The accents showed as replacement marks.
#[test]
fn text_that_names_no_charset_is_read_as_windows_1252() {
    // "Caf\u{e9} \u{80}5" in windows-1252: E9 is the e with accent, 80 the euro sign.
    let want = "Caf\u{e9} \u{20ac}5";
    let latin: &[u8] = b"Caf\xe9 \x805";
    for content_type in [
        "",
        "Content-Type: text/plain\r\n",
        "Content-Type: text/plain; charset=unknown-8bit\r\n",
        "Content-Type: text/html\r\n",
    ] {
        let meta: &[u8] = if content_type.contains("html") { b"<meta charset=\"iso-8859-1\"><p>" } else { b"" };
        let head = format!("{content_type}Cc: <c@example.org>\r\n\r\n");
        let raw =
            [b"Subject: ", latin, b"\r\nFrom: ", latin, b" <a@example.org>\r\n", head.as_bytes(), meta, latin].concat();
        let parsed = rustle_protocol::headers::parse(&raw);
        assert_eq!(parsed.subject, want, "{content_type}");
        assert_eq!(parsed.from.and_then(|a| a.name).as_deref(), Some(want), "{content_type}");
        assert_eq!(parse_body(&raw).text, want, "{content_type}");
    }
    // The names a reply takes over, and a mail file opened as text.
    let raw = [b"From: a@example.org\r\nCc: ", latin, b" <c@example.org>\r\n\r\nHi"].concat();
    assert_eq!(parse_body(&raw).cc[0].name.as_deref(), Some(want));
    assert_eq!(thread_info(&raw).cc, [format!("{want} <c@example.org>")]);
    assert!(eml_as_text(&raw).contains(&format!("Cc: {want} <c@example.org>")), "{}", eml_as_text(&raw));
}

/// UTF-8 without a name stays UTF-8, also when one byte of it is broken.
#[test]
fn broken_utf8_that_names_no_charset_stays_utf8() {
    let raw: &[u8] = b"Subject: Caf\xc3\xa9 \xff\r\n\r\nCaf\xc3\xa9 \xff";
    assert_eq!(rustle_protocol::headers::parse(raw).subject, "Caf\u{e9} \u{fffd}");
    assert_eq!(parse_body(raw).text, "Caf\u{e9} \u{fffd}");
    // A named charset is taken at its word.
    let named: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\r\nCaf\xe9";
    assert_eq!(parse_body(named).text, "Caf\u{fffd}");
}

fn mail_with_file(header: &[u8]) -> Vec<u8> {
    let start: &[u8] = b"Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=X\r\n\r\n\
                         --X\r\nContent-Type: text/plain\r\n\r\nhi\r\n--X\r\n";
    [start, header, b"\r\n\r\nfile\r\n--X--\r\n"].concat()
}

/// Review 23 Dec 2026 (ATTACH-1): a file name written as single bytes with no character
/// set showed, and was saved, with replacement marks.
#[test]
fn an_attachment_name_that_names_no_charset_is_read_as_windows_1252() {
    let want = "r\u{e9}sum\u{e9}.pdf";
    let headers: [&[u8]; 4] = [
        b"Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"r\xe9sum\xe9.pdf\"",
        b"Content-Type: application/pdf; name=\"r\xe9sum\xe9.pdf\"\r\nContent-Disposition: attachment",
        b"Content-Type: application/pdf\r\nContent-Disposition: attachment;\r\n filename=\"r\xe9sum\xe9.pdf\"",
        // UTF-8 written the same way stays UTF-8.
        b"Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"r\xc3\xa9sum\xc3\xa9.pdf\"",
    ];
    for header in headers {
        let raw = mail_with_file(header);
        let shown: Vec<String> = parse_body(&raw).attachments.into_iter().map(|a| a.filename).collect();
        assert_eq!(shown, [want], "shown, and the name offered when saving");
        assert_eq!(all_attachments(&raw)[0].filename, want, "forwarded");
        assert!(eml_as_text(&raw).contains(&format!("Attachments: {want}")));
        assert!(every_file_part(&raw).iter().any(|(name, _)| name == want), "what the virus check is told");
    }
    let broken = mail_with_file(b"Content-Disposition: attachment; filename=\"caf\xc3\xa9 \xff.pdf\"");
    assert_eq!(parse_body(&broken).attachments[0].filename, "caf\u{e9} \u{fffd}.pdf");
}
