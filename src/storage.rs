use crate::errors::{AppError, AppResult};
use crate::types::{PruneResult, Proposal, ProposalSummary};
use directories::ProjectDirs;
use std::fs;
use std::path::{Path, PathBuf};
use chrono::{DateTime, Local};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

fn project_dirs() -> AppResult<ProjectDirs> {
    ProjectDirs::from("dev", "haasonsaas", "loopcloser")
        .ok_or_else(|| AppError::validation("path_error", "Could not resolve data directory."))
}

pub fn data_dir() -> AppResult<PathBuf> {
    let dirs = project_dirs()?;
    Ok(dirs.data_dir().to_path_buf())
}

fn proposals_dir() -> AppResult<PathBuf> {
    let dir = data_dir()?.join("proposals");
    Ok(dir)
}

pub fn proposal_path(id: &str) -> AppResult<PathBuf> {
    Ok(proposals_dir()?.join(format!("proposal-{id}.json")))
}

pub fn save_proposal(proposal: &Proposal) -> AppResult<PathBuf> {
    let dir = proposals_dir()?;
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("proposal-{}.json", proposal.id));
    let contents = serde_json::to_string_pretty(proposal)?;
    fs::write(&path, contents)?;
    Ok(path)
}

pub fn load_proposal(id: &str) -> AppResult<Proposal> {
    let path = proposal_path(id)?;
    let raw = fs::read_to_string(&path)
        .map_err(|_| AppError::validation("not_found", "Proposal not found."))?;
    let proposal = serde_json::from_str(&raw)?;
    Ok(proposal)
}

pub fn proposal_exists(id: &str) -> AppResult<bool> {
    let path = proposal_path(id)?;
    Ok(path.exists())
}

pub fn list_proposals() -> AppResult<Vec<PathBuf>> {
    let dir = proposals_dir()?;
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            entries.push(path);
        }
    }
    Ok(entries)
}

pub fn list_proposal_summaries() -> AppResult<Vec<ProposalSummary>> {
    let mut summaries = Vec::new();
    for path in list_proposals()? {
        let raw = fs::read_to_string(&path)?;
        let proposal: Proposal = serde_json::from_str(&raw)?;
        summaries.push(ProposalSummary {
            id: proposal.id.clone(),
            kind: proposal.kind.clone(),
            created_at: proposal.created_at.clone(),
            summary: proposal.summary.clone(),
            path: path.to_string_lossy().to_string(),
            deep_link: proposal_deep_link(&proposal.id),
        });
    }
    Ok(summaries)
}

pub fn proposal_deep_link(id: &str) -> String {
    format!("loopcloser://proposal/{}", id)
}

fn idempotency_dir() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("idempotency"))
}

fn key_hash(key: &str) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

pub fn idempotency_path(key: &str) -> AppResult<PathBuf> {
    Ok(idempotency_dir()?.join(format!("{}.json", key_hash(key))))
}

pub fn load_idempotency(key: &str) -> AppResult<Option<serde_json::Value>> {
    let path = idempotency_path(key)?;
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)?;
    let value = serde_json::from_str(&raw)?;
    Ok(Some(value))
}

pub fn store_idempotency(key: &str, value: &serde_json::Value) -> AppResult<PathBuf> {
    let dir = idempotency_dir()?;
    fs::create_dir_all(&dir)?;
    let path = idempotency_path(key)?;
    fs::write(&path, serde_json::to_string_pretty(value)?)?;
    Ok(path)
}

pub fn delete_proposal(id: &str) -> AppResult<()> {
    let path = proposal_path(id)?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub fn prune_proposals(keep_days: Option<i64>, keep_last: Option<usize>, dry_run: bool) -> AppResult<PruneResult> {
    let mut summaries = list_proposal_summaries()?;
    summaries.sort_by_key(|s| s.created_at.clone());
    summaries.reverse();

    let now: DateTime<Local> = Local::now();
    let mut kept = Vec::new();
    let mut deleted = Vec::new();

    for (idx, summary) in summaries.into_iter().enumerate() {
        let mut keep = false;

        if let Some(keep_last) = keep_last {
            if idx < keep_last {
                keep = true;
            }
        }

        if let Some(days) = keep_days {
            if let Ok(created) = DateTime::parse_from_rfc3339(&summary.created_at) {
                let age_days = now.signed_duration_since(created.with_timezone(&Local)).num_days();
                if age_days <= days {
                    keep = true;
                }
            } else {
                keep = true;
            }
        }

        if keep {
            kept.push(summary);
        } else {
            if !dry_run {
                let path = PathBuf::from(summary.path.clone());
                if path.exists() {
                    fs::remove_file(path)?;
                }
            }
            deleted.push(summary);
        }
    }

    Ok(PruneResult { dry_run, deleted, kept })
}

pub fn ensure_data_dir() -> AppResult<PathBuf> {
    let dir = data_dir()?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn ensure_path_dir(path: &Path) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}
