mod caldav;
mod ical;
mod output;

use anyhow::{Result, bail};
use chrono::{Local, NaiveDate, NaiveTime};
use clap::{Parser, Subcommand, ValueEnum};

use caldav::{CalDavClient, CreateEventParams, UpdateEventParams};
use ical::resolve_timezone;
use output::{
    format_calendars, format_created, format_error, format_event, format_events, format_ok,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Json,
    Text,
}

impl OutputFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "text",
        }
    }
}

#[derive(Parser)]
#[command(name = "icl", version, about = "iCloud CalDAV CLI")]
struct Cli {
    /// Output format
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List all calendars
    Calendars,

    /// List events
    Events {
        /// Date: today, tomorrow, week, YYYY-MM-DD, or YYYY-MM-DD..YYYY-MM-DD
        #[arg(long, default_value = "today")]
        date: String,

        /// Calendar name filter
        #[arg(long)]
        calendar: Option<String>,
    },

    /// Single event operations
    Event {
        #[command(subcommand)]
        action: EventAction,
    },
}

#[derive(Subcommand)]
enum EventAction {
    /// Get a single event by UID
    Get {
        /// Event UID
        uid: String,
        /// Calendar name
        #[arg(long)]
        calendar: String,
    },

    /// Create a new event
    Create {
        /// Event title
        #[arg(long)]
        title: String,
        /// Event date (YYYY-MM-DD)
        #[arg(long)]
        date: String,
        /// Start time (HH:MM)
        #[arg(long)]
        start: Option<String>,
        /// End time (HH:MM)
        #[arg(long)]
        end: Option<String>,
        /// Calendar name
        #[arg(long, env = "ICL_DEFAULT_CALENDAR", default_value = "Home")]
        calendar: String,
        /// Event location
        #[arg(long)]
        location: Option<String>,
        /// Event description
        #[arg(long)]
        description: Option<String>,
        /// Optional UID (auto-generated if omitted)
        #[arg(long)]
        uid: Option<String>,
        /// Alarm reminder in minutes before event
        #[arg(long)]
        alarm: Option<u32>,
        /// RRULE for recurring events (e.g. "FREQ=WEEKLY;BYDAY=SA;UNTIL=20260607T000000Z")
        #[arg(long)]
        rrule: Option<String>,
        /// IANA timezone for timed events (defaults to system timezone)
        #[arg(long, env = "ICL_TZ")]
        tz: Option<String>,
    },

    /// Update an existing event
    Update {
        /// Event UID
        uid: String,
        /// Calendar name
        #[arg(long)]
        calendar: String,
        /// Event title
        #[arg(long)]
        title: Option<String>,
        /// Event date (YYYY-MM-DD)
        #[arg(long)]
        date: Option<String>,
        /// Start time (HH:MM)
        #[arg(long)]
        start: Option<String>,
        /// End time (HH:MM)
        #[arg(long)]
        end: Option<String>,
        /// Event location
        #[arg(long)]
        location: Option<String>,
        /// Event description
        #[arg(long)]
        description: Option<String>,
        /// Alarm reminder in minutes before event
        #[arg(long)]
        alarm: Option<u32>,
        /// IANA timezone for timed events (defaults to system timezone)
        #[arg(long, env = "ICL_TZ")]
        tz: Option<String>,
    },

    /// Delete an event
    Delete {
        /// Event UID
        uid: String,
        /// Calendar name
        #[arg(long)]
        calendar: String,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    init_tracing();
    let fmt = cli.format.as_str();

    let result = run(cli.command, fmt).await;
    match result {
        Ok(output) => {
            println!("{output}");
        }
        Err(e) => {
            eprintln!("{}", format_error(&e.to_string(), fmt));
            std::process::exit(1);
        }
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("off"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

async fn run(command: Commands, fmt: &str) -> Result<String> {
    match command {
        Commands::Calendars => {
            let client = CalDavClient::from_env().await?;
            let cals = client.calendars();
            Ok(format_calendars(&cals, fmt))
        }

        Commands::Events { date, calendar } => {
            let (start, end) = parse_date_range(&date)?;
            let client = CalDavClient::from_env().await?;
            let events = client
                .events_in_range(start, end, calendar.as_deref())
                .await?;
            Ok(format_events(&events, fmt))
        }

        Commands::Event { action } => match action {
            EventAction::Get { uid, calendar } => {
                let client = CalDavClient::from_env().await?;
                match client.get_event(&uid, &calendar).await? {
                    Some(ev) => Ok(format_event(&ev, fmt)),
                    None => Err(anyhow::anyhow!("Event not found: {uid}")),
                }
            }

            EventAction::Create {
                title,
                date,
                start,
                end,
                calendar,
                location,
                description,
                uid,
                alarm,
                rrule,
                tz,
            } => {
                let date = parse_single_date(&date)?;
                let start_time = start.as_deref().map(parse_time).transpose()?;
                let end_time = end.as_deref().map(parse_time).transpose()?;
                if start_time.is_some() != end_time.is_some() {
                    bail!("Both --start and --end must be provided for a timed event");
                }
                let timezone = resolve_timezone(tz.as_deref())?;
                let calendar = resolve_calendar_name(&calendar);

                let params = CreateEventParams {
                    title,
                    date,
                    start_time,
                    end_time,
                    calendar,
                    location,
                    description,
                    uid,
                    alarm,
                    rrule,
                    timezone: Some(timezone),
                };
                let client = CalDavClient::from_env().await?;
                let created_uid = client.create_event(params).await?;
                Ok(format_created(&created_uid, fmt))
            }

            EventAction::Update {
                uid,
                calendar,
                title,
                date,
                start,
                end,
                location,
                description,
                alarm,
                tz,
            } => {
                let date = date.as_deref().map(parse_single_date).transpose()?;
                let start_time = start.as_deref().map(parse_time).transpose()?;
                let end_time = end.as_deref().map(parse_time).transpose()?;
                let timezone = resolve_timezone(tz.as_deref())?;
                let location_update = location.map(Some);
                let description_update = description.map(Some);
                let alarm_update = alarm.map(Some);

                let params = UpdateEventParams {
                    uid,
                    calendar,
                    title,
                    date,
                    start_time: start_time.map(Some),
                    end_time: end_time.map(Some),
                    location: location_update,
                    description: description_update,
                    alarm: alarm_update,
                    timezone: Some(timezone),
                };
                let client = CalDavClient::from_env().await?;
                client.update_event(params).await?;
                Ok(format_ok(fmt))
            }

            EventAction::Delete { uid, calendar } => {
                let client = CalDavClient::from_env().await?;
                client.delete_event(&uid, &calendar).await?;
                Ok(format_ok(fmt))
            }
        },
    }
}

fn resolve_calendar_name(calendar: &str) -> String {
    if calendar.trim().is_empty() {
        "Home".to_string()
    } else {
        calendar.to_string()
    }
}

fn parse_date_range(input: &str) -> Result<(NaiveDate, NaiveDate)> {
    let today = Local::now().date_naive();
    match input {
        "today" => Ok((today, today)),
        "tomorrow" => {
            let d = today.succ_opt().unwrap_or(today);
            Ok((d, d))
        }
        "week" => {
            let end = today
                .checked_add_days(chrono::Days::new(6))
                .unwrap_or(today);
            Ok((today, end))
        }
        s if s.contains("..") => {
            let (start_str, end_str) = s.split_once("..").unwrap();
            let start = parse_single_date(start_str)?;
            let end = parse_single_date(end_str)?;
            if end < start {
                bail!("Invalid date range '{s}': end date must not be before start date");
            }
            Ok((start, end))
        }
        s => {
            let d = parse_single_date(s)?;
            Ok((d, d))
        }
    }
}

fn parse_single_date(s: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| anyhow::anyhow!("Invalid date: '{s}'. Use YYYY-MM-DD"))
}

fn parse_time(s: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(s, "%H:%M")
        .map_err(|_| anyhow::anyhow!("Invalid time: '{s}'. Use HH:MM"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use std::ffi::OsStr;

    #[test]
    fn test_cli_event_create_env_bindings() {
        let cmd = Cli::command();
        let event_cmd = cmd.find_subcommand("event").unwrap();
        let create_cmd = event_cmd.find_subcommand("create").unwrap();
        let update_cmd = event_cmd.find_subcommand("update").unwrap();

        let cal_arg = create_cmd
            .get_arguments()
            .find(|a| a.get_id() == "calendar")
            .unwrap();
        assert_eq!(cal_arg.get_env(), Some(OsStr::new("ICL_DEFAULT_CALENDAR")));

        let create_tz_arg = create_cmd
            .get_arguments()
            .find(|a| a.get_id() == "tz")
            .unwrap();
        assert_eq!(create_tz_arg.get_env(), Some(OsStr::new("ICL_TZ")));

        let update_tz_arg = update_cmd
            .get_arguments()
            .find(|a| a.get_id() == "tz")
            .unwrap();
        assert_eq!(update_tz_arg.get_env(), Some(OsStr::new("ICL_TZ")));
    }

    #[test]
    fn test_cli_parse_create_with_tz_and_calendar() {
        let cli = Cli::try_parse_from([
            "icl",
            "event",
            "create",
            "--title",
            "Standup",
            "--date",
            "2026-03-25",
            "--start",
            "09:00",
            "--end",
            "09:30",
            "--calendar",
            "Work",
            "--tz",
            "America/New_York",
        ])
        .unwrap();

        match cli.command {
            Commands::Event {
                action:
                    EventAction::Create {
                        calendar,
                        tz,
                        start,
                        end,
                        ..
                    },
            } => {
                assert_eq!(calendar, "Work");
                assert_eq!(tz.as_deref(), Some("America/New_York"));
                assert_eq!(start.as_deref(), Some("09:00"));
                assert_eq!(end.as_deref(), Some("09:30"));
            }
            _ => panic!("expected EventAction::Create"),
        }
    }

    #[test]
    fn test_cli_rejects_invalid_format() {
        assert!(Cli::try_parse_from(["icl", "--format", "yaml", "calendars"]).is_err());
    }

    #[test]
    fn test_resolve_calendar_name() {
        assert_eq!(resolve_calendar_name("Work"), "Work");
        assert_eq!(resolve_calendar_name(""), "Home");
        assert_eq!(resolve_calendar_name("   "), "Home");
    }

    #[test]
    fn test_parse_date_range_valid_and_reversed() {
        let (s, e) = parse_date_range("2026-03-20..2026-03-25").unwrap();
        assert_eq!(s, NaiveDate::from_ymd_opt(2026, 3, 20).unwrap());
        assert_eq!(e, NaiveDate::from_ymd_opt(2026, 3, 25).unwrap());
        assert!(parse_date_range("2026-03-25..2026-03-20").is_err());
    }
}
