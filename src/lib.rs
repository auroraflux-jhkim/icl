//! `icl` — iCloud CalDAV client, RFC 5545 iCalendar utilities, and output formatters.
//!
//! This library powers the `icl` command-line tool and provides strongly typed
//! building blocks for talking to CalDAV servers (such as Apple iCloud Calendar)
//! over HTTP without platform-specific calendar APIs.
//!
//! # Architecture
//!
//! - [`caldav`] — Async CalDAV discovery, bounded concurrent range queries, and CRUD operations
//! - [`error`] — Structured error types built with `thiserror`
//! - [`ical`] — RFC 5545 iCalendar generation, parsing, line folding/unfolding, and datetime normalization
//! - [`model`] — Validated domain types (`EventUid`, `CalendarName`, `IanaTimeZone`, `DateRange`, `EventSchedule`, `Event`)
//! - [`output`] — JSON and human-readable text formatters
//!
//! # Quick Example
//!
//! ```
//! use icl::ical::{build_vevent, parse_icalendar};
//! use icl::model::{
//!     AlarmReminder, CalendarName, CreateEventParams, EventSchedule, EventUid, IanaTimeZone,
//! };
//! use icl::output::{OutputFormat, format_events};
//! use jiff::civil::{Date, Time};
//!
//! let calendar = CalendarName::new("Work")?;
//! let schedule = EventSchedule::timed(
//!     Date::new(2026, 3, 25).unwrap(),
//!     Time::new(10, 0, 0, 0).unwrap(),
//!     Time::new(11, 0, 0, 0).unwrap(),
//!     IanaTimeZone::utc(),
//! );
//! let params = CreateEventParams::new("Design Review", schedule, calendar.clone())
//!     .with_location("Room A")
//!     .with_alarm(AlarmReminder::minutes_before(15));
//!
//! let uid = EventUid::new("design-review-1")?;
//! let ical = build_vevent(&params, &uid);
//! let events = parse_icalendar(&ical, &calendar);
//! assert_eq!(events.len(), 1);
//!
//! let rendered = format_events(&events, OutputFormat::Text);
//! assert!(rendered.contains("Design Review"));
//! # Ok::<(), icl::Error>(())
//! ```

pub mod caldav;
pub mod error;
pub mod ical;
pub mod model;
pub mod output;

pub use error::{Error, Result};
