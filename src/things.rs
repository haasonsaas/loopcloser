use crate::errors::{AppError, AppResult};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::env;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskOutput {
    pub id: String,
    pub title: String,
    pub notes: Option<String>,
    pub url: Option<String>,
    pub status: String,
    pub bucket: String,
    pub start_date: Option<String>,
    pub deadline: Option<String>,
    pub pinned: bool,
    pub priority: Option<i64>,
    pub repeat_interval: Option<i64>,
    pub repeat_unit: Option<String>,
    pub repeat_from: Option<String>,
    pub project: Option<String>,
    pub area: Option<String>,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportData {
    pub version: i64,
    pub exported_at: String,
    pub tasks: Vec<TaskRecord>,
    pub projects: Vec<ProjectRecord>,
    pub areas: Vec<AreaRecord>,
    pub tags: Vec<TagRecord>,
    pub task_tags: Vec<TaskTagRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub title: String,
    pub notes: Option<String>,
    pub url: Option<String>,
    pub status: String,
    pub bucket: String,
    pub start_date: Option<String>,
    pub deadline: Option<String>,
    pub pinned: bool,
    pub priority: Option<i64>,
    pub repeat_interval: Option<i64>,
    pub repeat_unit: Option<String>,
    pub repeat_from: Option<String>,
    pub project_id: Option<String>,
    pub area_id: Option<String>,
    pub evening: bool,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub id: String,
    pub title: String,
    pub area_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AreaRecord {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagRecord {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTagRecord {
    pub task_id: String,
    pub tag_id: String,
}

#[derive(Debug, Clone)]
pub struct UpdateParams {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub url: Option<String>,
    pub tags: Option<Vec<String>>,
    pub project: Option<String>,
    pub area: Option<String>,
    pub pin: Option<bool>,
    pub deadline: Option<String>,
    pub complete: bool,
}

fn things_bin() -> String {
    env::var("LC_THINGS_CLI").unwrap_or_else(|_| "things-agent-cli".to_string())
}

fn run_things(args: &[String]) -> AppResult<String> {
    let output = Command::new(things_bin()).args(args).output();
    let output = match output {
        Ok(output) => output,
        Err(_) => {
            return Err(AppError::external(
                "missing_things_cli",
                "things-agent-cli not found in PATH (set LC_THINGS_CLI).",
            ))
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external(
            "things_cli_error",
            &format!("things-agent-cli error: {stderr}"),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub fn show_task(id: &str) -> AppResult<TaskOutput> {
    let args = vec!["show".to_string(), id.to_string(), "--json".to_string()];
    let stdout = run_things(&args)?;
    let task: TaskOutput = serde_json::from_str(&stdout)?;
    Ok(task)
}

pub fn update_task(id: &str, params: &UpdateParams, dry_run: bool) -> AppResult<serde_json::Value> {
    let mut args = vec!["update".to_string(), id.to_string()];
    if let Some(title) = &params.title {
        args.push("--title".to_string());
        args.push(title.clone());
    }
    if let Some(notes) = &params.notes {
        args.push("--notes".to_string());
        args.push(notes.clone());
    }
    if let Some(url) = &params.url {
        args.push("--url".to_string());
        args.push(url.clone());
    }
    if let Some(tags) = &params.tags {
        args.push("--tags".to_string());
        args.push(tags.join(","));
    }
    if let Some(project) = &params.project {
        args.push("--project".to_string());
        args.push(project.clone());
    }
    if let Some(area) = &params.area {
        args.push("--area".to_string());
        args.push(area.clone());
    }
    if let Some(pin) = params.pin {
        if pin {
            args.push("--pin".to_string());
        } else {
            args.push("--unpin".to_string());
        }
    }
    if let Some(deadline) = &params.deadline {
        args.push("--deadline".to_string());
        args.push(deadline.clone());
    }
    if params.complete {
        args.push("--complete".to_string());
    }
    if dry_run {
        args.push("--dry-run".to_string());
    }

    let stdout = run_things(&args)?;
    let value: serde_json::Value = serde_json::from_str(&stdout)?;
    Ok(value)
}

pub fn add_task(draft: &crate::types::TaskDraft, dry_run: bool) -> AppResult<serde_json::Value> {
    let mut args = vec!["add".to_string(), draft.title.clone()];
    if let Some(notes) = &draft.notes {
        args.push("--notes".to_string());
        args.push(notes.clone());
    }
    if !draft.tags.is_empty() {
        args.push("--tags".to_string());
        args.push(draft.tags.join(","));
    }
    if let Some(project) = &draft.project {
        args.push("--project".to_string());
        args.push(project.clone());
    }
    if let Some(area) = &draft.area {
        args.push("--area".to_string());
        args.push(area.clone());
    }
    if let Some(url) = draft.urls.first() {
        args.push("--url".to_string());
        args.push(url.clone());
    }
    if dry_run {
        args.push("--dry-run".to_string());
    }

    let stdout = run_things(&args)?;
    let value: serde_json::Value = serde_json::from_str(&stdout)?;
    Ok(value)
}

pub fn search_tasks(query: &str, limit: Option<usize>) -> AppResult<Vec<TaskOutput>> {
    let mut args = vec![
        "search".to_string(),
        query.to_string(),
        "--format".to_string(),
        "json".to_string(),
    ];
    if let Some(limit) = limit {
        args.push("--limit".to_string());
        args.push(limit.to_string());
    }
    let stdout = run_things(&args)?;
    let tasks: Vec<TaskOutput> = serde_json::from_str(&stdout)?;
    Ok(tasks)
}

pub fn brief() -> AppResult<serde_json::Value> {
    let args = vec!["brief".to_string(), "--json".to_string()];
    let stdout = run_things(&args)?;
    let value: serde_json::Value = serde_json::from_str(&stdout)?;
    Ok(value)
}

pub fn nudge() -> AppResult<serde_json::Value> {
    let args = vec!["nudge".to_string(), "--json".to_string()];
    let stdout = run_things(&args)?;
    let value: serde_json::Value = serde_json::from_str(&stdout)?;
    Ok(value)
}

pub fn export_data() -> AppResult<ExportData> {
    let args = vec![
        "export".to_string(),
        "--format".to_string(),
        "json".to_string(),
    ];
    let stdout = run_things(&args)?;
    let data: ExportData = serde_json::from_str(&stdout)?;
    Ok(data)
}

pub fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}
