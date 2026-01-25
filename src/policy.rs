use crate::errors::{AppError, AppResult};
use directories::ProjectDirs;
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Policy {
    pub allow_create: bool,
    pub allow_deadline: bool,
    pub auto_tag_waiting: bool,
    pub mirror_pr_status: bool,
    pub stale_days: i64,
    pub waiting_days: i64,
    pub path: PathBuf,
}

const DEFAULT_RULES: &str = "Never create tasks unless explicitly asked\nNever touch deadlines unless asked\nTag waiting if title contains 'waiting on'\nIf a task has a URL to GitHub PR, mirror status in notes\nIf task is older than 14 days and not pinned, propose defer/someday\n";

impl Policy {
    pub fn load(path_override: Option<PathBuf>) -> AppResult<Self> {
        let path = if let Some(path) = path_override {
            path
        } else {
            default_policy_path()?
        };
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, DEFAULT_RULES)?;
        }
        let raw = fs::read_to_string(&path)?;
        Ok(parse_policy(&raw, path))
    }
}

fn default_policy_path() -> AppResult<PathBuf> {
    let dirs = ProjectDirs::from("dev", "haasonsaas", "loopcloser")
        .ok_or_else(|| AppError::validation("path_error", "Could not resolve config directory."))?;
    Ok(dirs.config_dir().join("policy.rules"))
}

fn parse_policy(contents: &str, path: PathBuf) -> Policy {
    let mut policy = Policy {
        allow_create: false,
        allow_deadline: false,
        auto_tag_waiting: false,
        mirror_pr_status: false,
        stale_days: 14,
        waiting_days: 7,
        path,
    };

    let number_re = Regex::new(r"(\d+)").unwrap();

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_lowercase();
        if lower.contains("never create tasks") {
            policy.allow_create = false;
        }
        if lower.contains("never touch deadlines") {
            policy.allow_deadline = false;
        }
        if lower.contains("tag waiting") {
            policy.auto_tag_waiting = true;
        }
        if lower.contains("mirror status") && lower.contains("github") {
            policy.mirror_pr_status = true;
        }
        if lower.contains("older than") && lower.contains("days") {
            if let Some(cap) = number_re.captures(&lower) {
                if let Ok(value) = cap[1].parse::<i64>() {
                    policy.stale_days = value;
                }
            }
        }
        if lower.contains("waiting") && lower.contains("days") && lower.contains("hasn't moved") {
            if let Some(cap) = number_re.captures(&lower) {
                if let Ok(value) = cap[1].parse::<i64>() {
                    policy.waiting_days = value;
                }
            }
        }
    }

    policy
}

pub fn policy_path() -> AppResult<PathBuf> {
    default_policy_path()
}

pub fn ensure_policy_file(path: Option<PathBuf>) -> AppResult<PathBuf> {
    let policy = Policy::load(path)?;
    Ok(policy.path)
}

pub fn policy_exists(path: &Path) -> bool {
    path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loads_default_policy_when_missing() {
        let tmp = std::env::temp_dir().join(format!("loopcloser-policy-{}.rules", uuid::Uuid::new_v4()));
        if tmp.exists() {
            fs::remove_file(&tmp).ok();
        }
        let policy = Policy::load(Some(tmp.clone())).expect("policy load");
        assert!(policy.auto_tag_waiting);
        assert!(policy.stale_days >= 14);
        assert!(tmp.exists());
    }
}
