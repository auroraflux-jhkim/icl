//! CalDAV client — iCloud Calendar CRUD.
//!
//! Reads credentials from `ICLOUD_CALDAV_USERNAME`/`ICLOUD_CALDAV_PASSWORD`,
//! falling back to the 1Password CLI if unset. Discovers the principal and
//! calendar-home via `PROPFIND`, and fetches events via `REPORT`.

use anyhow::{Result, bail};
use chrono::{Local, NaiveDate, NaiveTime, TimeZone, Utc};
use quick_xml::{Reader, events::Event as XmlEvent, name::QName};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use std::process::Command as StdCommand;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::ical::{build_vevent, parse_icalendar};

const CALDAV_ENTRY: &str = "https://caldav.icloud.com/";
const TIMEOUT_SECS: u64 = 30;

// ─── Public Types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub uid: String,
    pub summary: String,
    pub start: String,
    pub end: String,
    pub calendar: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alarm_minutes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarInfo {
    pub name: String,
    pub href: String,
}

#[derive(Debug, Clone)]
pub struct CreateEventParams {
    pub title: String,
    pub date: NaiveDate,
    pub start_time: Option<NaiveTime>,
    pub end_time: Option<NaiveTime>,
    pub calendar: String,
    pub location: Option<String>,
    pub description: Option<String>,
    pub uid: Option<String>,
    pub alarm: Option<u32>,
    pub rrule: Option<String>,
    pub timezone: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateEventParams {
    pub uid: String,
    pub calendar: String,
    pub title: Option<String>,
    pub date: Option<NaiveDate>,
    pub start_time: Option<Option<NaiveTime>>,
    pub end_time: Option<Option<NaiveTime>>,
    pub location: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub alarm: Option<Option<u32>>,
    pub timezone: Option<String>,
}

// ─── Client ───────────────────────────────────────────────────────────────────

pub struct CalDavClient {
    client: Client,
    username: String,
    password: String,
    entry: String,
    calendars_cache: Vec<(String, String)>,
}

impl CalDavClient {
    /// Load credentials from environment variables (with 1Password fallback)
    /// and automatically discover the principal and calendar-home.
    pub async fn from_env() -> Result<Self> {
        let username = std::env::var("ICLOUD_CALDAV_USERNAME").ok();
        let password = std::env::var("ICLOUD_CALDAV_PASSWORD").ok();
        match (username, password) {
            (Some(u), Some(p)) if !u.is_empty() && !p.is_empty() => {
                let client = build_client()?;
                Self::from_credentials_with_client(client, u, p, CALDAV_ENTRY).await
            }
            _ => {
                warn!("ICLOUD_CALDAV_USERNAME/PASSWORD not set, falling back to 1Password");
                Self::from_1password().await
            }
        }
    }

    async fn from_1password() -> Result<Self> {
        // Optional fallback: read credentials with the 1Password CLI.
        // Set ICL_OP_USERNAME_REF and ICL_OP_PASSWORD_REF to op:// references,
        // and provide a service account token via OP_SERVICE_ACCOUNT_TOKEN
        // or ~/.config/op/service-account-token.
        let username_ref = std::env::var("ICL_OP_USERNAME_REF").map_err(|_| {
            anyhow::anyhow!("set ICLOUD_CALDAV_USERNAME/ICLOUD_CALDAV_PASSWORD, or ICL_OP_USERNAME_REF/ICL_OP_PASSWORD_REF for 1Password")
        })?;
        let password_ref = std::env::var("ICL_OP_PASSWORD_REF")
            .map_err(|_| anyhow::anyhow!("ICL_OP_PASSWORD_REF is not set"))?;
        let token = match std::env::var("OP_SERVICE_ACCOUNT_TOKEN") {
            Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => {
                let token_path = home_dir().join(".config/op/service-account-token");
                std::fs::read_to_string(&token_path)
                    .map_err(|e| {
                        anyhow::anyhow!("could not read 1Password token ({token_path:?}): {e}")
                    })?
                    .trim()
                    .to_string()
            }
        };

        let username = op_read_sync(&username_ref, &token)?;
        let password = op_read_sync(&password_ref, &token)?;
        let client = build_client()?;
        Self::from_credentials_with_client(client, username, password, CALDAV_ENTRY).await
    }

    async fn from_credentials_with_client(
        client: Client,
        username: String,
        password: String,
        entry: &str,
    ) -> Result<Self> {
        info!("iCloud CalDAV: discovering principal");
        let principal_url = discover_principal(&client, &username, &password, entry).await?;
        debug!("principal_url={principal_url}");

        let calendar_home =
            discover_calendar_home(&client, &username, &password, &principal_url, entry).await?;
        debug!("calendar_home={calendar_home}");

        let calendars_cache =
            list_calendars(&client, &username, &password, entry, &calendar_home).await?;
        debug!("Loaded {} calendars into cache", calendars_cache.len());

        Ok(Self {
            client,
            username,
            password,
            entry: entry.to_string(),
            calendars_cache,
        })
    }

    /// Return all calendars (cached during initialization).
    pub fn calendars(&self) -> Vec<CalendarInfo> {
        self.calendars_cache
            .iter()
            .map(|(name, href)| CalendarInfo {
                name: name.clone(),
                href: href.clone(),
            })
            .collect()
    }

    /// Fetch events in a date range. Queries all calendars when `calendar` is `None`.
    pub async fn events_in_range(
        &self,
        start: NaiveDate,
        end: NaiveDate,
        calendar: Option<&str>,
    ) -> Result<Vec<Event>> {
        let all_cals = self.calendars_cache.clone();
        debug!("Found {} calendars", all_cals.len());

        let target_cals: Vec<_> = if let Some(cal_name) = calendar {
            all_cals
                .into_iter()
                .filter(|(name, _)| name == cal_name)
                .collect()
        } else {
            all_cals
        };

        let mut all_events: Vec<Event> = Vec::new();
        for (name, href) in &target_cals {
            match fetch_events(
                &self.client,
                &self.username,
                &self.password,
                &self.entry,
                href,
                name,
                start,
                end,
            )
            .await
            {
                Ok(events) => {
                    debug!("Calendar '{name}': {} events", events.len());
                    all_events.extend(events);
                }
                Err(e) => warn!("Failed to fetch calendar '{name}': {e}"),
            }
        }

        all_events.sort_by(|a, b| a.start.cmp(&b.start));
        Ok(all_events)
    }

    fn find_calendar_href(&self, calendar: &str) -> Result<String> {
        self.calendars_cache
            .iter()
            .find(|(name, _)| name == calendar)
            .map(|(_, href)| href.clone())
            .ok_or_else(|| {
                if self.calendars_cache.is_empty() {
                    anyhow::anyhow!("Calendar '{calendar}' not found")
                } else {
                    let available: Vec<&str> = self
                        .calendars_cache
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .collect();
                    anyhow::anyhow!(
                        "Calendar '{calendar}' not found (available: {})",
                        available.join(", ")
                    )
                }
            })
    }

    fn event_url(&self, calendar_href: &str, uid: &str) -> String {
        let base = absolute_url(&self.entry, calendar_href);
        format!("{}/{uid}.ics", base.trim_end_matches('/'))
    }

    /// Fetch a single event by UID.
    pub async fn get_event(&self, uid: &str, calendar: &str) -> Result<Option<Event>> {
        let calendar_href = self.find_calendar_href(calendar)?;
        let url = self.event_url(&calendar_href, uid);

        let resp = self
            .client
            .get(&url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .await?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        validate_caldav_status(resp.status(), "GET", &url)?;

        let body = resp.text().await?;
        let events = parse_icalendar(&body, calendar);
        Ok(events.into_iter().find(|e| e.uid == uid))
    }

    /// Create an event. Generates a UUID if `uid` is omitted and returns the created UID.
    pub async fn create_event(&self, params: CreateEventParams) -> Result<String> {
        let uid = params
            .uid
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let calendar_href = self.find_calendar_href(&params.calendar)?;

        let ical = build_vevent(&params, &uid);
        let event_url = self.event_url(&calendar_href, &uid);

        let resp = self
            .client
            .put(&event_url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Content-Type", "text/calendar; charset=utf-8")
            .header("If-None-Match", "*")
            .body(ical)
            .send()
            .await?;

        let status = resp.status();
        if status.is_success() {
            info!(
                "CalDAV: created event '{}' ({}), calendar={}",
                params.title,
                params.date.format("%Y%m%d"),
                params.calendar
            );
            Ok(uid)
        } else {
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "CalDAV PUT failed ({}): {}",
                status.as_u16(),
                body.chars().take(500).collect::<String>()
            )
        }
    }

    /// Update an existing event (GET -> merge changes -> PUT).
    ///
    /// Limitation: extended iCalendar properties such as `RRULE`, `EXDATE`, and
    /// non-minute `VALARM` triggers are not preserved; updating a recurring event
    /// drops its recurrence rule. Intended for simple single events.
    pub async fn update_event(&self, params: UpdateEventParams) -> Result<()> {
        // Fetch existing event
        let existing = self
            .get_event(&params.uid, &params.calendar)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Event not found — uid={}, calendar={}",
                    params.uid,
                    params.calendar
                )
            })?;

        // Rebuild CreateEventParams from existing values
        let title = params.title.unwrap_or(existing.summary);
        let date = params.date.unwrap_or_else(|| {
            existing
                .start
                .get(..10)
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .unwrap_or_else(|| Local::now().date_naive())
        });

        let start_time = match params.start_time {
            Some(t) => t,
            None if !existing.all_day => parse_naive_time_from_iso(&existing.start),
            None => None,
        };

        let end_time = match params.end_time {
            Some(t) => t,
            None if !existing.all_day => parse_naive_time_from_iso(&existing.end),
            None => None,
        };

        let location = match params.location {
            Some(l) => l,
            None => Some(existing.location).filter(|s| !s.is_empty()),
        };

        let description = match params.description {
            Some(d) => d,
            None => Some(existing.description).filter(|s| !s.is_empty()),
        };

        let alarm = match params.alarm {
            Some(a) => a,
            None => existing.alarm_minutes,
        };

        let create_params = CreateEventParams {
            title,
            date,
            start_time,
            end_time,
            calendar: params.calendar.clone(),
            location,
            description,
            uid: Some(params.uid.clone()),
            alarm,
            rrule: None,
            timezone: params.timezone,
        };

        let ical = build_vevent(&create_params, &params.uid);

        let calendar_href = self.find_calendar_href(&params.calendar)?;
        let event_url = self.event_url(&calendar_href, &params.uid);

        let resp = self
            .client
            .put(&event_url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Content-Type", "text/calendar; charset=utf-8")
            .body(ical)
            .send()
            .await?;

        let status = resp.status();
        if status.is_success() {
            info!("CalDAV: updated event — uid={}", params.uid);
            Ok(())
        } else {
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "CalDAV PUT (update) failed ({}): {}",
                status.as_u16(),
                body.chars().take(500).collect::<String>()
            )
        }
    }

    /// Delete an event.
    pub async fn delete_event(&self, uid: &str, calendar: &str) -> Result<()> {
        let calendar_href = self.find_calendar_href(calendar)?;
        let event_url = self.event_url(&calendar_href, uid);

        let resp = self
            .client
            .delete(&event_url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .await?;

        let status = resp.status();
        if status.is_success() {
            info!("CalDAV: deleted event — uid={uid}, calendar={calendar}");
            Ok(())
        } else if status == reqwest::StatusCode::NOT_FOUND {
            warn!("CalDAV DELETE: event not found (already deleted?) — uid={uid}");
            Ok(())
        } else {
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "CalDAV DELETE failed ({}): {}",
                status.as_u16(),
                body.chars().take(500).collect::<String>()
            )
        }
    }
}

// ─── CalDAV Discovery ─────────────────────────────────────────────────────────

async fn discover_principal(
    client: &Client,
    username: &str,
    password: &str,
    entry: &str,
) -> Result<String> {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:current-user-principal />
  </d:prop>
</d:propfind>"#;

    let resp = propfind(client, username, password, entry, body, "0").await?;

    // Extract only the href inside current-user-principal (excluding the entry URL itself)
    let after_principal = resp.find("current-user-principal").and_then(|index| {
        let tail = &resp[index..];
        tail.find("<d:href>")
            .or_else(|| tail.find("<href>"))
            .or_else(|| tail.find("<href "))
            .map(|offset| index + offset)
    });

    if let Some(start) = after_principal
        && let Some(content) = extract_tag_text(&resp[start..], "href").into_iter().next()
        && !content.is_empty()
    {
        return Ok(content);
    }

    bail!(
        "Could not find principal href\nraw: {}",
        resp.chars().take(500).collect::<String>()
    )
}

async fn discover_calendar_home(
    client: &Client,
    username: &str,
    password: &str,
    principal_url: &str,
    entry: &str,
) -> Result<String> {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <c:calendar-home-set />
  </d:prop>
</d:propfind>"#;

    let url = absolute_url(entry, principal_url);
    let resp = propfind(client, username, password, &url, body, "0").await?;

    let after_home = resp.find("calendar-home-set").and_then(|index| {
        let tail = &resp[index..];
        tail.find("<d:href>")
            .or_else(|| tail.find("<href>"))
            .or_else(|| tail.find("<href "))
            .map(|offset| index + offset)
    });

    if let Some(start) = after_home
        && let Some(content) = extract_tag_text(&resp[start..], "href").into_iter().next()
        && !content.is_empty()
    {
        return Ok(absolute_url(entry, &content));
    }

    bail!(
        "Could not find calendar-home-set href\nraw: {}",
        resp.chars().take(500).collect::<String>()
    )
}

// ─── Calendar List ────────────────────────────────────────────────────────────

async fn list_calendars(
    client: &Client,
    username: &str,
    password: &str,
    entry: &str,
    calendar_home: &str,
) -> Result<Vec<(String, String)>> {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <d:displayname />
    <d:resourcetype />
  </d:prop>
</d:propfind>"#;

    let url = absolute_url(entry, calendar_home);
    let resp = propfind(client, username, password, &url, body, "1").await?;
    Ok(extract_calendars(&resp))
}

// ─── Event Fetch ──────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn fetch_events(
    client: &Client,
    username: &str,
    password: &str,
    entry: &str,
    calendar_href: &str,
    calendar_name: &str,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<Event>> {
    let (start_str, end_str) = build_caldav_time_range(start, end)?;

    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <c:calendar-data>
      <c:expand start="{start_str}" end="{end_str}" />
    </c:calendar-data>
  </d:prop>
  <c:filter>
    <c:comp-filter name="VCALENDAR">
      <c:comp-filter name="VEVENT">
        <c:time-range start="{start_str}" end="{end_str}" />
      </c:comp-filter>
    </c:comp-filter>
  </c:filter>
</c:calendar-query>"#
    );

    let url = absolute_url(entry, calendar_href);
    let resp = caldav_report(client, username, password, &url, &body).await?;

    let ical_blocks = extract_calendar_data(&resp);
    let mut events = Vec::new();
    for ical in ical_blocks {
        events.extend(parse_icalendar(&ical, calendar_name));
    }
    Ok(events)
}

// ─── HTTP Helpers ─────────────────────────────────────────────────────────────

async fn propfind(
    client: &Client,
    username: &str,
    password: &str,
    url: &str,
    body: &str,
    depth: &str,
) -> Result<String> {
    let method = Method::from_bytes(b"PROPFIND").unwrap();
    let resp = client
        .request(method, url)
        .basic_auth(username, Some(password))
        .header("Content-Type", "application/xml; charset=utf-8")
        .header("Depth", depth)
        .body(body.to_string())
        .send()
        .await?;

    validate_caldav_status(resp.status(), "PROPFIND", url)?;
    Ok(resp.text().await?)
}

async fn caldav_report(
    client: &Client,
    username: &str,
    password: &str,
    url: &str,
    body: &str,
) -> Result<String> {
    let method = Method::from_bytes(b"REPORT").unwrap();
    let resp = client
        .request(method, url)
        .basic_auth(username, Some(password))
        .header("Content-Type", "application/xml; charset=utf-8")
        .header("Depth", "1")
        .body(body.to_string())
        .send()
        .await?;

    validate_caldav_status(resp.status(), "REPORT", url)?;
    Ok(resp.text().await?)
}

// ─── XML Parsing ──────────────────────────────────────────────────────────────

fn extract_calendars(xml: &str) -> Vec<(String, String)> {
    const SKIP: &[&str] = &["inbox", "outbox", "notification", "dropbox"];
    let mut results = Vec::new();
    let mut reader = xml_reader(xml);

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == b"response" => {
                if let Some((name, href)) = parse_calendar_response(&mut reader) {
                    let should_skip = SKIP.iter().any(|segment| href.contains(segment));
                    if !should_skip {
                        results.push((name, href));
                    }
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

fn extract_calendar_data(xml: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut reader = xml_reader(xml);

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == b"calendar-data" => {
                if let Some(data) = read_xml_text(&mut reader, event.name()) {
                    let normalized = normalize_calendar_data(&data);
                    if normalized.contains("BEGIN:VCALENDAR") {
                        results.push(normalized);
                    }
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

fn extract_tag_text(xml: &str, tag: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut reader = xml_reader(xml);
    let target = tag.as_bytes();

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == target => {
                if let Some(content) = read_xml_text(&mut reader, event.name()) {
                    let normalized = normalize_calendar_data(&content);
                    if !normalized.is_empty() && !results.contains(&normalized) {
                        results.push(normalized);
                    }
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(error) => {
                if results.is_empty() {
                    warn!("Failed to extract XML tag ({tag}): {error}");
                }
                break;
            }
            _ => {}
        }
    }

    results
}

fn parse_calendar_response(reader: &mut Reader<&[u8]>) -> Option<(String, String)> {
    let mut href = String::new();
    let mut display_name = String::new();
    let mut is_calendar = false;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == b"href" => {
                if let Some(text) = read_xml_text(reader, event.name()) {
                    href = text;
                }
            }
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == b"displayname" => {
                if let Some(text) = read_xml_text(reader, event.name()) {
                    display_name = text;
                }
            }
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == b"resourcetype" => {
                is_calendar = contains_calendar_resource_type(reader) || is_calendar;
            }
            Ok(XmlEvent::Empty(event)) if event.local_name().as_ref() == b"calendar" => {
                is_calendar = true;
            }
            Ok(XmlEvent::End(event)) if event.local_name().as_ref() == b"response" => break,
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
        display_name = href
            .split('/')
            .rfind(|segment| !segment.is_empty())
            .unwrap_or("unknown")
            .to_string();
    }

    Some((display_name, href))
}

fn contains_calendar_resource_type(reader: &mut Reader<&[u8]>) -> bool {
    let mut is_calendar = false;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) if event.local_name().as_ref() == b"calendar" => {
                is_calendar = true;
            }
            Ok(XmlEvent::Empty(event)) if event.local_name().as_ref() == b"calendar" => {
                is_calendar = true;
            }
            Ok(XmlEvent::End(event)) if event.local_name().as_ref() == b"resourcetype" => break,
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

// ─── Utility ──────────────────────────────────────────────────────────────────

fn xml_reader(xml: &str) -> Reader<&[u8]> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    reader
}

fn read_xml_text(reader: &mut Reader<&[u8]>, end: QName<'_>) -> Option<String> {
    reader
        .read_text(end)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn normalize_calendar_data(text: &str) -> String {
    text.trim()
        .trim_start_matches("<![CDATA[")
        .trim_end_matches("]]>")
        .trim()
        .to_string()
}

fn build_caldav_time_range(start: NaiveDate, end: NaiveDate) -> Result<(String, String)> {
    let start_time = local_midnight_as_utc(start)?;
    let end_time = local_midnight_as_utc(end.succ_opt().unwrap_or(end))?;
    Ok((
        start_time.format("%Y%m%dT%H%M%SZ").to_string(),
        end_time.format("%Y%m%dT%H%M%SZ").to_string(),
    ))
}

fn local_midnight_as_utc(date: NaiveDate) -> Result<chrono::DateTime<Utc>> {
    let local_midnight = date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| anyhow::anyhow!("Invalid date: {date}"))?;
    Local
        .from_local_datetime(&local_midnight)
        .earliest()
        .map(|time| time.with_timezone(&Utc))
        .ok_or_else(|| anyhow::anyhow!("Could not convert local midnight to UTC: {date}"))
}

fn validate_caldav_status(status: reqwest::StatusCode, method: &str, url: &str) -> Result<()> {
    if status == reqwest::StatusCode::UNAUTHORIZED {
        bail!("iCloud CalDAV authentication failed (401) — check your app-specific password");
    }
    if !status.is_success() && status.as_u16() != 207 {
        bail!("{method} {url} failed: HTTP {status}");
    }
    Ok(())
}

pub fn absolute_url(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }

    let scheme_sep = "://";
    let origin =
        if let Some(after_scheme) = base.find(scheme_sep).map(|index| index + scheme_sep.len()) {
            let host_end = base[after_scheme..]
                .find('/')
                .map(|index| after_scheme + index)
                .unwrap_or(base.len());
            &base[..host_end]
        } else {
            base.trim_end_matches('/')
        };

    format!("{origin}{href}")
}

fn build_client() -> Result<Client> {
    Ok(Client::builder()
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .build()?)
}

fn home_dir() -> std::path::PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
}

fn op_read_sync(reference: &str, token: &str) -> Result<String> {
    // Explicitly pin OP_CONFIG_DIR to ~/.config/op:
    // When the 1Password desktop app is installed, accessing the app group container
    // (~/Library/Group Containers/2BUA8C4S2C.com.agilebits/) from the op CLI triggers
    // repeated macOS TCC kTCCServiceSystemPolicyAppData prompts.
    // Forcing the XDG path bypasses the app container and uses the cloud API directly.
    let config_dir = home_dir().join(".config/op");
    let output = StdCommand::new("op")
        .env("OP_SERVICE_ACCOUNT_TOKEN", token)
        .env("OP_CONFIG_DIR", config_dir)
        .args(["read", reference])
        .output()
        .map_err(|e| anyhow::anyhow!("Failed to run op CLI: {e}"))?;

    if !output.status.success() {
        bail!(
            "op read failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

/// Extract `NaiveTime` (`HH:MM:SS`) from an ISO 8601 datetime string.
fn parse_naive_time_from_iso(dt: &str) -> Option<NaiveTime> {
    // e.g. "2026-03-22T16:30:00Z" or "2026-03-22T16:30:00+09:00"
    dt.find('T').and_then(|t| {
        let time_part = &dt[t + 1..];
        let digits: String = time_part
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ':')
            .collect();
        NaiveTime::parse_from_str(&digits, "%H:%M:%S").ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_absolute_url_relative() {
        let result = absolute_url("https://caldav.icloud.com/", "/home/");
        assert_eq!(result, "https://caldav.icloud.com/home/");
    }

    #[test]
    fn test_absolute_url_absolute() {
        let result = absolute_url(
            "https://caldav.icloud.com/",
            "https://other.example.com/path/",
        );
        assert_eq!(result, "https://other.example.com/path/");
    }

    #[test]
    fn test_extract_calendars_skips_inbox() {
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
        <d:displayname>Work</d:displayname>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
      </d:prop>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

        let cals = extract_calendars(xml);
        assert_eq!(cals.len(), 1);
        assert_eq!(cals[0].0, "Work");
        assert_eq!(cals[0].1, "/work/");
    }

    #[test]
    fn test_build_caldav_time_range() {
        let start = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
        let (s, e) = build_caldav_time_range(start, end).unwrap();

        assert!(s.ends_with('Z'));
        assert!(e.ends_with('Z'));
        assert!(e > s);
    }

    #[test]
    fn test_parse_naive_time_from_iso() {
        let t = parse_naive_time_from_iso("2026-03-22T16:30:00Z");
        assert_eq!(t, NaiveTime::from_hms_opt(16, 30, 0));
    }
}
