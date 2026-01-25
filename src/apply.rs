use crate::errors::{AppError, AppResult};
use crate::policy::Policy;
use crate::things::{add_task, show_task, update_task, UpdateParams};
use crate::types::{ApplyResult, EditOp, Proposal, TaskEdit};
use crate::util::{append_notes, checklist_to_notes, unique_vec};

pub struct ApplyOptions {
    pub confirm: bool,
    pub dry_run: bool,
}

pub fn apply_proposal(proposal: &Proposal, opts: ApplyOptions, policy: &Policy) -> AppResult<ApplyResult> {
    let mut result = ApplyResult {
        proposal_id: proposal.id.clone(),
        applied: Vec::new(),
        skipped: Vec::new(),
        warnings: proposal.warnings.clone(),
    };

    if !proposal.proposed_tasks.is_empty() && !opts.confirm {
        return Err(AppError::validation(
            "confirmation_required",
            "Creating tasks requires --confirm.",
        ));
    }

    for edit in &proposal.edits {
        match apply_edit(edit, opts.dry_run, opts.confirm, policy) {
            Ok(value) => result.applied.push(value),
            Err(err) => result
                .skipped
                .push(serde_json::json!({"target": edit.target_id, "error": err.to_string()})),
        }
    }

    if !proposal.proposed_tasks.is_empty() {
        for draft in &proposal.proposed_tasks {
            if !opts.confirm {
                result.skipped.push(serde_json::json!({
                    "title": draft.title,
                    "reason": "confirmation required"
                }));
                continue;
            }
            let created = add_task(draft, opts.dry_run)?;
            result.applied.push(serde_json::json!({"created": created}));
        }
    }

    Ok(result)
}

fn apply_edit(edit: &TaskEdit, dry_run: bool, confirm: bool, policy: &Policy) -> AppResult<serde_json::Value> {
    let target_id = match &edit.target_id {
        Some(id) => id,
        None => {
            return Err(AppError::validation(
                "missing_target",
                "Edit has no target id.",
            ))
        }
    };

    let current = show_task(target_id)?;
    let mut title: Option<String> = None;
    let mut add_tags: Vec<String> = Vec::new();
    let mut note_additions: Vec<String> = Vec::new();
    let mut checklist: Vec<String> = Vec::new();
    let mut url_to_attach: Vec<String> = Vec::new();
    let mut project: Option<String> = None;
    let mut area: Option<String> = None;
    let mut pin: Option<bool> = None;
    let mut deadline: Option<String> = None;
    let mut complete = false;

    for op in &edit.ops {
        match op {
            EditOp::Rename { title: new_title } => title = Some(new_title.clone()),
            EditOp::NormalizeTitle { title: new_title } => title = Some(new_title.clone()),
            EditOp::AddTags { tags } => add_tags.extend(tags.clone()),
            EditOp::AddNotes { text } => note_additions.push(text.clone()),
            EditOp::AddChecklist { items } => checklist.extend(items.clone()),
            EditOp::AttachUrl { url } => url_to_attach.push(url.clone()),
            EditOp::MoveProject { project: value } => project = Some(value.clone()),
            EditOp::MoveArea { area: value } => area = Some(value.clone()),
            EditOp::Pin { value } => pin = Some(*value),
            EditOp::SetDeadline { deadline: value } => deadline = Some(value.clone()),
            EditOp::Complete => complete = true,
        }
    }

    if (deadline.is_some() || complete) && !confirm {
        return Err(AppError::validation(
            "confirmation_required",
            "Deadline changes or completion require --confirm.",
        ));
    }

    if deadline.is_some() && !policy.allow_deadline && !confirm {
        return Err(AppError::validation(
            "policy_block",
            "Policy prevents deadline changes without confirmation.",
        ));
    }

    let mut tags: Option<Vec<String>> = None;
    if !add_tags.is_empty() {
        let mut merged = current.tags.clone();
        merged.extend(add_tags);
        tags = Some(unique_vec(merged));
    }

    let mut additions = Vec::new();
    if !note_additions.is_empty() {
        for addition in note_additions {
            if !addition.trim().is_empty() && !current.notes.clone().unwrap_or_default().contains(&addition) {
                additions.push(addition);
            }
        }
    }
    if !checklist.is_empty() {
        additions.extend(checklist_to_notes(&checklist));
    }

    let mut url: Option<String> = None;
    for attach in url_to_attach {
        if current.url.is_none() && url.is_none() {
            url = Some(attach);
        } else {
            additions.push(format!("Related: {}", attach));
        }
    }

    let notes = if additions.is_empty() {
        None
    } else {
        append_notes(current.notes.clone(), &additions)
    };

    let params = UpdateParams {
        title,
        notes,
        url,
        tags,
        project,
        area,
        pin,
        deadline,
        complete,
    };

    let mut changed = false;
    if params.title.is_some() || params.notes.is_some() || params.url.is_some() {
        changed = true;
    }
    if params.project.is_some() || params.area.is_some() || params.pin.is_some() {
        changed = true;
    }
    if params.deadline.is_some() || params.complete {
        changed = true;
    }
    if let Some(tags) = &params.tags {
        if !tags.is_empty() {
            changed = true;
        }
    }

    if !changed {
        return Ok(serde_json::json!({"target": target_id, "status": "no_changes"}));
    }

    let response = update_task(target_id, &params, dry_run)?;
    Ok(serde_json::json!({"target": target_id, "result": response}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{EditOp, TaskEdit};

    #[test]
    fn confirm_required_for_deadline() {
        let policy = Policy {
            allow_create: false,
            allow_deadline: false,
            auto_tag_waiting: false,
            mirror_pr_status: false,
            stale_days: 14,
            waiting_days: 7,
            path: std::path::PathBuf::new(),
        };
        let edit = TaskEdit {
            target_id: Some("id".to_string()),
            target_hint: None,
            ops: vec![EditOp::SetDeadline {
                deadline: "2026-02-01".to_string(),
            }],
        };
        let result = apply_edit(&edit, true, false, &policy);
        assert!(result.is_err());
    }
}
