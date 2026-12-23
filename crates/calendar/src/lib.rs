//! Calendar events: read iCalendar (`.ics`) text and work out when each event
//! happens inside a date range, repeats included. No I/O lives here.

mod answer;
mod ics;
mod invite;
mod recur;
mod write;
mod zones;

pub use answer::{invite_to_store, organizer_of, with_my_answer};
pub use ics::{
    Alarm, Attendee, EventTime, FileCheck, IcsDuration, PartStat, Person, VEvent, check_calendar_file,
    complete_calendar_file, name_and_value, parse, unfold_lines,
};
pub use invite::{Answer, Invite, Method, answer_key, old_answer_key, read_invite, reply_ics};
pub use recur::{DisplayZone, Expansion, Occurrence, expand, expand_day, expand_for_reminders, expand_with_status};
pub use write::{EventFields, ReminderChoice, When, new_event_ics, update_event_ics, update_exception_ics};
