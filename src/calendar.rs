use crate::errors::{AppError, AppResult};
use crate::types::{CalendarReport, LoopItem};
use crate::util::now_rfc3339;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::env;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    pub start: String,
    pub end: Option<String>,
    pub notes: Option<String>,
    pub url: Option<String>,
    #[serde(default)]
    pub attendees: Vec<String>,
    pub follow_up: Option<bool>,
}

pub fn build_calendar_report(lookback_days: i64) -> AppResult<CalendarReport> {
    let events = load_events()?;
    let now: DateTime<Local> = Local::now();
    let mut missing = Vec::new();
    for event in events.iter() {
        if is_missing_followup(event, &now, lookback_days) {
            missing.push(event_to_loop_item(event));
        }
    }

    Ok(CalendarReport {
        generated_at: now_rfc3339(),
        events_checked: events.len(),
        missing_followups: missing,
    })
}

fn calendar_cmd() -> Option<String> {
    env::var("LC_CALENDAR_CMD").ok().filter(|cmd| !cmd.trim().is_empty())
}

fn load_events() -> AppResult<Vec<CalendarEvent>> {
    let cmd = calendar_cmd().ok_or_else(|| {
        AppError::external(
            "missing_calendar_cmd",
            "LC_CALENDAR_CMD is not set; calendar integration is disabled.",
        )
    })?;

    let child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|_| AppError::external("calendar_cmd", "Failed to run LC_CALENDAR_CMD"))?;

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("calendar_cmd", &stderr));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let events: Vec<CalendarEvent> = serde_json::from_str(&stdout)?;
    Ok(events)
}

fn is_missing_followup(event: &CalendarEvent, now: &DateTime<Local>, lookback_days: i64) -> bool {
    if event.follow_up.unwrap_or(false) {
        return false;
    }
    let event_time = event
        .end
        .as_ref()
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .or_else(|| DateTime::parse_from_rfc3339(&event.start).ok());
    let event_time = match event_time {
        Some(value) => value.with_timezone(&Local),
        None => return false,
    };
    if event_time > *now {
        return false;
    }
    let age_days = now.signed_duration_since(event_time).num_days();
    if age_days > lookback_days {
        return false;
    }

    let notes = event.notes.clone().unwrap_or_default().to_lowercase();
    let keywords = ["follow up", "follow-up", "action item", "todo", "next step"];
    if keywords.iter().any(|key| notes.contains(key)) {
        return false;
    }

    true
}

fn event_to_loop_item(event: &CalendarEvent) -> LoopItem {
    LoopItem {
        source: "calendar/followup".to_string(),
        title: event.title.clone(),
        url: event.url.clone(),
        meta: json!({
            "id": event.id,
            "start": event.start,
            "end": event.end,
            "attendees": event.attendees,
        }),
    }
}
