//! Command-line entry point for `icl`.

mod cli;

use std::process::ExitCode;

use anyhow::{Result, anyhow};
use clap::Parser;

use cli::{Cli, Commands, EventAction};
use icl::caldav::CalDavClient;
use icl::model::{
    AlarmReminder, CalendarName, CreateEventParams, DateRange, EventSchedule, EventUid,
    IanaTimeZone, RRule, UpdateEventParams, parse_date, parse_time,
};
use icl::output::{
    OutputFormat, format_calendars, format_created, format_error, format_event, format_events,
    format_ok,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = OutputFormat::from(cli.format);
    init_tracing();

    match run(cli.command, format).await {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}", format_error(&e.to_string(), format));
            ExitCode::FAILURE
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

async fn run(command: Commands, format: OutputFormat) -> Result<String> {
    match command {
        Commands::Calendars => {
            let client = CalDavClient::from_env().await?;
            Ok(format_calendars(client.calendars(), format))
        }

        Commands::Events { date, calendar } => {
            let range = DateRange::parse(&date)?;
            let calendar = calendar.map(CalendarName::new).transpose()?;
            let client = CalDavClient::from_env().await?;
            let events = client.events_in_range(range, calendar.as_ref()).await?;
            Ok(format_events(&events, format))
        }

        Commands::Event { action } => run_event_action(action, format).await,
    }
}

async fn run_event_action(action: EventAction, format: OutputFormat) -> Result<String> {
    match action {
        EventAction::Get { uid, calendar } => {
            let uid = EventUid::new(uid)?;
            let calendar = CalendarName::new(calendar)?;
            let client = CalDavClient::from_env().await?;
            match client.get_event(&uid, &calendar).await? {
                Some(ev) => Ok(format_event(&ev, format)),
                None => Err(anyhow!("Event not found: {uid}")),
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
            let date = parse_date(&date)?;
            let start_time = start.as_deref().map(parse_time).transpose()?;
            let end_time = end.as_deref().map(parse_time).transpose()?;
            let timezone = IanaTimeZone::resolve(tz.as_deref())?;
            let schedule = EventSchedule::from_parts(date, start_time, end_time, Some(timezone))?;
            let calendar = CalendarName::from_or_default(&calendar)?;
            let uid = uid.map(EventUid::new).transpose()?;
            let rrule = rrule
                .filter(|r| !r.trim().is_empty())
                .map(RRule::new)
                .transpose()?;
            let alarm = alarm.map(AlarmReminder::minutes_before);

            let params = CreateEventParams::new(title, schedule, calendar)
                .with_optional_location(location)
                .with_optional_description(description)
                .with_optional_uid(uid)
                .with_optional_alarm(alarm)
                .with_optional_rrule(rrule);

            let client = CalDavClient::from_env().await?;
            let created_uid = client.create_event(params).await?;
            Ok(format_created(&created_uid, format))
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
            let uid = EventUid::new(uid)?;
            let calendar = CalendarName::new(calendar)?;
            let date = date.as_deref().map(parse_date).transpose()?;
            let start_time = start.as_deref().map(parse_time).transpose()?;
            let end_time = end.as_deref().map(parse_time).transpose()?;
            let timezone = IanaTimeZone::resolve(tz.as_deref())?;
            let alarm = alarm.map(AlarmReminder::minutes_before);

            let params = UpdateEventParams::new(uid, calendar)
                .with_title(title)
                .with_date(date)
                .with_start_time(start_time)
                .with_end_time(end_time)
                .with_location(location)
                .with_description(description)
                .with_alarm(alarm)
                .with_timezone(Some(timezone));

            let client = CalDavClient::from_env().await?;
            client.update_event(params).await?;
            Ok(format_ok(format))
        }

        EventAction::Delete { uid, calendar } => {
            let uid = EventUid::new(uid)?;
            let calendar = CalendarName::new(calendar)?;
            let client = CalDavClient::from_env().await?;
            client.delete_event(&uid, &calendar).await?;
            Ok(format_ok(format))
        }
    }
}
