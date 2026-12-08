use crate::caldav::{CalendarInfo, Event};
use chrono::NaiveDate;
use serde_json::{Value, json};

pub fn format_calendars(calendars: &[CalendarInfo], format: &str) -> String {
    match format {
        "text" => {
            let mut out = String::from("Calendars:\n");
            for c in calendars {
                out.push_str(&format!("  • {}\n", c.name));
            }
            out.trim_end().to_string()
        }
        _ => serde_json::to_string_pretty(&json!({
            "ok": true,
            "calendars": calendars.iter().map(|c| json!({"name": c.name, "href": c.href})).collect::<Vec<_>>()
        }))
        .unwrap(),
    }
}

pub fn format_events(events: &[Event], format: &str) -> String {
    match format {
        "text" => format_events_text(events),
        _ => serde_json::to_string_pretty(&json!({
            "ok": true,
            "events": events.iter().map(event_to_json).collect::<Vec<_>>()
        }))
        .unwrap(),
    }
}

pub fn format_event(event: &Event, format: &str) -> String {
    match format {
        "text" => format_single_event_text(event),
        _ => serde_json::to_string_pretty(&json!({"ok": true, "event": event_to_json(event)}))
            .unwrap(),
    }
}

pub fn format_created(uid: &str, format: &str) -> String {
    match format {
        "text" => format!("Created event: {uid}"),
        _ => serde_json::to_string_pretty(&json!({"ok": true, "uid": uid})).unwrap(),
    }
}

pub fn format_ok(format: &str) -> String {
    match format {
        "text" => "OK".to_string(),
        _ => serde_json::to_string_pretty(&json!({"ok": true})).unwrap(),
    }
}

pub fn format_error(err: &str, format: &str) -> String {
    match format {
        "text" => format!("Error: {err}"),
        _ => serde_json::to_string_pretty(&json!({"ok": false, "error": err})).unwrap(),
    }
}

fn event_to_json(e: &Event) -> Value {
    json!({
        "uid": e.uid,
        "summary": e.summary,
        "start": e.start,
        "end": e.end,
        "calendar": e.calendar,
        "location": e.location,
        "description": e.description,
        "all_day": e.all_day,
    })
}

fn format_events_text(events: &[Event]) -> String {
    if events.is_empty() {
        return "No events.".to_string();
    }

    // Group by date prefix
    let mut grouped: Vec<(String, Vec<&Event>)> = Vec::new();
    for event in events {
        let date_key = event.start.get(..10).unwrap_or(&event.start).to_string();
        if let Some(group) = grouped.iter_mut().find(|(d, _)| d == &date_key) {
            group.1.push(event);
        } else {
            grouped.push((date_key, vec![event]));
        }
    }

    let mut out = String::new();
    for (date_str, day_events) in &grouped {
        let label = format_date_label(date_str);
        out.push_str(&format!("📅 {label}\n\n"));
        for e in day_events {
            out.push_str(&format_event_line(e));
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn format_date_label(date_str: &str) -> String {
    if let Ok(d) = date_str.parse::<NaiveDate>() {
        let weekday = d.format("%a").to_string();
        format!("{date_str} ({weekday})")
    } else {
        date_str.to_string()
    }
}

fn format_event_line(e: &Event) -> String {
    let time_col = if e.all_day {
        "All day".to_string()
    } else {
        let start = e.start.get(11..16).unwrap_or("??:??");
        let end = e.end.get(11..16).unwrap_or("??:??");
        format!("{start}-{end}")
    };

    let location = if e.location.is_empty() {
        String::new()
    } else {
        format!("  📍 {}", e.location)
    };

    format!(
        "  {:<13}  {:<22}  [{:<12}]{}\n",
        time_col, e.summary, e.calendar, location
    )
}

fn format_single_event_text(e: &Event) -> String {
    let mut out = String::new();
    out.push_str(&format!("UID:      {}\n", e.uid));
    out.push_str(&format!("Title:    {}\n", e.summary));
    out.push_str(&format!("Start:    {}\n", e.start));
    out.push_str(&format!("End:      {}\n", e.end));
    out.push_str(&format!("Calendar: {}\n", e.calendar));
    if !e.location.is_empty() {
        out.push_str(&format!("Location: {}\n", e.location));
    }
    if !e.description.is_empty() {
        out.push_str(&format!("Notes:    {}\n", e.description));
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event(all_day: bool) -> Event {
        Event {
            uid: "uid-1".to_string(),
            summary: "Team Sync".to_string(),
            start: if all_day {
                "2026-03-25".to_string()
            } else {
                "2026-03-25T10:00:00Z".to_string()
            },
            end: if all_day {
                "2026-03-26".to_string()
            } else {
                "2026-03-25T11:00:00Z".to_string()
            },
            calendar: "Work".to_string(),
            location: "Room A".to_string(),
            description: "Weekly agenda".to_string(),
            all_day,
            alarm_minutes: Some(15),
        }
    }

    #[test]
    fn test_format_calendars_json_and_text() {
        let cals = vec![CalendarInfo {
            name: "Home".to_string(),
            href: "/home/".to_string(),
        }];

        let json_out: Value = serde_json::from_str(&format_calendars(&cals, "json")).unwrap();
        assert_eq!(json_out["ok"], true);
        assert_eq!(json_out["calendars"][0]["name"], "Home");

        let text_out = format_calendars(&cals, "text");
        assert!(text_out.contains("Calendars:"));
        assert!(text_out.contains("Home"));
    }

    #[test]
    fn test_format_events_text_all_day_and_timed() {
        let events = vec![sample_event(true), sample_event(false)];
        let text_out = format_events(&events, "text");
        assert!(text_out.contains("2026-03-25 (Wed)"));
        assert!(text_out.contains("All day"));
        assert!(text_out.contains("10:00-11:00"));
        assert!(text_out.contains("Room A"));
    }

    #[test]
    fn test_format_error_json_and_text() {
        let json_out: Value = serde_json::from_str(&format_error("boom", "json")).unwrap();
        assert_eq!(json_out["ok"], false);
        assert_eq!(json_out["error"], "boom");
        assert_eq!(format_error("boom", "text"), "Error: boom");
    }
}
