use crate::errors::{AppError, AppResult};
use crate::policy::Policy;
use crate::things::{search_tasks, TaskOutput};
use crate::types::{CaptureDraft, EditOp, Proposal, ProposalKind, TaskDraft, TaskEdit};
use crate::util::{extract_area, extract_project, extract_tags, extract_urls, normalize_title, unique_vec};

pub struct CaptureOptions {
    pub allow_create: bool,
    pub auto_match: bool,
    pub targets: Vec<String>,
}

pub fn capture_text(text: &str, policy: &Policy, opts: CaptureOptions) -> AppResult<Proposal> {
    if text.trim().is_empty() {
        return Err(AppError::validation("empty_input", "Capture text is empty."));
    }

    let mut proposal = Proposal::new(ProposalKind::Capture, Some(text.trim().to_string()));
    let draft = parse_capture(text, policy);

    let mut target_ids = opts.targets;
    if target_ids.is_empty() && opts.auto_match {
        if let Some(title) = draft.title.clone() {
            if let Some(best) = auto_match_task(&title)? {
                target_ids.push(best.id);
            }
        }
    }

    if !target_ids.is_empty() {
        let mut edits = Vec::new();
        for target_id in target_ids {
            let mut ops = Vec::new();
            if let Some(title) = draft.title.clone() {
                let normalized = normalize_title(&title);
                if !normalized.is_empty() {
                    ops.push(EditOp::NormalizeTitle { title: normalized });
                }
            }
            if !draft.tags.is_empty() {
                ops.push(EditOp::AddTags { tags: draft.tags.clone() });
            }
            if let Some(notes) = draft.notes.clone() {
                if !notes.trim().is_empty() {
                    ops.push(EditOp::AddNotes { text: notes });
                }
            }
            if !draft.checklist.is_empty() {
                ops.push(EditOp::AddChecklist {
                    items: draft.checklist.clone(),
                });
            }
            if let Some(project) = draft.project.clone() {
                ops.push(EditOp::MoveProject { project });
            }
            if let Some(area) = draft.area.clone() {
                ops.push(EditOp::MoveArea { area });
            }
            for url in &draft.urls {
                ops.push(EditOp::AttachUrl { url: url.clone() });
            }

            if !ops.is_empty() {
                edits.push(TaskEdit {
                    target_id: Some(target_id.clone()),
                    target_hint: None,
                    ops,
                });
            }
        }
        proposal.edits = edits;
    }

    if opts.allow_create {
        let tasks = propose_tasks(&draft);
        proposal.proposed_tasks = tasks;
    }

    proposal.summary = build_summary(&proposal);

    if !opts.allow_create && !proposal.proposed_tasks.is_empty() {
        proposal.proposed_tasks.clear();
    }

    if proposal.edits.is_empty() && proposal.proposed_tasks.is_empty() {
        proposal.warnings.push("No edits or tasks inferred from capture text.".to_string());
    }

    Ok(proposal)
}

fn parse_capture(text: &str, policy: &Policy) -> CaptureDraft {
    let mut title: Option<String> = None;
    let mut notes_lines: Vec<String> = Vec::new();
    let mut checklist: Vec<String> = Vec::new();
    let mut task_lines: Vec<String> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_lowercase();
        if lower.starts_with("- ") || lower.starts_with("* ") || lower.starts_with("• ") {
            checklist.push(line[2..].trim().to_string());
            task_lines.push(line[2..].trim().to_string());
            continue;
        }
        if lower.starts_with("[ ]") || lower.starts_with("[]") {
            let item = line.trim_start_matches('[').trim_start_matches(']').trim();
            checklist.push(item.trim().to_string());
            task_lines.push(item.trim().to_string());
            continue;
        }
        if lower.starts_with("todo:") || lower.starts_with("task:") {
            let item = line.splitn(2, ':').nth(1).unwrap_or("").trim();
            if !item.is_empty() {
                task_lines.push(item.to_string());
            }
            continue;
        }

        if title.is_none() {
            title = Some(line.to_string());
        } else {
            notes_lines.push(line.to_string());
        }
    }

    let mut tags = extract_tags(text);
    if policy.auto_tag_waiting {
        let combined = text.to_lowercase();
        if combined.contains("waiting on") {
            tags.push("waiting".to_string());
        }
    }

    tags = unique_vec(tags);

    let notes = if notes_lines.is_empty() {
        None
    } else {
        Some(notes_lines.join("\n"))
    };

    CaptureDraft {
        title,
        notes,
        tags,
        urls: unique_vec(extract_urls(text)),
        project: extract_project(text),
        area: extract_area(text),
        checklist: unique_vec(checklist),
        task_lines: unique_vec(task_lines),
    }
}

fn propose_tasks(draft: &CaptureDraft) -> Vec<TaskDraft> {
    // Preferred shape for common clipboard pastes:
    //   Title line
    //   - bullet
    //   - bullet
    // => one task (title=Title line, checklist=bullets)
    if let Some(title) = draft.title.clone() {
        if !draft.checklist.is_empty() && !title.trim().is_empty() {
            let t = normalize_title(&title);
            if !t.is_empty() {
                return vec![TaskDraft {
                    title: t,
                    notes: draft.notes.clone(),
                    tags: draft.tags.clone(),
                    urls: draft.urls.clone(),
                    project: draft.project.clone(),
                    area: draft.area.clone(),
                    checklist: draft.checklist.clone(),
                }];
            }
        }
    }

    // Otherwise:
    // - If the input is just bullets, propose up to 3 tasks (one per bullet).
    // - Else, split a single-line title into up to 3 tasks.
    let mut tasks = Vec::new();
    let mut candidates: Vec<String> = Vec::new();

    if !draft.task_lines.is_empty() {
        candidates.extend(draft.task_lines.clone());
    } else if let Some(title) = draft.title.clone() {
        let mut split = title
            .split(';')
            .flat_map(|part| part.split(" and "))
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        if split.is_empty() {
            split.push(title);
        }
        candidates.extend(split);
    }

    for candidate in candidates.into_iter().take(3) {
        let title = normalize_title(&candidate);
        if title.is_empty() {
            continue;
        }
        tasks.push(TaskDraft {
            title,
            notes: draft.notes.clone(),
            tags: draft.tags.clone(),
            urls: draft.urls.clone(),
            project: draft.project.clone(),
            area: draft.area.clone(),
            checklist: draft.checklist.clone(),
        });
    }

    tasks
}

fn auto_match_task(title: &str) -> AppResult<Option<TaskOutput>> {
    let query = title.split_whitespace().take(5).collect::<Vec<_>>().join(" ");
    if query.is_empty() {
        return Ok(None);
    }
    let candidates = search_tasks(&query, Some(5))?;
    let mut best: Option<(TaskOutput, i64)> = None;

    for candidate in candidates {
        let score = score_match(title, &candidate.title);
        if score == 0 {
            continue;
        }
        if let Some((_, best_score)) = &best {
            if score > *best_score {
                best = Some((candidate, score));
            }
        } else {
            best = Some((candidate, score));
        }
    }

    if let Some((candidate, score)) = best {
        if score >= 3 {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn score_match(source: &str, candidate: &str) -> i64 {
    let source_lower = source.to_lowercase();
    let candidate_lower = candidate.to_lowercase();
    let mut score = 0;
    for token in source_lower.split_whitespace() {
        if candidate_lower.contains(token) {
            score += 1;
        }
    }
    score
}

fn build_summary(proposal: &Proposal) -> String {
    format!(
        "edits: {}, proposed_tasks: {}",
        proposal.edits.len(),
        proposal.proposed_tasks.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    fn default_policy() -> Policy {
        Policy {
            allow_create: false,
            allow_deadline: false,
            auto_tag_waiting: true,
            mirror_pr_status: false,
            stale_days: 14,
            waiting_days: 7,
            path: std::path::PathBuf::from("/tmp/policy.rules"),
        }
    }

    #[test]
    fn parse_capture_basic() {
        let policy = default_policy();
        let text = "Follow up with Sam\n- send summary\n- waiting on legal";
        let draft = parse_capture(text, &policy);
        assert_eq!(draft.title.unwrap(), "Follow up with Sam");
        assert_eq!(draft.checklist.len(), 2);
        assert!(draft.tags.contains(&"waiting".to_string()));
    }

    #[test]
    fn propose_tasks_from_bullets() {
        let policy = default_policy();
        let draft = parse_capture("- Fix API\n- Write docs", &policy);
        let tasks = propose_tasks(&draft);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].title, "Fix API");
    }
}
