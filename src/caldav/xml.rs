//! Streaming WebDAV/CalDAV XML response parsers.

use quick_xml::{Reader, escape::unescape, events::Event as XmlEvent, name::QName};
use tracing::warn;

use crate::model::{CalendarInfo, CalendarName};

/// Extract the first non-empty `<href>` inside a `<container_tag>` element
/// (namespace-prefix agnostic).
pub(super) fn extract_nested_href(xml: &str, container_tag: &str) -> Option<String> {
    let mut reader = xml_reader(xml);
    let mut depth: usize = 0;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) => {
                let local = event.local_name();
                if depth == 0 {
                    if local.as_ref() == container_tag {
                        depth = 1;
                    }
                } else if local.as_ref() == "href" {
                    if let Some(href) = read_xml_text(&mut reader, event.name()) {
                        return Some(href);
                    }
                } else {
                    depth += 1;
                }
            }
            Ok(XmlEvent::End(event)) if depth > 0 => {
                if event.local_name().as_ref() == container_tag && depth == 1 {
                    depth = 0;
                } else {
                    depth = depth.saturating_sub(1);
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(error) => {
                warn!("Failed to parse XML while locating <{container_tag}>: {error}");
                break;
            }
            _ => {}
        }
    }

    None
}

/// Extract calendar collections from a `PROPFIND` multistatus response,
/// skipping system scheduling/notification endpoints.
pub(super) fn extract_calendars(xml: &str) -> Vec<CalendarInfo> {
    const SKIP: &[&str] = &["inbox", "outbox", "notification", "dropbox"];
    let mut results = Vec::new();
    let mut reader = xml_reader(xml);

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == "response" => {
                if let Some(cal) = parse_calendar_response(&mut reader)
                    && !SKIP.iter().any(|segment| cal.href.contains(segment))
                {
                    results.push(cal);
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(error) => {
                warn!("Failed to parse calendar XML: {error}");
                break;
            }
            _ => {}
        }
    }

    results
}

/// Extract raw `VCALENDAR` blocks from a CalDAV `REPORT` multistatus response.
pub(super) fn extract_calendar_data(xml: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut reader = xml_reader(xml);

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == "calendar-data" => {
                if let Some(data) = read_xml_text(&mut reader, event.name())
                    && data.contains("BEGIN:VCALENDAR")
                {
                    results.push(data);
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(error) => {
                warn!("Failed to parse calendar-data XML: {error}");
                break;
            }
            _ => {}
        }
    }

    results
}

fn parse_calendar_response(reader: &mut Reader<&[u8]>) -> Option<CalendarInfo> {
    let mut href = String::new();
    let mut display_name = String::new();
    let mut is_calendar = false;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == "href" => {
                if let Some(text) = read_xml_text(reader, event.name()) {
                    href = text;
                }
            }
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == "displayname" => {
                if let Some(text) = read_xml_text(reader, event.name()) {
                    display_name = text;
                }
            }
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == "resourcetype" => {
                is_calendar = contains_calendar_resource_type(reader) || is_calendar;
            }
            Ok(XmlEvent::Empty(event)) if event.local_name().as_ref() == "calendar" => {
                is_calendar = true;
            }
            Ok(XmlEvent::End(event)) if event.local_name().as_ref() == "response" => break,
            Ok(XmlEvent::Eof) => return None,
            Err(error) => {
                warn!("Failed to parse response XML: {error}");
                return None;
            }
            _ => {}
        }
    }

    if !is_calendar || href.is_empty() {
        return None;
    }

    if display_name.is_empty() {
        href.split('/')
            .rfind(|segment| !segment.is_empty())
            .unwrap_or("unknown")
            .clone_into(&mut display_name);
    }

    Some(CalendarInfo::new(
        CalendarName::from_parsed(display_name),
        href,
    ))
}

fn contains_calendar_resource_type(reader: &mut Reader<&[u8]>) -> bool {
    let mut is_calendar = false;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event) | XmlEvent::Empty(event))
                if event.local_name().as_ref() == "calendar" =>
            {
                is_calendar = true;
            }
            Ok(XmlEvent::End(event)) if event.local_name().as_ref() == "resourcetype" => break,
            Ok(XmlEvent::Eof) => break,
            Err(error) => {
                warn!("Failed to parse resourcetype XML: {error}");
                break;
            }
            _ => {}
        }
    }

    is_calendar
}

fn xml_reader(xml: &str) -> Reader<&[u8]> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    reader
}

/// Read the text content of an element, unwrapping CDATA or decoding XML entities.
fn read_xml_text(reader: &mut Reader<&[u8]>, end: QName<'_>) -> Option<String> {
    let raw = reader.read_text(end).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let decoded = if let Some(inner) = trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        inner.trim().to_owned()
    } else {
        match unescape(trimmed) {
            Ok(cow) => cow.trim().to_owned(),
            Err(_) => trimmed.to_owned(),
        }
    };

    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_nested_href_handles_arbitrary_prefixes() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/</D:href>
    <D:propstat>
      <D:prop>
        <D:current-user-principal>
          <D:href>/12345/principal/</D:href>
        </D:current-user-principal>
      </D:prop>
    </D:propstat>
  </D:response>
</D:multistatus>"#;

        assert_eq!(
            extract_nested_href(xml, "current-user-principal").as_deref(),
            Some("/12345/principal/")
        );
        assert_eq!(extract_nested_href(xml, "calendar-home-set"), None);
    }

    #[test]
    fn test_extract_calendars_skips_inbox_and_unescapes_displayname() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/home/inbox/</d:href>
    <d:propstat>
      <d:prop>
        <d:displayname>Inbox</d:displayname>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
      </d:prop>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/work/</d:href>
    <d:propstat>
      <d:prop>
        <d:displayname>R &amp; D</d:displayname>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
      </d:prop>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

        let cals = extract_calendars(xml);
        assert_eq!(
            cals,
            vec![CalendarInfo::new(
                CalendarName::new("R & D").unwrap(),
                "/work/"
            )]
        );
    }

    #[test]
    fn test_extract_calendar_data_handles_entities_and_cdata() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:propstat>
      <d:prop>
        <c:calendar-data>BEGIN:VCALENDAR&#10;BEGIN:VEVENT&#10;SUMMARY:A &amp; B&#10;END:VEVENT&#10;END:VCALENDAR</c:calendar-data>
      </d:prop>
    </d:propstat>
  </d:response>
  <d:response>
    <d:propstat>
      <d:prop>
        <c:calendar-data><![CDATA[BEGIN:VCALENDAR
BEGIN:VEVENT
SUMMARY:CDATA & Literal
END:VEVENT
END:VCALENDAR]]></c:calendar-data>
      </d:prop>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

        let blocks = extract_calendar_data(xml);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].contains("SUMMARY:A & B"));
        assert!(blocks[0].contains('\n'));
        assert!(blocks[1].contains("SUMMARY:CDATA & Literal"));
    }
}
