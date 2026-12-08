//! CalDAV client — iCloud Calendar discovery and CRUD operations.
//!
//! Reads credentials from `ICLOUD_CALDAV_USERNAME`/`ICLOUD_CALDAV_PASSWORD`,
//! falling back to the 1Password CLI if unset. Discovers the principal and
//! calendar-home via `PROPFIND`, and fetches events via `REPORT`.

mod auth;
mod xml;

use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use reqwest::{Client, Method, Response, StatusCode};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

use crate::error::{Error, Result};
use crate::ical::{build_vevent, parse_icalendar};
use crate::model::{
    CalendarInfo, CalendarName, CreateEventParams, DateRange, Event, EventSchedule, EventUid,
    UpdateEventParams,
};
use auth::load_credentials;
use xml::{extract_calendar_data, extract_calendars, extract_nested_href};

pub use auth::Credentials;

/// Default iCloud CalDAV discovery endpoint.
pub const DEFAULT_CALDAV_ENTRY: &str = "https://caldav.icloud.com/";
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_MAX_CONCURRENT_FETCHES: NonZeroUsize = match NonZeroUsize::new(8) {
    Some(limit) => limit,
    None => NonZeroUsize::MIN,
};
const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const ERROR_BODY_PREVIEW_CHARS: usize = 500;

static PROPFIND_METHOD: LazyLock<Option<Method>> =
    LazyLock::new(|| Method::from_bytes(b"PROPFIND").ok());
static REPORT_METHOD: LazyLock<Option<Method>> =
    LazyLock::new(|| Method::from_bytes(b"REPORT").ok());

fn propfind_method() -> Result<Method> {
    PROPFIND_METHOD
        .clone()
        .ok_or(Error::Protocol("invalid PROPFIND HTTP method"))
}

fn report_method() -> Result<Method> {
    REPORT_METHOD
        .clone()
        .ok_or(Error::Protocol("invalid REPORT HTTP method"))
}

/// Configuration for [`CalDavClient`].
///
/// Defaults target Apple iCloud CalDAV (`https://caldav.icloud.com/`) with a
/// 30 s request timeout, 10 s connect timeout, 8 max concurrent calendar
/// fetches, and a 16 MiB bounded response buffer.
///
/// # Examples
///
/// ```
/// use std::num::NonZeroUsize;
/// use std::time::Duration;
/// use icl::caldav::CalDavConfig;
///
/// let config = CalDavConfig::default()
///     .with_request_timeout(Duration::from_secs(15))
///     .with_max_concurrent_fetches(NonZeroUsize::new(4).unwrap());
/// assert_eq!(config.request_timeout(), Duration::from_secs(15));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CalDavConfig {
    entry_url: String,
    request_timeout: Duration,
    connect_timeout: Duration,
    max_concurrent_fetches: NonZeroUsize,
    max_response_bytes: usize,
}

impl Default for CalDavConfig {
    fn default() -> Self {
        Self {
            entry_url: DEFAULT_CALDAV_ENTRY.to_owned(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            max_concurrent_fetches: DEFAULT_MAX_CONCURRENT_FETCHES,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

impl CalDavConfig {
    /// Override the CalDAV discovery entry URL.
    #[must_use]
    pub fn with_entry_url(mut self, entry_url: impl Into<String>) -> Self {
        self.entry_url = entry_url.into();
        self
    }

    /// Override the per-request HTTP timeout.
    #[must_use]
    pub const fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Override the TCP/TLS connect timeout.
    #[must_use]
    pub const fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Override the maximum number of concurrent calendar `REPORT` requests.
    #[must_use]
    pub const fn with_max_concurrent_fetches(mut self, limit: NonZeroUsize) -> Self {
        self.max_concurrent_fetches = limit;
        self
    }

    /// Override the maximum response body size in bytes before aborting a read.
    #[must_use]
    pub const fn with_max_response_bytes(mut self, max_bytes: usize) -> Self {
        self.max_response_bytes = max_bytes;
        self
    }

    /// Return the configured entry URL.
    #[must_use]
    pub fn entry_url(&self) -> &str {
        &self.entry_url
    }

    /// Return the configured request timeout.
    #[must_use]
    pub const fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    /// Return the configured connect timeout.
    #[must_use]
    pub const fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    /// Return the configured concurrency limit for multi-calendar fetches.
    #[must_use]
    pub const fn max_concurrent_fetches(&self) -> NonZeroUsize {
        self.max_concurrent_fetches
    }

    /// Return the configured response size bound in bytes.
    #[must_use]
    pub const fn max_response_bytes(&self) -> usize {
        self.max_response_bytes
    }
}

#[derive(Clone, Copy)]
enum PropfindDepth {
    Zero,
    One,
}

impl PropfindDepth {
    const fn as_header_value(self) -> &'static str {
        match self {
            Self::Zero => "0",
            Self::One => "1",
        }
    }
}

#[derive(Clone, Copy)]
enum PutMode {
    CreateOnly,
    Overwrite,
}

// ─── Transport ────────────────────────────────────────────────────────────────

/// Shared HTTP + Basic Auth transport for CalDAV requests.
#[derive(Clone)]
struct CalDavTransport {
    client: Client,
    credentials: Credentials,
    entry: String,
    max_response_bytes: usize,
}

impl CalDavTransport {
    const fn new(
        client: Client,
        credentials: Credentials,
        entry: String,
        max_response_bytes: usize,
    ) -> Self {
        Self {
            client,
            credentials,
            entry,
            max_response_bytes,
        }
    }

    async fn propfind(
        &self,
        url: &str,
        body: &'static str,
        depth: PropfindDepth,
    ) -> Result<String> {
        let resp = self
            .client
            .request(propfind_method()?, url)
            .basic_auth(
                self.credentials.username(),
                Some(self.credentials.password()),
            )
            .header("Content-Type", "application/xml; charset=utf-8")
            .header("Depth", depth.as_header_value())
            .body(body)
            .send()
            .await?;

        validate_caldav_status(resp.status(), "PROPFIND", url)?;
        read_bounded_text(resp, self.max_response_bytes).await
    }

    async fn report(&self, url: &str, body: String) -> Result<String> {
        let resp = self
            .client
            .request(report_method()?, url)
            .basic_auth(
                self.credentials.username(),
                Some(self.credentials.password()),
            )
            .header("Content-Type", "application/xml; charset=utf-8")
            .header("Depth", PropfindDepth::One.as_header_value())
            .body(body)
            .send()
            .await?;

        validate_caldav_status(resp.status(), "REPORT", url)?;
        read_bounded_text(resp, self.max_response_bytes).await
    }

    async fn get(&self, url: &str) -> Result<Response> {
        Ok(self
            .client
            .get(url)
            .basic_auth(
                self.credentials.username(),
                Some(self.credentials.password()),
            )
            .send()
            .await?)
    }

    async fn put_ical(&self, url: &str, ical: String, mode: PutMode) -> Result<Response> {
        let mut req = self
            .client
            .put(url)
            .basic_auth(
                self.credentials.username(),
                Some(self.credentials.password()),
            )
            .header("Content-Type", "text/calendar; charset=utf-8");
        if matches!(mode, PutMode::CreateOnly) {
            req = req.header("If-None-Match", "*");
        }
        Ok(req.body(ical).send().await?)
    }

    async fn delete(&self, url: &str) -> Result<Response> {
        Ok(self
            .client
            .delete(url)
            .basic_auth(
                self.credentials.username(),
                Some(self.credentials.password()),
            )
            .send()
            .await?)
    }

    fn resolve_url(&self, href: &str) -> String {
        absolute_url(&self.entry, href)
    }

    fn event_url(&self, calendar_href: &str, uid: &EventUid) -> String {
        let base = self.resolve_url(calendar_href);
        format!("{}/{uid}.ics", base.trim_end_matches('/'))
    }

    async fn discover_principal(&self) -> Result<String> {
        const BODY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:current-user-principal />
  </d:prop>
</d:propfind>"#;

        let resp = self
            .propfind(&self.entry, BODY, PropfindDepth::Zero)
            .await?;
        let Some(href) = extract_nested_href(&resp, "current-user-principal") else {
            return Err(Error::DiscoveryMissingHref {
                target: "principal",
                preview: preview_body(&resp).to_owned(),
            });
        };
        Ok(href)
    }

    async fn discover_calendar_home(&self, principal_url: &str) -> Result<String> {
        const BODY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <c:calendar-home-set />
  </d:prop>
</d:propfind>"#;

        let url = self.resolve_url(principal_url);
        let resp = self.propfind(&url, BODY, PropfindDepth::Zero).await?;
        let Some(href) = extract_nested_href(&resp, "calendar-home-set") else {
            return Err(Error::DiscoveryMissingHref {
                target: "calendar-home-set",
                preview: preview_body(&resp).to_owned(),
            });
        };
        Ok(self.resolve_url(&href))
    }

    async fn list_calendars(&self, calendar_home: &str) -> Result<Vec<CalendarInfo>> {
        const BODY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <d:displayname />
    <d:resourcetype />
  </d:prop>
</d:propfind>"#;

        let url = self.resolve_url(calendar_home);
        let resp = self.propfind(&url, BODY, PropfindDepth::One).await?;
        Ok(extract_calendars(&resp))
    }

    async fn fetch_calendar_events(
        &self,
        calendar_href: &str,
        calendar_name: &CalendarName,
        start_utc: &str,
        end_utc: &str,
    ) -> Result<Vec<Event>> {
        let body = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <c:calendar-data>
      <c:expand start="{start_utc}" end="{end_utc}" />
    </c:calendar-data>
  </d:prop>
  <c:filter>
    <c:comp-filter name="VCALENDAR">
      <c:comp-filter name="VEVENT">
        <c:time-range start="{start_utc}" end="{end_utc}" />
      </c:comp-filter>
    </c:comp-filter>
  </c:filter>
</c:calendar-query>"#
        );

        let url = self.resolve_url(calendar_href);
        let resp = self.report(&url, body).await?;

        let ical_blocks = extract_calendar_data(&resp);
        let mut events = Vec::with_capacity(ical_blocks.len());
        for ical in ical_blocks {
            events.extend(parse_icalendar(&ical, calendar_name));
        }
        Ok(events)
    }
}

// ─── Client ───────────────────────────────────────────────────────────────────

/// Async CalDAV client holding discovered calendar metadata and an HTTP transport.
///
/// # Examples
///
/// ```no_run
/// use icl::caldav::CalDavClient;
/// use icl::model::DateRange;
///
/// # async fn example() -> icl::Result<()> {
/// let client = CalDavClient::from_env().await?;
/// let range = DateRange::parse("today")?;
/// let events = client.events_in_range(range, None).await?;
/// println!("Found {} events", events.len());
/// # Ok(())
/// # }
/// ```
pub struct CalDavClient {
    transport: CalDavTransport,
    calendars_cache: Vec<CalendarInfo>,
    max_concurrent_fetches: NonZeroUsize,
}

impl CalDavClient {
    /// Load credentials from environment variables (with 1Password fallback)
    /// and automatically discover the principal, calendar-home, and calendars.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if credentials are missing or invalid, or if HTTP
    /// discovery fails.
    pub async fn from_env() -> Result<Self> {
        Self::from_env_with_config(CalDavConfig::default()).await
    }

    /// Load credentials from environment variables (with 1Password fallback)
    /// and connect using an explicit [`CalDavConfig`].
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if credentials cannot be loaded or CalDAV discovery fails.
    pub async fn from_env_with_config(config: CalDavConfig) -> Result<Self> {
        let credentials = load_credentials().await?;
        Self::connect(credentials, config).await
    }

    /// Connect to a CalDAV server using explicit credentials and configuration,
    /// performing principal, calendar-home, and calendar-list discovery.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if HTTP client construction, authentication, or
    /// discovery fails.
    pub async fn connect(credentials: Credentials, config: CalDavConfig) -> Result<Self> {
        let client = build_client(&config)?;
        let transport = CalDavTransport::new(
            client,
            credentials,
            config.entry_url,
            config.max_response_bytes,
        );

        info!("iCloud CalDAV: discovering principal");
        let principal_url = transport.discover_principal().await?;
        debug!("principal_url={principal_url}");

        let calendar_home = transport.discover_calendar_home(&principal_url).await?;
        debug!("calendar_home={calendar_home}");

        let calendars_cache = transport.list_calendars(&calendar_home).await?;
        debug!("Loaded {} calendars into cache", calendars_cache.len());

        Ok(Self {
            transport,
            calendars_cache,
            max_concurrent_fetches: config.max_concurrent_fetches,
        })
    }

    /// Return all calendars discovered during initialization.
    #[must_use]
    pub fn calendars(&self) -> &[CalendarInfo] {
        &self.calendars_cache
    }

    /// Fetch events in a validated [`DateRange`].
    ///
    /// Queries all calendars concurrently (bounded by [`CalDavConfig::max_concurrent_fetches`])
    /// when `calendar` is `None`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TimeConversion`] if the date range cannot be converted
    /// to UTC boundaries. Per-calendar transport failures are logged and skipped
    /// so partial calendar outages still return available events.
    pub async fn events_in_range(
        &self,
        range: DateRange,
        calendar: Option<&CalendarName>,
    ) -> Result<Vec<Event>> {
        debug!("Found {} calendars", self.calendars_cache.len());
        let (start_utc, end_utc) = build_caldav_time_range(range)?;

        let target_cals: Vec<&CalendarInfo> = match calendar {
            Some(cal_name) => self
                .calendars_cache
                .iter()
                .filter(|c| &c.name == cal_name)
                .collect(),
            None => self.calendars_cache.iter().collect(),
        };

        let mut all_events: Vec<Event> = Vec::new();

        if target_cals.len() <= 1 {
            if let Some(cal) = target_cals.first() {
                match self
                    .transport
                    .fetch_calendar_events(&cal.href, &cal.name, &start_utc, &end_utc)
                    .await
                {
                    Ok(events) => {
                        debug!("Calendar '{}': {} events", cal.name, events.len());
                        all_events.extend(events);
                    }
                    Err(e) => warn!("Failed to fetch calendar '{}': {e}", cal.name),
                }
            }
        } else {
            let semaphore = Arc::new(Semaphore::new(self.max_concurrent_fetches.get()));
            let start_utc = Arc::new(start_utc);
            let end_utc = Arc::new(end_utc);
            let mut join_set = JoinSet::new();

            for cal in target_cals {
                let transport = self.transport.clone();
                let semaphore = Arc::clone(&semaphore);
                let start_utc = Arc::clone(&start_utc);
                let end_utc = Arc::clone(&end_utc);
                let name = cal.name.clone();
                let href = cal.href.clone();

                join_set.spawn(async move {
                    let Ok(_permit) = semaphore.acquire_owned().await else {
                        return (name, Err(Error::Cancelled));
                    };
                    let res = transport
                        .fetch_calendar_events(&href, &name, &start_utc, &end_utc)
                        .await;
                    (name, res)
                });
            }

            while let Some(joined) = join_set.join_next().await {
                match joined {
                    Ok((name, Ok(events))) => {
                        debug!("Calendar '{name}': {} events", events.len());
                        all_events.extend(events);
                    }
                    Ok((name, Err(e))) => warn!("Failed to fetch calendar '{name}': {e}"),
                    Err(e) => warn!("Calendar fetch task failed: {e}"),
                }
            }
        }

        all_events.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.uid.cmp(&b.uid)));
        Ok(all_events)
    }

    fn find_calendar_href(&self, calendar: &CalendarName) -> Result<&str> {
        self.calendars_cache
            .iter()
            .find(|c| &c.name == calendar)
            .map(|c| c.href.as_str())
            .ok_or_else(|| Error::CalendarNotFound {
                name: calendar.as_str().to_owned(),
                available: self
                    .calendars_cache
                    .iter()
                    .map(|c| c.name.as_str().to_owned())
                    .collect(),
            })
    }

    async fn get_event_at(
        &self,
        url: &str,
        uid: &EventUid,
        calendar: &CalendarName,
    ) -> Result<Option<Event>> {
        let resp = self.transport.get(url).await?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        validate_caldav_status(resp.status(), "GET", url)?;

        let body = read_bounded_text(resp, self.transport.max_response_bytes).await?;
        let events = parse_icalendar(&body, calendar);
        Ok(events.into_iter().find(|e| &e.uid == uid))
    }

    /// Fetch a single event by [`EventUid`] from `calendar`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CalendarNotFound`] if `calendar` is unknown, or an HTTP /
    /// protocol error if the server request fails.
    pub async fn get_event(
        &self,
        uid: &EventUid,
        calendar: &CalendarName,
    ) -> Result<Option<Event>> {
        let calendar_href = self.find_calendar_href(calendar)?;
        let url = self.transport.event_url(calendar_href, uid);
        self.get_event_at(&url, uid, calendar).await
    }

    /// Create an event, generating a UUID v4 if `params.uid` is `None`.
    ///
    /// Returns the created event's [`EventUid`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::CalendarNotFound`] if the destination calendar is unknown,
    /// [`Error::PutFailed`] if the server rejects the `PUT`, or a transport error.
    pub async fn create_event(&self, params: CreateEventParams) -> Result<EventUid> {
        let uid = params.uid.clone().unwrap_or_else(EventUid::generate);

        let calendar_href = self.find_calendar_href(&params.calendar)?;
        let event_url = self.transport.event_url(calendar_href, &uid);
        let ical = build_vevent(&params, &uid);

        let resp = self
            .transport
            .put_ical(&event_url, ical, PutMode::CreateOnly)
            .await?;
        let status = resp.status();
        if status.is_success() {
            let date = params.schedule.date();
            info!(
                "CalDAV: created event '{}' ({:04}{:02}{:02}), calendar={}",
                params.title,
                date.year(),
                date.month(),
                date.day(),
                params.calendar
            );
            Ok(uid)
        } else {
            let preview = read_error_preview(resp).await;
            Err(Error::PutFailed {
                operation: "PUT",
                status,
                preview,
            })
        }
    }

    /// Update an existing event (`GET` -> merge changes -> `PUT`).
    ///
    /// Limitation: extended iCalendar properties such as `RRULE`, `EXDATE`, and
    /// non-minute `VALARM` triggers are not preserved; updating a recurring event
    /// drops its recurrence rule. Intended for simple single events.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CalendarNotFound`], [`Error::EventNotFound`],
    /// [`Error::IncompleteTimeRange`], [`Error::PutFailed`], or a transport error.
    pub async fn update_event(&self, params: UpdateEventParams) -> Result<()> {
        let calendar_href = self.find_calendar_href(&params.calendar)?;
        let event_url = self.transport.event_url(calendar_href, &params.uid);

        let existing = self
            .get_event_at(&event_url, &params.uid, &params.calendar)
            .await?
            .ok_or_else(|| Error::EventNotFound {
                uid: params.uid.as_str().to_owned(),
                calendar: params.calendar.as_str().to_owned(),
            })?;

        let create_params = merge_event_update(existing, &params)?;
        let ical = build_vevent(&create_params, &params.uid);

        let resp = self
            .transport
            .put_ical(&event_url, ical, PutMode::Overwrite)
            .await?;
        let status = resp.status();
        if status.is_success() {
            info!("CalDAV: updated event — uid={}", params.uid);
            Ok(())
        } else {
            let preview = read_error_preview(resp).await;
            Err(Error::PutFailed {
                operation: "PUT (update)",
                status,
                preview,
            })
        }
    }

    /// Delete an event from `calendar` (idempotent if the server returns 404).
    ///
    /// # Errors
    ///
    /// Returns [`Error::CalendarNotFound`], [`Error::DeleteFailed`], or a
    /// transport error.
    pub async fn delete_event(&self, uid: &EventUid, calendar: &CalendarName) -> Result<()> {
        let calendar_href = self.find_calendar_href(calendar)?;
        let event_url = self.transport.event_url(calendar_href, uid);

        let resp = self.transport.delete(&event_url).await?;
        let status = resp.status();
        if status.is_success() {
            info!("CalDAV: deleted event — uid={uid}, calendar={calendar}");
            Ok(())
        } else if status == StatusCode::NOT_FOUND {
            warn!("CalDAV DELETE: event not found (already deleted?) — uid={uid}");
            Ok(())
        } else {
            let preview = read_error_preview(resp).await;
            Err(Error::DeleteFailed { status, preview })
        }
    }
}

// ─── Helpers ──────────────────────────────────────────────────────────────────

fn merge_event_update(existing: Event, params: &UpdateEventParams) -> Result<CreateEventParams> {
    let title = params.title.clone().unwrap_or(existing.summary);
    let date = params.date.unwrap_or_else(|| {
        existing
            .start
            .get(..10)
            .and_then(|s| Date::strptime("%Y-%m-%d", s).ok())
            .unwrap_or_else(|| jiff::ZonedDateTime::now().date())
    });

    let start_time = params.start_time.or_else(|| {
        if existing.all_day {
            None
        } else {
            parse_time_from_iso(&existing.start)
        }
    });

    let end_time = params.end_time.or_else(|| {
        if existing.all_day {
            None
        } else {
            parse_time_from_iso(&existing.end)
        }
    });

    let schedule = EventSchedule::from_parts(date, start_time, end_time, params.timezone.clone())?;

    let location = params
        .location
        .clone()
        .or_else(|| Some(existing.location).filter(|s| !s.is_empty()));

    let description = params
        .description
        .clone()
        .or_else(|| Some(existing.description).filter(|s| !s.is_empty()));

    let alarm = params.alarm.or(existing.alarm);

    Ok(
        CreateEventParams::new(title, schedule, params.calendar.clone())
            .with_optional_location(location)
            .with_optional_description(description)
            .with_uid(params.uid.clone())
            .with_optional_alarm(alarm),
    )
}

fn build_caldav_time_range(range: DateRange) -> Result<(String, String)> {
    let tz = TimeZone::system();
    let start_utc = local_midnight_as_utc(range.start(), &tz)?;
    let end_date = range.end();
    let end_utc = local_midnight_as_utc(end_date.tomorrow().unwrap_or(end_date), &tz)?;
    Ok((start_utc, end_utc))
}

fn local_midnight_as_utc(date: Date, tz: &TimeZone) -> Result<String> {
    let ts = tz
        .to_ambiguous_zoned_datetime(date.at(0, 0, 0, 0))
        .earlier()
        .map_err(|source| Error::TimeConversion { date, source })?
        .timestamp();
    let utc = TimeZone::UTC.to_datetime(ts);
    Ok(format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        utc.year(),
        utc.month(),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    ))
}

fn validate_caldav_status(status: StatusCode, method: &'static str, url: &str) -> Result<()> {
    if status == StatusCode::UNAUTHORIZED {
        return Err(Error::AuthenticationFailed);
    }
    if !status.is_success() && status.as_u16() != 207 {
        return Err(Error::HttpStatus {
            method,
            url: url.to_owned(),
            status,
        });
    }
    Ok(())
}

/// Read an HTTP response body into a `String` without exceeding `max_bytes`.
async fn read_bounded_text(mut resp: Response, max_bytes: usize) -> Result<String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(Error::ResponseTooLarge { limit: max_bytes });
    }

    let initial_cap = resp
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map_or(0, |len| len.min(max_bytes).min(64 * 1024));
    let mut buf = Vec::with_capacity(initial_cap);

    while let Some(chunk) = resp.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::ResponseTooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Read at most `MAX_ERROR_BODY_BYTES` from an error response and return a UTF-8 preview.
async fn read_error_preview(mut resp: Response) -> String {
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= MAX_ERROR_BODY_BYTES {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    preview_body(&text).to_owned()
}

/// Resolve a relative CalDAV `href` against a `base` URL origin.
///
/// # Examples
///
/// ```
/// use icl::caldav::absolute_url;
///
/// assert_eq!(
///     absolute_url("https://caldav.icloud.com/", "/home/"),
///     "https://caldav.icloud.com/home/"
/// );
/// ```
#[must_use]
pub fn absolute_url(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_owned();
    }

    let scheme_sep = "://";
    let origin =
        if let Some(after_scheme) = base.find(scheme_sep).map(|index| index + scheme_sep.len()) {
            let host_end = base[after_scheme..]
                .find('/')
                .map_or(base.len(), |index| after_scheme + index);
            &base[..host_end]
        } else {
            base.trim_end_matches('/')
        };

    format!("{origin}{href}")
}

fn preview_body(body: &str) -> &str {
    body.char_indices()
        .nth(ERROR_BODY_PREVIEW_CHARS)
        .map_or(body, |(idx, _)| &body[..idx])
}

fn build_client(config: &CalDavConfig) -> Result<Client> {
    Ok(Client::builder()
        .timeout(config.request_timeout)
        .connect_timeout(config.connect_timeout)
        .build()?)
}

/// Extract `Time` (`HH:MM:SS`) from an ISO 8601 datetime string.
fn parse_time_from_iso(dt: &str) -> Option<Time> {
    // e.g. "2026-03-22T16:30:00Z" or "2026-03-22T16:30:00+09:00"
    let t = dt.find('T')?;
    let time_part = &dt[t + 1..];
    let len = time_part
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b':')
        .count();
    Time::strptime("%H:%M:%S", &time_part[..len]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AlarmReminder, IanaTimeZone};
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    fn is_ics_path(path: &str) -> bool {
        Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ics"))
    }

    struct MockCalDav {
        addr: std::net::SocketAddr,
        store: Arc<Mutex<HashMap<String, String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl MockCalDav {
        async fn start(
            cal_count: usize,
            report_delay: Duration,
            fail_cal_idx: Option<usize>,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let store: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
            let store_clone = Arc::clone(&store);

            let handle = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let store = Arc::clone(&store_clone);
                    tokio::spawn(handle_mock_connection(
                        stream,
                        store,
                        cal_count,
                        report_delay,
                        fail_cal_idx,
                    ));
                }
            });

            Self {
                addr,
                store,
                handle,
            }
        }

        fn entry_url(&self) -> String {
            format!("http://{}/", self.addr)
        }
    }

    async fn handle_mock_connection(
        mut stream: tokio::net::TcpStream,
        store: Arc<Mutex<HashMap<String, String>>>,
        cal_count: usize,
        report_delay: Duration,
        fail_cal_idx: Option<usize>,
    ) {
        let req_bytes = read_http_request(&mut stream).await;
        let req = String::from_utf8_lossy(&req_bytes);
        let (head, body) = req.split_once("\r\n\r\n").unwrap_or((&req, ""));
        let first_line = head.lines().next().unwrap_or("");
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("/");

        if path == "/unauth/" {
            write_http_response(&mut stream, "401 Unauthorized", "unauthorized").await;
            return;
        }

        if path == "/huge/" {
            let huge = "x".repeat(4096);
            write_http_response(&mut stream, "207 Multi-Status", &huge).await;
            return;
        }

        match (method, path) {
            ("PROPFIND", "/") => {
                let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:response><d:propstat><d:prop><d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal></d:prop></d:propstat></d:response></d:multistatus>"#;
                write_http_response(&mut stream, "207 Multi-Status", xml).await;
            }
            ("PROPFIND", "/principal/") => {
                let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:propstat><d:prop><c:calendar-home-set><d:href>/calendars/</d:href></c:calendar-home-set></d:prop></d:propstat></d:response></d:multistatus>"#;
                write_http_response(&mut stream, "207 Multi-Status", xml).await;
            }
            ("PROPFIND", "/calendars/") => {
                let mut xml = String::from(
                    r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">"#,
                );
                for i in 0..cal_count {
                    let _ = write!(
                        xml,
                        r"<d:response><d:href>/calendars/cal{i}/</d:href><d:propstat><d:prop><d:displayname>Cal{i}</d:displayname><d:resourcetype><d:collection/><c:calendar/></d:resourcetype></d:prop></d:propstat></d:response>"
                    );
                }
                xml.push_str("</d:multistatus>");
                write_http_response(&mut stream, "207 Multi-Status", &xml).await;
            }
            ("REPORT", p) if p.starts_with("/calendars/cal") => {
                if !report_delay.is_zero() {
                    tokio::time::sleep(report_delay).await;
                }
                if let Some(fail_idx) = fail_cal_idx
                    && p == format!("/calendars/cal{fail_idx}/")
                {
                    write_http_response(&mut stream, "500 Internal Server Error", "boom").await;
                    return;
                }
                let idx = p.trim_start_matches("/calendars/cal").trim_end_matches('/');
                let xml = format!(
                    "<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:response><d:propstat><d:prop><c:calendar-data>BEGIN:VCALENDAR&#10;BEGIN:VEVENT&#10;UID:ev-{idx}&#10;SUMMARY:Event {idx}&#10;DTSTART:20260325T100000Z&#10;DTEND:20260325T110000Z&#10;END:VEVENT&#10;END:VCALENDAR</c:calendar-data></d:prop></d:propstat></d:response></d:multistatus>"
                );
                write_http_response(&mut stream, "207 Multi-Status", &xml).await;
            }
            ("PUT", p) if is_ics_path(p) => {
                store.lock().await.insert(p.to_owned(), body.to_owned());
                write_http_response(&mut stream, "201 Created", "").await;
            }
            ("GET", p) if is_ics_path(p) => {
                let guard = store.lock().await;
                if let Some(ical) = guard.get(p) {
                    write_http_response(&mut stream, "200 OK", ical).await;
                } else {
                    write_http_response(&mut stream, "404 Not Found", "").await;
                }
            }
            ("DELETE", p) if is_ics_path(p) => {
                let removed = store.lock().await.remove(p).is_some();
                if removed {
                    write_http_response(&mut stream, "204 No Content", "").await;
                } else {
                    write_http_response(&mut stream, "404 Not Found", "").await;
                }
            }
            _ => {
                write_http_response(&mut stream, "404 Not Found", "").await;
            }
        }
    }

    impl Drop for MockCalDav {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
        const MAX_MOCK_REQ: usize = 256 * 1024;
        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0u8; 2048];
        let mut expected_total: Option<usize> = None;

        loop {
            let n = stream.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() >= MAX_MOCK_REQ {
                break;
            }

            if expected_total.is_none()
                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let header_end = pos + 4;
                let headers = String::from_utf8_lossy(&buf[..pos]);
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                expected_total = Some(header_end + content_len);
            }

            if let Some(total) = expected_total
                && buf.len() >= total
            {
                break;
            }
        }
        buf
    }

    async fn write_http_response(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
    }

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
    fn test_build_caldav_time_range() {
        let range = DateRange::single(Date::new(2026, 3, 22).unwrap());
        let (s, e) = build_caldav_time_range(range).unwrap();

        assert!(s.ends_with('Z'));
        assert!(e.ends_with('Z'));
        assert!(e > s);
    }

    #[test]
    fn test_parse_time_from_iso() {
        assert_eq!(
            parse_time_from_iso("2026-03-22T16:30:00Z"),
            Some(Time::new(16, 30, 0, 0).unwrap())
        );
        assert_eq!(
            parse_time_from_iso("2026-03-22T09:15:30+09:00"),
            Some(Time::new(9, 15, 30, 0).unwrap())
        );
        assert_eq!(parse_time_from_iso("2026-03-22"), None);
    }

    #[tokio::test]
    async fn test_mock_discovery_and_concurrent_events_in_range() {
        let server = MockCalDav::start(4, Duration::from_millis(10), Some(2)).await;
        let creds = Credentials::new("user", "pass").unwrap();
        let config = CalDavConfig::default().with_entry_url(server.entry_url());
        let client = CalDavClient::connect(creds, config).await.unwrap();

        assert_eq!(client.calendars().len(), 4);
        let range = DateRange::single(Date::new(2026, 3, 25).unwrap());
        // Cal2 fails with 500; other 3 succeed and are returned sorted deterministically.
        let events = client.events_in_range(range, None).await.unwrap();
        let uids: Vec<&str> = events.iter().map(|e| e.uid.as_str()).collect();
        assert_eq!(uids, vec!["ev-0", "ev-1", "ev-3"]);

        // Single calendar filter
        let cal1 = CalendarName::new("Cal1").unwrap();
        let single = client.events_in_range(range, Some(&cal1)).await.unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].uid, "ev-1");
    }

    #[tokio::test]
    async fn test_mock_event_crud_lifecycle() {
        let server = MockCalDav::start(2, Duration::ZERO, None).await;
        let creds = Credentials::new("user", "pass").unwrap();
        let config = CalDavConfig::default().with_entry_url(server.entry_url());
        let client = CalDavClient::connect(creds, config).await.unwrap();

        let date = Date::new(2026, 3, 25).unwrap();
        let cal0 = CalendarName::new("Cal0").unwrap();
        let custom_uid = EventUid::new("custom-uid").unwrap();
        let schedule = EventSchedule::timed(
            date,
            Time::new(10, 0, 0, 0).unwrap(),
            Time::new(11, 0, 0, 0).unwrap(),
            IanaTimeZone::utc(),
        );
        let uid = client
            .create_event(
                CreateEventParams::new("Initial", schedule, cal0.clone())
                    .with_location("Room 1")
                    .with_uid(custom_uid.clone())
                    .with_alarm(AlarmReminder::minutes_before(15)),
            )
            .await
            .unwrap();
        assert_eq!(uid, custom_uid);

        let fetched = client.get_event(&custom_uid, &cal0).await.unwrap().unwrap();
        assert_eq!(fetched.summary, "Initial");
        assert_eq!(fetched.location, "Room 1");
        assert_eq!(fetched.alarm, Some(AlarmReminder::minutes_before(15)));

        client
            .update_event(
                UpdateEventParams::new(custom_uid.clone(), cal0.clone())
                    .with_title(Some("Updated".to_owned()))
                    .with_description(Some("Added notes".to_owned()))
                    .with_timezone(Some(IanaTimeZone::utc())),
            )
            .await
            .unwrap();

        let updated = client.get_event(&custom_uid, &cal0).await.unwrap().unwrap();
        assert_eq!(updated.summary, "Updated");
        assert_eq!(updated.location, "Room 1");
        assert_eq!(updated.description, "Added notes");
        assert_eq!(updated.alarm, Some(AlarmReminder::minutes_before(15)));

        // Verify delete + idempotent delete on 404
        client.delete_event(&custom_uid, &cal0).await.unwrap();
        assert!(
            client
                .get_event(&custom_uid, &cal0)
                .await
                .unwrap()
                .is_none()
        );
        client.delete_event(&custom_uid, &cal0).await.unwrap();
        assert!(server.store.lock().await.is_empty());

        // Unknown calendar returns structured CalendarNotFound error with available list
        let missing = CalendarName::new("NonExistent").unwrap();
        let err = client.get_event(&custom_uid, &missing).await.unwrap_err();
        assert!(matches!(
            err,
            Error::CalendarNotFound { ref name, ref available }
                if name == "NonExistent" && available == &["Cal0", "Cal1"]
        ));
        assert!(err.to_string().contains("available: Cal0, Cal1"));
    }

    #[tokio::test]
    async fn test_mock_401_auth_error() {
        let server = MockCalDav::start(1, Duration::ZERO, None).await;
        let creds = Credentials::new("user", "bad").unwrap();
        let config =
            CalDavConfig::default().with_entry_url(format!("http://{}/unauth/", server.addr));
        let err = CalDavClient::connect(creds, config)
            .await
            .err()
            .expect("expected 401 error");
        assert!(matches!(err, Error::AuthenticationFailed));
        assert!(err.to_string().contains("authentication failed (401)"));
    }

    #[tokio::test]
    async fn test_mock_bounded_response_buffer_rejects_oversized_body() {
        let server = MockCalDav::start(1, Duration::ZERO, None).await;
        let creds = Credentials::new("user", "pass").unwrap();
        let config = CalDavConfig::default()
            .with_entry_url(format!("http://{}/huge/", server.addr))
            .with_max_response_bytes(1024);
        let err = CalDavClient::connect(creds, config)
            .await
            .err()
            .expect("expected ResponseTooLarge error");
        assert!(matches!(err, Error::ResponseTooLarge { limit: 1024 }));
    }
}
