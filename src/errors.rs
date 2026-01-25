use serde::Serialize;
use std::time::Instant;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("{message}")]
    Validation {
        code: String,
        message: String,
        field: Option<String>,
        input: Option<String>,
        expected: Option<String>,
    },
    #[error("{message}")]
    External { code: String, message: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorOutput {
    pub error_code: String,
    pub error_type: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_action: Option<String>,
    pub exit_code: i32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorEnvelope {
    pub command: String,
    pub api_version: String,
    pub schema_version: String,
    pub generated_at: String,
    pub timezone: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    pub dry_run: bool,
    pub error: ErrorOutput,
}

pub struct ErrorMeta<'a> {
    pub command: &'a str,
    pub api_version: &'a str,
    pub schema_version: &'a str,
    pub trace_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub dry_run: bool,
    pub started: Instant,
}

impl AppError {
    pub fn validation(code: &str, message: &str) -> Self {
        AppError::Validation {
            code: code.to_string(),
            message: message.to_string(),
            field: None,
            input: None,
            expected: None,
        }
    }

    pub fn validation_field(code: &str, message: &str, field: &str) -> Self {
        AppError::Validation {
            code: code.to_string(),
            message: message.to_string(),
            field: Some(field.to_string()),
            input: None,
            expected: None,
        }
    }

    pub fn external(code: &str, message: &str) -> Self {
        AppError::External {
            code: code.to_string(),
            message: message.to_string(),
        }
    }

    pub fn to_output(&self, meta: ErrorMeta) -> ErrorEnvelope {
        let (error_code, message, field, input, expected, error_type) = match self {
            AppError::Validation {
                code,
                message,
                field,
                input,
                expected,
            } => (
                code.clone(),
                message.clone(),
                field.clone(),
                input.clone(),
                expected.clone(),
                "validation".to_string(),
            ),
            AppError::External { code, message } => (
                code.clone(),
                message.clone(),
                None,
                None,
                None,
                "external".to_string(),
            ),
            AppError::Io(err) => (
                "io_error".to_string(),
                err.to_string(),
                None,
                None,
                None,
                "io".to_string(),
            ),
            AppError::Json(err) => (
                "json_error".to_string(),
                err.to_string(),
                None,
                None,
                None,
                "json".to_string(),
            ),
            AppError::Other(err) => (
                "error".to_string(),
                err.to_string(),
                None,
                None,
                None,
                "other".to_string(),
            ),
        };

        let retryable = retryable_for(&error_code, &error_type);
        let user_action = user_action_for(&error_code);
        let duration_ms = meta.started.elapsed().as_millis() as u64;
        ErrorEnvelope {
            command: meta.command.to_string(),
            api_version: meta.api_version.to_string(),
            schema_version: meta.schema_version.to_string(),
            generated_at: crate::util::now_rfc3339(),
            timezone: crate::util::timezone_offset(),
            duration_ms,
            trace_id: meta.trace_id,
            idempotency_key: meta.idempotency_key,
            dry_run: meta.dry_run,
            error: ErrorOutput {
                error_code,
                error_type,
                message,
                field,
                input,
                expected,
                retryable,
                user_action,
                exit_code: self.exit_code(),
            },
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            AppError::Validation { .. } => 2,
            AppError::External { .. } => 3,
            AppError::Io(_) => 4,
            AppError::Json(_) => 5,
            AppError::Other(_) => 1,
        }
    }
}

fn retryable_for(code: &str, error_type: &str) -> bool {
    if code.starts_with("missing_") {
        return false;
    }
    matches!(error_type, "external" | "io")
}

fn user_action_for(code: &str) -> Option<String> {
    match code {
        "missing_gh" => Some("Install gh CLI or run with --no-gh.".to_string()),
        "missing_calendar_cmd" => {
            Some("Set LC_CALENDAR_CMD or omit --calendar.".to_string())
        }
        "confirmation_required" => Some("Re-run with --confirm to proceed.".to_string()),
        "policy_block" => Some("Update policy or re-run with --confirm.".to_string()),
        "not_found" => Some("Verify the id and try again.".to_string()),
        "command_error" => Some("Check the dependency command and try again.".to_string()),
        _ => None,
    }
}
