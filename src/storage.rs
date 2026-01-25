use crate::errors::{AppError, AppResult};
use crate::types::Proposal;
use directories::ProjectDirs;
use std::fs;
use std::path::{Path, PathBuf};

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
