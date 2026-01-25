use crate::calendar::build_calendar_report;
use crate::errors::AppResult;
use crate::gh::{list_assigned_issues, list_review_requests, CacheStatus};
use crate::policy::Policy;
use crate::sources::load_external_sources;
use crate::things::{export_data, TaskRecord};
use crate::types::{LoopItem, LoopReport};

fn repo_from_github_url(url: &str) -> Option<String> {
    // e.g. https://github.com/OWNER/REPO/issues/123
    if !url.starts_with("https://github.com/") {
        return None;
    }
    let rest = url.trim_start_matches("https://github.com/");
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!("{}/{}", owner, repo))
}

use crate::util::now_rfc3339;
use chrono::{DateTime, Local};
use serde_json::json;
use std::collections::{HashMap, HashSet};

pub struct LoopsOptions {
    pub include_gh: bool,
    pub include_things: bool,
    pub waiting_days: i64,
    pub include_calendar: bool,
    pub calendar_lookback_days: i64,
}

#[derive(Debug, Clone, Default)]
pub struct LoopsCacheStatus {
    pub github_review_requests: Option<CacheStatus>,
    pub github_assigned_issues: Option<CacheStatus>,
}

pub fn build_loops(
    _policy: &Policy,
    opts: LoopsOptions,
) -> AppResult<(LoopReport, LoopsCacheStatus, Vec<String>)> {
    let mut items: Vec<LoopItem> = Vec::new();
    let mut counts = serde_json::Map::new();
    let mut cache = LoopsCacheStatus::default();
    let mut warnings = Vec::new();

    if opts.include_gh {
        let pulls = list_review_requests()?;
        cache.github_review_requests = Some(pulls.cache.clone());
        counts.insert("github_prs".to_string(), json!(pulls.value.len()));
        for pr in pulls.value {
            let repo = pr
                .repository
                .as_ref()
                .map(|value| format!(" ({})", value.name_with_owner))
                .unwrap_or_default();
            items.push(LoopItem {
                source: "github/pr".to_string(),
                title: format!("{}{}", pr.title, repo),
                url: Some(pr.url.clone()),
                meta: json!({
                    "number": pr.number,
                    "repo": pr.repository.as_ref().map(|value| value.name_with_owner.clone()),
                    "author": pr.author.as_ref().map(|a| a.login.clone()),
                    "updatedAt": pr.updated_at,
                    "draft": pr.is_draft
                }),
            });
        }

        let issues = list_assigned_issues()?;
        cache.github_assigned_issues = Some(issues.cache.clone());
        counts.insert("github_issues".to_string(), json!(issues.value.len()));
        for issue in issues.value {
            let repo = repo_from_github_url(&issue.url);
            let title = match &repo {
                Some(r) => format!("{} ({})", issue.title, r),
                None => issue.title.clone(),
            };
            items.push(LoopItem {
                source: "github/issue".to_string(),
                title,
                url: Some(issue.url.clone()),
                meta: json!({
                    "number": issue.number,
                    "repo": repo,
                    "updatedAt": issue.updated_at
                }),
            });
        }
    }

    if opts.include_things {
        let waiting_items = waiting_tasks(opts.waiting_days)?;
        counts.insert("things_waiting".to_string(), json!(waiting_items.len()));
        for item in waiting_items {
            items.push(item);
        }
    }

    if opts.include_calendar {
        let report = build_calendar_report(opts.calendar_lookback_days)?;
        counts.insert(
            "calendar_missing_followups".to_string(),
            json!(report.missing_followups.len()),
        );
        for item in report.missing_followups {
            items.push(item);
        }
    }

    let external = load_external_sources()?;
    if !external.items.is_empty() {
        for item in external.items {
            items.push(item);
        }
    }
    if !external.counts.is_empty() {
        counts.insert("external_sources".to_string(), serde_json::Value::Object(external.counts));
    }
    if external.total > 0 {
        counts.insert("external_total".to_string(), json!(external.total));
    }
    if !external.warnings.is_empty() {
        warnings.extend(external.warnings);
    }

    Ok((
        LoopReport {
            generated_at: now_rfc3339(),
            items,
            counts: serde_json::Value::Object(counts),
        },
        cache,
        warnings,
    ))
}

fn waiting_tasks(min_days: i64) -> AppResult<Vec<LoopItem>> {
    let data = export_data()?;
    let mut tag_map: HashMap<String, String> = HashMap::new();
    for tag in data.tags {
        tag_map.insert(tag.id, tag.title);
    }
    let mut task_tags: HashMap<String, HashSet<String>> = HashMap::new();
    for task_tag in data.task_tags {
        if let Some(tag_name) = tag_map.get(&task_tag.tag_id) {
            task_tags
                .entry(task_tag.task_id)
                .or_default()
                .insert(tag_name.to_lowercase());
        }
    }

    let mut items = Vec::new();
    for task in data.tasks {
        if task.status != "incomplete" {
            continue;
        }
        let tags = task_tags.get(&task.id);
        if tags.map(|set| !set.contains("waiting")).unwrap_or(true) {
            continue;
        }
        if let Some(age_days) = days_since(&task.updated_at) {
            if age_days < min_days {
                continue;
            }
            items.push(task_to_loop_item(&task, age_days));
        }
    }
    Ok(items)
}

fn task_to_loop_item(task: &TaskRecord, age_days: i64) -> LoopItem {
    LoopItem {
        source: "things/waiting".to_string(),
        title: task.title.clone(),
        url: None,
        meta: json!({
            "id": task.id,
            "updatedAt": task.updated_at,
            "ageDays": age_days,
            "bucket": task.bucket,
        }),
    }
}

fn days_since(value: &str) -> Option<i64> {
    let parsed = DateTime::parse_from_rfc3339(value).ok()?;
    let now: DateTime<Local> = Local::now();
    let delta = now.signed_duration_since(parsed.with_timezone(&Local));
    Some(delta.num_days())
}
