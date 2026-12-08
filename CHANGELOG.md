# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
