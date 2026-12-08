//! iCalendar parsing and generation utilities.

use anyhow::{Result, bail};
use chrono::{Local, NaiveDateTime, SecondsFormat, TimeZone, Timelike, Utc};
use tracing::warn;

use crate::caldav::{CreateEventParams, Event};

// ─── Timezone Resolution ──────────────────────────────────────────────────────

/// Return the system's local IANA timezone name, falling back to `"UTC"`.
pub fn system_timezone() -> String {
    match iana_time_zone::get_timezone() {
        Ok(tz) if !tz.trim().is_empty() => tz,
        Ok(_) => {
            warn!("System timezone lookup returned an empty value; falling back to UTC");
            "UTC".to_string()
        }
        Err(e) => {
            warn!("Could not determine system IANA timezone ({e}); falling back to UTC");
            "UTC".to_string()
        }
    }
}

/// Resolve an optional explicit IANA timezone (e.g. from `--tz` or `ICL_TZ`),
/// falling back to the system's local IANA timezone when unset or empty.
pub fn resolve_timezone(explicit: Option<&str>) -> Result<String> {
    if let Some(raw) = explicit {
        let tz = raw.trim();
        if !tz.is_empty() {
            if !is_valid_iana_tz_name(tz) {
                bail!(
                    "Invalid timezone '{tz}': expected an IANA timezone name such as 'America/New_York' or 'UTC'"
                );
            }
            return Ok(tz.to_string());
        }
    }
    Ok(system_timezone())
}

fn is_valid_iana_tz_name(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.starts_with('/')
        && !tz.ends_with('/')
        && !tz.contains("//")
        && !tz.contains("..")
        && tz
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
}

// ─── iCalendar Generation ─────────────────────────────────────────────────────

/// Build a VCALENDAR/VEVENT iCalendar string.
pub fn build_vevent(params: &CreateEventParams, uid: &str) -> String {
    let now = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();

    let (dtstart, dtend) =
        if let (Some(start_time), Some(end_time)) = (params.start_time, params.end_time) {
            let tz = params
                .timezone
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(system_timezone);
            let date_str = params.date.format("%Y%m%d");
            let start = format!(
                "DTSTART;TZID={tz}:{date_str}T{:02}{:02}00",
                start_time.hour(),
                start_time.minute()
            );
            let end = format!(
                "DTEND;TZID={tz}:{date_str}T{:02}{:02}00",
                end_time.hour(),
                end_time.minute()
            );
            (start, end)
        } else {
            let date_str = params.date.format("%Y%m%d").to_string();
            let next_day = params
                .date
                .succ_opt()
                .unwrap_or(params.date)
                .format("%Y%m%d")
                .to_string();
            (
                format!("DTSTART;VALUE=DATE:{date_str}"),
                format!("DTEND;VALUE=DATE:{next_day}"),
            )
        };

    let summary = escape_ical_text(&params.title);
    let location_line = params
        .location
        .as_deref()
        .filter(|l| !l.is_empty())
        .map(|l| format!("\r\nLOCATION:{}", escape_ical_text(l)))
        .unwrap_or_default();
    let description_line = params
        .description
        .as_deref()
        .filter(|d| !d.is_empty())
        .map(|d| format!("\r\nDESCRIPTION:{}", escape_ical_text(d)))
        .unwrap_or_default();

    let summary_line = fold_ical_line(&format!("SUMMARY:{summary}"));
    let loc_folded = if location_line.is_empty() {
        String::new()
    } else {
        format!(
            "\r\n{}",
            fold_ical_line(location_line.trim_start_matches("\r\n"))
        )
    };
    let desc_folded = if description_line.is_empty() {
        String::new()
    } else {
        format!(
            "\r\n{}",
            fold_ical_line(description_line.trim_start_matches("\r\n"))
        )
    };
    let rrule_line = params
        .rrule
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(|r| {
            let rule = if r.starts_with("RRULE:") {
                r.to_string()
            } else {
                format!("RRULE:{r}")
            };
            format!("\r\n{rule}")
        })
        .unwrap_or_default();
    let valarm_block = params
        .alarm
        .map(|m| format!("\r\n{}", build_valarm(m)))
        .unwrap_or_default();

    format!(
        "BEGIN:VCALENDAR\r\n\
         VERSION:2.0\r\n\
         PRODID:-//icl//iCloud CLI//EN\r\n\
         BEGIN:VEVENT\r\n\
         UID:{uid}\r\n\
         DTSTAMP:{now}\r\n\
         {dtstart}\r\n\
         {dtend}\r\n\
         {summary_line}{loc_folded}{desc_folded}{rrule_line}{valarm_block}\r\n\
         END:VEVENT\r\n\
         END:VCALENDAR\r\n"
    )
}

/// Build a VALARM DISPLAY component.
pub fn build_valarm(minutes: u32) -> String {
    format!(
        "BEGIN:VALARM\r\nTRIGGER:-PT{minutes}M\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nEND:VALARM"
    )
}

// ─── iCalendar Parsing ────────────────────────────────────────────────────────

/// Parse VEVENT blocks from iCalendar text into `Event` values (including UIDs).
pub fn parse_icalendar(ical_text: &str, calendar_name: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let mut in_vevent = false;
    let mut in_valarm = false;
    let mut uid = String::new();
    let mut summary = String::new();
    let mut dtstart = String::new();
    let mut dtend = String::new();
    let mut location = String::new();
    let mut description = String::new();
    let mut alarm_minutes: Option<u32> = None;

    let unfolded = unfold_lines(ical_text);

    for line in unfolded.lines() {
        match line {
            "BEGIN:VEVENT" => {
                in_vevent = true;
                uid.clear();
                summary.clear();
                dtstart.clear();
                dtend.clear();
                location.clear();
                description.clear();
                alarm_minutes = None;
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
                if !summary.is_empty() && !dtstart.is_empty() {
                    let start_norm = normalize_dt(&dtstart);
                    let end_norm = normalize_dt(if dtend.is_empty() { &dtstart } else { &dtend });
                    let all_day = start_norm.len() == 10; // YYYY-MM-DD only
                    events.push(Event {
                        uid: uid.clone(),
                        summary: summary.clone(),
                        start: start_norm,
                        end: end_norm,
                        calendar: calendar_name.to_string(),
                        location: location.clone(),
                        description: description.clone(),
                        all_day,
                        alarm_minutes,
                    });
                }
            }
            _ if in_vevent && in_valarm => {
                if let Some(value) = extract_prop(line, "TRIGGER") {
                    alarm_minutes = parse_trigger_minutes(&value);
                }
            }
            _ if in_vevent => {
                if let Some(value) = extract_prop(line, "UID") {
                    uid = value;
                } else if let Some(value) = extract_prop(line, "SUMMARY") {
                    summary = value;
                } else if let Some(value) = extract_prop(line, "DTSTART") {
                    dtstart = value;
                } else if let Some(value) = extract_prop(line, "DTEND") {
                    dtend = value;
                } else if let Some(value) = extract_prop(line, "LOCATION") {
                    location = value;
                } else if let Some(value) = extract_prop(line, "DESCRIPTION") {
                    description = value;
                }
            }
            _ => {}
        }
    }

    events
}

/// Extract minutes from a TRIGGER value (e.g., `"-PT30M"` -> `Some(30)`).
/// Returns `None` if parsing fails.
fn parse_trigger_minutes(trigger: &str) -> Option<u32> {
    // Supports "-PT30M" and "PT30M" formats
    let s = trigger.trim_start_matches('-');
    let s = s.strip_prefix("PT")?;
    let s = s.strip_suffix('M')?;
    s.parse::<u32>().ok()
}

// ─── Text Helpers ─────────────────────────────────────────────────────────────

/// RFC 5545 §3.1 line folding — fold lines exceeding 75 octets with CRLF + space.
fn fold_ical_line(line: &str) -> String {
    let bytes = line.as_bytes();
    if bytes.len() <= 75 {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len() + line.len() / 74 * 3);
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
    out
}

/// Unfold iCalendar folded lines (RFC 5545 §3.1).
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

/// Extract the value from a `PROPNAME[;params]:value` line.
pub fn extract_prop(line: &str, prop: &str) -> Option<String> {
    let prefix = line.get(..prop.len())?;
    if !prefix.eq_ignore_ascii_case(prop) {
        return None;
    }
    let rest = &line[prop.len()..];
    if !rest.starts_with(':') && !rest.starts_with(';') {
        return None;
    }
    rest.find(':').map(|index| {
        let value = rest[index + 1..].trim_end_matches(['\r', '\n']);
        unescape_ical_text(value)
    })
}

pub fn unescape_ical_text(value: &str) -> String {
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
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }

    out
}

fn escape_ical_text(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace(',', "\\,")
        .replace(';', "\\;")
}

/// Normalize a DTSTART/DTEND value to ISO 8601 format.
/// `20260301T090000Z` -> `2026-03-01T09:00:00Z`
/// `20260301` (all-day) -> `2026-03-01`
pub fn normalize_dt(dt: &str) -> String {
    let dt = dt.trim();
    if dt.len() == 8 && dt.chars().all(|ch| ch.is_ascii_digit()) {
        format!("{}-{}-{}", &dt[..4], &dt[4..6], &dt[6..8])
    } else {
        normalize_datetime_value(dt)
    }
}

fn normalize_datetime_value(dt: &str) -> String {
    if let Ok(datetime) = chrono::DateTime::parse_from_str(dt, "%Y%m%dT%H%M%S%z") {
        return datetime.to_rfc3339_opts(SecondsFormat::Secs, true);
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(dt, "%Y%m%dT%H%M%SZ") {
        return chrono::DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)
            .to_rfc3339_opts(SecondsFormat::Secs, true);
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(dt, "%Y%m%dT%H%M%S")
        && let Some(local_time) = Local.from_local_datetime(&naive).earliest()
    {
        return local_time.to_rfc3339_opts(SecondsFormat::Secs, true);
    }

    if dt.len() >= 15 && dt.contains('T') {
        let date = &dt[..8];
        let Some(t_index) = dt.find('T') else {
            return dt.to_string();
        };
        if t_index < 8 {
            return dt.to_string();
        }
        let time = &dt[t_index + 1..];
        let time_digits: String = time
            .chars()
            .filter(|ch| ch.is_ascii_digit())
            .take(6)
            .collect();
        if time_digits.len() < 6 {
            return dt.to_string();
        }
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

    dt.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn make_event_params(title: &str, date: NaiveDate) -> CreateEventParams {
        CreateEventParams {
            title: title.to_string(),
            date,
            start_time: None,
            end_time: None,
            calendar: "Home".to_string(),
            location: None,
            description: None,
            uid: None,
            alarm: None,
            rrule: None,
            timezone: None,
        }
    }

    #[test]
    fn test_build_vevent_all_day() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let params = make_event_params("Test Event", date);
        let ical = build_vevent(&params, "test-uid-123");

        assert!(ical.contains("DTSTART;VALUE=DATE:20260322"));
        assert!(ical.contains("DTEND;VALUE=DATE:20260323"));
        assert!(ical.contains("SUMMARY:Test Event"));
        assert!(ical.contains("UID:test-uid-123"));
    }

    #[test]
    fn test_build_vevent_timed_explicit_tz() {
        use chrono::NaiveTime;
        let date = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let mut params = make_event_params("Meeting", date);
        params.start_time = NaiveTime::from_hms_opt(16, 30, 0);
        params.end_time = NaiveTime::from_hms_opt(17, 30, 0);
        params.timezone = Some("Asia/Seoul".to_string());
        let ical = build_vevent(&params, "uid-456");

        assert!(ical.contains("DTSTART;TZID=Asia/Seoul:20260322T163000"));
        assert!(ical.contains("DTEND;TZID=Asia/Seoul:20260322T173000"));
    }

    #[test]
    fn test_build_vevent_timed_default_system_tz() {
        use chrono::NaiveTime;
        let date = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let mut params = make_event_params("Meeting", date);
        params.start_time = NaiveTime::from_hms_opt(16, 30, 0);
        params.end_time = NaiveTime::from_hms_opt(17, 30, 0);
        let ical = build_vevent(&params, "uid-default-tz");

        let expected_tz = system_timezone();
        assert!(!expected_tz.is_empty());
        assert!(ical.contains(&format!("DTSTART;TZID={expected_tz}:20260322T163000")));
        assert!(ical.contains(&format!("DTEND;TZID={expected_tz}:20260322T173000")));
    }

    #[test]
    fn test_resolve_timezone() {
        assert_eq!(
            resolve_timezone(Some("America/New_York")).unwrap(),
            "America/New_York"
        );
        assert_eq!(resolve_timezone(Some("  UTC  ")).unwrap(), "UTC");
        assert_eq!(resolve_timezone(Some("Etc/GMT+5")).unwrap(), "Etc/GMT+5");
        assert_eq!(resolve_timezone(None).unwrap(), system_timezone());
        assert_eq!(resolve_timezone(Some("")).unwrap(), system_timezone());
        assert_eq!(resolve_timezone(Some("   ")).unwrap(), system_timezone());

        assert!(resolve_timezone(Some("America/New_York\r\nSUMMARY:Injected")).is_err());
        assert!(resolve_timezone(Some("Bad;TZ")).is_err());
        assert!(resolve_timezone(Some("Bad:TZ")).is_err());
        assert!(resolve_timezone(Some("America/New York")).is_err());
        assert!(resolve_timezone(Some("/UTC")).is_err());
        assert!(resolve_timezone(Some("America//Los_Angeles")).is_err());
    }

    #[test]
    fn test_build_vevent_with_optional_fields() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let mut params = make_event_params("Team Lunch", date);
        params.location = Some("Cafe".to_string());
        params.description = Some("Bring ideas".to_string());
        let ical = build_vevent(&params, "uid-789");

        assert!(ical.contains("LOCATION:Cafe"));
        assert!(ical.contains("DESCRIPTION:Bring ideas"));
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

        let events = parse_icalendar(ical, "Work");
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

        let events = parse_icalendar(ical, "Home");
        assert_eq!(events.len(), 1);
        assert!(events[0].all_day);
        assert_eq!(events[0].start, "2026-03-22");
    }

    #[test]
    fn test_normalize_dt_all_day() {
        assert_eq!(normalize_dt("20260322"), "2026-03-22");
    }

    #[test]
    fn test_normalize_dt_utc() {
        assert_eq!(normalize_dt("20260322T090000Z"), "2026-03-22T09:00:00Z");
    }

    #[test]
    fn test_unescape_ical_text() {
        assert_eq!(unescape_ical_text("Hello\\, World"), "Hello, World");
        assert_eq!(unescape_ical_text("Line1\\nLine2"), "Line1\nLine2");
        assert_eq!(unescape_ical_text("Back\\\\slash"), "Back\\slash");
    }

    #[test]
    fn test_unfold_lines() {
        let folded = "SUMMARY:Long\r\n summary text";
        let unfolded = unfold_lines(folded);
        assert_eq!(unfolded, "SUMMARY:Longsummary text");
    }

    #[test]
    fn test_build_valarm() {
        let valarm = build_valarm(30);
        assert!(valarm.contains("TRIGGER:-PT30M"));
        assert!(valarm.contains("ACTION:DISPLAY"));
        assert!(valarm.contains("BEGIN:VALARM"));
        assert!(valarm.contains("END:VALARM"));
    }

    #[test]
    fn test_build_vevent_with_alarm() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let mut params = make_event_params("Doctor Appointment", date);
        params.alarm = Some(30);
        let ical = build_vevent(&params, "uid-alarm-test");

        assert!(ical.contains("BEGIN:VALARM"));
        assert!(ical.contains("TRIGGER:-PT30M"));
        assert!(ical.contains("ACTION:DISPLAY"));
        assert!(ical.contains("END:VALARM"));
    }

    #[test]
    fn test_build_vevent_with_rrule() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let mut params = make_event_params("Weekly Meeting", date);
        params.rrule = Some("FREQ=WEEKLY;BYDAY=SA;UNTIL=20260607T000000Z".to_string());
        let ical = build_vevent(&params, "uid-rrule");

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

        let events = parse_icalendar(ical, "Work");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].alarm_minutes, Some(30));
    }
}
