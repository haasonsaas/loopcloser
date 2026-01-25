use crate::errors::{AppError, AppResult};
use crate::types::CaptureDraft;
use crate::util::unique_vec;
use serde::Deserialize;
use std::env;
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LlmCapture {
    title: Option<String>,
    notes: Option<String>,
    tags: Option<Vec<String>>,
    urls: Option<Vec<String>>,
    project: Option<String>,
    area: Option<String>,
    checklist: Option<Vec<String>>,
    tasks: Option<Vec<String>>,
}

pub fn parse_with_llm(text: &str) -> AppResult<CaptureDraft> {
    let cmd = env::var("LC_LLM_CMD")
        .map_err(|_| AppError::external("llm_missing", "LC_LLM_CMD not set"))?;

    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| AppError::external("llm_cmd", "Failed to run LC_LLM_CMD"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("llm_cmd", &stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let parsed: LlmCapture = serde_json::from_str(&stdout)?;

    let mut task_lines = parsed.tasks.unwrap_or_default();
    if task_lines.len() > 3 {
        task_lines.truncate(3);
    }

    Ok(CaptureDraft {
        title: parsed.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
        notes: parsed.notes.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
        tags: unique_vec(parsed.tags.unwrap_or_default()),
        urls: unique_vec(parsed.urls.unwrap_or_default()),
        project: parsed.project.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()),
        area: parsed.area.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()),
        checklist: unique_vec(parsed.checklist.unwrap_or_default()),
        task_lines: unique_vec(task_lines),
    })
}
