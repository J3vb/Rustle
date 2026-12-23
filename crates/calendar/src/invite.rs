//! Meeting invitations that arrive by mail (iTIP / iMIP): read what is asked,
//! and write the answer that goes back to the organizer.

use chrono::{DateTime, Utc};

use crate::ics::{EventTime, PartStat, Person, VEvent, method, parse_events};
use crate::recur::resolve_local_in_zone;
use crate::write::{escape, fold};
use crate::zones::known_zone;

/// What the sender wants done with the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// "Please come": an invitation, or a change to one.
    Request,
    /// The meeting is off.
    Cancel,
    /// A guest's answer to an invitation you sent.
    Reply,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub method: Method,
    pub event: VEvent,
}

/// The invitation in a calendar text from a mail. `None` when it is only an
/// event file (no method), or a method Rustle has no use for.
pub fn read_invite(text: &str) -> Option<Invite> {
    let method = match method(text)?.as_str() {
        "REQUEST" => Method::Request,
        "CANCEL" => Method::Cancel,
        "REPLY" => Method::Reply,
        _ => return None,
    };
    let events = parse_events(text, matches!(method, Method::Cancel | Method::Reply));
    // A repeating meeting: the series itself, not one changed day of it.
    let event = events.iter().find(|e| e.recurrence_id.is_none()).or(events.first())?.clone();
    Some(Invite { method, event })
}

/// The user's answer to an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Accept,
    Maybe,
    Decline,
}

impl Answer {
    pub fn status(&self) -> PartStat {
        match self {
            Answer::Accept => PartStat::Accepted,
            Answer::Maybe => PartStat::Tentative,
            Answer::Decline => PartStat::Declined,
        }
    }

    /// As stored: `accepted`, `tentative`, `declined`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Answer::Accept => "accepted",
            Answer::Maybe => "tentative",
            Answer::Decline => "declined",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "accepted" => Some(Answer::Accept),
            "tentative" => Some(Answer::Maybe),
            "declined" => Some(Answer::Decline),
            _ => None,
        }
    }
}

/// A time as one iCalendar line. Known zones are written as UTC so the answer needs
/// no time zone table of its own; unknown zones keep their sanitized TZID.
fn time_line(name: &str, t: &EventTime) -> String {
    match t {
        EventTime::Date(d) => format!("{name};VALUE=DATE:{}", d.format("%Y%m%d")),
        EventTime::Utc(u) => format!("{name}:{}", u.format("%Y%m%dT%H%M%SZ")),
        EventTime::Floating(l) => format!("{name}:{}", l.format("%Y%m%dT%H%M%S")),
        EventTime::Zoned { local, tzid } => {
            if let Some(z) = known_zone(tzid) {
                let real = resolve_local_in_zone(*local, z);
                return format!("{name}:{}", real.with_timezone(&Utc).format("%Y%m%dT%H%M%SZ"));
            }
            let safe_tz: String = tzid.chars().filter(|c| !c.is_control() && !matches!(c, '"' | ';' | ':')).collect();
            let safe_tz = safe_tz.trim();
            if safe_tz.is_empty() {
                format!("{name}:{}", local.format("%Y%m%dT%H%M%S"))
            } else {
                format!("{name};TZID={safe_tz}:{}", local.format("%Y%m%dT%H%M%S"))
            }
        }
    }
}

fn person_line(name: &str, extra: &str, p: &Person) -> String {
    let cn: String = p.name.chars().filter(|c| !c.is_control() && *c != '"').collect();
    let cn = if cn.trim().is_empty() { String::new() } else { format!(";CN=\"{}\"", cn.trim()) };
    let email: String = p.email.chars().filter(|c| !c.is_control()).collect();
    format!("{name}{extra}{cn}:mailto:{}", email.trim())
}

/// What an answer is stored under: the meeting's UID, the day for one day of a
/// series, and the organizer. NUL is not valid in an iCalendar UID, so the
/// parts cannot run into each other.
///
/// The organizer is in the key because anyone can send an invitation with a
/// UID they know. With a huge SEQUENCE on it, the answer to that one made
/// Rustle refuse later answers to the real organizer as out of date.
pub fn answer_key(event: &VEvent) -> String {
    let key = old_answer_key(event);
    let organizer: String = event
        .organizer
        .iter()
        .flat_map(|o| o.email.trim().chars())
        .filter(|c| !c.is_control())
        .flat_map(char::to_lowercase)
        .collect();
    if organizer.is_empty() { key } else { format!("{key}\0ORGANIZER:{organizer}") }
}

/// The key of Rustle 0.3.2 and older, without the organizer. Only for showing
/// an answer that was given back then.
pub fn old_answer_key(event: &VEvent) -> String {
    match &event.recurrence_id {
        None => event.uid.clone(),
        Some(id) => format!("{}\0{}", event.uid, time_line("RECURRENCE-ID", id)),
    }
}

/// The calendar text of the answer (METHOD:REPLY) for the organizer.
pub fn reply_ics(event: &VEvent, me: &Person, answer: Answer, now: DateTime<Utc>) -> String {
    let uid: String = event.uid.chars().filter(|c| !c.is_control()).collect();
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "PRODID:-//Rustle//Rustle//EN".into(),
        "VERSION:2.0".into(),
        "METHOD:REPLY".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", now.format("%Y%m%dT%H%M%SZ")),
        format!("SEQUENCE:{}", event.sequence),
    ];
    if let Some(rid) = &event.recurrence_id {
        lines.push(time_line("RECURRENCE-ID", rid));
    }
    if let Some(start) = &event.start {
        lines.push(time_line("DTSTART", start));
    }
    if let Some(end) = &event.end {
        lines.push(time_line("DTEND", end));
    }
    lines.push(format!("SUMMARY:{}", escape(&event.summary)));
    if let Some(organizer) = &event.organizer {
        lines.push(person_line("ORGANIZER", "", organizer));
    }
    lines.push(person_line("ATTENDEE", &format!(";PARTSTAT={}", answer.status().as_ics()), me));
    lines.push("END:VEVENT".into());
    lines.push("END:VCALENDAR".into());
    lines.iter().map(|l| fold(l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn cancellations_and_answers_can_identify_a_meeting_by_uid_alone() {
        let mail = |m: &str| format!("BEGIN:VCALENDAR\nMETHOD:{m}\nBEGIN:VEVENT\nUID:a\nEND:VEVENT\nEND:VCALENDAR");
        for method in ["CANCEL", "REPLY"] {
            assert_eq!(read_invite(&mail(method)).unwrap().event.uid, "a");
        }
        assert!(read_invite(&mail("REQUEST")).is_none());
    }

    const INVITE: &str = "BEGIN:VCALENDAR\r\nPRODID:-//Example//EN\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n\
UID:meet-1@example.org\r\nSEQUENCE:1\r\nSUMMARY:Budget\\, round 2\r\nLOCATION:Room 4\r\n\
DTSTART;TZID=Europe/Brussels:20261214T100000\r\nDTEND;TZID=Europe/Brussels:20261214T110000\r\n\
ORGANIZER;CN=Ann Peeters:mailto:ann@example.org\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Jo:mailto:jo@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn an_instance_has_a_different_answer_key_than_the_series() {
        let series = read_invite(INVITE).unwrap().event;
        let mut day = series.clone();
        day.recurrence_id = day.start.clone();
        assert_eq!(old_answer_key(&series), series.uid);
        assert_ne!(answer_key(&day), answer_key(&series));
        assert!(old_answer_key(&day).ends_with("RECURRENCE-ID:20261214T090000Z"));
        assert!(answer_key(&day).starts_with(&old_answer_key(&day)));
    }

    /// Review of 22 December 2026, C11: the same UID from another organizer is another answer.
    #[test]
    fn the_organizer_is_part_of_the_answer_key() {
        let real = read_invite(INVITE).unwrap().event;
        assert_eq!(answer_key(&real), format!("{}\0ORGANIZER:ann@example.org", real.uid));
        let forged = read_invite(&INVITE.replace("ann@example.org", "Eve@Example.NET")).unwrap().event;
        assert_eq!(forged.uid, real.uid);
        assert_eq!(answer_key(&forged), format!("{}\0ORGANIZER:eve@example.net", real.uid));
        let mut nobody = real.clone();
        nobody.organizer = None;
        assert_eq!(answer_key(&nobody), real.uid);
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 8, 0, 0).unwrap()
    }

    /// Review: "Meeting invites: the .ics in a mail is only an attachment."
    #[test]
    fn an_invitation_is_read_and_the_answer_goes_back_to_the_organizer() {
        let invite = read_invite(INVITE).unwrap();
        assert_eq!(invite.method, Method::Request);
        assert_eq!(invite.event.summary, "Budget, round 2");
        assert_eq!(invite.event.organizer.as_ref().unwrap().email, "ann@example.org");

        let me = Person { email: "jo@example.org".into(), name: "Jo \"the boss\" Janssens".into() };
        let reply = reply_ics(&invite.event, &me, Answer::Accept, now());
        assert_eq!(
            reply,
            "BEGIN:VCALENDAR\r\nPRODID:-//Rustle//Rustle//EN\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\n\
UID:meet-1@example.org\r\nDTSTAMP:20261213T080000Z\r\nSEQUENCE:1\r\n\
DTSTART:20261214T090000Z\r\nDTEND:20261214T100000Z\r\nSUMMARY:Budget\\, round 2\r\n\
ORGANIZER;CN=\"Ann Peeters\":mailto:ann@example.org\r\n\
ATTENDEE;PARTSTAT=ACCEPTED;CN=\"Jo the boss Janssens\":mailto:jo@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        // The organizer's program reads it back as: this guest accepted.
        let back = read_invite(&reply).unwrap();
        assert_eq!(back.method, Method::Reply);
        assert_eq!(back.event.uid, invite.event.uid);
        assert_eq!(back.event.attendees.len(), 1);
        assert_eq!(
            (back.event.attendees[0].who.email.as_str(), back.event.attendees[0].status),
            ("jo@example.org", PartStat::Accepted)
        );
        assert_eq!(back.event.start, Some(EventTime::Utc(Utc.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).unwrap())));

        let no = reply_ics(
            &invite.event,
            &Person { email: "jo@example.org".into(), name: String::new() },
            Answer::Decline,
            now(),
        );
        assert!(no.contains("ATTENDEE;PARTSTAT=DECLINED:mailto:jo@example.org\r\n"), "{no}");
        assert!(reply_ics(&invite.event, &me, Answer::Maybe, now()).contains("PARTSTAT=TENTATIVE"));
    }

    #[test]
    fn all_day_meetings_one_day_of_a_series_and_long_lines() {
        let text = "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:series\nRECURRENCE-ID;VALUE=DATE:20261221\n\
DTSTART;VALUE=DATE:20261222\nDTEND;VALUE=DATE:20261223\n\
SUMMARY:A very long title that goes on and on and on, far past the seventy-five bytes one line may have\n\
ORGANIZER:mailto:ann@example.org\nEND:VEVENT\nEND:VCALENDAR";
        let invite = read_invite(text).unwrap();
        let reply = reply_ics(
            &invite.event,
            &Person { email: "jo@example.org".into(), name: String::new() },
            Answer::Accept,
            now(),
        );
        assert!(
            reply.contains(
                "RECURRENCE-ID;VALUE=DATE:20261221\r\nDTSTART;VALUE=DATE:20261222\r\nDTEND;VALUE=DATE:20261223\r\n"
            ),
            "{reply}"
        );
        assert!(reply.lines().all(|l| l.len() <= 75), "{reply}");
        assert_eq!(read_invite(&reply).unwrap().event.summary, invite.event.summary, "folded lines read back whole");
    }

    #[test]
    fn a_series_with_a_changed_day_gives_the_series_and_plain_event_files_are_no_invitation() {
        let text = "BEGIN:VCALENDAR\nMETHOD:REQUEST\n\
BEGIN:VEVENT\nUID:s\nRECURRENCE-ID:20261221T090000Z\nDTSTART:20261221T100000Z\nSUMMARY:Moved day\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:s\nDTSTART:20261214T090000Z\nRRULE:FREQ=WEEKLY\nSUMMARY:Weekly\nEND:VEVENT\nEND:VCALENDAR";
        assert_eq!(read_invite(text).unwrap().event.summary, "Weekly");
        assert!(
            read_invite("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:x\nDTSTART:20261214T090000Z\nEND:VEVENT\nEND:VCALENDAR")
                .is_none()
        );
        assert!(read_invite("BEGIN:VCALENDAR\nMETHOD:PUBLISH\nBEGIN:VEVENT\nUID:x\nDTSTART:20261214T090000Z\nEND:VEVENT\nEND:VCALENDAR").is_none());
        assert!(read_invite("BEGIN:VCALENDAR\nMETHOD:REQUEST\nEND:VCALENDAR").is_none(), "no event inside");
        let cancel = "BEGIN:VCALENDAR\nMETHOD:CANCEL\nBEGIN:VEVENT\nUID:x\nDTSTART:20261214T090000Z\nSTATUS:CANCELLED\nEND:VEVENT\nEND:VCALENDAR";
        assert_eq!(read_invite(cancel).unwrap().method, Method::Cancel);
    }

    #[test]
    fn a_lord_howe_reply_uses_the_offset_before_the_half_hour_jump() {
        let text = INVITE.replace("Europe/Brussels:20261214T100000", "Australia/Lord_Howe:20261004T020000");
        let event = read_invite(&text).unwrap().event;
        let reply = reply_ics(&event, &event.attendees[0].who, Answer::Accept, now());
        assert!(reply.contains("DTSTART:20261003T153000Z\r\n"), "{reply}");
    }

    #[test]
    fn dst_gap_and_unknown_tzid_are_preserved_in_reply() {
        let gap = "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:gap\n\
DTSTART;TZID=Europe/Brussels:20260329T023000\nDTEND;TZID=Custom/Zone\x07:20260329T033000\n\
SUMMARY:Gap\nORGANIZER:mailto:ann@example.org\nEND:VEVENT\nEND:VCALENDAR";
        let inv = read_invite(gap).unwrap();
        let reply = reply_ics(
            &inv.event,
            &Person { email: "jo@example.org".into(), name: String::new() },
            Answer::Accept,
            now(),
        );
        // 02:30 in Europe/Brussels on 2026-03-29 falls in the spring-forward gap -> shifted to 03:30 CEST (01:30Z).
        assert!(reply.contains("DTSTART:20260329T013000Z\r\n"), "{reply}");
        assert!(reply.contains("DTEND;TZID=Custom/Zone:20260329T033000\r\n"), "{reply}");
    }
}
