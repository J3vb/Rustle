//! Put the user's answer to an invitation into a calendar file: the event in
//! their own calendar, or the invitation itself when the server did not add it.

use crate::ics::unfold;
use crate::invite::Answer;
use crate::write::fold;

/// `ATTENDEE;...:mailto:me@example.org` with the answer as PARTSTAT, when it is one
/// of `emails`. `RSVP` goes: the question is answered.
fn answered_line(line: &str, emails: &[String], answer: Answer) -> Option<String> {
    let (head, value, who) = crate::ics::attendee_line(line)?;
    if !emails.iter().any(|e| e.trim().eq_ignore_ascii_case(&who.email)) {
        return None;
    }
    let mut out = String::from("ATTENDEE");
    for p in crate::ics::split_outside_quotes(head, ';').into_iter().skip(1) {
        let key = p.split('=').next().unwrap_or("").trim();
        if !key.eq_ignore_ascii_case("PARTSTAT") && !key.eq_ignore_ascii_case("RSVP") {
            out.push(';');
            out.push_str(p);
        }
    }
    out.push_str(";PARTSTAT=");
    out.push_str(answer.status().as_ics());
    out.push(':');
    out.push_str(value);
    Some(out)
}

/// The event file with the user's answer on their own guest line(s). `None` when
/// none of `emails` is a guest: then there is nothing to answer in this file.
pub fn with_my_answer(ics: &str, emails: &[String], answer: Answer) -> Option<String> {
    let mut found = false;
    let mut out = String::new();
    let mut stack: Vec<String> = Vec::new();
    for line in unfold(ics) {
        if let Some((name, value)) = crate::ics::name_and_value(&line) {
            let upper = value.trim().to_ascii_uppercase();
            if name == "BEGIN" {
                stack.push(upper);
                out.push_str(&fold(&line));
                continue;
            }
            if name == "END" {
                stack.pop();
                out.push_str(&fold(&line));
                continue;
            }
        }
        let at_event_top = stack.len() == 2 && stack[0] == "VCALENDAR" && stack[1] == "VEVENT";
        if at_event_top && let Some(changed) = answered_line(&line, emails, answer) {
            found = true;
            out.push_str(&fold(&changed));
        } else {
            out.push_str(&fold(&line));
        }
    }
    found.then_some(out)
}

/// The organizer's address (lower case) of the event in a calendar file: the
/// series itself when it repeats.
pub fn organizer_of(ics: &str) -> Option<String> {
    let events = crate::ics::parse(ics);
    let event = events.iter().find(|e| e.recurrence_id.is_none()).or(events.first())?;
    event.organizer.as_ref().map(|o| o.email.trim().to_lowercase())
}

/// Repeats this often are not added from a mail: they would flood the calendar.
fn too_often(rule: &str) -> bool {
    let rule = rule.to_ascii_uppercase();
    ["FREQ=SECONDLY", "FREQ=MINUTELY", "FREQ=HOURLY", "BYHOUR=", "BYMINUTE=", "BYSECOND="]
        .iter()
        .any(|p| rule.contains(p))
}

/// Most extra dates (`RDATE`) an invitation may bring.
const MAX_RDATES: usize = 100;

/// The invitation from a mail as a file for the user's own calendar. Only time zones
/// and the meeting itself are kept: no METHOD line (it is an event now, not a message),
/// no reminders the sender put in (the calendar server could act on them), no other
/// parts (tasks and the like). Every event in it must be the same meeting (one UID)
/// from the same organizer, who is not the user. `None` when that does not hold, the
/// user is not a guest, or it repeats too often.
pub fn invite_to_store(invite: &str, emails: &[String], answer: Answer) -> Option<String> {
    let mut kept: Vec<String> = Vec::new();
    // The components we are inside of, outermost first.
    let mut stack: Vec<String> = Vec::new();
    let mut skipping: Option<usize> = None;
    let (mut uids, mut organizers): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let (mut calendars, mut events, mut rdates) = (0usize, 0usize, 0usize);
    let mut event_organizers = 0usize;
    let mut organizer_lines = 0usize;
    for line in unfold(invite) {
        // Control characters are taken out first, the way `fold` takes them out on writing:
        // checked here is then exactly what is written (`BEGIN<BEL>:VALARM` is `BEGIN:VALARM`).
        let line: String = line.chars().filter(|c| !c.is_control() || *c == '\t').collect();
        let (name, raw_value) = crate::ics::name_and_value(&line)?;
        let value = raw_value.trim().to_string();
        let upper = value.to_ascii_uppercase();
        if name == "BEGIN" {
            stack.push(upper.clone());
            let wanted = match stack.len() {
                1 => {
                    if upper == "VCALENDAR" {
                        calendars += 1;
                        calendars == 1
                    } else {
                        false
                    }
                }
                2 => stack[0] == "VCALENDAR" && (upper == "VEVENT" || upper == "VTIMEZONE"),
                // A time zone holds only its STANDARD and DAYLIGHT parts; no nested parts inside VEVENT.
                3 if stack[0] == "VCALENDAR" && stack[1] == "VTIMEZONE" => upper == "STANDARD" || upper == "DAYLIGHT",
                _ => false,
            };
            if skipping.is_none() && !wanted {
                skipping = Some(stack.len());
            }
            if upper == "VEVENT" && stack.len() == 2 && stack[0] == "VCALENDAR" && skipping.is_none() {
                events += 1;
                event_organizers = 0;
            }
        }
        if skipping.is_none() {
            let in_event = stack.len() == 2 && stack[0] == "VCALENDAR" && stack[1] == "VEVENT";
            match name.as_str() {
                "METHOD" if stack.len() == 1 => {}
                "RRULE" | "EXRULE" if in_event && too_often(&upper) => return None,
                "RDATE" if in_event => {
                    rdates += value.split(',').count();
                    if rdates > MAX_RDATES {
                        return None;
                    }
                    kept.push(line.clone());
                }
                "UID" if in_event => {
                    uids.push(value.clone());
                    kept.push(line.clone());
                }
                "ORGANIZER" if in_event => {
                    event_organizers += 1;
                    organizer_lines += 1;
                    if event_organizers > 1 {
                        return None;
                    }
                    kept.push(line.clone());
                }
                _ => kept.push(line.clone()),
            }
        }
        if name == "END" {
            if stack.last().is_none_or(|top| *top != upper) {
                return None;
            }
            if skipping == Some(stack.len()) {
                skipping = None;
            }
            stack.pop();
        }
    }
    if !stack.is_empty() || calendars != 1 || organizer_lines != events {
        return None;
    }
    let text: String = kept.iter().map(|l| fold(l)).collect();
    // What is written holds only the calendar, its time zones and the meeting: no other part,
    // also none the calendar reader leaves out (an alarm that sends mail, a task).
    let allowed = ["VCALENDAR", "VEVENT", "VTIMEZONE", "STANDARD", "DAYLIGHT"];
    if unfold(&text).iter().any(|l| {
        crate::ics::name_and_value(l).is_some_and(|(n, v)| {
            (matches!(n.as_str(), "BEGIN" | "END") && !allowed.iter().any(|a| v.trim().eq_ignore_ascii_case(a)))
                || n == "METHOD"
        })
    }) {
        return None;
    }
    // The same checks again on what the calendar reader makes of it, so the two cannot disagree.
    let parsed = crate::ics::parse(&text);
    if parsed.len() != events
        || parsed.iter().any(|e| {
            !e.alarms.is_empty()
                || e.uid != uids.first().map(String::as_str).unwrap_or_default()
                || e.rrule.as_deref().is_some_and(too_often)
                || e.rdates.len() > MAX_RDATES
        })
    {
        return None;
    }
    for e in parsed {
        organizers.push(e.organizer.map(|o| o.email.trim().to_lowercase()).unwrap_or_default());
    }
    let one_meeting = events > 0 && uids.len() == events && uids.iter().all(|u| *u == uids[0]);
    let one_organizer = organizers.len() == events
        && organizers
            .iter()
            .all(|o| !o.is_empty() && *o == organizers[0] && !emails.iter().any(|e| e.eq_ignore_ascii_case(o)));
    if !one_meeting || !one_organizer {
        return None;
    }
    // A sync refuses a calendar file with a date or repeat rule it cannot read
    // in full. So Rustle must never write one itself: it would come back as a
    // file that is skipped on every other computer.
    if !crate::ics::complete_calendar_file(&text) {
        return None;
    }
    with_my_answer(&text, emails, answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVITE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:m-1@example.org\r\n\
        DTSTART:20261216T090000Z\r\nDTEND:20261216T100000Z\r\nSUMMARY:Planning\r\n\
        ORGANIZER;CN=Ann:mailto:ann@example.org\r\n\
        ATTENDEE;CN=\"Jo: the boss\";ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mai\r\n lto:Jo@Example.org\r\n\
        ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:bob@example.org\r\n\
        BEGIN:VALARM\r\nACTION:EMAIL\r\nATTENDEE:mailto:everyone@example.org\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n\
        END:VEVENT\r\nEND:VCALENDAR\r\n";

    fn me() -> Vec<String> {
        vec!["jo@example.org".into()]
    }

    #[test]
    fn a_leading_bom_does_not_change_an_invitation_or_its_answer() {
        let text = format!("\u{feff}{INVITE}");
        assert_eq!(crate::ics::parse_events(&text, false), crate::parse(INVITE));
        assert_eq!(crate::ics::method(&text).as_deref(), Some("REQUEST"));
        assert_eq!(with_my_answer(&text, &me(), Answer::Accept), with_my_answer(INVITE, &me(), Answer::Accept));
        assert_eq!(invite_to_store(&text, &me(), Answer::Accept), invite_to_store(INVITE, &me(), Answer::Accept));
    }

    /// Review of 22 December 2026 (C2): accepting such an invitation wrote a
    /// file to the server that the next full download could not read.
    #[test]
    fn an_invitation_the_sync_could_not_read_back_is_not_written() {
        assert!(invite_to_store(INVITE, &me(), Answer::Accept).is_some());
        for odd in [
            INVITE.replace("SUMMARY:Planning", "EXDATE:x\r\nSUMMARY:Planning"),
            INVITE.replace("SUMMARY:Planning", "RRULE:FREQ=DAILY;INTERVAL=0\r\nSUMMARY:Planning"),
            INVITE.replace("DTEND:20261216T100000Z", "DTEND:20260230T100000Z"),
        ] {
            assert!(crate::read_invite(&odd).is_some(), "still shown as an invitation: {odd}");
            assert_eq!(invite_to_store(&odd, &me(), Answer::Accept), None, "{odd}");
        }
    }

    #[test]
    fn only_my_guest_line_gets_the_answer() {
        let out = with_my_answer(INVITE, &me(), Answer::Accept).unwrap();
        let lines = unfold(&out);
        assert!(lines.contains(
            &"ATTENDEE;CN=\"Jo: the boss\";ROLE=REQ-PARTICIPANT;PARTSTAT=ACCEPTED:mailto:Jo@Example.org".to_string()
        ));
        assert!(lines.contains(&"ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:bob@example.org".to_string()), "others stay");
        assert!(out.lines().all(|l| l.len() <= 76), "folded again");
        assert!(with_my_answer(INVITE, &["nobody@example.org".into()], Answer::Accept).is_none());
        let declined = with_my_answer(&out, &me(), Answer::Decline).unwrap();
        assert!(declined.contains("PARTSTAT=DECLINED") && !declined.contains("PARTSTAT=ACCEPTED"));
    }

    #[test]
    fn changing_our_answer_does_not_change_reply_delivery_on_other_devices() {
        for setting in ["", ";SCHEDULE-AGENT=SERVER", ";SCHEDULE-AGENT=CLIENT", ";SCHEDULE-AGENT=NONE"] {
            let organizer = format!("ORGANIZER;CN=\"Ann: a;b\"{setting}:mailto:ann@example.org");
            let invite = INVITE.replace("ORGANIZER;CN=Ann:mailto:ann@example.org", &organizer);
            let accepted = invite_to_store(&invite, &me(), Answer::Accept).unwrap();
            assert!(unfold(&accepted).iter().any(|line| line == &organizer));
            let changed = with_my_answer(&accepted, &me(), Answer::Maybe).unwrap();
            assert!(unfold(&changed).iter().any(|line| line == &organizer));
            assert!(changed.contains("PARTSTAT=TENTATIVE"));
        }
    }

    #[test]
    fn an_invitation_becomes_an_event_without_method_or_alarms() {
        let out = invite_to_store(INVITE, &me(), Answer::Maybe).unwrap();
        assert!(!out.contains("METHOD"));
        assert!(!out.contains("VALARM") && !out.contains("everyone@"), "the sender's reminders are not kept");
        assert!(out.contains("PARTSTAT=TENTATIVE"));
        assert_eq!(crate::parse(&out).len(), 1);
        assert!(invite_to_store(INVITE, &["x@example.org".into()], Answer::Accept).is_none(), "not my invitation");
        let flood = INVITE.replace("SUMMARY:Planning", "RRULE:FREQ=MINUTELY\r\nSUMMARY:Planning");
        assert!(invite_to_store(&flood, &me(), Answer::Accept).is_none());
        let dates: Vec<String> = (0..101).map(|i| format!("20261216T{:02}{:02}00Z", i / 60, i % 60)).collect();
        let many = INVITE.replace("SUMMARY:Planning", &format!("RDATE:{}\r\nSUMMARY:Planning", dates.join(",")));
        assert!(invite_to_store(&many, &me(), Answer::Accept).is_none(), "a flood of extra dates");
        assert!(out.contains("ORGANIZER;CN=Ann:mailto:ann@example.org"), "{out}");
        assert!(invite_to_store("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n", &me(), Answer::Accept).is_none());
    }

    #[test]
    fn a_second_meeting_or_other_parts_in_an_invitation_are_refused_or_dropped() {
        let tail = "END:VEVENT\r\nEND:VCALENDAR\r\n";
        let second = |uid: &str, organizer: &str| {
            INVITE.replace(
                tail,
                &format!(
                    "END:VEVENT\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART:20261217T090000Z\r\n\
                     ORGANIZER:mailto:{organizer}\r\nATTENDEE:mailto:victim@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
                ),
            )
        };
        assert!(invite_to_store(&second("other@example.org", "ann@example.org"), &me(), Answer::Accept).is_none());
        assert!(
            invite_to_store(&second("m-1@example.org", "jo@example.org"), &me(), Answer::Accept).is_none(),
            "an event in my name"
        );
        let todo =
            INVITE.replace(tail, "END:VEVENT\r\nBEGIN:VTODO\r\nUID:t\r\nSUMMARY:x\r\nEND:VTODO\r\nEND:VCALENDAR\r\n");
        let out = invite_to_store(&todo, &me(), Answer::Accept).unwrap();
        assert!(!out.contains("VTODO"));
        let mine = INVITE.replace("ORGANIZER;CN=Ann:mailto:ann@example.org", "ORGANIZER:mailto:jo@example.org");
        assert!(invite_to_store(&mine, &me(), Answer::Accept).is_none(), "my own meeting is not answered");
        assert_eq!(organizer_of(INVITE).as_deref(), Some("ann@example.org"));

        // Review: a meeting hidden inside a time zone, with its own alarm and a repeat every minute.
        let hidden = INVITE.replace(
            tail,
            "END:VEVENT\r\nBEGIN:VTIMEZONE\r\nTZID:X\r\nBEGIN:VEVENT\r\nUID:m-1@example.org\r\n\
             DTSTART:20261216T090000Z\r\nRRULE:FREQ=MINUTELY\r\nORGANIZER:mailto:ann@example.org\r\n\
             BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT1M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VTIMEZONE\r\nEND:VCALENDAR\r\n",
        );
        let out = invite_to_store(&hidden, &me(), Answer::Accept).unwrap();
        assert!(!out.contains("MINUTELY") && !out.contains("VALARM"), "the hidden meeting is dropped: {out}");
        assert!(out.contains("TZID:X"), "the time zone itself stays");
        // An event without a start that the reader would skip, next to one it reads: refused.
        let no_start = INVITE.replace("DTSTART:20261216T090000Z\r\n", "");
        assert!(invite_to_store(&no_start, &me(), Answer::Accept).is_none());
    }

    #[test]
    fn an_alias_in_email_does_not_override_another_guests_mailto() {
        let other = "ATTENDEE;EMAIL=jo@example.org;PARTSTAT=ACCEPTED:MAILTO:bob@example.org";
        let ics = INVITE.replace("ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:bob@example.org", other);
        let out = with_my_answer(&ics, &me(), Answer::Decline).unwrap();
        assert!(unfold(&out).iter().any(|line| line == other));
        assert_eq!(out.matches("PARTSTAT=DECLINED").count(), 1);
        assert!(unfold(&out).iter().any(|line| line.ends_with("PARTSTAT=DECLINED:mailto:Jo@Example.org")));
    }

    #[test]
    fn attendee_email_parameter_matches_non_mailto_uri() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nDTSTART:20261216T090000Z\r\n\
            ATTENDEE;CN=\"Jo\";EMAIL=\"jo@example.org\";RSVP=TRUE:urn:uuid:1234\r\n\
            END:VEVENT\r\nEND:VCALENDAR\r\n";
        let out = with_my_answer(ics, &me(), Answer::Accept).unwrap();
        assert!(out.contains("PARTSTAT=ACCEPTED:urn:uuid:1234"), "{out}");
        assert!(!out.contains("RSVP=TRUE"), "{out}");
    }

    #[test]
    fn parameterized_valarm_is_stripped_and_valarm_attendee_is_not_rewritten() {
        let smuggled =
            INVITE.replace("BEGIN:VALARM", "BEGIN;X=\"a:b\":VALARM").replace("END:VALARM", "END;X=\"a:b\":VALARM");
        let out = invite_to_store(&smuggled, &me(), Answer::Accept).unwrap();
        assert!(!out.contains("VALARM") && !out.contains("everyone@"), "{out}");

        let only_alarm = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nDTSTART:20261216T090000Z\r\n\
            BEGIN:VALARM\r\nACTION:EMAIL\r\nATTENDEE:mailto:jo@example.org\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n\
            END:VEVENT\r\nEND:VCALENDAR\r\n";
        assert!(with_my_answer(only_alarm, &me(), Answer::Accept).is_none());
    }

    #[test]
    fn bare_cr_duplicate_organizer_and_second_vcalendar_are_rejected() {
        // Bare CR line endings unfold cleanly without smuggling a second line.
        let cr_invite = INVITE.replace("\r\n", "\r");
        let out = invite_to_store(&cr_invite, &me(), Answer::Accept).unwrap();
        assert!(!out.contains("VALARM") && !out.contains("METHOD"));

        // Duplicate ORGANIZER in one VEVENT is rejected.
        let dup_org = INVITE.replace(
            "ORGANIZER;CN=Ann:mailto:ann@example.org\r\n",
            "ORGANIZER;CN=Ann:mailto:ann@example.org\r\nORGANIZER:mailto:evil@example.org\r\n",
        );
        assert!(invite_to_store(&dup_org, &me(), Answer::Accept).is_none());

        // Second VCALENDAR in one payload is rejected.
        let two_cals = format!(
            "{INVITE}BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:m-1@example.org\r\nDTSTART:20261216T090000Z\r\n\
             ORGANIZER:mailto:ann@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        assert!(invite_to_store(&two_cals, &me(), Answer::Accept).is_none());
    }

    #[test]
    fn control_characters_cannot_smuggle_an_alarm_task_or_method() {
        for (from, to) in [
            ("BEGIN:VALARM", "BEGIN\x07:VALARM"),
            ("END:VALARM", "END\x07:VALARM"),
            ("BEGIN:VALARM", "BEG\x01IN:VAL\x7fARM"),
        ] {
            let smuggled = INVITE.replace(from, to);
            let out = invite_to_store(&smuggled, &me(), Answer::Accept);
            assert!(out.as_deref().is_none_or(|o| !o.contains("VALARM") && !o.contains("everyone@")), "{out:?}");
        }
        let task = INVITE.replace("END:VEVENT\r\n", "END:VEVENT\r\nBEGIN\x07:VTODO\r\nUID:t\r\nEND\x07:VTODO\r\n");
        let out = invite_to_store(&task, &me(), Answer::Accept);
        assert!(out.as_deref().is_none_or(|o| !o.contains("VTODO")), "{out:?}");
        let method = INVITE.replace("METHOD:REQUEST", "METHOD\x07:REQUEST");
        let out = invite_to_store(&method, &me(), Answer::Accept);
        assert!(out.as_deref().is_none_or(|o| !o.contains("METHOD")), "{out:?}");
        let often = INVITE.replace("SUMMARY:Planning", "SUMMARY:Planning\r\nRRULE\x07:FREQ=SECONDLY");
        assert!(invite_to_store(&often, &me(), Answer::Accept).is_none());
    }
}
