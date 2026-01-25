use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Capture,
    Review,
}

impl ProposalKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProposalKind::Capture => "capture",
            ProposalKind::Review => "review",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub kind: ProposalKind,
    pub created_at: String,
    pub source_text: Option<String>,
    pub summary: String,
    pub edits: Vec<TaskEdit>,
    pub proposed_tasks: Vec<TaskDraft>,
    pub requires_confirmation: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalSummary {
    pub id: String,
    pub kind: ProposalKind,
    pub created_at: String,
    pub summary: String,
    pub path: String,
    pub deep_link: String,
}

impl Proposal {
    pub fn new(kind: ProposalKind, source_text: Option<String>) -> Self {
        let id = Uuid::new_v4().to_string();
        let created_at: DateTime<Local> = Local::now();
        Proposal {
            id,
            kind,
            created_at: created_at.to_rfc3339(),
            source_text,
            summary: String::new(),
            edits: Vec::new(),
            proposed_tasks: Vec::new(),
            requires_confirmation: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEdit {
    pub target_id: Option<String>,
    pub target_hint: Option<String>,
    pub ops: Vec<EditOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum EditOp {
    Rename { title: String },
    NormalizeTitle { title: String },
    AddTags { tags: Vec<String> },
    AddNotes { text: String },
    AddChecklist { items: Vec<String> },
    AttachUrl { url: String },
    MoveProject { project: String },
    MoveArea { area: String },
    Pin { value: bool },
    SetDeadline { deadline: String },
    Complete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDraft {
    pub title: String,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub urls: Vec<String>,
    pub project: Option<String>,
    pub area: Option<String>,
    pub checklist: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureDraft {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub urls: Vec<String>,
    pub project: Option<String>,
    pub area: Option<String>,
    pub checklist: Vec<String>,
    pub task_lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopItem {
    pub source: String,
    pub title: String,
    pub url: Option<String>,
    pub meta: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopReport {
    pub generated_at: String,
    pub items: Vec<LoopItem>,
    pub counts: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarReport {
    pub generated_at: String,
    pub events_checked: usize,
    pub missing_followups: Vec<LoopItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewReport {
    pub generated_at: String,
    pub stale: Vec<serde_json::Value>,
    pub waiting: Vec<serde_json::Value>,
    pub duplicates: Vec<serde_json::Value>,
    pub proposals: Vec<Proposal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyResult {
    pub proposal_id: String,
    pub applied: Vec<serde_json::Value>,
    pub skipped: Vec<serde_json::Value>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PruneResult {
    pub dry_run: bool,
    pub deleted: Vec<ProposalSummary>,
    pub kept: Vec<ProposalSummary>,
}
