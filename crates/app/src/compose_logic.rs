//! Filling in a new message, reply or forward. Plain Rust, no UI.

use rustle_domain::{Address, MessageId, MessageSummary, OutgoingDraft};
use rustle_protocol::mime::ThreadInfo;
use rustle_protocol::smtp::mailbox_without_trailing_comments;

use crate::rich::{Spans, to_html, wants_html};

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
    let cleaned = a.name.as_deref().map(rustle_protocol::headers::name_line);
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
fn recipient_syntax(text: &str) -> impl Iterator<Item = (usize, char)> {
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

fn separators(text: &str) -> impl Iterator<Item = usize> {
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

fn join_unique(entries: Vec<String>, skip: &[String]) -> String {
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
                ..Default::default()
            }
        }
        ComposeKind::Forward => Seed {
            subject: prefixed("Fwd:", &m.subject),
            body: forward_block(m, original_text),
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

/// The part of `old` that differs from `new`, and what stands there in `new`.
pub fn changed_part<'a>(old: &str, new: &'a str) -> (std::ops::Range<usize>, &'a str) {
    let mut front = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(front) && new.is_char_boundary(front)) {
        front -= 1;
    }
    let most = old.len().min(new.len()) - front;
    let mut back = old.bytes().rev().zip(new.bytes().rev()).take_while(|(a, b)| a == b).count().min(most);
    while !(old.is_char_boundary(old.len() - back) && new.is_char_boundary(new.len() - back)) {
        back -= 1;
    }
    (front..old.len() - back, &new[front..new.len() - back])
}

/// The fields of the compose screen as the user filled them in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Typed {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    /// Which parts of the body are bold, italic or underlined.
    pub marks: Spans,
}

/// Turn the compose fields into a draft, or say what's wrong.
pub fn to_draft(seed: &Seed, typed: &Typed) -> Result<OutgoingDraft, String> {
    let to = split_recipients(&typed.to);
    let cc = split_recipients(&typed.cc);
    let bcc = split_recipients(&typed.bcc);
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err("Add at least one recipient.".into());
    }
    if let Some(bad) = to.iter().chain(&cc).chain(&bcc).find(|e| !is_address(e)) {
        return Err(format!("\"{bad}\" is not an email address."));
    }
    Ok(draft_with(seed, typed, to, cc, bcc))
}

/// `name@domain`, with or without a name in front.
fn is_address(entry: &str) -> bool {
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

fn draft_with(seed: &Seed, typed: &Typed, to: Vec<String>, cc: Vec<String>, bcc: Vec<String>) -> OutgoingDraft {
    OutgoingDraft {
        to,
        cc,
        bcc,
        subject: typed.subject.trim().to_string(),
        body: typed.body.clone(),
        html: wants_html(&typed.body, &typed.marks).then(|| to_html(&typed.body, &typed.marks)),
        in_reply_to: seed.in_reply_to.clone(),
        references: seed.references.clone(),
        replying_to: seed.replying_to,
        attachments_from: seed.attachments_from,
        saved_attachments: Vec::new(),
        file_selection: 0,
        file_tokens: Vec::new(),
        file_placements: Vec::new(),
        files: Vec::new(),
        calendar: None,
        send_at: None,
        undo_delay: false,
        from: None,
        message_id: None,
        local_draft: None,
        upload_revision: None,
    }
}

/// What the server's Drafts folder gets: like [`to_draft`], but nothing has to be
/// finished yet. Recipients that are not an address yet are left out of that copy.
pub fn to_server_draft(seed: &Seed, typed: &Typed) -> OutgoingDraft {
    // Only what the mail builder takes: one half-typed address ("anna@example.") must
    // not cost the whole copy.
    let ok = |e: &String| is_address(e) && rustle_protocol::smtp::parse_recipient(e).is_ok();
    // An unfinished comment is not an address list. Only retain a single
    // complete trailing mailbox, never an address embedded in a longer note.
    let usable = |text: &str| {
        let mut list = Vec::new();
        for entry in split_recipients(text) {
            if ok(&entry) {
                list.push(entry);
                continue;
            }
            let boundary = recipient_syntax(&entry).filter(|(_, c)| matches!(c, '(' | ')')).last();
            if let Some((start, '(')) = boundary
                && let Some((_, rest)) = entry[start..].split_once([',', ';', '\n'])
            {
                let tail = rest.trim().to_owned();
                if separators(rest).next().is_none() && ok(&tail) {
                    list.push(tail);
                }
            }
        }
        list
    };
    draft_with(seed, typed, usable(&typed.to), usable(&typed.cc), usable(&typed.bcc))
}

/// The line a forwarded mail starts with.
const FORWARD_LINE: &str = "---------- Forwarded message ----------";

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
/// A moment in Unix milliseconds as the user reads it: "Mon 21 Dec 08:00".
pub fn local_time(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%a %d %b %H:%M").to_string())
        .unwrap_or_default()
}

/// The quick choices of "Send later", from `now`: in an hour, tomorrow at 8, next Monday at 8.
pub fn later_choices<Tz: chrono::TimeZone>(now: &chrono::DateTime<Tz>) -> Vec<(&'static str, chrono::DateTime<Tz>)> {
    use chrono::{Datelike, Duration, NaiveTime};
    let tz = now.timezone();
    let at_eight = |days: i64| {
        let day = now.date_naive() + Duration::days(days);
        day.and_time(NaiveTime::from_hms_opt(8, 0, 0).unwrap_or_default()).and_local_timezone(tz.clone()).earliest()
    };
    let to_monday = 7 - i64::from(now.weekday().num_days_from_monday());
    let mut out = vec![("In 1 hour", now.clone() + Duration::hours(1))];
    out.extend(at_eight(1).map(|t| ("Tomorrow 08:00", t)));
    out.extend(at_eight(to_monday).map(|t| ("Monday 08:00", t)));
    out
}

/// A time typed for "Send later": `2026-12-24 08:30`, `24-12-2026 08:30`, `24/12 8:30`, or only `14:00`
/// (today, or tomorrow when that has passed). It must be in the future and at most a year ahead.
pub fn parse_send_time<Tz: chrono::TimeZone>(
    text: &str,
    now: &chrono::DateTime<Tz>,
) -> Result<chrono::DateTime<Tz>, String> {
    use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};
    let text = text.trim();
    let bad = || format!("\"{text}\" is not a time. Type it like 2026-12-24 08:30 or 14:00.");
    let tz = now.timezone();
    let local_now = now.naive_local();
    let time_of = |t: &str| NaiveTime::parse_from_str(t, "%H:%M").or_else(|_| NaiveTime::parse_from_str(t, "%H.%M"));
    let when: NaiveDateTime = match text.split_once(' ') {
        None => {
            let time = time_of(text).map_err(|_| bad())?;
            let today = local_now.date().and_time(time);
            if today > local_now { today } else { today + Duration::days(1) }
        }
        Some((date, time)) => {
            let time = time_of(time.trim()).map_err(|_| bad())?;
            let date = ["%Y-%m-%d", "%d-%m-%Y", "%d/%m/%Y"]
                .iter()
                .find_map(|f| NaiveDate::parse_from_str(date, f).ok())
                .or_else(|| {
                    // Next year if it passed half a year ago or more; a fresher date is a slip.
                    let (d, m) = date.split_once('/').or_else(|| date.split_once('-'))?;
                    let (d, m) = (d.parse().ok()?, m.parse().ok()?);
                    NaiveDate::from_ymd_opt(local_now.year(), m, d)
                        .filter(|date| local_now - date.and_time(time) < Duration::days(183))
                        .or_else(|| NaiveDate::from_ymd_opt(local_now.year() + 1, m, d))
                })
                .ok_or_else(bad)?;
            date.and_time(time)
        }
    };
    let when = when.and_local_timezone(tz).earliest().ok_or_else(|| {
        format!("\"{text}\" does not exist on that day: the clocks move forward then. Pick another time.")
    })?;
    if when <= *now {
        return Err("That time has passed. Pick a time later than now.".into());
    }
    if when > now.clone() + Duration::days(366) {
        return Err("Pick a time within a year.".into());
    }
    Ok(when)
}

/// Where the address being typed starts: after the last comma or semicolon
/// that is not inside quotes or a comment.
fn term_start(text: &str) -> usize {
    separators(text).last().map_or(0, |i| i + 1)
}

/// The address being typed at the end of a To/Cc field.
pub fn typed_term(text: &str) -> &str {
    text[term_start(text)..].trim()
}

/// The field with the address being typed replaced by `a`, ready for the next one.
pub fn complete(text: &str, a: &Address) -> String {
    let head = text[..term_start(text)].trim_end();
    let sep = if head.is_empty() { "" } else { " " };
    format!("{head}{sep}{}, ", fmt(a))
}

/// Suggestions worth showing for a field: only once two letters are typed,
/// and not addresses that are already in it.
pub fn worth_suggesting(text: &str, found: Vec<Address>) -> Vec<Address> {
    let term = typed_term(text);
    if term.chars().count() < 2 || is_address(term) {
        return Vec::new();
    }
    let head = &text[..term_start(text)];
    let present: Vec<String> = split_recipients(head).iter().map(|e| email_of(e)).collect();
    found
        .into_iter()
        .filter(|a| !present.contains(&a.email.to_lowercase()) && a.email.to_lowercase() != term.to_lowercase())
        .collect()
}

#[cfg(test)]
mod recipient_tests;

#[cfg(test)]
mod tests {
    use rustle_domain::{FolderId, MessageId};

    use super::*;

    fn original() -> MessageSummary {
        MessageSummary {
            id: MessageId(7),
            folder_id: FolderId(1),
            uid: 1,
            subject: "Plans for Saturday".into(),
            from: Some(Address { name: Some("Anna".into()), email: "anna@example.be".into() }),
            to: vec![
                Address { name: None, email: "me@telenet.be".into() },
                Address { name: Some("Bart".into()), email: "bart@example.com".into() },
            ],
            date: 1_797_000_000,
            flags: Default::default(),
            size: 1,
            message_id_header: Some("<p1@example.be>".into()),
            has_attachments: false,
            thread: 0,
        }
    }

    #[test]
    fn subjects_dont_stack() {
        assert_eq!(prefixed("Re:", "Plans"), "Re: Plans");
        assert_eq!(prefixed("Re:", "RE: Plans"), "RE: Plans");
        assert_eq!(prefixed("Re:", "Antw: Plans"), "Antw: Plans");
        assert_eq!(prefixed("Fwd:", "Re: Plans"), "Fwd: Re: Plans");
        assert_eq!(prefixed("Fwd:", "Fwd: Plans"), "Fwd: Plans");
        assert_eq!(prefixed("Re:", ""), "Re:");
    }

    #[test]
    fn reply_goes_to_sender_and_quotes() {
        let s = seed(
            ComposeKind::Reply,
            Some(&original()),
            "See you there.\n\nAnna",
            &ThreadInfo::default(),
            vec![],
            &["me@telenet.be"],
        );
        assert_eq!(s.to, "Anna <anna@example.be>");
        assert_eq!(s.cc, "");
        assert_eq!(s.subject, "Re: Plans for Saturday");
        assert!(s.body.contains("Anna <anna@example.be> wrote:\n> See you there.\n>\n> Anna"), "{}", s.body);
        assert!(s.body.starts_with("\n\n"), "room to type above the quote");
        assert_eq!(s.in_reply_to.as_deref(), Some("<p1@example.be>"));
        assert_eq!(s.replying_to, Some(MessageId(7)));
    }

    #[test]
    fn reply_respects_reply_to() {
        let t = ThreadInfo { reply_to: vec!["List <list@x.be>".into()], ..Default::default() };
        let s = seed(ComposeKind::Reply, Some(&original()), "", &t, vec![], &["me@telenet.be"]);
        assert_eq!(s.to, "List <list@x.be>");
    }

    #[test]
    fn reply_to_my_team_alias_does_not_redirect_to_a_colleague() {
        let me = ["me@telenet.be", "team@example.org"];
        let thread = ThreadInfo {
            reply_to: vec!["Team <TEAM@example.org>".into()],
            cc: vec!["team@example.org".into(), "carla@example.org".into()],
            ..Default::default()
        };
        let reply = seed(ComposeKind::Reply, Some(&original()), "", &thread, vec![], &me);
        assert_eq!(reply.to, "Team <TEAM@example.org>");
        assert!(reply.cc.is_empty());
        let all = seed(ComposeKind::ReplyAll, Some(&original()), "", &thread, vec![], &me);
        assert_eq!(all.to, "Bart <bart@example.com>");
        assert_eq!(all.cc, "carla@example.org");
    }

    #[test]
    fn reply_all_skips_me_and_duplicates() {
        let t = ThreadInfo {
            message_id: Some("<p1@example.be>".into()),
            references: vec!["<p0@example.be>".into()],
            cc: vec!["ME@telenet.be".into(), "carla@example.org".into(), "bart@example.com".into()],
            ..Default::default()
        };
        let s = seed(ComposeKind::ReplyAll, Some(&original()), "", &t, vec![], &["me@telenet.be"]);
        assert_eq!(s.to, "Anna <anna@example.be>, Bart <bart@example.com>");
        assert_eq!(s.cc, "carla@example.org");
        assert_eq!(s.references, vec!["<p0@example.be>"]);
    }

    #[test]
    fn forward_keeps_attachments_and_original() {
        let s = seed(
            ComposeKind::Forward,
            Some(&original()),
            "Hello",
            &ThreadInfo::default(),
            vec!["a.pdf".into()],
            &["me@telenet.be"],
        );
        assert_eq!(s.to, "");
        assert_eq!(s.subject, "Fwd: Plans for Saturday");
        assert!(
            s.body.contains("Forwarded message")
                && s.body.contains("From: Anna <anna@example.be>")
                && s.body.contains("Hello")
        );
        assert_eq!(s.attachments_from, Some(MessageId(7)));
        let none =
            seed(ComposeKind::Forward, Some(&original()), "", &ThreadInfo::default(), vec![], &["me@telenet.be"]);
        assert_eq!(none.attachments_from, None);
    }

    #[test]
    fn recipients_are_split_and_checked() {
        assert_eq!(
            split_recipients("\"Peeters, Sarah\" <s@x.be>; b@y.be,  , c@z.be"),
            vec!["\"Peeters, Sarah\" <s@x.be>", "b@y.be", "c@z.be"]
        );
        let seed = Seed::default();
        let typed = |to: &str, cc: &str, bcc: &str| Typed {
            to: to.into(),
            cc: cc.into(),
            bcc: bcc.into(),
            subject: " Hi ".into(),
            body: "body".into(),
            marks: Spans::default(),
        };
        assert!(to_draft(&seed, &typed("", "", "")).unwrap_err().contains("recipient"));
        assert!(to_draft(&seed, &typed("anna", "", "")).unwrap_err().contains("anna"));
        assert!(to_draft(&seed, &typed("a@x.be", "", "boss")).unwrap_err().contains("boss"), "Bcc is checked too");
        let d = to_draft(&seed, &typed("a@x.be, B <b@y.be>", "c@z.be", "d@z.be; e@z.be")).unwrap();
        assert_eq!(d.to, vec!["a@x.be", "B <b@y.be>"]);
        assert_eq!(d.cc, vec!["c@z.be"]);
        assert_eq!(d.bcc, vec!["d@z.be", "e@z.be"]);

        // The copy for the server's Drafts folder needs nothing finished: what is not
        // an address yet stays out of it.
        let half = to_server_draft(&seed, &typed("anna, a@x.be", "", "boss"));
        assert_eq!((half.to, half.bcc, half.subject), (vec!["a@x.be".to_string()], vec![], "Hi".to_string()));
        assert!(to_server_draft(&seed, &typed("", "", "")).to.is_empty());
        // Review finding: a half-typed address made the whole copy fail.
        assert!(rustle_protocol::smtp::parse_recipient("anna@example.").is_err());
        let half = to_server_draft(&seed, &typed("anna@example., a@x.be", "", ""));
        assert_eq!(half.to, vec!["a@x.be".to_string()]);
        assert_eq!(d.subject, "Hi");
        assert!(to_draft(&seed, &typed("", "", "d@z.be")).is_ok(), "only Bcc is enough");
    }

    #[test]
    fn signature_goes_above_the_quoted_mail() {
        assert_eq!(with_signature("", "  "), "", "no signature, nothing added");
        assert_eq!(with_signature("", "Kind regards,\nJan\n"), "\n\n-- \nKind regards,\nJan");
        let quote = "\n\nOn 2026-12-01 10:00, Anna wrote:\n> Hi\n";
        assert_eq!(with_signature(quote, "Jan"), format!("\n\n-- \nJan{quote}"));
    }

    #[test]
    fn another_sender_swaps_the_signature_and_keeps_what_was_typed() {
        let quote = "\n\nOn 2026-12-01 10:00, Anna wrote:\n> Hi\n";
        let start = with_signature(quote, "Jan (work)");
        let body = format!("Thanks!{start}");
        assert_eq!(
            swap_signature(&body, quote, "Jan (work)", "Jan (home)"),
            format!("Thanks!\n\n-- \nJan (home){quote}")
        );
        assert_eq!(swap_signature(&body, quote, "Jan (work)", ""), format!("Thanks!{quote}"), "new account has none");
        // From an account without a signature to one with: above the quote, or at the end.
        let plain = format!("Thanks!{quote}");
        assert_eq!(swap_signature(&plain, quote, "", "Jan"), format!("Thanks!\n\n-- \nJan{quote}"));
        assert_eq!(swap_signature("Hello", "", "", "Jan"), "Hello\n\n-- \nJan");
        // The user rewrote the old signature: leave the text alone.
        let edited = "Thanks!\n\n-- \nJ.";
        assert_eq!(swap_signature(edited, "", "Jan (work)", "Jan (home)"), edited);
        assert_eq!(swap_signature(&body, quote, "Jan (work)", "Jan (work)"), body);
    }

    fn addr(name: Option<&str>, email: &str) -> Address {
        Address { name: name.map(str::to_string), email: email.into() }
    }

    /// Test report: replying to "Shop Ireland, Limited <...>" would split into two recipients,
    /// and a name equal to the address made sending fail.
    #[test]
    fn names_with_commas_stay_one_recipient() {
        let mut m = original();
        m.from = Some(addr(Some("Shop Ireland, Limited"), "invoice@shop.example"));
        let s = seed(ComposeKind::Reply, Some(&m), "", &ThreadInfo::default(), vec![], &["me@telenet.be"]);
        assert_eq!(s.to, "\"Shop Ireland, Limited\" <invoice@shop.example>");
        assert_eq!(split_recipients(&s.to).len(), 1);
        let d = to_draft(&s, &Typed { to: s.to.clone(), body: "ok".into(), ..Default::default() }).unwrap();
        assert_eq!(d.to.len(), 1);
        assert_eq!(fmt(&addr(Some("me@x.be"), "me@x.be")), "me@x.be");
        assert_eq!(fmt(&addr(Some("\"Anna\""), "a@x.be")), "Anna <a@x.be>");
    }

    /// Test report: reply all on a mail sent to myself left To empty.
    #[test]
    fn reply_all_to_a_note_to_myself_goes_to_me() {
        let mut m = original();
        m.from = Some(addr(Some("me@telenet.be"), "me@telenet.be"));
        m.to = vec![addr(None, "me@telenet.be")];
        for kind in [ComposeKind::Reply, ComposeKind::ReplyAll] {
            let s = seed(kind, Some(&m), "", &ThreadInfo::default(), vec![], &["me@telenet.be"]);
            assert_eq!(s.to, "me@telenet.be", "{kind:?}");
        }
    }

    #[test]
    fn replying_to_my_own_sent_mail_goes_to_the_people_i_wrote_to() {
        let mut m = original();
        m.from = Some(addr(Some("Jeroen"), "me@telenet.be"));
        m.to = vec![addr(Some("Anna"), "anna@example.be")];
        let s = seed(ComposeKind::Reply, Some(&m), "", &ThreadInfo::default(), vec![], &["ME@telenet.be"]);
        assert_eq!(s.to, "Anna <anna@example.be>");

        let thread = ThreadInfo { reply_to: vec!["list@example.org".into()], ..Default::default() };
        let s = seed(ComposeKind::Reply, Some(&m), "", &thread, vec![], &["me@telenet.be"]);
        assert_eq!(s.to, "list@example.org");
    }

    #[test]
    fn completing_the_address_being_typed() {
        let ann = Address { name: Some("Ann Janssens".into()), email: "ann@example.net".into() };
        assert_eq!(typed_term("bart@example.net, an"), "an");
        assert_eq!(typed_term("\"Peeters, Bart\" <b@x.be>; ann"), "ann");
        assert_eq!(complete("an", &ann), "Ann Janssens <ann@example.net>, ");
        assert_eq!(complete("bart@example.net,an", &ann), "bart@example.net, Ann Janssens <ann@example.net>, ");
        let done = complete("an", &ann);
        assert_eq!(split_recipients(&done), vec!["Ann Janssens <ann@example.net>"]);
        assert_eq!(typed_term(&done), "");
    }

    #[test]
    fn suggestions_need_two_letters_and_skip_who_is_there() {
        let ann = Address { name: Some("Ann".into()), email: "ann@example.net".into() };
        let anna = Address { name: None, email: "anna@example.org".into() };
        assert!(worth_suggesting("a", vec![ann.clone()]).is_empty());
        assert_eq!(worth_suggesting("an", vec![ann.clone(), anna.clone()]).len(), 2);
        assert_eq!(worth_suggesting("Ann <ann@example.net>, an", vec![ann.clone(), anna.clone()]), vec![anna]);
        let joann = addr(None, "joann@example.net");
        assert!(worth_suggesting("ann@example.net", vec![ann, joann.clone()]).is_empty());
        assert!(worth_suggesting("Ann <ann@example.net>", vec![joann]).is_empty());
    }

    #[test]
    fn valid_display_names_keep_both_recipients_when_sending_or_saving() {
        let same = "sam@gmail.com <sam@gmail.com>";
        let quoted = r#""Shop \"West, HQ\" @ Work" <shop@example.org>"#;
        let typed = Typed { to: format!("{same}, {quoted}"), ..Default::default() };
        let seed = Seed::default();
        assert_eq!(to_draft(&seed, &typed).unwrap().to, [same, quoted]);
        assert_eq!(to_server_draft(&seed, &typed).to, [same, quoted]);
        assert_eq!(typed_term(&format!("{quoted}, jo")), "jo");
        assert!(!is_address("other@example.org <sam@gmail.com>"));
        assert!(!is_address(r#""Shop \"West\"" <a@example.org> "Bill" <b@example.org>"#));
    }

    #[test]
    fn address_comments_keep_both_recipients_in_sent_and_server_drafts() {
        let seed = Seed::default();
        for team in ["Team (Support @ HQ) <help@example.org>", "Team (Support, HQ) <help@example.org>"] {
            let other = "other@example.org";
            let typed = Typed { to: format!("{team}, {other}"), ..Default::default() };
            assert_eq!(to_server_draft(&seed, &typed).to, [team, other]);
            assert_eq!(to_draft(&seed, &typed).unwrap().to, [team, other]);
            assert!(!is_address(&format!("{other} {team}")));
        }
    }

    #[test]
    fn address_comments_can_nest_but_cannot_hide_a_second_recipient() {
        let team = r"Team (Support (HQ, sales) \) @ work) <help@example.org>";
        assert!(is_address(team));
        assert_eq!(split_recipients(&format!("{team}; a@example.org")), [team, "a@example.org"]);
        assert!(!is_address("Team (Support @ HQ <help@example.org>"));
        assert!(!is_address("Team (Support) a@example.org <help@example.org>"));
    }

    #[test]
    fn joined_addresses_cannot_hide_a_recipient() {
        assert!(!is_address("Anne <a@example.org> Bill <b@example.org>"));
        assert!(!is_address("\"Anne\" <a@example.org> \"Bill\" <b@example.org>"));
        assert!(!is_address("a@example.org Bill <b@example.org>"));
        assert!(!is_address("Anne <a@example.org> b@example.org"));
        assert!(is_address("\"Jones, Anne\" <a@example.org>"));
        assert!(is_address(r#"Team "Support @ HQ" West <help@example.org>"#));
        assert!(!is_address(r#"Team "Support @ HQ" <a@example.org> Bill <b@example.org>"#));
        assert!(!is_address(r#"a@example.org Team "Support @ HQ" <b@example.org>"#));
        assert!(!is_address(r#"Team "Support @ HQ <a@example.org>"#));
    }

    #[test]
    fn a_mentioned_attachment_is_noticed_in_own_text_only() {
        assert!(mentions_attachment("", "Hi,\n\nSee the attached file.", ""));
        assert!(mentions_attachment("Factuur in bijlage", "", ""));
        assert!(mentions_attachment("", "Voici la PIÈCE JOINTE.", ""));
        assert!(!mentions_attachment("Lunch?", "Shall we eat at noon?", ""));
        // The quoted mail, quote lines and the signature are not the user's words.
        let tail = "\n\nOn Monday Ann wrote:\n> see attachment";
        assert!(!mentions_attachment("Re: plan", &format!("Thanks!{tail}"), tail));
        assert!(!mentions_attachment("", "Fine.\n> the attached plan", ""));
        assert!(!mentions_attachment("", "Fine.\n\n-- \nAttached Ltd.", ""));
        assert!(mentions_attachment("", &format!("New version attached.{tail}"), tail));
        // A forward or signature that was changed still doesn't count.
        let fwd = format!("FYI\n\n{FORWARD_LINE}\nSubject: plan\n\nThe plan is attached.");
        assert!(!mentions_attachment("Fwd: plan", &fwd, "something else"));
        assert!(!mentions_attachment("", "-- \nAttached Ltd.", ""));
    }

    #[test]
    fn postscripts_after_a_typed_signature_exclude_the_quoted_mail() {
        let tail = "\n\nOn Monday Ann wrote:\n> see attachment";
        let signed = "Thanks!\n\n-- \nAttached Ltd.\n\n";
        assert!(mentions_attachment("", &format!("{signed}P.S. In bijlage.{tail}"), tail));
        assert!(!mentions_attachment("", &format!("{signed}P.S. See you soon.{tail}"), tail));
    }

    #[test]
    fn yearless_leap_day_can_fall_in_the_next_year() {
        use chrono::{TimeZone, Utc};
        let now = Utc.with_ymd_and_hms(2027, 3, 1, 12, 0, 0).unwrap();
        let leap_day = Utc.with_ymd_and_hms(2028, 2, 29, 8, 0, 0).unwrap();
        assert_eq!(parse_send_time("29/02/2028 08:00", &now), Ok(leap_day));
        assert_eq!(parse_send_time("29/02 08:00", &now), Ok(leap_day));
        assert_eq!(parse_send_time("29-02 08:00", &now), Ok(leap_day));
        assert!(parse_send_time("29/02/2027 08:00", &now).is_err());
    }

    #[test]
    fn send_later_choices_and_typed_times() {
        use chrono::{TimeZone, Utc};
        // Wednesday 16 December 2026, 17:20.
        let now = Utc.with_ymd_and_hms(2026, 12, 16, 17, 20, 0).unwrap();
        let at = |y, mo, d, h, mi| Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap();
        let choices = later_choices(&now);
        assert_eq!(
            choices,
            vec![
                ("In 1 hour", at(2026, 12, 16, 18, 20)),
                ("Tomorrow 08:00", at(2026, 12, 17, 8, 0)),
                ("Monday 08:00", at(2026, 12, 21, 8, 0)),
            ]
        );
        assert_eq!(parse_send_time("2026-12-24 08:30", &now), Ok(at(2026, 12, 24, 8, 30)));
        assert_eq!(parse_send_time(" 24-12-2026 8:30 ", &now), Ok(at(2026, 12, 24, 8, 30)));
        assert_eq!(parse_send_time("24/12 08.30", &now), Ok(at(2026, 12, 24, 8, 30)));
        assert_eq!(parse_send_time("1/1 09:00", &now), Ok(at(2027, 1, 1, 9, 0)), "next year");
        assert_eq!(parse_send_time("18:00", &now), Ok(at(2026, 12, 16, 18, 0)), "later today");
        assert_eq!(parse_send_time("08:00", &now), Ok(at(2026, 12, 17, 8, 0)), "passed today: tomorrow");
        assert!(parse_send_time("2026-12-01 08:00", &now).unwrap_err().contains("passed"));
        assert!(parse_send_time("2028-12-01 08:00", &now).unwrap_err().contains("year"));
        assert!(parse_send_time("soon", &now).unwrap_err().contains("not a time"));
        assert!(parse_send_time("31/02 08:00", &now).is_err());
        // On a Monday, "Monday" is next week's.
        let monday = Utc.with_ymd_and_hms(2026, 12, 21, 9, 0, 0).unwrap();
        assert_eq!(later_choices(&monday)[2].1, at(2026, 12, 28, 8, 0));
        // 02:30 on the day the clocks move forward does not exist in Brussels.
        let brussels = chrono_tz::Europe::Brussels.with_ymd_and_hms(2027, 3, 1, 12, 0, 0).unwrap();
        assert!(parse_send_time("2027-03-28 02:30", &brussels).unwrap_err().contains("clocks move forward"));
        assert!(parse_send_time("2027-03-28 03:30", &brussels).is_ok());
    }

    #[test]
    fn send_as_addresses_are_read_one_per_line() {
        let got = parse_aliases(
            "Shop <Info@Example.be>\n\n sales@example.be, me@telenet.be\ninfo@example.be",
            "ME@telenet.be",
        );
        assert_eq!(
            got.unwrap(),
            vec![
                Address { name: Some("Shop".into()), email: "info@example.be".into() },
                Address { name: None, email: "sales@example.be".into() },
            ],
            "own address and doubles left out"
        );
        assert_eq!(parse_aliases("", "me@x.be").unwrap(), vec![]);
        assert!(parse_aliases("not an address", "me@x.be").unwrap_err().contains("not an email address"));
        assert!(parse_aliases("a@localhost", "me@x.be").is_err());
    }

    #[test]
    fn only_the_part_that_differs_is_replaced() {
        let old = "Hi\n\n-- \nJeroen\n\n> quote";
        let new = "Hi\n\n-- \nWork name\n\n> quote";
        let (range, put) = changed_part(old, new);
        assert_eq!((&old[range.clone()], put), ("Jeroen", "Work name"));
        // Nothing in common, one empty, and letters of more than one byte.
        assert_eq!(changed_part("abc", "xyz"), (0..3, "xyz"));
        assert_eq!(changed_part("", "new"), (0..0, "new"));
        assert_eq!(changed_part("aa", "aaa"), (2..2, "a"));
        let (range, put) = changed_part("één", "eén");
        assert_eq!((&"één"[range], put), ("é", "e"));
    }

    #[test]
    fn fmt_sanitizes_control_chars_and_escapes_backslashes() {
        let a = Address { name: Some("Alice\r\nBoss\\".into()), email: "alice@example.com".into() };
        let formatted = fmt(&a);
        assert!(!formatted.contains('\r') && !formatted.contains('\n'), "{formatted}");
        assert_eq!(formatted, "\"Alice Boss\\\\\" <alice@example.com>");
        assert_eq!(split_recipients(&format!("{formatted}, bob@example.com")).len(), 2);
    }
}
