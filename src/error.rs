//! Typed error definitions for the `icl` library.

use std::path::PathBuf;
use std::time::Duration;

use jiff::civil::Date;
use reqwest::StatusCode;

/// Convenience result alias using [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors returned by `icl` library operations.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A date string could not be parsed as `YYYY-MM-DD`.
    #[error("Invalid date: '{input}'. Use YYYY-MM-DD")]
    InvalidDate {
        /// The rejected date input string.
        input: String,
    },

    /// A time string could not be parsed as `HH:MM`.
    #[error("Invalid time: '{input}'. Use HH:MM")]
    InvalidTime {
        /// The rejected time input string.
        input: String,
    },

    /// A date range had an end date earlier than its start date.
    #[error("Invalid date range '{input}': end date must not be before start date")]
    InvalidDateRange {
        /// The rejected date range expression.
        input: String,
    },

    /// Only one of start time or end time was provided for a timed event.
    #[error("Both --start and --end must be provided for a timed event")]
    IncompleteTimeRange,

    /// An IANA timezone name failed syntax validation.
    #[error(
        "Invalid timezone '{input}': expected an IANA timezone name such as 'America/New_York' or 'UTC'"
    )]
    InvalidTimezone {
        /// The rejected timezone string.
        input: String,
    },

    /// An event UID was empty or contained forbidden characters.
    #[error("Invalid event UID '{input}': {reason}")]
    InvalidEventUid {
        /// The rejected UID string.
        input: String,
        /// Explanation of why the UID was rejected.
        reason: &'static str,
    },

    /// A calendar name was empty or contained forbidden characters.
    #[error("Invalid calendar name '{input}': {reason}")]
    InvalidCalendarName {
        /// The rejected calendar name.
        input: String,
        /// Explanation of why the calendar name was rejected.
        reason: &'static str,
    },

    /// An `RRULE` value was empty or contained forbidden characters.
    #[error("Invalid RRULE: {reason}")]
    InvalidRRule {
        /// Explanation of why the recurrence rule was rejected.
        reason: &'static str,
    },

    /// Credentials could not be loaded from environment variables or 1Password.
    #[error("{0}")]
    CredentialsMissing(String),

    /// Reading the 1Password service-account token file failed.
    #[error("could not read 1Password token ({path:?}): {source}")]
    TokenFileRead {
        /// Path to the service-account token file.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The 1Password service-account token file exceeded the safety size limit.
    #[error("1Password token file ({path:?}) exceeded maximum size of {limit} bytes")]
    TokenFileTooLarge {
        /// Path to the oversized token file.
        path: PathBuf,
        /// Maximum permitted size in bytes.
        limit: usize,
    },

    /// Spawning the 1Password CLI (`op`) failed.
    #[error("Failed to run op CLI: {0}")]
    OpSpawn(#[source] std::io::Error),

    /// The 1Password CLI (`op`) did not finish within the configured timeout.
    #[error("op CLI timed out after {timeout:?}")]
    OpTimeout {
        /// Timeout duration that elapsed.
        timeout: Duration,
    },

    /// The 1Password CLI (`op`) exited with a non-zero status.
    #[error("op read failed: {stderr}")]
    OpFailed {
        /// Trimmed `stderr` output from the `op` command.
        stderr: String,
    },

    /// The 1Password CLI (`op`) returned non-UTF-8 output.
    #[error("op CLI output was not valid UTF-8: {0}")]
    OpInvalidUtf8(#[from] std::string::FromUtf8Error),

    /// CalDAV server rejected the provided credentials with HTTP 401.
    #[error("iCloud CalDAV authentication failed (401) — check your app-specific password")]
    AuthenticationFailed,

    /// A CalDAV HTTP request returned an unexpected status code.
    #[error("{method} {url} failed: HTTP {status}")]
    HttpStatus {
        /// HTTP method name (e.g. `PROPFIND`, `REPORT`, `GET`).
        method: &'static str,
        /// Target request URL.
        url: String,
        /// HTTP status code returned by the server.
        status: StatusCode,
    },

    /// CalDAV discovery response did not include the expected `<href>` element.
    #[error("Could not find {target} href\nraw: {preview}")]
    DiscoveryMissingHref {
        /// XML container tag being discovered (e.g. `current-user-principal`).
        target: &'static str,
        /// Bounded preview of the raw response body.
        preview: String,
    },

    /// A requested calendar name does not exist in the discovered calendar set.
    #[error("{}", format_calendar_not_found(name, available))]
    CalendarNotFound {
        /// Requested calendar name.
        name: String,
        /// Available calendar names discovered on the account.
        available: Vec<String>,
    },

    /// A requested event UID could not be found in the target calendar.
    #[error("Event not found — uid={uid}, calendar={calendar}")]
    EventNotFound {
        /// Requested event UID.
        uid: String,
        /// Calendar name that was searched.
        calendar: String,
    },

    /// A CalDAV `PUT` request to create or update an event failed.
    #[error("CalDAV {operation} failed ({}): {preview}", status.as_u16())]
    PutFailed {
        /// Operation label (`"PUT"` or `"PUT (update)"`).
        operation: &'static str,
        /// HTTP status code returned by the server.
        status: StatusCode,
        /// Bounded preview of the response body.
        preview: String,
    },

    /// A CalDAV `DELETE` request failed.
    #[error("CalDAV DELETE failed ({}): {preview}", status.as_u16())]
    DeleteFailed {
        /// HTTP status code returned by the server.
        status: StatusCode,
        /// Bounded preview of the response body.
        preview: String,
    },

    /// An HTTP response body exceeded the configured bounded buffer size.
    #[error("CalDAV response exceeded maximum allowed size of {limit} bytes")]
    ResponseTooLarge {
        /// Configured maximum response size in bytes.
        limit: usize,
    },

    /// Local midnight could not be converted to UTC for the given date.
    #[error("Could not convert local midnight to UTC ({date}): {source}")]
    TimeConversion {
        /// Date whose local midnight could not be resolved.
        date: Date,
        /// Underlying `jiff` error.
        #[source]
        source: jiff::Error,
    },

    /// Underlying HTTP transport error from `reqwest`.
    #[error(transparent)]
    Http(#[from] reqwest::Error),

    /// Internal protocol error (for example, an invalid HTTP method).
    #[error("CalDAV protocol error: {0}")]
    Protocol(&'static str),

    /// An async operation was cancelled before completion.
    #[error("CalDAV operation cancelled")]
    Cancelled,
}

fn format_calendar_not_found(name: &str, available: &[String]) -> String {
    if available.is_empty() {
        format!("Calendar '{name}' not found")
    } else {
        format!(
            "Calendar '{name}' not found (available: {})",
            available.join(", ")
        )
    }
}
