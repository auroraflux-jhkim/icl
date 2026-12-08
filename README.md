# icl

A command-line client for iCloud Calendar over CalDAV. List calendars, read events, and create, update, or delete events — including alarms and recurrence rules — from a terminal, a script, or an AI agent.

## Why

On macOS, EventKit requires interactive privacy permission prompts that break in cron jobs, launchd agents, and SSH sessions. `icl` talks to iCloud directly over CalDAV (`https://caldav.icloud.com/`), so it works consistently in headless and cross-platform environments.

## Features

- Automatic CalDAV principal and calendar-home discovery
- List calendars (`calendars`) and query events (`events` for `today`, `tomorrow`, `week`, a single date, or a date range)
- Single-event CRUD: `event get`, `event create`, `event update`, `event delete`
- Alarms (`--alarm` minutes before) and recurrence rules (`--rrule`)
- Uses the system's local IANA timezone for timed events by default, overridable via `--tz` or `ICL_TZ`
- JSON (default) or human-readable `text` output via `--format`
- Optional diagnostic logging to `stderr` via `RUST_LOG`

## Status & Known Limitations

- `icl` is usable for daily calendar reads and simple event management.
- `event update` rebuilds the `VEVENT` from parsed fields (`GET` → merge → `PUT`). Extended iCalendar properties such as `RRULE`, `EXDATE`, and non-minute `VALARM` triggers are not preserved when updating an existing event.

## Install

Requires Rust 1.92+ (2024 edition).

```bash
cargo install --path .
```

Or build without installing:

```bash
cargo build --release
# Binary is at ./target/release/icl
```

## Authentication & Configuration

Generate an [app-specific password](https://support.apple.com/en-us/102654) for your Apple Account, then configure credentials using either method:

1. **Environment variables:** set `ICLOUD_CALDAV_USERNAME` (your Apple Account email) and `ICLOUD_CALDAV_PASSWORD` (your app-specific password).
2. **1Password CLI fallback:** if the above variables are unset, set `ICL_OP_USERNAME_REF` and `ICL_OP_PASSWORD_REF` to `op://` secret references and provide a service account token in `OP_SERVICE_ACCOUNT_TOKEN` (or `~/.config/op/service-account-token`).

### Optional Environment Variables

| Variable | Description | Default |
| --- | --- | --- |
| `ICL_DEFAULT_CALENDAR` | Default calendar name for `icl event create` (overridden by `--calendar`) | `Home` |
| `ICL_TZ` | IANA timezone for timed events in `event create` and `event update` (overridden by `--tz`) | System local IANA timezone (fallback: `UTC`) |
| `RUST_LOG` | Enable diagnostic tracing logs on `stderr` (e.g., `RUST_LOG=icl=debug`) | Off |

## Usage

Global option accepted by all commands:

- `--format <FORMAT>`: `json` (default) or `text`

### Examples

```bash
# List all calendars
icl calendars
icl calendars --format text

# List events (defaults to --date today)
icl events
icl events --date tomorrow --format text
icl events --date week
icl events --date 2026-03-20..2026-03-25 --calendar Home

# Fetch a single event by UID
icl event get <uid> --calendar Home

# Create a timed event with a 30-minute reminder (uses system local timezone)
icl event create \
  --title "Chess Club" \
  --date 2026-03-25 \
  --start 16:00 \
  --end 17:00 \
  --calendar Home \
  --location "Community Center" \
  --alarm 30

# Create a timed event in an explicit IANA timezone
icl event create \
  --title "Design Review" \
  --date 2026-03-25 \
  --start 10:00 \
  --end 11:00 \
  --tz America/New_York

# Create an all-day event (omit --start and --end; --calendar defaults to $ICL_DEFAULT_CALENDAR or "Home")
icl event create --title "Holiday" --date 2026-03-26

# Create a recurring event
icl event create \
  --title "Soccer" \
  --date 2026-03-28 \
  --start 09:00 \
  --end 10:00 \
  --rrule "FREQ=WEEKLY;BYDAY=SA;UNTIL=20260607T000000Z"

# Update an existing event
icl event update <uid> --calendar Home --title "Chess Club (moved)" --start 17:00 --end 18:00

# Delete an event
icl event delete <uid> --calendar Home

# Enable debug logging to stderr while keeping stdout clean JSON
RUST_LOG=icl=debug icl calendars
```

### Command Reference

| Command | Options & Defaults |
| --- | --- |
| `icl calendars` | `--format <json\|text>` (default: `json`) |
| `icl events` | `--date <today\|tomorrow\|week\|YYYY-MM-DD\|YYYY-MM-DD..YYYY-MM-DD>` (default: `today`), `--calendar <CALENDAR>` |
| `icl event get <UID>` | `--calendar <CALENDAR>` (required) |
| `icl event create` | `--title <TITLE>` (required), `--date <YYYY-MM-DD>` (required), `--start <HH:MM>`, `--end <HH:MM>`, `--calendar <CALENDAR>` (default: `Home`, env: `ICL_DEFAULT_CALENDAR`), `--location <LOCATION>`, `--description <DESCRIPTION>`, `--uid <UID>`, `--alarm <MINUTES>`, `--rrule <RRULE>`, `--tz <TZ>` (default: system timezone, env: `ICL_TZ`) |
| `icl event update <UID>` | `--calendar <CALENDAR>` (required), `--title`, `--date`, `--start`, `--end`, `--location`, `--description`, `--alarm <MINUTES>`, `--tz <TZ>` (default: system timezone, env: `ICL_TZ`) |
| `icl event delete <UID>` | `--calendar <CALENDAR>` (required) |

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo build
cargo test
```

### Architecture

- `src/lib.rs` — public library root re-exporting typed domain, CalDAV, iCalendar, error, and output modules
- `src/main.rs` — CLI entry point, tracing setup, and command dispatch
- `src/cli.rs` — `clap` CLI subcommands, flags, and environment variable bindings
- `src/error.rs` — structured `thiserror` error types (`Error`, `Result`)
- `src/model.rs` — validated domain types (`EventUid`, `CalendarName`, `IanaTimeZone`, `RRule`, `AlarmReminder`, `DateRange`, `EventSchedule`, `Event`, `CalendarInfo`, and CRUD builders)
- `src/caldav/` — async CalDAV transport with bounded response reads, discovery, concurrent event queries, CRUD (`mod.rs`), credential loading with 1Password CLI timeout/cancellation (`auth.rs`), and streaming WebDAV XML parsing (`xml.rs`)
- `src/ical.rs` — RFC 5545 iCalendar generation, parsing, line folding/unfolding, and datetime normalization
- `src/output.rs` — zero-intermediate-allocation JSON and human-readable text formatters

## Trademarks

`icl` is an independent open-source project and is not affiliated with, sponsored by, or endorsed by Apple Inc. or 1Password (AgileBits Inc.). Apple, iCloud, macOS, and EventKit are trademarks of Apple Inc.; 1Password is a trademark of AgileBits Inc.

## License

MIT — see [LICENSE](LICENSE).
