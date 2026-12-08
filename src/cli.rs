//! CLI argument definitions (`clap`).

use clap::{Parser, Subcommand, ValueEnum};

use icl::output::OutputFormat;

/// CLI output format flag mapping into [`OutputFormat`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum CliFormat {
    Json,
    Text,
}

impl From<CliFormat> for OutputFormat {
    fn from(value: CliFormat) -> Self {
        match value {
            CliFormat::Json => Self::Json,
            CliFormat::Text => Self::Text,
        }
    }
}

#[derive(Parser)]
#[command(name = "icl", version, about = "iCloud CalDAV CLI")]
pub(crate) struct Cli {
    /// Output format
    #[arg(long, global = true, value_enum, default_value_t = CliFormat::Json)]
    pub(crate) format: CliFormat,

    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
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
pub(crate) enum EventAction {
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
}
