//! Strongly typed domain models for calendars, events, schedules, and CRUD requests.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{ToSpan, ZonedDateTime};
use tracing::warn;
use uuid::Uuid;

use crate::error::{Error, Result};

// ─── Validated Identifiers & Value Types ──────────────────────────────────────

/// A validated CalDAV/iCalendar event unique identifier (`UID`).
///
/// Rejects empty values, path separators, and control characters so UIDs can be
/// safely embedded in both RFC 5545 `UID:` lines and CalDAV `/{uid}.ics` URLs.
///
/// # Examples
///
/// ```
/// use icl::model::EventUid;
///
/// let uid = EventUid::new("meeting-2026-03-25")?;
/// assert_eq!(uid, "meeting-2026-03-25");
/// assert!(EventUid::new("../escape").is_err());
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventUid(String);

impl EventUid {
    /// Validate and wrap a user-supplied event UID.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidEventUid`] if `uid` is empty/blank or contains
    /// control characters or path separators (`/` or `\`).
    pub fn new(uid: impl Into<String>) -> Result<Self> {
        let uid = uid.into();
        if uid.trim().is_empty() {
            return Err(Error::InvalidEventUid {
                input: uid,
                reason: "must not be empty",
            });
        }
        if uid
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b'/' | b'\\'))
        {
            return Err(Error::InvalidEventUid {
                input: uid,
                reason: "must not contain control characters or path separators",
            });
        }
        Ok(Self(uid))
    }

    /// Generate a fresh random UUID v4 event identifier.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    /// Wrap a UID parsed from an external iCalendar payload without rejecting
    /// legacy or omitted server values.
    pub(crate) fn from_parsed(uid: String) -> Self {
        Self(uid)
    }

    /// Borrow the underlying UID string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume `self` and return the inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for EventUid {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for EventUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for EventUid {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl PartialEq<str> for EventUid {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for EventUid {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// A validated calendar display name.
///
/// # Examples
///
/// ```
/// use icl::model::CalendarName;
///
/// let work = CalendarName::new("Work")?;
/// assert_eq!(work, "Work");
/// assert_eq!(CalendarName::from_or_default("   ")?, "Home");
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CalendarName(String);

impl CalendarName {
    /// Default calendar name used when none is explicitly configured.
    pub const DEFAULT: &'static str = "Home";

    /// Validate and wrap a calendar name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidCalendarName`] if `name` is empty/blank or
    /// contains control characters (`\r`, `\n`, `\0`).
    pub fn new(name: impl Into<String>) -> Result<Self> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(Error::InvalidCalendarName {
                input: name,
                reason: "must not be empty",
            });
        }
        if name.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0')) {
            return Err(Error::InvalidCalendarName {
                input: name,
                reason: "must not contain control characters",
            });
        }
        Ok(Self(name))
    }

    /// Return the default `"Home"` calendar name.
    #[must_use]
    pub fn default_home() -> Self {
        Self(Self::DEFAULT.to_owned())
    }

    /// Return `name` if non-blank, otherwise fall back to [`CalendarName::default_home`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidCalendarName`] if `name` is non-blank and contains
    /// forbidden control characters.
    pub fn from_or_default(name: &str) -> Result<Self> {
        if name.trim().is_empty() {
            Ok(Self::default_home())
        } else {
            Self::new(name)
        }
    }

    /// Wrap a calendar name returned by a CalDAV server.
    pub(crate) fn from_parsed(name: String) -> Self {
        Self(name)
    }

    /// Borrow the underlying calendar name string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for CalendarName {
    fn default() -> Self {
        Self::default_home()
    }
}

impl AsRef<str> for CalendarName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CalendarName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CalendarName {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl PartialEq<str> for CalendarName {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for CalendarName {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// A validated IANA timezone identifier (such as `"America/New_York"` or `"UTC"`).
///
/// Validating timezone names prevents malformed `TZID` parameters and iCalendar
/// header injection.
///
/// # Examples
///
/// ```
/// use icl::model::IanaTimeZone;
///
/// let tz = IanaTimeZone::parse("America/New_York")?;
/// assert_eq!(tz.as_str(), "America/New_York");
/// assert!(IanaTimeZone::parse("Bad;TZ").is_err());
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IanaTimeZone(String);

impl IanaTimeZone {
    /// Parse and validate an IANA timezone name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidTimezone`] if `input` is empty or fails IANA
    /// identifier syntax checks.
    pub fn parse(input: &str) -> Result<Self> {
        let tz = input.trim();
        if !is_valid_iana_tz_name(tz) {
            return Err(Error::InvalidTimezone {
                input: tz.to_owned(),
            });
        }
        Ok(Self(tz.to_owned()))
    }

    /// Return the `"UTC"` timezone.
    #[must_use]
    pub fn utc() -> Self {
        Self("UTC".to_owned())
    }

    /// Return the system's local IANA timezone, falling back to `"UTC"`.
    #[must_use]
    pub fn system() -> Self {
        match TimeZone::system().iana_name() {
            Some(tz) if is_valid_iana_tz_name(tz.trim()) => Self(tz.trim().to_owned()),
            _ => {
                warn!("Could not determine system IANA timezone; falling back to UTC");
                Self::utc()
            }
        }
    }

    /// Resolve an optional explicit IANA timezone (e.g. from `--tz` or `ICL_TZ`),
    /// falling back to [`IanaTimeZone::system`] when unset or blank.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidTimezone`] if an explicit non-blank value is invalid.
    pub fn resolve(explicit: Option<&str>) -> Result<Self> {
        let Some(raw) = explicit else {
            return Ok(Self::system());
        };
        let tz = raw.trim();
        if tz.is_empty() {
            return Ok(Self::system());
        }
        Self::parse(tz)
    }

    /// Borrow the underlying IANA timezone name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for IanaTimeZone {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for IanaTimeZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for IanaTimeZone {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl PartialEq<str> for IanaTimeZone {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for IanaTimeZone {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

fn is_valid_iana_tz_name(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.starts_with('/')
        && !tz.ends_with('/')
        && !tz.contains("//")
        && !tz.contains("..")
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
}

/// A validated RFC 5545 `RRULE` recurrence value (stored without a leading `RRULE:` prefix).
///
/// # Examples
///
/// ```
/// use icl::model::RRule;
///
/// let rule = RRule::new("FREQ=WEEKLY;BYDAY=SA")?;
/// assert_eq!(rule.as_str(), "FREQ=WEEKLY;BYDAY=SA");
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RRule(String);

impl RRule {
    /// Validate and normalize an `RRULE` value.
    ///
    /// A leading `"RRULE:"` prefix is stripped if present.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidRRule`] if the rule is empty or contains line
    /// breaks / NUL bytes.
    pub fn new(rule: impl Into<String>) -> Result<Self> {
        let raw = rule.into();
        if raw.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0')) {
            return Err(Error::InvalidRRule {
                reason: "must not contain control characters or line breaks",
            });
        }
        let trimmed = raw.trim();
        let value = trimmed.strip_prefix("RRULE:").unwrap_or(trimmed);
        if value.is_empty() {
            return Err(Error::InvalidRRule {
                reason: "must not be empty",
            });
        }
        Ok(Self(value.to_owned()))
    }

    /// Borrow the normalized `RRULE` value (without the `RRULE:` property prefix).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for RRule {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for RRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RRule {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

/// A display alarm reminder offset in minutes before an event starts.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use icl::model::AlarmReminder;
///
/// let alarm = AlarmReminder::minutes_before(15);
/// assert_eq!(alarm.as_minutes(), 15);
/// assert_eq!(alarm.as_duration(), Duration::from_secs(900));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AlarmReminder(u32);

impl AlarmReminder {
    /// Construct an alarm that triggers `minutes` before the event start time.
    #[must_use]
    pub const fn minutes_before(minutes: u32) -> Self {
        Self(minutes)
    }

    /// Return the reminder offset in minutes.
    #[must_use]
    pub const fn as_minutes(self) -> u32 {
        self.0
    }

    /// Return the reminder offset as a [`Duration`].
    #[must_use]
    pub fn as_duration(self) -> Duration {
        Duration::from_secs(u64::from(self.0) * 60)
    }
}

// ─── Date & Time Parsing + Validated DateRange ────────────────────────────────

/// Parse a `YYYY-MM-DD` date string into a [`Date`].
///
/// # Errors
///
/// Returns [`Error::InvalidDate`] if `input` does not match `YYYY-MM-DD`.
pub fn parse_date(input: &str) -> Result<Date> {
    Date::strptime("%Y-%m-%d", input).map_err(|_| Error::InvalidDate {
        input: input.to_owned(),
    })
}

/// Parse an `HH:MM` 24-hour time string into a [`Time`].
///
/// # Errors
///
/// Returns [`Error::InvalidTime`] if `input` does not match `HH:MM`.
pub fn parse_time(input: &str) -> Result<Time> {
    Time::strptime("%H:%M", input).map_err(|_| Error::InvalidTime {
        input: input.to_owned(),
    })
}

/// An inclusive, validated calendar date range where `start <= end`.
///
/// # Examples
///
/// ```
/// use icl::model::DateRange;
/// use jiff::civil::Date;
///
/// let today = Date::new(2026, 3, 20).unwrap();
/// let week = DateRange::parse_with_today("week", today)?;
/// assert_eq!(week.start(), Date::new(2026, 3, 20).unwrap());
/// assert_eq!(week.end(), Date::new(2026, 3, 26).unwrap());
///
/// // Reversed ranges are rejected at construction time.
/// assert!(DateRange::parse_with_today("2026-03-25..2026-03-20", today).is_err());
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DateRange {
    start: Date,
    end: Date,
}

impl DateRange {
    /// Construct a validated inclusive date range (`start <= end`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidDateRange`] if `end < start`.
    pub fn new(start: Date, end: Date) -> Result<Self> {
        if end < start {
            return Err(Error::InvalidDateRange {
                input: format!("{start}..{end}"),
            });
        }
        Ok(Self { start, end })
    }

    /// Construct a single-day range covering `date`.
    #[must_use]
    pub const fn single(date: Date) -> Self {
        Self {
            start: date,
            end: date,
        }
    }

    /// Parse a date keyword (`today`, `tomorrow`, `week`), single date (`YYYY-MM-DD`),
    /// or inclusive range (`YYYY-MM-DD..YYYY-MM-DD`) relative to the system's current date.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidDate`] or [`Error::InvalidDateRange`] if parsing or
    /// range validation fails.
    pub fn parse(input: &str) -> Result<Self> {
        Self::parse_with_today(input, ZonedDateTime::now().date())
    }

    /// Parse a date keyword, single date, or inclusive range relative to an explicit
    /// `today` reference date.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidDate`] or [`Error::InvalidDateRange`] if parsing or
    /// range validation fails.
    pub fn parse_with_today(input: &str, today: Date) -> Result<Self> {
        match input {
            "today" => Ok(Self::single(today)),
            "tomorrow" => Ok(Self::single(today.tomorrow().unwrap_or(today))),
            "week" => {
                let end = today.checked_add(6.days()).unwrap_or(today);
                Ok(Self { start: today, end })
            }
            s => {
                if let Some((start_str, end_str)) = s.split_once("..") {
                    let start = parse_date(start_str)?;
                    let end = parse_date(end_str)?;
                    if end < start {
                        return Err(Error::InvalidDateRange {
                            input: s.to_owned(),
                        });
                    }
                    Ok(Self { start, end })
                } else {
                    Ok(Self::single(parse_date(s)?))
                }
            }
        }
    }

    /// Return the inclusive start date.
    #[must_use]
    pub const fn start(self) -> Date {
        self.start
    }

    /// Return the inclusive end date.
    #[must_use]
    pub const fn end(self) -> Date {
        self.end
    }
}

// ─── Event & Calendar Domain Types ────────────────────────────────────────────

/// Timing specification for an event, preventing partially specified timed events.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventSchedule {
    /// An all-day event spanning a single calendar date.
    AllDay {
        /// Event date.
        date: Date,
    },
    /// A timed event with explicit start/end times and a validated IANA timezone.
    Timed {
        /// Event date.
        date: Date,
        /// Start time in `timezone`.
        start: Time,
        /// End time in `timezone`.
        end: Time,
        /// Validated IANA timezone for `start` and `end`.
        timezone: IanaTimeZone,
    },
}

impl EventSchedule {
    /// Create an all-day schedule on `date`.
    #[must_use]
    pub const fn all_day(date: Date) -> Self {
        Self::AllDay { date }
    }

    /// Create a timed schedule on `date` from `start` to `end` in `timezone`.
    #[must_use]
    pub const fn timed(date: Date, start: Time, end: Time, timezone: IanaTimeZone) -> Self {
        Self::Timed {
            date,
            start,
            end,
            timezone,
        }
    }

    /// Build a schedule from optional start/end times, rejecting a half-specified pair.
    ///
    /// # Errors
    ///
    /// Returns [`Error::IncompleteTimeRange`] if only one of `start` or `end` is `Some`.
    pub fn from_parts(
        date: Date,
        start: Option<Time>,
        end: Option<Time>,
        timezone: Option<IanaTimeZone>,
    ) -> Result<Self> {
        match (start, end) {
            (Some(start), Some(end)) => Ok(Self::Timed {
                date,
                start,
                end,
                timezone: timezone.unwrap_or_else(IanaTimeZone::system),
            }),
            (None, None) => Ok(Self::AllDay { date }),
            _ => Err(Error::IncompleteTimeRange),
        }
    }

    /// Return the calendar date of this schedule.
    #[must_use]
    pub const fn date(&self) -> Date {
        match self {
            Self::AllDay { date } | Self::Timed { date, .. } => *date,
        }
    }
}

/// A parsed calendar event returned by CalDAV queries or iCalendar parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    /// Unique event identifier (`UID`).
    pub uid: EventUid,
    /// Event title (`SUMMARY`).
    pub summary: String,
    /// Normalized start timestamp (`YYYY-MM-DD` for all-day, ISO 8601 for timed).
    pub start: String,
    /// Normalized end timestamp (`YYYY-MM-DD` for all-day, ISO 8601 for timed).
    pub end: String,
    /// Name of the calendar containing this event.
    pub calendar: CalendarName,
    /// Event location (`LOCATION`), empty when unset.
    pub location: String,
    /// Event description (`DESCRIPTION`), empty when unset.
    pub description: String,
    /// Whether this event is an all-day event.
    pub all_day: bool,
    /// Optional reminder alarm offset before the event starts.
    pub alarm: Option<AlarmReminder>,
}

impl Event {
    /// Construct an [`Event`] with required core fields (location/description empty, no alarm).
    #[must_use]
    pub fn new(
        uid: EventUid,
        summary: impl Into<String>,
        start: impl Into<String>,
        end: impl Into<String>,
        calendar: CalendarName,
        all_day: bool,
    ) -> Self {
        Self {
            uid,
            summary: summary.into(),
            start: start.into(),
            end: end.into(),
            calendar,
            location: String::new(),
            description: String::new(),
            all_day,
            alarm: None,
        }
    }

    /// Attach a location to this event.
    #[must_use]
    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        self.location = location.into();
        self
    }

    /// Attach a description to this event.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Attach an alarm reminder to this event.
    #[must_use]
    pub const fn with_alarm(mut self, alarm: Option<AlarmReminder>) -> Self {
        self.alarm = alarm;
        self
    }
}

/// Basic metadata for a CalDAV calendar collection.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CalendarInfo {
    /// Human-readable display name of the calendar.
    pub name: CalendarName,
    /// CalDAV path or URL (`href`) for the calendar collection.
    pub href: String,
}

impl CalendarInfo {
    /// Construct calendar metadata from a validated name and CalDAV `href`.
    #[must_use]
    pub fn new(name: CalendarName, href: impl Into<String>) -> Self {
        Self {
            name,
            href: href.into(),
        }
    }
}

/// Parameters for creating a new calendar event.
///
/// # Examples
///
/// ```
/// use icl::model::{
///     AlarmReminder, CalendarName, CreateEventParams, EventSchedule, IanaTimeZone,
/// };
/// use jiff::civil::{Date, Time};
///
/// let schedule = EventSchedule::timed(
///     Date::new(2026, 3, 25).unwrap(),
///     Time::new(10, 0, 0, 0).unwrap(),
///     Time::new(11, 0, 0, 0).unwrap(),
///     IanaTimeZone::utc(),
/// );
/// let params = CreateEventParams::new("Standup", schedule, CalendarName::new("Work")?)
///     .with_location("Room A")
///     .with_alarm(AlarmReminder::minutes_before(15));
///
/// assert_eq!(params.title, "Standup");
/// assert_eq!(params.location.as_deref(), Some("Room A"));
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CreateEventParams {
    /// Event title (`SUMMARY`).
    pub title: String,
    /// All-day or timed event schedule.
    pub schedule: EventSchedule,
    /// Destination calendar name.
    pub calendar: CalendarName,
    /// Optional location (`LOCATION`).
    pub location: Option<String>,
    /// Optional description (`DESCRIPTION`).
    pub description: Option<String>,
    /// Optional caller-supplied event UID (auto-generated when `None`).
    pub uid: Option<EventUid>,
    /// Optional reminder alarm before the event.
    pub alarm: Option<AlarmReminder>,
    /// Optional RFC 5545 recurrence rule (`RRULE`).
    pub rrule: Option<RRule>,
}

impl CreateEventParams {
    /// Construct required parameters for creating a new calendar event.
    #[must_use]
    pub fn new(title: impl Into<String>, schedule: EventSchedule, calendar: CalendarName) -> Self {
        Self {
            title: title.into(),
            schedule,
            calendar,
            location: None,
            description: None,
            uid: None,
            alarm: None,
            rrule: None,
        }
    }

    /// Set the event location.
    #[must_use]
    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }

    /// Set the optional event location.
    #[must_use]
    pub fn with_optional_location(mut self, location: Option<String>) -> Self {
        self.location = location;
        self
    }

    /// Set the event description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Set the optional event description.
    #[must_use]
    pub fn with_optional_description(mut self, description: Option<String>) -> Self {
        self.description = description;
        self
    }

    /// Set an explicit UID instead of auto-generating a UUID v4.
    #[must_use]
    pub fn with_uid(mut self, uid: EventUid) -> Self {
        self.uid = Some(uid);
        self
    }

    /// Set an optional explicit UID.
    #[must_use]
    pub fn with_optional_uid(mut self, uid: Option<EventUid>) -> Self {
        self.uid = uid;
        self
    }

    /// Attach a reminder alarm before the event.
    #[must_use]
    pub const fn with_alarm(mut self, alarm: AlarmReminder) -> Self {
        self.alarm = Some(alarm);
        self
    }

    /// Attach an optional reminder alarm before the event.
    #[must_use]
    pub const fn with_optional_alarm(mut self, alarm: Option<AlarmReminder>) -> Self {
        self.alarm = alarm;
        self
    }

    /// Attach a recurrence rule (`RRULE`).
    #[must_use]
    pub fn with_rrule(mut self, rrule: RRule) -> Self {
        self.rrule = Some(rrule);
        self
    }

    /// Attach an optional recurrence rule (`RRULE`).
    #[must_use]
    pub fn with_optional_rrule(mut self, rrule: Option<RRule>) -> Self {
        self.rrule = rrule;
        self
    }
}

/// Parameters for updating an existing calendar event.
///
/// Any `None` field retains its current value from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdateEventParams {
    /// UID of the event to update.
    pub uid: EventUid,
    /// Calendar containing the event.
    pub calendar: CalendarName,
    /// Optional replacement title.
    pub title: Option<String>,
    /// Optional replacement date.
    pub date: Option<Date>,
    /// Optional replacement start time.
    pub start_time: Option<Time>,
    /// Optional replacement end time.
    pub end_time: Option<Time>,
    /// Optional replacement location.
    pub location: Option<String>,
    /// Optional replacement description.
    pub description: Option<String>,
    /// Optional replacement alarm reminder.
    pub alarm: Option<AlarmReminder>,
    /// Optional IANA timezone for timed events.
    pub timezone: Option<IanaTimeZone>,
}

impl UpdateEventParams {
    /// Construct an update request targeting `uid` in `calendar` with no fields modified yet.
    #[must_use]
    pub const fn new(uid: EventUid, calendar: CalendarName) -> Self {
        Self {
            uid,
            calendar,
            title: None,
            date: None,
            start_time: None,
            end_time: None,
            location: None,
            description: None,
            alarm: None,
            timezone: None,
        }
    }

    /// Replace the event title.
    #[must_use]
    pub fn with_title(mut self, title: Option<String>) -> Self {
        self.title = title;
        self
    }

    /// Replace the event date.
    #[must_use]
    pub const fn with_date(mut self, date: Option<Date>) -> Self {
        self.date = date;
        self
    }

    /// Replace the event start time.
    #[must_use]
    pub const fn with_start_time(mut self, start_time: Option<Time>) -> Self {
        self.start_time = start_time;
        self
    }

    /// Replace the event end time.
    #[must_use]
    pub const fn with_end_time(mut self, end_time: Option<Time>) -> Self {
        self.end_time = end_time;
        self
    }

    /// Replace the event location.
    #[must_use]
    pub fn with_location(mut self, location: Option<String>) -> Self {
        self.location = location;
        self
    }

    /// Replace the event description.
    #[must_use]
    pub fn with_description(mut self, description: Option<String>) -> Self {
        self.description = description;
        self
    }

    /// Replace the event reminder alarm.
    #[must_use]
    pub const fn with_alarm(mut self, alarm: Option<AlarmReminder>) -> Self {
        self.alarm = alarm;
        self
    }

    /// Set the IANA timezone used when serializing a timed event update.
    #[must_use]
    pub fn with_timezone(mut self, timezone: Option<IanaTimeZone>) -> Self {
        self.timezone = timezone;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calendar_name_validation_and_default() {
        assert_eq!(CalendarName::from_or_default("Work").unwrap(), "Work");
        assert_eq!(CalendarName::from_or_default("").unwrap(), "Home");
        assert_eq!(CalendarName::from_or_default("   ").unwrap(), "Home");
        assert!(matches!(
            CalendarName::new("  "),
            Err(Error::InvalidCalendarName { .. })
        ));
        assert!(matches!(
            CalendarName::new("Work\r\nEvil"),
            Err(Error::InvalidCalendarName { .. })
        ));
    }

    #[test]
    fn test_event_uid_validation() {
        let uid = EventUid::new("uid-123@example.com").unwrap();
        assert_eq!(uid, "uid-123@example.com");
        assert_ne!(EventUid::generate().as_str(), "");

        assert!(matches!(
            EventUid::new(""),
            Err(Error::InvalidEventUid { .. })
        ));
        assert!(matches!(
            EventUid::new("../other"),
            Err(Error::InvalidEventUid { .. })
        ));
        assert!(matches!(
            EventUid::new("bad\nuid"),
            Err(Error::InvalidEventUid { .. })
        ));
    }

    #[test]
    fn test_iana_timezone_resolve_and_validation() {
        assert_eq!(
            IanaTimeZone::resolve(Some("America/New_York")).unwrap(),
            "America/New_York"
        );
        assert_eq!(IanaTimeZone::resolve(Some("  UTC  ")).unwrap(), "UTC");
        assert_eq!(
            IanaTimeZone::resolve(Some("Etc/GMT+5")).unwrap(),
            "Etc/GMT+5"
        );
        assert_eq!(IanaTimeZone::resolve(None).unwrap(), IanaTimeZone::system());
        assert_eq!(
            IanaTimeZone::resolve(Some("")).unwrap(),
            IanaTimeZone::system()
        );
        assert_eq!(
            IanaTimeZone::resolve(Some("   ")).unwrap(),
            IanaTimeZone::system()
        );

        for invalid in [
            "America/New_York\r\nSUMMARY:Injected",
            "Bad;TZ",
            "Bad:TZ",
            "America/New York",
            "/UTC",
            "America//Los_Angeles",
            "../UTC",
        ] {
            assert!(
                matches!(
                    IanaTimeZone::resolve(Some(invalid)),
                    Err(Error::InvalidTimezone { .. })
                ),
                "expected InvalidTimezone for {invalid:?}"
            );
        }
    }

    #[test]
    fn test_rrule_validation() {
        assert_eq!(
            RRule::new("FREQ=WEEKLY;BYDAY=SA").unwrap().as_str(),
            "FREQ=WEEKLY;BYDAY=SA"
        );
        assert_eq!(
            RRule::new("RRULE:FREQ=DAILY;COUNT=5").unwrap().as_str(),
            "FREQ=DAILY;COUNT=5"
        );
        assert!(matches!(RRule::new(""), Err(Error::InvalidRRule { .. })));
        assert!(matches!(
            RRule::new("FREQ=DAILY\r\nSUMMARY:Injected"),
            Err(Error::InvalidRRule { .. })
        ));
    }

    #[test]
    fn test_date_range_keywords_and_ranges() {
        let today = Date::new(2026, 3, 20).unwrap();
        assert_eq!(
            DateRange::parse_with_today("today", today).unwrap(),
            DateRange::single(today)
        );
        assert_eq!(
            DateRange::parse_with_today("tomorrow", today).unwrap(),
            DateRange::single(Date::new(2026, 3, 21).unwrap())
        );
        assert_eq!(
            DateRange::parse_with_today("week", today).unwrap(),
            DateRange::new(today, Date::new(2026, 3, 26).unwrap()).unwrap()
        );
        assert_eq!(
            DateRange::parse_with_today("2026-03-20..2026-03-25", today).unwrap(),
            DateRange::new(
                Date::new(2026, 3, 20).unwrap(),
                Date::new(2026, 3, 25).unwrap()
            )
            .unwrap()
        );
        assert_eq!(
            DateRange::parse_with_today("2026-04-01", today).unwrap(),
            DateRange::single(Date::new(2026, 4, 1).unwrap())
        );
        assert!(matches!(
            DateRange::parse_with_today("2026-03-25..2026-03-20", today),
            Err(Error::InvalidDateRange { .. })
        ));
        assert!(matches!(
            DateRange::parse_with_today("not-a-date", today),
            Err(Error::InvalidDate { .. })
        ));
    }

    #[test]
    fn test_parse_time_and_schedule() {
        let start = parse_time("09:30").unwrap();
        assert_eq!(start, Time::new(9, 30, 0, 0).unwrap());
        assert!(matches!(
            parse_time("25:00"),
            Err(Error::InvalidTime { .. })
        ));
        assert!(matches!(parse_time("9am"), Err(Error::InvalidTime { .. })));

        let date = Date::new(2026, 3, 25).unwrap();
        assert!(matches!(
            EventSchedule::from_parts(date, Some(start), None, None),
            Err(Error::IncompleteTimeRange)
        ));
        assert!(matches!(
            EventSchedule::from_parts(date, None, Some(start), None),
            Err(Error::IncompleteTimeRange)
        ));
    }
}
