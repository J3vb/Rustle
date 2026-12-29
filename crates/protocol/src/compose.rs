//! Filling in a reply or forward and reading a To line. Both apps use it, the desktop
//! and the phone.

use rustle_domain::{Address, MessageId, MessageSummary};

use crate::mime::ThreadInfo;
use crate::smtp::mailbox_without_trailing_comments;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeKind {
    New,
    Reply,
    ReplyAll,
    Forward,
}

impl ComposeKind {
    /// The name a saved draft remembers its kind by.
    pub fn as_str(self) -> &'static str {
        match self {
            ComposeKind::New => "new",
            ComposeKind::Reply => "reply",
            ComposeKind::ReplyAll => "reply_all",
            ComposeKind::Forward => "forward",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name {
            "reply" => ComposeKind::Reply,
            "reply_all" => ComposeKind::ReplyAll,
            "forward" => ComposeKind::Forward,
            _ => ComposeKind::New,
        }
    }
}

/// What the compose screen starts with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Seed {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub replying_to: Option<MessageId>,
    pub attachments_from: Option<MessageId>,
    /// The mail that was quoted, so its formatting can go along.
    pub quoted: Option<MessageId>,
    /// Names of attachments that will be sent along (forward).
    pub attachment_names: Vec<String>,
}

/// "Re: Plans", without stacking "Re: Re:". Also recognises Dutch "Antw:" and "FW:".
pub fn prefixed(prefix: &str, subject: &str) -> String {
    let s = subject.trim();
    let known = ["re:", "antw:", "aw:", "fwd:", "fw:", "doorst:"];
    let lower = s.to_lowercase();
    let wanted = prefix.to_lowercase();
    if lower.starts_with(&wanted) || (wanted == "re:" && known[..3].iter().any(|k| lower.starts_with(k))) {
        return s.to_string();
    }
    if s.is_empty() { prefix.to_string() } else { format!("{prefix} {s}") }
}

/// "Name <email>" for the To/Cc fields. Names with commas, @ or other special
/// characters are put in quotes so they stay one recipient. A name that is just
/// the address again is left out.
pub fn fmt(a: &Address) -> String {
    let cleaned = a.name.as_deref().map(crate::headers::name_line);
    match cleaned.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() && !n.trim_matches('"').eq_ignore_ascii_case(&a.email) => {
            let n = n.trim_matches('"').trim();
            if n.is_empty() || n.eq_ignore_ascii_case(&a.email) {
                return a.email.clone();
            }
            if n.chars().any(|c| matches!(c, ',' | ';' | '@' | '<' | '>' | '"' | '\\' | ':' | '(' | ')' | '[' | ']')) {
                format!("\"{}\" <{}>", n.replace('\\', "\\\\").replace('"', "'"), a.email)
            } else {
                format!("{n} <{}>", a.email)
            }
        }
        _ => a.email.clone(),
    }
}

/// The email inside "Name <email>" or a bare address, lowercased.
pub fn email_of(entry: &str) -> String {
    let e = mailbox_without_trailing_comments(entry);
    match (e.rfind('<'), e.rfind('>')) {
        (Some(a), Some(b)) if a < b => e[a + 1..b].trim().to_lowercase(),
        _ => e.to_lowercase(),
    }
}

/// The send-as addresses typed in the account settings, one per line or separated by commas:
/// "Shop <info@example.be>" or "info@example.be". The account's own address is left out.
pub fn parse_aliases(text: &str, own: &str) -> Result<Vec<Address>, String> {
    let mut out: Vec<Address> = Vec::new();
    for entry in text.lines().flat_map(split_recipients) {
        let entry = mailbox_without_trailing_comments(&entry);
        let email = email_of(entry);
        let ok = matches!(email.split_once('@'), Some((u, d)) if !u.is_empty() && d.contains('.') && !d.starts_with('.'))
            && !email.chars().any(|c| c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';' | '"'));
        if !ok || !is_address(entry) {
            return Err(format!("\"{entry}\" is not an email address."));
        }
        if email == own.trim().to_lowercase() || out.iter().any(|a| a.email == email) {
            continue;
        }
        let name = entry.rfind('<').map(|at| entry[..at].trim().trim_matches('"').trim().to_string());
        out.push(Address { name: name.filter(|n| !n.is_empty()), email });
    }
    Ok(out)
}

/// Keep delimiters outside quoted words and comments, including the opening and closing
/// delimiters themselves so validation can spot an unfinished name. Comments can nest.
pub fn recipient_syntax(text: &str) -> impl Iterator<Item = (usize, char)> {
    let (mut quoted, mut escaped, mut depth) = (false, false, 0usize);
    text.char_indices().filter(move |&(_, ch)| {
        if escaped {
            escaped = false;
            return false;
        }
        if ch == '\\' && (quoted || depth > 0) {
            escaped = true;
            return false;
        }
        if !quoted && ch == '(' {
            depth += 1;
            return depth == 1;
        }
        if depth > 0 {
            if ch == ')' {
                depth -= 1;
            }
            return depth == 0;
        }
        if ch == '"' {
            quoted = !quoted;
            return true;
        }
        !quoted
    })
}

pub fn separators(text: &str) -> impl Iterator<Item = usize> {
    recipient_syntax(text).filter_map(|(i, ch)| matches!(ch, ',' | ';' | '\n').then_some(i))
}

/// Split To/Cc into addresses, keeping commas inside quoted words and comments.
pub fn split_recipients(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    for end in separators(text).chain(std::iter::once(text.len())) {
        let address = text[start..end].trim();
        if !address.is_empty() {
            out.push(address.to_string());
        }
        start = end + 1;
    }
    out
}

pub fn join_unique(entries: Vec<String>, skip: &[String]) -> String {
    let mut seen: Vec<String> = skip.iter().map(|s| s.to_lowercase()).collect();
    let mut out = Vec::new();
    for e in entries {
        let key = email_of(&e);
        if key.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(e);
    }
    out.join(", ")
}

fn quote(m: &MessageSummary, original_text: &str) -> String {
    let who = m.from.as_ref().map(fmt).unwrap_or_else(|| "someone".into());
    let when = chrono::DateTime::from_timestamp(m.date, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    let mut out = format!("\n\nOn {when}, {who} wrote:\n");
    for line in original_text.trim_end().lines() {
        if line.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn forward_block(m: &MessageSummary, original_text: &str) -> String {
    let from = m.from.as_ref().map(fmt).unwrap_or_default();
    let to = m.to.iter().map(fmt).collect::<Vec<_>>().join(", ");
    let date = chrono::DateTime::from_timestamp(m.date, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    format!(
        "\n\n{FORWARD_LINE}\nFrom: {from}\nDate: {date}\nSubject: {}\nTo: {to}\n\n{}\n",
        m.subject,
        original_text.trim_end()
    )
}

/// Fill in a reply or forward of `m`. `me` are the sending account's addresses (its own and its aliases),
/// left out of reply-all.
pub fn seed(
    kind: ComposeKind,
    m: Option<&MessageSummary>,
    original_text: &str,
    thread: &ThreadInfo,
    attachment_names: Vec<String>,
    me: &[&str],
) -> Seed {
    let Some(m) = m.filter(|_| kind != ComposeKind::New) else { return Seed::default() };
    let me: Vec<String> = me.iter().map(|e| e.trim().to_lowercase()).collect();
    let in_reply_to = thread.message_id.clone().or_else(|| m.message_id_header.clone());
    match kind {
        ComposeKind::New => Seed::default(),
        ComposeKind::Reply | ComposeKind::ReplyAll => {
            let mut reply_target: Vec<String> =
                if thread.reply_to.is_empty() { m.from.iter().map(fmt).collect() } else { thread.reply_to.clone() };
            // A sender can direct replies to one of my aliases. Only infer the
            // recipients from my own sent mail when there is no explicit Reply-To.
            let from_me = m.from.as_ref().is_some_and(|from| me.contains(&from.email.trim().to_lowercase()));
            if thread.reply_to.is_empty() && from_me {
                let others: Vec<String> = m.to.iter().map(fmt).filter(|e| !me.contains(&email_of(e))).collect();
                if !others.is_empty() {
                    reply_target = others;
                }
            }
            let (to, cc) = if kind == ComposeKind::ReplyAll {
                let mut to = reply_target.clone();
                to.extend(m.to.iter().map(fmt));
                let mut to_line = join_unique(to, &me);
                if to_line.is_empty() {
                    // A note to myself: reply all goes back to me rather than to nobody.
                    to_line = join_unique(reply_target.clone(), &[]);
                }
                let mut skip: Vec<String> = me.to_vec();
                skip.extend(split_recipients(&to_line).iter().map(|e| email_of(e)));
                (to_line, join_unique(thread.cc.clone(), &skip))
            } else {
                (join_unique(reply_target, &[]), String::new())
            };
            Seed {
                to,
                cc,
                subject: prefixed("Re:", &m.subject),
                body: quote(m, original_text),
                in_reply_to,
                references: thread.references.clone(),
                replying_to: Some(m.id),
                quoted: Some(m.id),
                ..Default::default()
            }
        }
        ComposeKind::Forward => Seed {
            subject: prefixed("Fwd:", &m.subject),
            body: forward_block(m, original_text),
            quoted: Some(m.id),
            attachments_from: (!attachment_names.is_empty()).then_some(m.id),
            attachment_names,
            ..Default::default()
        },
    }
}

/// The signature as it sits in a message: two empty lines, the usual "-- " line, then the text.
pub fn signature_block(signature: &str) -> String {
    let s = signature.trim();
    if s.is_empty() { String::new() } else { format!("\n\n-- \n{s}") }
}

/// The start text of a message with the signature in place: above a quoted
/// reply or forwarded mail, so you type above both.
pub fn with_signature(body: &str, signature: &str) -> String {
    format!("{}{body}", signature_block(signature))
}

/// Change the signature after picking another sending account. `tail` is the
/// quoted mail the message started with (empty for a new message). Text the
/// user typed stays; an old signature they edited is left alone.
pub fn swap_signature(body: &str, tail: &str, old: &str, new: &str) -> String {
    let (old, new) = (signature_block(old), signature_block(new));
    if old == new {
        return body.to_string();
    }
    if !old.is_empty() {
        return match body.rfind(&old) {
            Some(at) => format!("{}{new}{}", &body[..at], &body[at + old.len()..]),
            None => body.to_string(),
        };
    }
    match body.strip_suffix(tail) {
        Some(typed) => format!("{typed}{new}{tail}"),
        None => format!("{body}{new}"),
    }
}

/// `name@domain`, with or without a name in front.
pub fn is_address(entry: &str) -> bool {
    // Never let the last pair of brackets hide a second pasted recipient.
    let entry = mailbox_without_trailing_comments(entry);
    if let Some((name, rest)) = entry.rsplit_once('<') {
        let name = name.trim();
        let Some(address) = rest.strip_suffix('>') else { return false };
        // Address syntax outside quotes and comments suggests a missing separator.
        let mut quoted = false;
        let mut comment = false;
        for (_, ch) in recipient_syntax(name) {
            match ch {
                '"' => quoted = !quoted,
                '(' => comment = true,
                ')' if !comment => return false,
                ')' => comment = false,
                '<' | '>' | '@' if !name.eq_ignore_ascii_case(address.trim()) => return false,
                _ => {}
            }
        }
        if quoted || comment {
            return false;
        }
        // Two stray quotes or a comment around "<a@x>, Piet" or "a@x, Piet" would send to the
        // last one only. A name quoted as a whole may hold the second.
        let whole = name.starts_with('"') && name.ends_with('"');
        let swallowed = name
            .match_indices([',', ';', '\n'])
            .any(|(at, _)| name[..at].contains('@') && (!whole || name[..at].contains('>')));
        if swallowed {
            return false;
        }
    }
    let addr = email_of(entry);
    matches!(addr.split_once('@'), Some((u, d)) if !u.is_empty() && !d.is_empty() && !d.contains('@'))
        && !addr.contains(['<', '>'])
        && !addr.chars().any(char::is_whitespace)
}

/// The line a forwarded mail starts with.
pub const FORWARD_LINE: &str = "---------- Forwarded message ----------";

/// The Bcc line of a stored draft. Received mail has none.
pub fn bcc_of(raw: &[u8]) -> Vec<Address> {
    let head = crate::charset::readable_head(raw);
    let Some(msg) = mail_parser::MessageParser::default().parse_headers(head.as_ref()) else { return Vec::new() };
    let Some(list) = msg.bcc() else { return Vec::new() };
    list.mailboxes()
        .filter_map(|a| {
            let email = crate::headers::name_line(a.address()?);
            let name = a.name().map(crate::headers::name_line).filter(|n| !n.is_empty());
            (!email.is_empty()).then_some(Address { name, email })
        })
        .collect()
}

/// Words that say a file comes with the mail, in English, Dutch, French and German.
const ATTACHMENT_WORDS: &[&str] = &[
    "attach",
    "bijlage",
    "bijgevoegd",
    "bijgevoegde",
    "pièce jointe",
    "pièces jointes",
    "ci-joint",
    "ci-jointe",
    "en annexe",
    "anhang",
    "angehängt",
    "beigefügt",
];

/// Whether the text the user wrote speaks of an attachment. The quoted or
/// forwarded mail (`tail`), quote lines and the signature don't count.
pub fn mentions_attachment(subject: &str, body: &str, tail: &str) -> bool {
    let own = match body.find(tail).filter(|_| !tail.trim().is_empty()) {
        Some(at) => &body[..at],
        None => body,
    };
    let own = own.split_once(FORWARD_LINE).map_or(own, |(before, _)| before);
    // A manually typed signature can contain several paragraphs. Only an
    // explicit postscript marks a return to the message, even on the next line.
    let (before, signed) = match own.strip_prefix("-- \n") {
        Some(signed) => ("", signed),
        None => own.split_once("\n-- \n").unwrap_or((own, "")),
    };
    let postscript = signed.lines().skip_while(|line| {
        let line = line.trim_start().to_ascii_lowercase();
        !["p.s.", "p.s", "ps.", "ps"].iter().any(|prefix| {
            line.strip_prefix(*prefix)
                .is_some_and(|s| s.is_empty() || s.starts_with(':') || s.starts_with(char::is_whitespace))
        })
    });
    let lines = before.lines().chain(postscript);
    let text: String = std::iter::once(subject)
        .chain(lines.filter(|l| !l.trim_start().starts_with('>')))
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    ATTACHMENT_WORDS.iter().any(|w| text.contains(w))
}
