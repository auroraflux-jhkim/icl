//! iCalendar (RFC 5545) generation, parsing, line folding, and datetime normalization.

use std::borrow::Cow;
use std::fmt::Write as _;

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::fmt::strtime::BrokenDownTime;
use jiff::tz::{Offset, TimeZone};

use crate::model::{
    AlarmReminder, CalendarName, CreateEventParams, Event, EventSchedule, EventUid,
};

// ─── iCalendar Generation ─────────────────────────────────────────────────────

/// Build an RFC 5545 `VCALENDAR`/`VEVENT` payload from validated event parameters.
///
/// # Examples
///
/// ```
/// use icl::ical::{build_vevent, parse_icalendar};
/// use icl::model::{CalendarName, CreateEventParams, EventSchedule, EventUid};
/// use jiff::civil::Date;
///
/// let calendar = CalendarName::new("Home")?;
/// let schedule = EventSchedule::all_day(Date::new(2026, 3, 22).unwrap());
/// let params = CreateEventParams::new("Holiday", schedule, calendar.clone());
/// let uid = EventUid::new("holiday-2026")?;
///
/// let ical = build_vevent(&params, &uid);
/// let events = parse_icalendar(&ical, &calendar);
/// assert_eq!(events.len(), 1);
/// assert_eq!(events[0].summary, "Holiday");
/// assert!(events[0].all_day);
/// # Ok::<(), icl::Error>(())
/// ```
#[must_use]
pub fn build_vevent(params: &CreateEventParams, uid: &EventUid) -> String {
    let mut out = String::with_capacity(512);
    out.push_str(
        "BEGIN:VCALENDAR\r\n\
         VERSION:2.0\r\n\
         PRODID:-//icl//iCloud CLI//EN\r\n\
         BEGIN:VEVENT\r\n\
         UID:",
    );
    out.push_str(uid.as_str());

    let now = TimeZone::UTC.to_datetime(Timestamp::now());
    let _ = write!(
        out,
        "\r\nDTSTAMP:{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        now.year(),
        now.month(),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );

    match &params.schedule {
        EventSchedule::Timed {
            date,
            start,
            end,
            timezone,
        } => {
            let y = date.year();
            let m = date.month();
            let d = date.day();
            let tz = timezone.as_str();
            let _ = write!(
                out,
                "\r\nDTSTART;TZID={tz}:{y:04}{m:02}{d:02}T{:02}{:02}00\r\n\
                 DTEND;TZID={tz}:{y:04}{m:02}{d:02}T{:02}{:02}00",
                start.hour(),
                start.minute(),
                end.hour(),
                end.minute(),
            );
        }
        EventSchedule::AllDay { date } => {
            let next = date.tomorrow().unwrap_or(*date);
            let _ = write!(
                out,
                "\r\nDTSTART;VALUE=DATE:{:04}{:02}{:02}\r\n\
                 DTEND;VALUE=DATE:{:04}{:02}{:02}",
                date.year(),
                date.month(),
                date.day(),
                next.year(),
                next.month(),
                next.day(),
            );
        }
    }

    write_folded_text_prop(&mut out, "SUMMARY", &params.title);

    if let Some(loc) = params.location.as_deref().filter(|l| !l.is_empty()) {
        write_folded_text_prop(&mut out, "LOCATION", loc);
    }
    if let Some(desc) = params.description.as_deref().filter(|d| !d.is_empty()) {
        write_folded_text_prop(&mut out, "DESCRIPTION", desc);
    }
    if let Some(rrule) = &params.rrule {
        out.push_str("\r\nRRULE:");
        out.push_str(rrule.as_str());
    }
    if let Some(alarm) = params.alarm {
        out.push_str("\r\n");
        write_valarm(&mut out, alarm);
    }

    out.push_str("\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
    out
}

/// Build an RFC 5545 `VALARM` display component.
///
/// # Examples
///
/// ```
/// use icl::ical::build_valarm;
/// use icl::model::AlarmReminder;
///
/// let valarm = build_valarm(AlarmReminder::minutes_before(30));
/// assert!(valarm.contains("TRIGGER:-PT30M"));
/// ```
#[must_use]
pub fn build_valarm(alarm: AlarmReminder) -> String {
    let mut out = String::with_capacity(88);
    write_valarm(&mut out, alarm);
    out
}

fn write_valarm(out: &mut String, alarm: AlarmReminder) {
    let minutes = alarm.as_minutes();
    let _ = write!(
        out,
        "BEGIN:VALARM\r\nTRIGGER:-PT{minutes}M\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nEND:VALARM"
    );
}

fn write_folded_text_prop(out: &mut String, prop_name: &str, value: &str) {
    out.push_str("\r\n");
    let escaped = escape_ical_text(value);
    let total_len = prop_name.len() + 1 + escaped.len();
    if total_len <= 75 {
        out.push_str(prop_name);
        out.push(':');
        out.push_str(&escaped);
        return;
    }

    let mut line = String::with_capacity(total_len);
    line.push_str(prop_name);
    line.push(':');
    line.push_str(&escaped);
    write_folded_line(out, &line);
}

// ─── iCalendar Parsing ────────────────────────────────────────────────────────

/// Parse `VEVENT` blocks from iCalendar text into [`Event`] values.
///
/// # Examples
///
/// ```
/// use icl::ical::parse_icalendar;
/// use icl::model::CalendarName;
///
/// let ical = "BEGIN:VCALENDAR\r\n\
/// BEGIN:VEVENT\r\n\
/// UID:ev-1\r\n\
/// SUMMARY:Standup\r\n\
/// DTSTART:20260322T090000Z\r\n\
/// DTEND:20260322T093000Z\r\n\
/// END:VEVENT\r\n\
/// END:VCALENDAR";
///
/// let events = parse_icalendar(ical, &CalendarName::new("Work")?);
/// assert_eq!(events.len(), 1);
/// assert_eq!(events[0].uid, "ev-1");
/// assert_eq!(events[0].start, "2026-03-22T09:00:00Z");
/// # Ok::<(), icl::Error>(())
/// ```
#[must_use]
pub fn parse_icalendar(ical_text: &str, calendar_name: &CalendarName) -> Vec<Event> {
    let mut events = Vec::new();
    let mut in_vevent = false;
    let mut in_valarm = false;
    let mut uid = String::new();
    let mut summary = String::new();
    let mut dtstart: Option<&str> = None;
    let mut dtend: Option<&str> = None;
    let mut location = String::new();
    let mut description = String::new();
    let mut alarm: Option<AlarmReminder> = None;

    let unfolded = unfold_lines_cow(ical_text);

    for line in unfolded.lines() {
        let line = line.trim_end_matches('\r');
        match line {
            "BEGIN:VEVENT" => {
                in_vevent = true;
                in_valarm = false;
                uid.clear();
                summary.clear();
                dtstart = None;
                dtend = None;
                location.clear();
                description.clear();
                alarm = None;
            }
            "BEGIN:VALARM" if in_vevent => {
                in_valarm = true;
            }
            "END:VALARM" if in_vevent => {
                in_valarm = false;
            }
            "END:VEVENT" if in_vevent => {
                in_vevent = false;
                in_valarm = false;
                if !summary.is_empty()
                    && let Some(raw_start) = dtstart
                    && !raw_start.is_empty()
                {
                    let start_norm = normalize_dt(raw_start);
                    let end_norm = match dtend {
                        Some(raw_end) if !raw_end.is_empty() => normalize_dt(raw_end),
                        _ => start_norm.clone(),
                    };
                    let all_day = start_norm.len() == 10; // YYYY-MM-DD only
                    events.push(
                        Event::new(
                            EventUid::from_parsed(std::mem::take(&mut uid)),
                            std::mem::take(&mut summary),
                            start_norm,
                            end_norm,
                            calendar_name.clone(),
                            all_day,
                        )
                        .with_location(std::mem::take(&mut location))
                        .with_description(std::mem::take(&mut description))
                        .with_alarm(alarm),
                    );
                }
            }
            _ if in_vevent => {
                let Some((prop_name, raw_value)) = split_prop_line(line) else {
                    continue;
                };
                if in_valarm {
                    if prop_name.eq_ignore_ascii_case("TRIGGER") {
                        alarm = parse_trigger_minutes(raw_value).map(AlarmReminder::minutes_before);
                    }
                } else if prop_name.eq_ignore_ascii_case("UID") {
                    uid = unescape_ical_text(raw_value);
                } else if prop_name.eq_ignore_ascii_case("SUMMARY") {
                    summary = unescape_ical_text(raw_value);
                } else if prop_name.eq_ignore_ascii_case("DTSTART") {
                    dtstart = Some(raw_value);
                } else if prop_name.eq_ignore_ascii_case("DTEND") {
                    dtend = Some(raw_value);
                } else if prop_name.eq_ignore_ascii_case("LOCATION") {
                    location = unescape_ical_text(raw_value);
                } else if prop_name.eq_ignore_ascii_case("DESCRIPTION") {
                    description = unescape_ical_text(raw_value);
                }
            }
            _ => {}
        }
    }

    events
}

/// Split `PROPNAME[;params]:value` into `("PROPNAME", "value")`.
fn split_prop_line(line: &str) -> Option<(&str, &str)> {
    let colon = line.find(':')?;
    let header = &line[..colon];
    let prop_name = match header.find(';') {
        Some(semi) => &header[..semi],
        None => header,
    };
    let value = line[colon + 1..].trim_end_matches(['\r', '\n']);
    Some((prop_name, value))
}

/// Extract minutes from a `TRIGGER` value (e.g., `"-PT30M"` -> `Some(30)`).
fn parse_trigger_minutes(trigger: &str) -> Option<u32> {
    let s = trigger.trim_start_matches('-');
    let s = s.strip_prefix("PT")?;
    let s = s.strip_suffix('M')?;
    s.parse::<u32>().ok()
}

// ─── Text Helpers ─────────────────────────────────────────────────────────────

/// RFC 5545 §3.1 line folding — write `line` folded at 75 octets with CRLF + space.
fn write_folded_line(out: &mut String, line: &str) {
    let mut pos = 0;
    while pos < line.len() {
        let max_chunk = if pos == 0 { 75 } else { 74 };
        let mut end = (pos + max_chunk).min(line.len());
        // Align to a UTF-8 char boundary
        while end < line.len() && !line.is_char_boundary(end) {
            end -= 1;
        }
        if pos > 0 {
            out.push_str("\r\n ");
        }
        out.push_str(&line[pos..end]);
        pos = end;
    }
}

/// Unfold iCalendar folded lines (RFC 5545 §3.1), avoiding allocation when no
/// continuation lines are present.
fn unfold_lines_cow(text: &str) -> Cow<'_, str> {
    if !text.contains("\n ")
        && !text.contains("\n\t")
        && !text.starts_with(' ')
        && !text.starts_with('\t')
    {
        return Cow::Borrowed(text);
    }
    Cow::Owned(unfold_lines(text))
}

/// Unfold RFC 5545 §3.1 folded iCalendar lines.
///
/// # Examples
///
/// ```
/// use icl::ical::unfold_lines;
///
/// assert_eq!(unfold_lines("SUMMARY:Long\r\n summary"), "SUMMARY:Longsummary");
/// ```
#[must_use]
pub fn unfold_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            out.push_str(line.trim_start_matches([' ', '\t']));
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    out
}

/// Unescape RFC 5545 text escapes (`\\n`, `\\,`, `\\;`, `\\\\`).
///
/// # Examples
///
/// ```
/// use icl::ical::unescape_ical_text;
///
/// assert_eq!(unescape_ical_text("Hello\\, World\\nNext"), "Hello, World\nNext");
/// ```
#[must_use]
pub fn unescape_ical_text(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_owned();
    }

    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();

    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }

        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(',') => out.push(','),
            Some(';') => out.push(';'),
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }

    out
}

fn escape_ical_text(value: &str) -> Cow<'_, str> {
    if !value
        .bytes()
        .any(|b| matches!(b, b'\\' | b'\n' | b',' | b';'))
    {
        return Cow::Borrowed(value);
    }

    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            other => out.push(other),
        }
    }
    Cow::Owned(out)
}

// ─── Datetime Normalization ───────────────────────────────────────────────────

/// Normalize an iCalendar `DTSTART`/`DTEND` value to ISO 8601 format.
///
/// - `20260301T090000Z` -> `2026-03-01T09:00:00Z`
/// - `20260301` (all-day) -> `2026-03-01`
///
/// # Examples
///
/// ```
/// use icl::ical::normalize_dt;
///
/// assert_eq!(normalize_dt("20260322"), "2026-03-22");
/// assert_eq!(normalize_dt("20260322T090000Z"), "2026-03-22T09:00:00Z");
/// assert_eq!(normalize_dt("20260322T090000+0900"), "2026-03-22T09:00:00+09:00");
/// ```
#[must_use]
pub fn normalize_dt(dt: &str) -> String {
    let dt = dt.trim();
    let bytes = dt.as_bytes();

    // Fast path: YYYYMMDD (all-day)
    if bytes.len() == 8 && bytes.iter().all(u8::is_ascii_digit) {
        let buf = [
            bytes[0], bytes[1], bytes[2], bytes[3], b'-', bytes[4], bytes[5], b'-', bytes[6],
            bytes[7],
        ];
        return ascii_bytes_to_string(&buf);
    }

    // Fast path: YYYYMMDDTHHMMSSZ (UTC)
    if bytes.len() == 16
        && bytes[8] == b'T'
        && bytes[15] == b'Z'
        && parse_compact_datetime(&bytes[..15]).is_some()
    {
        let buf = [
            bytes[0], bytes[1], bytes[2], bytes[3], b'-', bytes[4], bytes[5], b'-', bytes[6],
            bytes[7], b'T', bytes[9], bytes[10], b':', bytes[11], bytes[12], b':', bytes[13],
            bytes[14], b'Z',
        ];
        return ascii_bytes_to_string(&buf);
    }

    // Fast path: YYYYMMDDTHHMMSS (floating/local)
    if bytes.len() == 15
        && bytes[8] == b'T'
        && let Some(civil) = parse_compact_datetime(bytes)
        && let Ok(zoned) = TimeZone::system()
            .to_ambiguous_zoned_datetime(civil)
            .earlier()
    {
        return format_rfc3339_secs(zoned.datetime(), zoned.offset());
    }

    // Offset-qualified datetime: YYYYMMDDTHHMMSS±HHMM (or ±HH:MM)
    if let Ok(tm) = BrokenDownTime::parse("%Y%m%dT%H%M%S%z", dt)
        && let (Ok(civil), Some(offset)) = (tm.to_datetime(), tm.offset())
    {
        return format_rfc3339_secs(civil, offset);
    }

    // Best-effort fallback for non-standard `YYYYMMDDT...` strings
    if let Some(t_index) = dt.find('T')
        && t_index >= 8
        && let Some(date) = dt.get(..8)
        && date.bytes().all(|b| b.is_ascii_digit())
    {
        let time = &dt[t_index + 1..];
        let time_digits: String = time.chars().filter(char::is_ascii_digit).take(6).collect();
        if time_digits.len() == 6 {
            let tz = if dt.ends_with('Z') { "Z" } else { "" };
            return format!(
                "{}-{}-{}T{}:{}:{}{}",
                &date[..4],
                &date[4..6],
                &date[6..8],
                &time_digits[..2],
                &time_digits[2..4],
                &time_digits[4..6],
                tz
            );
        }
    }

    dt.to_owned()
}

fn ascii_bytes_to_string(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        out.push(char::from(b));
    }
    out
}

/// Parse 15 ASCII bytes `YYYYMMDDTHHMMSS` into a validated `jiff::civil::DateTime`.
fn parse_compact_datetime(bytes: &[u8]) -> Option<DateTime> {
    if bytes.len() != 15 || bytes[8] != b'T' {
        return None;
    }
    let year = parse_4_digits(&bytes[0..4])?;
    let month = parse_2_digits(&bytes[4..6])?;
    let day = parse_2_digits(&bytes[6..8])?;
    let hour = parse_2_digits(&bytes[9..11])?;
    let minute = parse_2_digits(&bytes[11..13])?;
    let second = parse_2_digits(&bytes[13..15])?;
    DateTime::new(year, month, day, hour, minute, second, 0).ok()
}

fn parse_4_digits(b: &[u8]) -> Option<i16> {
    if b.len() != 4 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        i16::from(b[0] - b'0') * 1000
            + i16::from(b[1] - b'0') * 100
            + i16::from(b[2] - b'0') * 10
            + i16::from(b[3] - b'0'),
    )
}

fn parse_2_digits(b: &[u8]) -> Option<i8> {
    if b.len() != 2 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let tens = i8::try_from(b[0] - b'0').ok()?;
    let ones = i8::try_from(b[1] - b'0').ok()?;
    Some(tens * 10 + ones)
}

fn format_rfc3339_secs(dt: DateTime, offset: Offset) -> String {
    let mut out = String::with_capacity(25);
    let _ = write!(
        out,
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    );
    let secs = offset.seconds();
    if secs == 0 {
        out.push('Z');
    } else {
        let sign = if secs < 0 { '-' } else { '+' };
        let abs = secs.unsigned_abs();
        let hours = abs / 3600;
        let mins = (abs % 3600) / 60;
        let _ = write!(out, "{sign}{hours:02}:{mins:02}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IanaTimeZone, RRule};
    use jiff::civil::{Date, Time};

    fn make_all_day_params(title: &str, date: Date) -> CreateEventParams {
        CreateEventParams::new(
            title,
            EventSchedule::all_day(date),
            CalendarName::default_home(),
        )
    }

    #[test]
    fn test_build_vevent_all_day() {
        let date = Date::new(2026, 3, 22).unwrap();
        let params = make_all_day_params("Test Event", date);
        let uid = EventUid::new("test-uid-123").unwrap();
        let ical = build_vevent(&params, &uid);

        assert!(ical.contains("DTSTART;VALUE=DATE:20260322"));
        assert!(ical.contains("DTEND;VALUE=DATE:20260323"));
        assert!(ical.contains("SUMMARY:Test Event"));
        assert!(ical.contains("UID:test-uid-123"));
    }

    #[test]
    fn test_build_vevent_timed_explicit_tz() {
        let date = Date::new(2026, 3, 22).unwrap();
        let schedule = EventSchedule::timed(
            date,
            Time::new(16, 30, 0, 0).unwrap(),
            Time::new(17, 30, 0, 0).unwrap(),
            IanaTimeZone::parse("Asia/Seoul").unwrap(),
        );
        let params = CreateEventParams::new("Meeting", schedule, CalendarName::default_home());
        let uid = EventUid::new("uid-456").unwrap();
        let ical = build_vevent(&params, &uid);

        assert!(ical.contains("DTSTART;TZID=Asia/Seoul:20260322T163000"));
        assert!(ical.contains("DTEND;TZID=Asia/Seoul:20260322T173000"));
    }

    #[test]
    fn test_build_vevent_timed_default_system_tz() {
        let date = Date::new(2026, 3, 22).unwrap();
        let schedule = EventSchedule::from_parts(
            date,
            Some(Time::new(16, 30, 0, 0).unwrap()),
            Some(Time::new(17, 30, 0, 0).unwrap()),
            None,
        )
        .unwrap();
        let params = CreateEventParams::new("Meeting", schedule, CalendarName::default_home());
        let uid = EventUid::new("uid-default-tz").unwrap();
        let ical = build_vevent(&params, &uid);

        let expected_tz = IanaTimeZone::system();
        assert_ne!(expected_tz.as_str(), "");
        assert!(ical.contains(&format!("DTSTART;TZID={expected_tz}:20260322T163000")));
        assert!(ical.contains(&format!("DTEND;TZID={expected_tz}:20260322T173000")));
    }

    #[test]
    fn test_build_vevent_with_optional_fields() {
        let date = Date::new(2026, 3, 22).unwrap();
        let params = make_all_day_params("Team Lunch", date)
            .with_location("Cafe")
            .with_description("Bring ideas");
        let uid = EventUid::new("uid-789").unwrap();
        let ical = build_vevent(&params, &uid);

        assert!(ical.contains("LOCATION:Cafe"));
        assert!(ical.contains("DESCRIPTION:Bring ideas"));
    }

    #[test]
    fn test_build_vevent_folds_long_utf8_lines_and_roundtrips() {
        let date = Date::new(2026, 3, 22).unwrap();
        let long_desc = "Agenda, items; ".repeat(10) + "日本語テキスト\nSecond line\\end";
        let params = make_all_day_params("Long Title", date).with_description(long_desc.clone());
        let uid = EventUid::new("uid-fold").unwrap();
        let ical = build_vevent(&params, &uid);

        // Every physical line should be <= 75 bytes (for folded text properties)
        for line in ical.split("\r\n") {
            assert!(line.len() <= 75, "line exceeded 75 octets: {line}");
        }

        let events = parse_icalendar(&ical, &CalendarName::new("Work").unwrap());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].description, long_desc);
    }

    #[test]
    fn test_parse_icalendar_extracts_uid() {
        let ical = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
UID:my-unique-id\r\n\
SUMMARY:Meeting\r\n\
DTSTART:20260322T090000Z\r\n\
DTEND:20260322T100000Z\r\n\
END:VEVENT\r\n\
END:VCALENDAR";

        let events = parse_icalendar(ical, &CalendarName::new("Work").unwrap());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].uid, "my-unique-id");
        assert_eq!(events[0].summary, "Meeting");
        assert!(!events[0].all_day);
    }

    #[test]
    fn test_parse_icalendar_all_day_event() {
        let ical = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
UID:allday-id\r\n\
SUMMARY:Holiday\r\n\
DTSTART;VALUE=DATE:20260322\r\n\
DTEND;VALUE=DATE:20260323\r\n\
END:VEVENT\r\n\
END:VCALENDAR";

        let events = parse_icalendar(ical, &CalendarName::default_home());
        assert_eq!(events.len(), 1);
        assert!(events[0].all_day);
        assert_eq!(events[0].start, "2026-03-22");
    }

    #[test]
    fn test_normalize_dt_variants() {
        assert_eq!(normalize_dt("20260322"), "2026-03-22");
        assert_eq!(normalize_dt("20260322T090000Z"), "2026-03-22T09:00:00Z");
        assert_eq!(
            normalize_dt("20260322T090000+0900"),
            "2026-03-22T09:00:00+09:00"
        );
        assert_eq!(normalize_dt("20260322T090000+0000"), "2026-03-22T09:00:00Z");
        // Floating local datetime formats with valid RFC 3339 offset (never bracketed TZ)
        let local = normalize_dt("20260322T090000");
        assert!(local.starts_with("2026-03-22T09:00:00"));
        assert!(!local.contains('['));
        // Non-ASCII invalid input must not panic
        assert_eq!(normalize_dt("가나다라T1234567890"), "가나다라T1234567890");
    }

    #[test]
    fn test_unescape_ical_text() {
        assert_eq!(unescape_ical_text("Hello\\, World"), "Hello, World");
        assert_eq!(unescape_ical_text("Line1\\nLine2"), "Line1\nLine2");
        assert_eq!(unescape_ical_text("Back\\\\slash"), "Back\\slash");
        assert_eq!(unescape_ical_text("Plain text"), "Plain text");
    }

    #[test]
    fn test_unfold_lines() {
        let folded = "SUMMARY:Long\r\n summary text";
        let unfolded = unfold_lines(folded);
        assert_eq!(unfolded, "SUMMARY:Longsummary text");
    }

    #[test]
    fn test_build_valarm() {
        let valarm = build_valarm(AlarmReminder::minutes_before(30));
        assert!(valarm.contains("TRIGGER:-PT30M"));
        assert!(valarm.contains("ACTION:DISPLAY"));
        assert!(valarm.contains("BEGIN:VALARM"));
        assert!(valarm.contains("END:VALARM"));
    }

    #[test]
    fn test_build_vevent_with_alarm() {
        let date = Date::new(2026, 3, 22).unwrap();
        let params = make_all_day_params("Doctor Appointment", date)
            .with_alarm(AlarmReminder::minutes_before(30));
        let uid = EventUid::new("uid-alarm-test").unwrap();
        let ical = build_vevent(&params, &uid);

        assert!(ical.contains("BEGIN:VALARM"));
        assert!(ical.contains("TRIGGER:-PT30M"));
        assert!(ical.contains("ACTION:DISPLAY"));
        assert!(ical.contains("END:VALARM"));
    }

    #[test]
    fn test_build_vevent_with_rrule() {
        let date = Date::new(2026, 3, 22).unwrap();
        let params = make_all_day_params("Weekly Meeting", date)
            .with_rrule(RRule::new("FREQ=WEEKLY;BYDAY=SA;UNTIL=20260607T000000Z").unwrap());
        let uid = EventUid::new("uid-rrule").unwrap();
        let ical = build_vevent(&params, &uid);

        assert!(ical.contains("RRULE:FREQ=WEEKLY;BYDAY=SA;UNTIL=20260607T000000Z"));
    }

    #[test]
    fn test_parse_icalendar_with_alarm() {
        let ical = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
UID:alarm-uid\r\n\
SUMMARY:Meeting\r\n\
DTSTART:20260322T090000Z\r\n\
DTEND:20260322T100000Z\r\n\
BEGIN:VALARM\r\n\
TRIGGER:-PT30M\r\n\
ACTION:DISPLAY\r\n\
DESCRIPTION:Reminder\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
END:VCALENDAR";

        let events = parse_icalendar(ical, &CalendarName::new("Work").unwrap());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].alarm, Some(AlarmReminder::minutes_before(30)));
    }
}
