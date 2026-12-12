//! Calendar events: read iCalendar (`.ics`) text and work out when each event
//! happens inside a date range, repeats included. No I/O lives here.

mod ics;
mod recur;

pub use ics::{EventTime, VEvent, parse};
pub use recur::{DisplayZone, Occurrence, expand};
