# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Public library target (`src/lib.rs`) with crate-level documentation, item docs, and runnable doc tests (`cargo test --doc`).
- Structured library error enum (`icl::Error` via `thiserror`), keeping `anyhow` strictly at the CLI binary edge.
- Validated domain types (`EventUid`, `CalendarName`, `IanaTimeZone`, `RRule`, `AlarmReminder`, `DateRange`, `EventSchedule`, `CalDavConfig`, `Credentials`) with `#[non_exhaustive]` public structs/enums and fluent builders.
- `rust-toolchain.toml` pinning the `stable` channel with `rustfmt` and `clippy`, plus workspace lint policy (`[lints.rust]`, `[lints.clippy]`, `clippy.toml`) forbidding `unsafe_code`, enabling `clippy::pedantic`, and denying `unwrap_used`/`expect_used`/`panic` in non-test code.

### Changed

- Bumped MSRV (`rust-version`) to `1.92` (Edition 2024) and updated CI and `README.md` to match.
- Bounded HTTP response body reading (`16 MiB` default, `64 KiB` error previews), bounded 1Password token file reads (`64 KiB`), added HTTP connect timeout (`10s`), and enforced timeout + `kill_on_drop(true)` on 1Password CLI (`op`) subprocesses.
- Replaced `OnceLock` with `std::sync::LazyLock` for custom HTTP methods, introduced native `async fn` in traits for secret-backend testability, and removed intermediate `Vec` allocations when serializing JSON slices.
- Migrated date, time, and system IANA timezone handling from `chrono` and `iana-time-zone` to `jiff`, removing the unmaintained `chrono` advisory (`RUSTSEC-2026-0543`).
- Split the codebase into focused internal modules (`cli`, `model`, `ical`, `output`, and `caldav/{mod,auth,xml}`).
- Query multiple calendars concurrently (bounded to 8 in-flight requests) in `icl events` with deterministic event sorting.
- Switched 1Password CLI credential fallback to async I/O (`tokio::fs` and `tokio::process`) running username and password lookups concurrently.
- Replaced intermediate `serde_json::Value` allocations in output formatting with direct `Serialize` structs, and reduced allocations in iCalendar generation/parsing and text formatting.
- Trimmed unused Cargo features across `reqwest`, `tokio`, `tracing`, and `tracing-subscriber` for faster builds and a smaller release binary.

### Fixed

- Decoded XML character references (such as `&amp;` and `&#10;`) and CDATA blocks consistently in WebDAV/CalDAV XML responses (`displayname`, `href`, `calendar-data`).
- Replaced brittle substring matching during principal and calendar-home discovery with namespace-agnostic streaming XML parsing.
- Prevented a potential UTF-8 slice panic when normalizing malformed non-ASCII `DTSTART`/`DTEND` values.

## [2.1.0] - 2026-12-07

### Added

- Initial open-source release of `icl`, an iCloud Calendar CalDAV CLI.
- Automatic CalDAV principal and calendar-home discovery.
- `icl calendars` to list calendars in JSON or text format.
- `icl events` to query events for `today`, `tomorrow`, `week`, a single date, or a date range (`YYYY-MM-DD..YYYY-MM-DD`).
- Single-event CRUD commands: `icl event get`, `icl event create`, `icl event update`, and `icl event delete`.
- Support for timed and all-day events, `--alarm` reminders, `--rrule` recurrence rules, and local or explicit IANA timezones (`--tz` / `ICL_TZ`).
- Credential loading via `ICLOUD_CALDAV_USERNAME` / `ICLOUD_CALDAV_PASSWORD` with optional 1Password CLI fallback (`ICL_OP_USERNAME_REF` / `ICL_OP_PASSWORD_REF`).
- Optional diagnostic logging to `stderr` via `RUST_LOG`.
