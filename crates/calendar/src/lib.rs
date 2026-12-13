//! Calendar events: read iCalendar (`.ics`) text and work out when each event
//! happens inside a date range, repeats included. No I/O lives here.

mod ics;
mod recur;
mod write;

pub use ics::{Alarm, EventTime, VEvent, parse};
pub use recur::{DisplayZone, Occurrence, expand};
pub use write::{EventFields, When, new_event_ics, update_event_ics};
