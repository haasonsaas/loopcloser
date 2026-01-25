use serde::Serialize;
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
pub struct ErrorOutput {
    pub command: String,
    pub error_code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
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

    pub fn to_output(&self, command: &str) -> ErrorOutput {
        match self {
            AppError::Validation {
                code,
                message,
                field,
                input,
                expected,
            } => ErrorOutput {
                command: command.to_string(),
                error_code: code.clone(),
                message: message.clone(),
                field: field.clone(),
                input: input.clone(),
                expected: expected.clone(),
            },
            AppError::External { code, message } => ErrorOutput {
                command: command.to_string(),
                error_code: code.clone(),
                message: message.clone(),
                field: None,
                input: None,
                expected: None,
            },
            AppError::Io(err) => ErrorOutput {
                command: command.to_string(),
                error_code: "io_error".to_string(),
                message: err.to_string(),
                field: None,
                input: None,
                expected: None,
            },
            AppError::Json(err) => ErrorOutput {
                command: command.to_string(),
                error_code: "json_error".to_string(),
                message: err.to_string(),
                field: None,
                input: None,
                expected: None,
            },
            AppError::Other(err) => ErrorOutput {
                command: command.to_string(),
                error_code: "error".to_string(),
                message: err.to_string(),
                field: None,
                input: None,
                expected: None,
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
