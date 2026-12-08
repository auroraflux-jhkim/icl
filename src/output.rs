//! Output formatting for JSON (default) and human-readable text modes.

use std::collections::HashMap;
use std::fmt::Write as _;

use jiff::civil::Date;
use serde::{Serialize, Serializer};

use crate::model::{CalendarInfo, Event, EventUid};

/// Output representation mode for CLI responses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OutputFormat {
    /// Machine-readable pretty-printed JSON.
    #[default]
    Json,
    /// Human-readable terminal text.
    Text,
}

// ─── JSON Payloads ────────────────────────────────────────────────────────────
//
// Field order matches `serde_json::Map` alphabetical key ordering so output is
// byte-for-byte identical to `serde_json::json!` formatting while avoiding
// intermediate `serde_json::Value` and `Vec` allocations.

struct CalendarSlice<'a>(&'a [CalendarInfo]);

impl Serialize for CalendarSlice<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|c| CalendarJson {
            href: &c.href,
            name: c.name.as_str(),
        }))
    }
}

#[derive(Serialize)]
struct CalendarJson<'a> {
    href: &'a str,
    name: &'a str,
}

#[derive(Serialize)]
struct CalendarsResponse<'a> {
    calendars: CalendarSlice<'a>,
    ok: bool,
}

#[derive(Serialize)]
struct EventJson<'a> {
    all_day: bool,
    calendar: &'a str,
    description: &'a str,
    end: &'a str,
    location: &'a str,
    start: &'a str,
    summary: &'a str,
    uid: &'a str,
}

impl<'a> From<&'a Event> for EventJson<'a> {
    fn from(e: &'a Event) -> Self {
        Self {
            all_day: e.all_day,
            calendar: e.calendar.as_str(),
            description: &e.description,
            end: &e.end,
            location: &e.location,
            start: &e.start,
            summary: &e.summary,
            uid: e.uid.as_str(),
        }
    }
}

struct EventSlice<'a>(&'a [Event]);

impl Serialize for EventSlice<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(EventJson::from))
    }
}

#[derive(Serialize)]
struct EventsResponse<'a> {
    events: EventSlice<'a>,
    ok: bool,
}

#[derive(Serialize)]
struct SingleEventResponse<'a> {
    event: EventJson<'a>,
    ok: bool,
}

#[derive(Serialize)]
struct CreatedResponse<'a> {
    ok: bool,
    uid: &'a str,
}

#[derive(Serialize)]
struct OkResponse {
    ok: bool,
}

#[derive(Serialize)]
struct ErrorResponse<'a> {
    error: &'a str,
    ok: bool,
}

fn to_pretty_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|e| {
        format!("{{\n  \"error\": \"serialization failed: {e}\",\n  \"ok\": false\n}}")
    })
}

// ─── Public Formatters ────────────────────────────────────────────────────────

/// Format a slice of calendars as pretty JSON or human-readable text.
///
/// # Examples
///
/// ```
/// use icl::model::{CalendarInfo, CalendarName};
/// use icl::output::{OutputFormat, format_calendars};
///
/// let calendars = [CalendarInfo::new(CalendarName::new("Home")?, "/home/")];
/// assert_eq!(
///     format_calendars(&calendars, OutputFormat::Text),
///     "Calendars:\n  • Home"
/// );
/// # Ok::<(), icl::Error>(())
/// ```
#[must_use]
pub fn format_calendars(calendars: &[CalendarInfo], format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => {
            let mut out = String::with_capacity(11 + calendars.len() * 24);
            out.push_str("Calendars:\n");
            for c in calendars {
                let _ = writeln!(out, "  • {}", c.name);
            }
            out.truncate(out.trim_end().len());
            out
        }
        OutputFormat::Json => to_pretty_json(&CalendarsResponse {
            calendars: CalendarSlice(calendars),
            ok: true,
        }),
    }
}

/// Format a slice of events as pretty JSON or date-grouped text.
///
/// # Examples
///
/// ```
/// use icl::output::{OutputFormat, format_events};
///
/// assert_eq!(format_events(&[], OutputFormat::Text), "No events.");
/// ```
#[must_use]
pub fn format_events(events: &[Event], format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => format_events_text(events),
        OutputFormat::Json => to_pretty_json(&EventsResponse {
            events: EventSlice(events),
            ok: true,
        }),
    }
}

/// Format a single event as pretty JSON or key-value text.
#[must_use]
pub fn format_event(event: &Event, format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => format_single_event_text(event),
        OutputFormat::Json => to_pretty_json(&SingleEventResponse {
            event: EventJson::from(event),
            ok: true,
        }),
    }
}

/// Format an event-creation response containing the created [`EventUid`].
#[must_use]
pub fn format_created(uid: &EventUid, format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => format!("Created event: {uid}"),
        OutputFormat::Json => to_pretty_json(&CreatedResponse {
            ok: true,
            uid: uid.as_str(),
        }),
    }
}

/// Format a generic success acknowledgement (`"OK"` or `{"ok": true}`).
#[must_use]
pub fn format_ok(format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => "OK".to_owned(),
        OutputFormat::Json => to_pretty_json(&OkResponse { ok: true }),
    }
}

/// Format an error message as pretty JSON or prefixed text.
#[must_use]
pub fn format_error(err: &str, format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => format!("Error: {err}"),
        OutputFormat::Json => to_pretty_json(&ErrorResponse {
            error: err,
            ok: false,
        }),
    }
}

// ─── Text Formatting Helpers ──────────────────────────────────────────────────

fn format_events_text(events: &[Event]) -> String {
    if events.is_empty() {
        return "No events.".to_owned();
    }

    // Group by date prefix (preserving first-seen order).
    // Fast-path the common sorted case by checking the last group before consulting the map.
    let mut grouped: Vec<(&str, Vec<&Event>)> = Vec::new();
    let mut index_by_date: HashMap<&str, usize> = HashMap::new();
    for event in events {
        let date_key = event.start.get(..10).unwrap_or(&event.start);
        if let Some((last_date, last_events)) = grouped.last_mut()
            && *last_date == date_key
        {
            last_events.push(event);
            continue;
        }
        if let Some(&idx) = index_by_date.get(date_key) {
            grouped[idx].1.push(event);
        } else {
            let idx = grouped.len();
            index_by_date.insert(date_key, idx);
            grouped.push((date_key, vec![event]));
        }
    }

    let mut out = String::with_capacity(events.len() * 80);
    for (date_str, day_events) in &grouped {
        write_date_header(&mut out, date_str);
        for e in day_events {
            write_event_line(&mut out, e);
        }
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    out
}

fn write_date_header(out: &mut String, date_str: &str) {
    if let Ok(d) = Date::strptime("%Y-%m-%d", date_str) {
        let _ = writeln!(out, "📅 {date_str} ({})\n", d.strftime("%a"));
    } else {
        let _ = writeln!(out, "📅 {date_str}\n");
    }
}

fn write_event_line(out: &mut String, e: &Event) {
    let mut time_buf = [0u8; 11];
    let time_col: &str = if e.all_day {
        "All day"
    } else {
        let start = e.start.get(11..16).unwrap_or("??:??");
        let end = e.end.get(11..16).unwrap_or("??:??");
        if start.len() == 5 && end.len() == 5 {
            time_buf[..5].copy_from_slice(start.as_bytes());
            time_buf[5] = b'-';
            time_buf[6..11].copy_from_slice(end.as_bytes());
            std::str::from_utf8(&time_buf).unwrap_or("??:??-??:??")
        } else {
            "??:??-??:??"
        }
    };

    let _ = write!(
        out,
        "  {time_col:<13}  {:<22}  [{:<12}]",
        e.summary, e.calendar
    );
    if !e.location.is_empty() {
        let _ = write!(out, "  📍 {}", e.location);
    }
    out.push('\n');
}

fn format_single_event_text(e: &Event) -> String {
    let mut out =
        String::with_capacity(128 + e.summary.len() + e.location.len() + e.description.len());
    let _ = writeln!(out, "UID:      {}", e.uid);
    let _ = writeln!(out, "Title:    {}", e.summary);
    let _ = writeln!(out, "Start:    {}", e.start);
    let _ = writeln!(out, "End:      {}", e.end);
    let _ = writeln!(out, "Calendar: {}", e.calendar);
    if !e.location.is_empty() {
        let _ = writeln!(out, "Location: {}", e.location);
    }
    if !e.description.is_empty() {
        let _ = writeln!(out, "Notes:    {}", e.description);
    }
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AlarmReminder, CalendarName};
    use serde_json::{Value, json};

    fn sample_event(all_day: bool) -> Event {
        Event::new(
            EventUid::new("uid-1").unwrap(),
            "Team Sync",
            if all_day {
                "2026-03-25"
            } else {
                "2026-03-25T10:00:00Z"
            },
            if all_day {
                "2026-03-26"
            } else {
                "2026-03-25T11:00:00Z"
            },
            CalendarName::new("Work").unwrap(),
            all_day,
        )
        .with_location("Room A")
        .with_description("Weekly agenda")
        .with_alarm(Some(AlarmReminder::minutes_before(15)))
    }

    #[test]
    fn test_format_calendars_json_and_text() {
        let cals = vec![CalendarInfo::new(CalendarName::default_home(), "/home/")];

        let expected_json = serde_json::to_string_pretty(&json!({
            "ok": true,
            "calendars": [{"name": "Home", "href": "/home/"}]
        }))
        .unwrap();
        assert_eq!(format_calendars(&cals, OutputFormat::Json), expected_json);

        let text_out = format_calendars(&cals, OutputFormat::Text);
        assert_eq!(text_out, "Calendars:\n  • Home");
    }

    #[test]
    fn test_format_events_json_matches_schema_and_omits_alarm() {
        let ev = sample_event(false);
        let actual = format_events(std::slice::from_ref(&ev), OutputFormat::Json);
        let expected = serde_json::to_string_pretty(&json!({
            "ok": true,
            "events": [{
                "uid": "uid-1",
                "summary": "Team Sync",
                "start": "2026-03-25T10:00:00Z",
                "end": "2026-03-25T11:00:00Z",
                "calendar": "Work",
                "location": "Room A",
                "description": "Weekly agenda",
                "all_day": false
            }]
        }))
        .unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_events_text_all_day_and_timed() {
        let events = vec![sample_event(true), sample_event(false)];
        let text_out = format_events(&events, OutputFormat::Text);
        assert!(text_out.contains("2026-03-25 (Wed)"));
        assert!(text_out.contains("All day"));
        assert!(text_out.contains("10:00-11:00"));
        assert!(text_out.contains("Room A"));
    }

    #[test]
    fn test_format_events_text_empty_and_unsorted_groups() {
        assert_eq!(format_events(&[], OutputFormat::Text), "No events.");

        let mut e1 = sample_event(false);
        e1.start = "2026-03-25T10:00:00Z".to_owned();
        let mut e2 = sample_event(false);
        e2.start = "2026-03-26T09:00:00Z".to_owned();
        let mut e3 = sample_event(false);
        e3.start = "2026-03-25T14:00:00Z".to_owned();
        e3.summary = "Later Sync".to_owned();

        let text = format_events(&[e1, e2, e3], OutputFormat::Text);
        // 2026-03-25 should appear only once even when events are not contiguous
        assert_eq!(text.matches("2026-03-25 (Wed)").count(), 1);
        assert!(text.contains("Later Sync"));
        assert!(text.contains("2026-03-26 (Thu)"));
    }

    #[test]
    fn test_format_single_event_and_status_responses() {
        let ev = sample_event(false);
        let single_json: Value =
            serde_json::from_str(&format_event(&ev, OutputFormat::Json)).unwrap();
        assert_eq!(single_json["ok"], true);
        assert_eq!(single_json["event"]["uid"], "uid-1");

        let single_text = format_event(&ev, OutputFormat::Text);
        assert!(single_text.contains("UID:      uid-1"));
        assert!(single_text.contains("Location: Room A"));
        assert!(single_text.contains("Notes:    Weekly agenda"));

        let uid = EventUid::new("abc").unwrap();
        assert_eq!(
            format_created(&uid, OutputFormat::Text),
            "Created event: abc"
        );
        assert_eq!(
            format_created(&uid, OutputFormat::Json),
            serde_json::to_string_pretty(&json!({"ok": true, "uid": "abc"})).unwrap()
        );
        assert_eq!(format_ok(OutputFormat::Text), "OK");
        assert_eq!(
            format_ok(OutputFormat::Json),
            serde_json::to_string_pretty(&json!({"ok": true})).unwrap()
        );
    }

    #[test]
    fn test_format_error_json_and_text() {
        let json_out: Value =
            serde_json::from_str(&format_error("boom", OutputFormat::Json)).unwrap();
        assert_eq!(json_out["ok"], false);
        assert_eq!(json_out["error"], "boom");
        assert_eq!(format_error("boom", OutputFormat::Text), "Error: boom");
    }
}
