//! Meeting invitations in mail: what the card in the reading pane says, and
//! the answer that goes back to the organizer. Nothing is drawn here.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use rustle_calendar::{Answer, DisplayZone, Method, PartStat, Person, VEvent, read_invite, reply_ics};
use rustle_domain::{CalendarPart, MessageId, OutgoingDraft};

/// What the reading pane shows above a mail that carries an invitation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteCard {
    pub method: Method,
    /// One line that says what this mail is: "Invitation from Ann Peeters".
    pub headline: String,
    pub title: String,
    /// When it is, in the time zone of this computer.
    pub when: String,
    /// The day it starts, to show it in the calendar.
    pub day: Option<NaiveDate>,
    pub place: String,
    /// How many people are invited.
    pub guests: usize,
    /// The user can answer: it is an invitation and somebody else sent it.
    pub can_answer: bool,
    /// Who the answer goes to, address first (a name can be made to look
    /// like another address): "ann@example.org (Ann Peeters)".
    pub organizer: Option<String>,
    pub event: VEvent,
    /// The calendar text it was read from, to put the answer in the user's calendar.
    pub ics: String,
}

fn person_name(p: &Person) -> String {
    if p.name.trim().is_empty() { p.email.clone() } else { p.name.trim().to_string() }
}

/// "Mon 14 December 2026, 10:00 – 11:00", in the display zone.
fn when_text(event: &VEvent, zone: &DisplayZone) -> (String, Option<NaiveDate>) {
    // Only the first time it happens, also for a cancelled or repeating meeting.
    let mut first = event.clone();
    first.cancelled = false;
    first.rrule = None;
    first.rdates.clear();
    first.exdates.clear();
    first.recurrence_id = None;
    let Some(start) = first.start.as_ref().map(|s| s.naive()) else { return (String::new(), None) };
    let around = (start.checked_sub_signed(Duration::days(2)), start.checked_add_signed(Duration::days(3)));
    let (Some(from), Some(to)) = around else { return (String::new(), None) };
    let found = rustle_calendar::expand(&[first], from, to, zone);
    let Some(o) = found.first() else { return (String::new(), None) };
    let long = "%a %-d %B %Y";
    let text = if o.all_day {
        let last = (o.end - Duration::days(1)).date().max(o.start.date());
        if last == o.start.date() {
            format!("{}, all day", o.start.format(long))
        } else {
            format!("{} – {}, all day", o.start.format(long), last.format(long))
        }
    } else if o.end.date() == o.start.date() && o.end > o.start {
        format!("{}, {} – {}", o.start.format(long), o.start.format("%H:%M"), o.end.format("%H:%M"))
    } else if o.end > o.start {
        format!(
            "{} {} – {} {}",
            o.start.format(long),
            o.start.format("%H:%M"),
            o.end.format(long),
            o.end.format("%H:%M")
        )
    } else {
        format!("{}, {}", o.start.format(long), o.start.format("%H:%M"))
    };
    let text = if event.rrule.is_some() { format!("{text} (repeats)") } else { text };
    (text, Some(o.start.date()))
}

/// The card for the calendar text found in a mail. `None` when it is no invitation.
pub fn card(ics: &str, zone: &DisplayZone, my_email: &str) -> Option<InviteCard> {
    let invite = read_invite(ics)?;
    let event = invite.event;
    let me = my_email.trim().to_ascii_lowercase();
    let organizer = event.organizer.as_ref();
    let from = organizer.map(person_name);
    let headline = match invite.method {
        Method::Request => match &from {
            Some(name) => format!("Invitation from {name}"),
            None => "Invitation".to_string(),
        },
        Method::Cancel => match &from {
            Some(name) => format!("Cancelled by {name}"),
            None => "This meeting was cancelled".to_string(),
        },
        Method::Reply => match event.attendees.first() {
            Some(guest) => {
                let name = person_name(&guest.who);
                match guest.status {
                    PartStat::Accepted => format!("{name} accepted"),
                    PartStat::Tentative => format!("{name} answered maybe"),
                    PartStat::Declined => format!("{name} declined"),
                    PartStat::NeedsAction => format!("{name} has not decided yet"),
                }
            }
            None => "An answer to your invitation".to_string(),
        },
    };
    let (when, day) = when_text(&event, zone);
    let title =
        if event.summary.trim().is_empty() { "(no title)".to_string() } else { event.summary.trim().to_string() };
    Some(InviteCard {
        method: invite.method,
        headline,
        title,
        when,
        day,
        place: event.location.trim().to_string(),
        guests: event.attendees.len(),
        can_answer: invite.method == Method::Request && organizer.is_some_and(|o| o.email != me),
        organizer: organizer.map(|o| {
            let name = o.name.trim();
            if name.is_empty() || name.eq_ignore_ascii_case(&o.email) {
                o.email.clone()
            } else {
                format!("{} ({name})", o.email)
            }
        }),
        event,
        ics: ics.to_string(),
    })
}

/// The sender's address when the answer would go somewhere else: the
/// organizer in the calendar text is not who sent the mail. Anyone can write
/// any organizer there, so the user is asked before an answer goes out.
/// `None`: the organizer sent it (or there is nobody to answer).
pub fn sender_differs(card: &InviteCard, sender: Option<&str>) -> Option<String> {
    let organizer = card.event.organizer.as_ref()?.email.trim().to_ascii_lowercase();
    let sender = sender.map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    (organizer != sender).then(|| if sender.is_empty() { "(unknown)".to_string() } else { sender })
}

/// The answer that still counts for this version of the meeting, and whether
/// an older answer was overtaken by a change from the organizer.
pub fn current_answer(answered: Option<(Answer, u32)>, sequence: u32) -> (Option<Answer>, bool) {
    match answered {
        Some((answer, at)) if at >= sequence => (Some(answer), false),
        Some(_) => (None, true),
        None => (None, false),
    }
}

/// How an answer reads in a sentence: "accepted", "answered maybe to", "declined".
pub fn answer_word(answer: Answer) -> &'static str {
    match answer {
        Answer::Accept => "accepted",
        Answer::Maybe => "answered maybe",
        Answer::Decline => "declined",
    }
}

/// The mail that tells the organizer what the user answered. `None` when there is nobody to tell.
pub fn answer_draft(
    card: &InviteCard,
    my_email: &str,
    my_name: &str,
    answer: Answer,
    invitation: MessageId,
    now: DateTime<Utc>,
) -> Option<OutgoingDraft> {
    let organizer = card.event.organizer.as_ref()?;
    let email = my_email.trim().to_ascii_lowercase();
    let me = Person { email, name: my_name.trim().to_string() };
    let who = if me.name.is_empty() { me.email.clone() } else { me.name.clone() };
    let subject = match answer {
        Answer::Accept => format!("Accepted: {}", card.title),
        Answer::Maybe => format!("Maybe: {}", card.title),
        Answer::Decline => format!("Declined: {}", card.title),
    };
    let mut body = match answer {
        Answer::Accept => format!("{who} accepted this invitation."),
        Answer::Maybe => format!("{who} answered maybe to this invitation."),
        Answer::Decline => format!("{who} declined this invitation."),
    };
    body.push_str(&format!("\n\n{}", card.title));
    if !card.when.is_empty() {
        body.push_str(&format!("\n{}", card.when));
    }
    Some(OutgoingDraft {
        to: vec![organizer.email.clone()],
        subject,
        body,
        replying_to: Some(invitation),
        calendar: Some(CalendarPart { method: "REPLY".into(), ics: reply_ics(&card.event, &me, answer, now) }),
        ..Default::default()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::TimeZone;

    use super::*;

    const BRUSSELS: DisplayZone = DisplayZone::Zone(chrono_tz::Europe::Brussels);

    /// A made-up invitation: Ann invites jo@example.org to "Budget, round 2".
    pub(crate) fn invite_ics(method: &str, extra: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nPRODID:-//Example//EN\r\nVERSION:2.0\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\n\
             UID:meet-1@example.org\r\nSEQUENCE:1\r\nSUMMARY:Budget\\, round 2\r\nLOCATION:Room 4\r\n\
             DTSTART:20261214T090000Z\r\nDTEND:20261214T100000Z\r\n\
             ORGANIZER;CN=Ann Peeters:mailto:ann@example.org\r\n\
             ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Jo:mailto:jo@example.org\r\n\
             ATTENDEE;PARTSTAT=ACCEPTED:mailto:bea@example.org\r\n{extra}END:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    /// Security review, finding 11: the answer goes to the ORGANIZER in the
    /// calendar text, which the sender can set to any address.
    #[test]
    fn the_card_names_where_the_answer_goes_and_spots_a_different_sender() {
        let c = card(&invite_ics("REQUEST", ""), &BRUSSELS, "jo@example.org").unwrap();
        assert_eq!(c.organizer.as_deref(), Some("ann@example.org (Ann Peeters)"));
        assert_eq!(sender_differs(&c, Some("Ann@Example.org")), None, "the organizer sent it herself");
        assert_eq!(sender_differs(&c, Some("ann@evil.example")).as_deref(), Some("ann@evil.example"));
        assert_eq!(sender_differs(&c, None).as_deref(), Some("(unknown)"));
        let bare = invite_ics("REQUEST", "").replace("ORGANIZER;CN=Ann Peeters:", "ORGANIZER:");
        assert_eq!(card(&bare, &BRUSSELS, "jo@example.org").unwrap().organizer.as_deref(), Some("ann@example.org"));
    }

    /// Review 22 Dec 2026 (A3): an invitation dated in year 262142 ended the program each
    /// time the mail was opened, in the sum of that date and three days.
    #[test]
    fn an_invitation_dated_outside_any_calendar_gets_a_card_without_a_time() {
        for start in ["DTSTART;VALUE=DATE:+262142 1231", "DTSTART:+262142 12 31T235959Z", "DTSTART:-262143 1 1T000000Z"]
        {
            let text = invite_ics("REQUEST", "").replace("DTSTART:20261214T090000Z", start);
            if let Some(c) = card(&text, &BRUSSELS, "jo@example.org") {
                assert_eq!((c.when.as_str(), c.day), ("", None), "{start}");
            }
        }
    }

    /// Review: "Meeting invites: the .ics in a mail is only an attachment."
    #[test]
    fn the_card_says_who_invites_to_what_and_when() {
        let c = card(&invite_ics("REQUEST", ""), &BRUSSELS, "Jo@Example.org").unwrap();
        assert_eq!(c.headline, "Invitation from Ann Peeters");
        assert_eq!(c.title, "Budget, round 2");
        assert_eq!(c.when, "Mon 14 December 2026, 10:00 – 11:00", "09:00 UTC is 10:00 in Brussels");
        assert_eq!(c.day, NaiveDate::from_ymd_opt(2026, 12, 14));
        assert_eq!((c.place.as_str(), c.guests), ("Room 4", 2));
        assert!(c.can_answer);

        // Your own invitation, a cancellation and somebody's answer have nothing to answer.
        assert!(!card(&invite_ics("REQUEST", ""), &BRUSSELS, "ann@example.org").unwrap().can_answer);
        let cancel = card(&invite_ics("CANCEL", "STATUS:CANCELLED\r\n"), &BRUSSELS, "jo@example.org").unwrap();
        assert_eq!((cancel.headline.as_str(), cancel.can_answer), ("Cancelled by Ann Peeters", false));
        assert_eq!(cancel.when, "Mon 14 December 2026, 10:00 – 11:00", "a cancelled meeting still says when it was");
        let reply = card(&invite_ics("REPLY", ""), &BRUSSELS, "ann@example.org").unwrap();
        assert_eq!((reply.headline.as_str(), reply.can_answer), ("Jo has not decided yet", false));
        assert_eq!(
            card(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:x\nDTSTART:20261214T090000Z\nEND:VEVENT\nEND:VCALENDAR",
                &BRUSSELS,
                ""
            ),
            None
        );
    }

    #[test]
    fn all_day_long_and_repeating_meetings_read_well() {
        let ics = |times: &str| {
            format!(
                "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:x\n{times}\nORGANIZER:mailto:ann@example.org\nEND:VEVENT\nEND:VCALENDAR"
            )
        };
        let when = |times: &str| card(&ics(times), &BRUSSELS, "jo@example.org").unwrap().when;
        assert_eq!(when("DTSTART;VALUE=DATE:20261224\nDTEND;VALUE=DATE:20261225"), "Thu 24 December 2026, all day");
        assert_eq!(
            when("DTSTART;VALUE=DATE:20261224\nDTEND;VALUE=DATE:20261227"),
            "Thu 24 December 2026 – Sat 26 December 2026, all day"
        );
        assert_eq!(
            when("DTSTART;TZID=Europe/Brussels:20261231T200000\nDTEND;TZID=Europe/Brussels:20270101T020000"),
            "Thu 31 December 2026 20:00 – Fri 1 January 2027 02:00"
        );
        assert_eq!(
            when(
                "DTSTART;TZID=Europe/Brussels:20261207T093000\nDTEND;TZID=Europe/Brussels:20261207T094500\nRRULE:FREQ=WEEKLY;BYDAY=TU"
            ),
            "Mon 7 December 2026, 09:30 – 09:45 (repeats)",
            "the start as written, even when the rule would skip it"
        );
        let c = card(&ics("DTSTART:20261214T090000Z"), &BRUSSELS, "jo@example.org").unwrap();
        assert_eq!((c.headline.as_str(), c.title.as_str()), ("Invitation from ann@example.org", "(no title)"));
        assert_eq!(c.when, "Mon 14 December 2026, 10:00");
    }

    #[test]
    fn an_answer_to_an_older_version_of_the_meeting_no_longer_counts() {
        assert_eq!(current_answer(None, 3), (None, false));
        assert_eq!(current_answer(Some((Answer::Accept, 1)), 1), (Some(Answer::Accept), false));
        assert_eq!(current_answer(Some((Answer::Decline, 2)), 1), (Some(Answer::Decline), false));
        assert_eq!(current_answer(Some((Answer::Accept, 1)), 2), (None, true), "the organizer moved it: ask again");
    }

    #[test]
    fn the_answer_is_a_mail_to_the_organizer_with_the_calendar_reply() {
        let c = card(&invite_ics("REQUEST", ""), &BRUSSELS, "jo@example.org").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 8, 0, 0).unwrap();
        let d = answer_draft(&c, "Jo@example.org ", "Jo Janssens", Answer::Accept, MessageId(7), now).unwrap();
        assert_eq!(d.to, vec!["ann@example.org".to_string()]);
        assert!(d.cc.is_empty() && d.bcc.is_empty(), "only the organizer, not the other guests");
        assert_eq!(d.subject, "Accepted: Budget, round 2");
        assert_eq!(
            d.body,
            "Jo Janssens accepted this invitation.\n\nBudget, round 2\nMon 14 December 2026, 10:00 – 11:00"
        );
        assert_eq!(d.replying_to, Some(MessageId(7)), "the invitation gets the answered mark");
        let part = d.calendar.unwrap();
        assert_eq!(part.method, "REPLY");
        let back = read_invite(&part.ics).unwrap();
        assert_eq!(back.method, Method::Reply);
        assert_eq!(back.event.uid, "meet-1@example.org");
        assert_eq!(back.event.sequence, 1);
        assert_eq!(back.event.attendees.len(), 1, "only the one who answers");
        assert_eq!(back.event.attendees[0].who, Person { email: "jo@example.org".into(), name: "Jo Janssens".into() });
        assert_eq!(back.event.attendees[0].status, PartStat::Accepted);
        // The organizer's Rustle would show it like this.
        assert_eq!(card(&part.ics, &BRUSSELS, "ann@example.org").unwrap().headline, "Jo Janssens accepted");

        let no = answer_draft(&c, "jo@example.org", "", Answer::Decline, MessageId(7), now).unwrap();
        assert_eq!(no.subject, "Declined: Budget, round 2");
        assert!(no.body.starts_with("jo@example.org declined this invitation."));
        assert!(no.calendar.unwrap().ics.contains("PARTSTAT=DECLINED"));
        let maybe = answer_draft(&c, "jo@example.org", "Jo", Answer::Maybe, MessageId(7), now).unwrap();
        assert_eq!(maybe.subject, "Maybe: Budget, round 2");
        assert!(maybe.calendar.unwrap().ics.contains("PARTSTAT=TENTATIVE"));
    }
}
