use crate::errors::AppResult;
use crate::gh::pr_state_for_url;
use crate::policy::Policy;
use crate::things::{export_data, TaskRecord};
use crate::types::{EditOp, Proposal, ProposalKind, ReviewReport, TaskEdit};
use crate::util::{now_rfc3339, normalize_title};
use chrono::{DateTime, Local};
use serde_json::json;
use std::collections::{HashMap, HashSet};

pub struct ReviewOptions {
    pub stale_days: i64,
    pub waiting_days: i64,
}

pub fn build_review(policy: &Policy, opts: ReviewOptions) -> AppResult<ReviewReport> {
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

    let mut stale = Vec::new();
    let mut waiting = Vec::new();
    let mut title_groups: HashMap<String, Vec<&TaskRecord>> = HashMap::new();

    for task in &data.tasks {
        if task.status != "incomplete" {
            continue;
        }
        let tags = task_tags.get(&task.id);
        let age_days = days_since(&task.updated_at).unwrap_or(0);

        if !task.pinned && age_days >= opts.stale_days {
            stale.push(json!({
                "id": task.id,
                "title": task.title,
                "ageDays": age_days,
                "bucket": task.bucket,
                "suggestion": "defer or move to someday"
            }));
        }

        if tags.map(|set| set.contains("waiting")).unwrap_or(false) && age_days >= opts.waiting_days {
            waiting.push(json!({
                "id": task.id,
                "title": task.title,
                "ageDays": age_days,
                "bucket": task.bucket,
                "suggestion": "nudge or follow up"
            }));
        }

        let key = normalize_title(&task.title).to_lowercase();
        if !key.is_empty() {
            title_groups.entry(key).or_default().push(task);
        }
    }

    let mut duplicates = Vec::new();
    for (_key, tasks) in title_groups {
        if tasks.len() < 2 {
            continue;
        }
        duplicates.push(json!({
            "count": tasks.len(),
            "tasks": tasks.iter().map(|t| json!({"id": t.id, "title": t.title})).collect::<Vec<_>>()
        }));
    }

    let mut proposals = Vec::new();
    if policy.mirror_pr_status {
        let mut proposal = Proposal::new(ProposalKind::Review, None);
        for task in &data.tasks {
            if task.status != "incomplete" {
                continue;
            }
            let url = match &task.url {
                Some(url) if url.contains("github.com") && url.contains("/pull/") => url,
                _ => continue,
            };
            if let Some(state) = pr_state_for_url(url)? {
                let note_line = format!("PR status: {}", state);
                let existing = task.notes.clone().unwrap_or_default();
                if !existing.contains(&note_line) {
                    proposal.edits.push(TaskEdit {
                        target_id: Some(task.id.clone()),
                        target_hint: None,
                        ops: vec![EditOp::AddNotes { text: note_line }],
                    });
                }
            }
        }
        if !proposal.edits.is_empty() {
            proposal.summary = format!("mirror_pr_status: {}", proposal.edits.len());
            proposals.push(proposal);
        }
    }

    Ok(ReviewReport {
        generated_at: now_rfc3339(),
        stale,
        waiting,
        duplicates,
        proposals,
    })
}

fn days_since(value: &str) -> Option<i64> {
    let parsed = DateTime::parse_from_rfc3339(value).ok()?;
    let now: DateTime<Local> = Local::now();
    let delta = now.signed_duration_since(parsed.with_timezone(&Local));
    Some(delta.num_days())
}
