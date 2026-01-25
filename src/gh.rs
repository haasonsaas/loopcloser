use crate::errors::{AppError, AppResult};
use serde::Deserialize;
use std::process::Command;

#[derive(Debug, Clone, Deserialize)]
pub struct GhRepo {
    #[serde(rename = "nameWithOwner")]
    pub name_with_owner: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GhUser {
    pub login: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GhPull {
    pub number: i64,
    pub title: String,
    pub url: String,
    pub author: Option<GhUser>,
    pub repository: GhRepo,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(default, rename = "isDraft")]
    pub is_draft: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GhIssue {
    pub number: i64,
    pub title: String,
    pub url: String,
    pub repository: GhRepo,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
}

pub fn ensure_gh() -> AppResult<()> {
    let output = Command::new("gh").arg("--version").output();
    match output {
        Ok(output) if output.status.success() => Ok(()),
        _ => Err(AppError::external(
            "missing_gh",
            "gh CLI not found in PATH. Install gh to enable GitHub loops.",
        )),
    }
}

pub fn list_review_requests() -> AppResult<Vec<GhPull>> {
    ensure_gh()?;
    let output = Command::new("gh")
        .args([
            "pr",
            "list",
            "--review-requested",
            "@me",
            "--state",
            "open",
            "--json",
            "number,title,url,author,repository,updatedAt,isDraft",
        ])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(_) => {
            return Err(AppError::external(
                "gh_error",
                "Failed to execute gh CLI.",
            ))
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("gh_error", &stderr));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let pulls: Vec<GhPull> = serde_json::from_str(&stdout)?;
    Ok(pulls)
}

pub fn list_assigned_issues() -> AppResult<Vec<GhIssue>> {
    ensure_gh()?;
    let output = Command::new("gh")
        .args([
            "issue",
            "list",
            "--assignee",
            "@me",
            "--state",
            "open",
            "--json",
            "number,title,url,repository,updatedAt",
        ])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(_) => {
            return Err(AppError::external(
                "gh_error",
                "Failed to execute gh CLI.",
            ))
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("gh_error", &stderr));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let issues: Vec<GhIssue> = serde_json::from_str(&stdout)?;
    Ok(issues)
}

pub fn pr_state_for_url(url: &str) -> AppResult<Option<String>> {
    if !url.contains("github.com") || !url.contains("/pull/") {
        return Ok(None);
    }
    ensure_gh()?;
    let output = Command::new("gh")
        .args(["pr", "view", url, "--json", "state,isDraft,merged"])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(_) => {
            return Err(AppError::external(
                "gh_error",
                "Failed to execute gh CLI.",
            ))
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("gh_error", &stderr));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let value: serde_json::Value = serde_json::from_str(&stdout)?;
    let state = value
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let is_draft = value.get("isDraft").and_then(|v| v.as_bool()).unwrap_or(false);
    let merged = value.get("merged").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut label = state.to_string();
    if merged {
        label = "MERGED".to_string();
    } else if is_draft {
        label = format!("{} (draft)", label);
    }
    Ok(Some(label))
}
