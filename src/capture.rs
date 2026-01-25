use crate::errors::{AppError, AppResult};
use crate::llm::parse_with_llm;
use crate::policy::Policy;
use crate::things::{search_tasks, TaskOutput};
use crate::types::{CaptureDraft, EditOp, Proposal, ProposalKind, TaskDraft, TaskEdit};
use crate::util::{extract_area, extract_project, extract_tags, extract_urls, normalize_title, unique_vec};
use regex::Regex;

pub struct CaptureOptions {
    pub allow_create: bool,
    pub auto_match: bool,
    pub targets: Vec<String>,
    pub use_llm: bool,
}

pub fn capture_text(text: &str, policy: &Policy, opts: CaptureOptions) -> AppResult<Proposal> {
    if text.trim().is_empty() {
        return Err(AppError::validation("empty_input", "Capture text is empty."));
    }

    let mut proposal = Proposal::new(ProposalKind::Capture, Some(text.trim().to_string()));

    let heuristic = parse_capture_heuristic(text);
    let mut draft = if opts.use_llm {
        let mut parsed = parse_with_llm(text)?;
        merge_draft(&mut parsed, &heuristic);
        parsed
    } else {
        heuristic
    };

    enrich_from_text(&mut draft, text, policy);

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

fn parse_capture_heuristic(text: &str) -> CaptureDraft {
    let mut title: Option<String> = None;
    let mut notes_lines: Vec<String> = Vec::new();
    let mut checklist: Vec<String> = Vec::new();
    let mut task_lines: Vec<String> = Vec::new();
    let action_re = Regex::new(r"^(follow|send|call|email|review|fix|prepare|draft|schedule|ask|reply|update|clean|write|plan|set|run)\b").unwrap();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_lowercase();
        if lower.starts_with("- ") || lower.starts_with("* ") || lower.starts_with("• ") {
            let item = line[2..].trim();
            let split = split_task_line(item);
            checklist.extend(split.clone());
            task_lines.extend(split);
            continue;
        }
        if lower.starts_with("[ ]") || lower.starts_with("[]") {
            let item = line.trim_start_matches('[').trim_start_matches(']').trim();
            let split = split_task_line(item);
            checklist.extend(split.clone());
            task_lines.extend(split);
            continue;
        }
        if lower.starts_with("todo:")
            || lower.starts_with("task:")
            || lower.starts_with("action:")
            || lower.starts_with("follow up:")
            || lower.starts_with("follow-up:")
        {
            let item = line.splitn(2, ':').nth(1).unwrap_or("").trim();
            if !item.is_empty() {
                task_lines.extend(split_task_line(item));
            }
            continue;
        }

        if title.is_none() {
            title = Some(line.to_string());
        } else if action_re.is_match(&lower) && line.len() < 120 {
            task_lines.extend(split_task_line(line));
        } else {
            notes_lines.push(line.to_string());
        }
    }

    let notes = if notes_lines.is_empty() {
        None
    } else {
        Some(notes_lines.join("\n"))
    };

    CaptureDraft {
        title,
        notes,
        tags: Vec::new(),
        urls: Vec::new(),
        project: None,
        area: None,
        checklist: unique_vec(checklist),
        task_lines: unique_vec(task_lines),
    }
}

fn split_task_line(line: &str) -> Vec<String> {
    let mut parts = vec![line.to_string()];
    let separators = [";", " / ", " and ", " & ", ", "];
    for sep in separators.iter() {
        let mut next = Vec::new();
        for part in parts {
            if part.contains(sep) {
                let split = part
                    .split(sep)
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>();
                if split.len() > 1 {
                    next.extend(split);
                } else {
                    next.push(part);
                }
            } else {
                next.push(part);
            }
        }
        parts = next;
    }
    unique_vec(parts)
}

fn merge_draft(target: &mut CaptureDraft, fallback: &CaptureDraft) {
    if target.title.is_none() {
        target.title = fallback.title.clone();
    }
    if target.notes.is_none() {
        target.notes = fallback.notes.clone();
    }
    if target.project.is_none() {
        target.project = fallback.project.clone();
    }
    if target.area.is_none() {
        target.area = fallback.area.clone();
    }
    if target.checklist.is_empty() {
        target.checklist = fallback.checklist.clone();
    }
    if target.task_lines.is_empty() {
        target.task_lines = fallback.task_lines.clone();
    }
}

fn enrich_from_text(draft: &mut CaptureDraft, text: &str, policy: &Policy) {
    let mut tags = draft.tags.clone();
    tags.extend(extract_tags(text));
    policy.apply_capture_rules(text, draft.title.as_deref(), &mut tags);
    draft.tags = unique_vec(tags);

    let mut urls = draft.urls.clone();
    urls.extend(extract_urls(text));
    draft.urls = unique_vec(urls);

    if draft.project.is_none() {
        draft.project = extract_project(text);
    }
    if draft.area.is_none() {
        draft.area = extract_area(text);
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
        candidates.extend(split_task_line(&title));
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
    let query = title.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
    if query.is_empty() {
        return Ok(None);
    }
    let candidates = search_tasks(&query, Some(8))?;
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
        if score >= 15 {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn score_match(source: &str, candidate: &str) -> i64 {
    let source_lower = source.to_lowercase();
    let candidate_lower = candidate.to_lowercase();

    let source_tokens = tokens(&source_lower);
    let candidate_tokens = tokens(&candidate_lower);
    if source_tokens.is_empty() || candidate_tokens.is_empty() {
        return 0;
    }

    let mut overlap = 0;
    for token in &source_tokens {
        if candidate_tokens.contains(token) {
            overlap += 1;
        }
    }

    let mut score = overlap as i64 * 10;
    if candidate_lower.starts_with(&source_lower) {
        score += 8;
    }
    if candidate_lower.contains(&source_lower) {
        score += 6;
    }
    if candidate_lower == source_lower {
        score += 20;
    }

    score
}

fn tokens(input: &str) -> Vec<String> {
    input
        .split_whitespace()
        .map(|token| token.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|token| token.len() > 2)
        .map(|token| token.to_string())
        .collect()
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
            mirror_pr_status: false,
            stale_days: 14,
            waiting_days: 7,
            rules: vec![],
            path: std::path::PathBuf::from("/tmp/policy.yaml"),
        }
    }

    #[test]
    fn parse_capture_basic() {
        let policy = default_policy();
        let text = "Follow up with Sam\n- send summary\n- waiting on legal";
        let mut draft = parse_capture_heuristic(text);
        enrich_from_text(&mut draft, text, &policy);
        assert_eq!(draft.title.clone().unwrap(), "Follow up with Sam");
        assert_eq!(draft.checklist.len(), 2);
    }

    #[test]
    fn propose_tasks_from_bullets() {
        let policy = default_policy();
        let mut draft = parse_capture_heuristic("- Fix API\n- Write docs");
        enrich_from_text(&mut draft, "- Fix API\n- Write docs", &policy);
        let tasks = propose_tasks(&draft);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].title, "Fix API");
    }
}
