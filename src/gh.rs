use crate::errors::{AppError, AppResult};
use chrono::{DateTime, Utc};
use crate::storage::data_dir;
use once_cell::sync::Lazy;
use serde::Deserialize;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

#[derive(Default, Clone)]
struct CacheOverride {
    no_cache: Option<bool>,
    ttl: Option<Duration>,
}

static CACHE_OVERRIDE: Lazy<Mutex<CacheOverride>> = Lazy::new(|| Mutex::new(CacheOverride::default()));

pub fn set_cache_override(no_cache: Option<bool>, ttl: Option<Duration>) {
    let mut guard = CACHE_OVERRIDE.lock().unwrap();
    if no_cache.is_some() {
        guard.no_cache = no_cache;
    }
    if ttl.is_some() {
        guard.ttl = ttl;
    }
}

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
    #[serde(default, rename = "headRepository")]
    pub repository: Option<GhRepo>,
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
    #[serde(default)]
    pub repository: Option<GhRepo>,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct CacheStatus {
    pub hit: bool,
    pub age_seconds: Option<u64>,
    pub ttl_seconds: Option<u64>,
    pub stale: Option<bool>,
    pub last_updated_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CacheResult<T> {
    pub value: T,
    pub cache: CacheStatus,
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

pub fn list_review_requests() -> AppResult<CacheResult<Vec<GhPull>>> {
    ensure_gh()?;
    if let Some(cached) = read_cache_with_meta("review_requests")? {
        let pulls: Vec<GhPull> = serde_json::from_str(&cached.value)?;
        return Ok(CacheResult {
            value: pulls,
            cache: CacheStatus {
                hit: true,
                age_seconds: Some(cached.age_seconds),
                ttl_seconds: Some(cached.ttl_seconds),
                stale: Some(cached.stale),
                last_updated_at: cached.last_updated_at.clone(),
            },
        });
    }
    let output = Command::new("gh")
        .args([
            "pr",
            "list",
            "--state",
            "open",
            "--search",
            "review-requested:@me",
            "--json",
            "number,title,url,author,headRepository,updatedAt,isDraft",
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
    write_cache("review_requests", &stdout)?;
    let ttl_seconds = cache_ttl_seconds();
    Ok(CacheResult {
        value: pulls,
        cache: CacheStatus {
            hit: false,
            age_seconds: None,
            ttl_seconds,
            stale: None,
            last_updated_at: None,
        },
    })
}

pub fn list_assigned_issues() -> AppResult<CacheResult<Vec<GhIssue>>> {
    ensure_gh()?;
    if let Some(cached) = read_cache_with_meta("assigned_issues")? {
        let issues: Vec<GhIssue> = serde_json::from_str(&cached.value)?;
        return Ok(CacheResult {
            value: issues,
            cache: CacheStatus {
                hit: true,
                age_seconds: Some(cached.age_seconds),
                ttl_seconds: Some(cached.ttl_seconds),
                stale: Some(cached.stale),
                last_updated_at: cached.last_updated_at.clone(),
            },
        });
    }
    let output = Command::new("gh")
        .args([
            "issue",
            "list",
            "--assignee",
            "@me",
            "--state",
            "open",
            "--json",
            "number,title,url,updatedAt",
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
    write_cache("assigned_issues", &stdout)?;
    let ttl_seconds = cache_ttl_seconds();
    Ok(CacheResult {
        value: issues,
        cache: CacheStatus {
            hit: false,
            age_seconds: None,
            ttl_seconds,
            stale: None,
            last_updated_at: None,
        },
    })
}

pub fn pr_state_for_url(url: &str) -> AppResult<Option<String>> {
    if !url.contains("github.com") || !url.contains("/pull/") {
        return Ok(None);
    }
    ensure_gh()?;
    let key = format!("pr_state_{}", hash_key(url));
    if let Some(cached) = read_cache(&key)? {
        let value: serde_json::Value = serde_json::from_str(&cached)?;
        return Ok(extract_pr_state(&value));
    }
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
    write_cache(&key, &stdout)?;
    let value: serde_json::Value = serde_json::from_str(&stdout)?;
    Ok(extract_pr_state(&value))
}

fn extract_pr_state(value: &serde_json::Value) -> Option<String> {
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
    Some(label)
}

fn cache_enabled() -> bool {
    let override_state = CACHE_OVERRIDE.lock().unwrap().clone();
    if let Some(no_cache) = override_state.no_cache {
        return !no_cache;
    }
    match std::env::var("LC_GH_NO_CACHE") {
        Ok(value) if value == "1" || value.to_lowercase() == "true" => false,
        _ => true,
    }
}

fn cache_ttl() -> Duration {
    let override_state = CACHE_OVERRIDE.lock().unwrap().clone();
    if let Some(ttl) = override_state.ttl {
        return ttl;
    }
    let seconds = std::env::var("LC_GH_CACHE_TTL_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(300);
    Duration::from_secs(seconds)
}

fn cache_ttl_seconds() -> Option<u64> {
    if !cache_enabled() {
        return None;
    }
    Some(cache_ttl().as_secs())
}

fn cache_dir() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("gh-cache"))
}

fn cache_path(key: &str) -> AppResult<PathBuf> {
    Ok(cache_dir()?.join(format!("{key}.json")))
}

struct CacheEntry {
    value: String,
    age_seconds: u64,
    ttl_seconds: u64,
    stale: bool,
    last_updated_at: Option<String>,
}

fn read_cache(key: &str) -> AppResult<Option<String>> {
    if !cache_enabled() {
        return Ok(None);
    }
    let path = cache_path(key)?;
    if !path.exists() {
        return Ok(None);
    }
    let metadata = std::fs::metadata(&path)?;
    if let Ok(modified) = metadata.modified() {
        if let Ok(elapsed) = SystemTime::now().duration_since(modified) {
            if elapsed > cache_ttl() {
                return Ok(None);
            }
        }
    }
    let cached = std::fs::read_to_string(&path)?;
    Ok(Some(cached))
}

fn read_cache_with_meta(key: &str) -> AppResult<Option<CacheEntry>> {
    if !cache_enabled() {
        return Ok(None);
    }
    let path = cache_path(key)?;
    if !path.exists() {
        return Ok(None);
    }
    let ttl = cache_ttl();
    let metadata = std::fs::metadata(&path)?;
    let modified = metadata.modified().ok();
    let age_seconds = modified
        .and_then(|value| SystemTime::now().duration_since(value).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let stale = age_seconds > ttl.as_secs();
    let last_updated_at = modified
        .map(|time| DateTime::<Utc>::from(time).to_rfc3339());
    if stale {
        return Ok(None);
    }
    let cached = std::fs::read_to_string(&path)?;
    Ok(Some(CacheEntry {
        value: cached,
        age_seconds,
        ttl_seconds: ttl.as_secs(),
        stale,
        last_updated_at,
    }))
}

fn write_cache(key: &str, value: &str) -> AppResult<()> {
    if !cache_enabled() {
        return Ok(());
    }
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir)?;
    let path = cache_path(key)?;
    std::fs::write(path, value)?;
    Ok(())
}

fn hash_key(input: &str) -> String {
    let mut hasher = DefaultHasher::new();
    input.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}
