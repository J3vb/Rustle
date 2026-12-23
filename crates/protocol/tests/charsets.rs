//! Mail in character sets other than UTF-8 is shown with the right letters.

use rustle_protocol::mime::{all_attachments, parse_body};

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
