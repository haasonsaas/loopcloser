use crate::errors::{AppError, AppResult};
use crate::storage::data_dir;
use crate::types::CaptureDraft;
use crate::util::unique_vec;
use serde::Deserialize;
use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LlmCapture {
    title: Option<String>,
    notes: Option<String>,
    tags: Option<Vec<String>>,
    urls: Option<Vec<String>>,
    project: Option<String>,
    area: Option<String>,
    checklist: Option<Vec<String>>,
    tasks: Option<Vec<String>>,
}

enum LlmProvider {
    Custom(String),
    Claude,
    Codex,
}

pub fn parse_with_llm(text: &str) -> AppResult<CaptureDraft> {
    let provider = resolve_provider()?;
    let parsed = match provider {
        LlmProvider::Custom(cmd) => run_custom_cmd(&cmd, text)?,
        LlmProvider::Claude => run_claude(text)?,
        LlmProvider::Codex => run_codex(text)?,
    };
    Ok(to_capture_draft(parsed))
}

pub fn provider_hint() -> String {
    if let Ok(provider) = env::var("LC_LLM_PROVIDER") {
        let value = provider.trim().to_lowercase();
        if value.is_empty() || value == "auto" {
            return auto_provider_name();
        }
        return value;
    }
    auto_provider_name()
}

fn auto_provider_name() -> String {
    if let Ok(cmd) = env::var("LC_LLM_CMD") {
        if !cmd.trim().is_empty() {
            return "custom".to_string();
        }
    }
    if command_exists("claude") {
        return "claude".to_string();
    }
    if command_exists("codex") {
        return "codex".to_string();
    }
    "none".to_string()
}

fn resolve_provider() -> AppResult<LlmProvider> {
    if let Ok(provider) = env::var("LC_LLM_PROVIDER") {
        let value = provider.trim().to_lowercase();
        if value == "auto" || value.is_empty() {
            return resolve_provider_auto();
        }
        if value == "custom" || value == "cmd" {
            let cmd = env::var("LC_LLM_CMD").map_err(|_| {
                AppError::external("llm_missing", "LC_LLM_CMD is required for LC_LLM_PROVIDER=custom.")
            })?;
            if cmd.trim().is_empty() {
                return Err(AppError::external(
                    "llm_missing",
                    "LC_LLM_CMD is required for LC_LLM_PROVIDER=custom.",
                ));
            }
            return Ok(LlmProvider::Custom(cmd));
        }
        if value == "claude" {
            if command_exists("claude") {
                return Ok(LlmProvider::Claude);
            }
            return Err(AppError::external(
                "llm_missing",
                "LC_LLM_PROVIDER=claude but claude CLI not found in PATH.",
            ));
        }
        if value == "codex" {
            if command_exists("codex") {
                return Ok(LlmProvider::Codex);
            }
            return Err(AppError::external(
                "llm_missing",
                "LC_LLM_PROVIDER=codex but codex CLI not found in PATH.",
            ));
        }
        return Err(AppError::external(
            "llm_missing",
            "LC_LLM_PROVIDER must be one of: auto, custom, claude, codex.",
        ));
    }

    resolve_provider_auto()
}

fn resolve_provider_auto() -> AppResult<LlmProvider> {
    if let Ok(cmd) = env::var("LC_LLM_CMD") {
        if !cmd.trim().is_empty() {
            return Ok(LlmProvider::Custom(cmd));
        }
    }
    if command_exists("claude") {
        return Ok(LlmProvider::Claude);
    }
    if command_exists("codex") {
        return Ok(LlmProvider::Codex);
    }
    Err(AppError::external(
        "llm_missing",
        "No LLM CLI found. Install Claude Code or Codex CLI, or set LC_LLM_CMD.",
    ))
}

fn run_custom_cmd(cmd: &str, text: &str) -> AppResult<LlmCapture> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| AppError::external("llm_cmd", "Failed to run LC_LLM_CMD"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("llm_cmd", &stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    parse_llm_output(&stdout)
}

fn run_claude(text: &str) -> AppResult<LlmCapture> {
    let prompt = format!(
        "You are a parsing function. Convert the input text into JSON with keys: title, notes, tags, urls, project, area, checklist, tasks.\n\nRules:\n- Output ONLY JSON.\n- Use null for unknown scalars, [] for unknown arrays.\n- Keep tasks list to max 3 items.\n- Do not include any extra keys.\n\nInput text is provided on stdin."
    );

    let mut child = Command::new("claude")
        .args(["-p", &prompt, "--output-format", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| AppError::external("llm_cmd", "Failed to run claude CLI"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("llm_cmd", &stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    parse_llm_output(&stdout)
}

fn run_codex(text: &str) -> AppResult<LlmCapture> {
    let schema_path = ensure_schema()?;
    let output_path = llm_output_path()?;
    let prompt = format!(
        "Convert the input text into JSON matching the provided schema. Output ONLY JSON.\n\nInput:\n{}",
        text
    );
    let fallback_prompt = format!(
        "Convert the input text into JSON with keys: title, notes, tags, urls, project, area, checklist, tasks. Output ONLY JSON.\n\nInput:\n{}",
        text
    );

    let output = Command::new("codex")
        .args([
            "exec",
            "--output-schema",
            schema_path
                .to_str()
                .ok_or_else(|| AppError::external("llm_cmd", "Invalid schema path"))?,
            "--output-last-message",
            output_path
                .to_str()
                .ok_or_else(|| AppError::external("llm_cmd", "Invalid output path"))?,
            "--sandbox",
            "read-only",
            "--ask-for-approval",
            "on-request",
            "--skip-git-repo-check",
            &prompt,
        ])
        .output();

    let output = match output {
        Ok(output) => output,
        Err(_) => return Err(AppError::external("llm_cmd", "Failed to run codex CLI")),
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if looks_like_flag_error(&stderr) {
            return run_codex_fallback(&fallback_prompt);
        }
        return Err(AppError::external("llm_cmd", &stderr));
    }

    if output_path.exists() {
        let contents = std::fs::read_to_string(&output_path)?;
        parse_llm_output(&contents)
    } else {
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        parse_llm_output(&stdout)
    }
}

fn run_codex_fallback(prompt: &str) -> AppResult<LlmCapture> {
    let output = Command::new("codex")
        .args([
            "exec",
            "--sandbox",
            "read-only",
            "--ask-for-approval",
            "on-request",
            "--skip-git-repo-check",
            prompt,
        ])
        .output();

    let output = match output {
        Ok(output) => output,
        Err(_) => return Err(AppError::external("llm_cmd", "Failed to run codex CLI")),
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("llm_cmd", &stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    parse_llm_output(&stdout)
}

fn looks_like_flag_error(stderr: &str) -> bool {
    let lowered = stderr.to_lowercase();
    lowered.contains("unknown option")
        || lowered.contains("unknown flag")
        || lowered.contains("unexpected argument")
}

fn parse_llm_output(raw: &str) -> AppResult<LlmCapture> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::external("llm_output", "LLM returned empty output."));
    }

    let value: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(_) => {
            let envelope: serde_json::Value = serde_json::from_str(trimmed)?;
            let content = envelope
                .get("content")
                .and_then(|v| v.as_str())
                .or_else(|| envelope.get("output").and_then(|v| v.as_str()))
                .or_else(|| envelope.get("message").and_then(|v| v.as_str()))
                .ok_or_else(|| AppError::external("llm_output", "LLM output envelope missing content."))?;
            serde_json::from_str(content)?
        }
    };

    let parsed: LlmCapture = serde_json::from_value(value)?;
    Ok(parsed)
}

fn to_capture_draft(parsed: LlmCapture) -> CaptureDraft {
    let mut task_lines = parsed.tasks.unwrap_or_default();
    if task_lines.len() > 3 {
        task_lines.truncate(3);
    }

    CaptureDraft {
        title: parsed.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
        notes: parsed.notes.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
        tags: unique_vec(parsed.tags.unwrap_or_default()),
        urls: unique_vec(parsed.urls.unwrap_or_default()),
        project: parsed.project.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()),
        area: parsed.area.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()),
        checklist: unique_vec(parsed.checklist.unwrap_or_default()),
        task_lines: unique_vec(task_lines),
    }
}

fn command_exists(cmd: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {cmd} >/dev/null 2>&1"))
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn schema_json() -> &'static str {
    r#"{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "title": {"type": ["string", "null"]},
    "notes": {"type": ["string", "null"]},
    "tags": {"type": ["array", "null"], "items": {"type": "string"}},
    "urls": {"type": ["array", "null"], "items": {"type": "string"}},
    "project": {"type": ["string", "null"]},
    "area": {"type": ["string", "null"]},
    "checklist": {"type": ["array", "null"], "items": {"type": "string"}},
    "tasks": {"type": ["array", "null"], "items": {"type": "string"}}
  }
}"#
}

fn ensure_schema() -> AppResult<PathBuf> {
    let dir = data_dir()?.join("llm");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("capture-schema.json");
    if !path.exists() {
        std::fs::write(&path, schema_json())?;
    }
    Ok(path)
}

fn llm_output_path() -> AppResult<PathBuf> {
    let dir = data_dir()?.join("llm");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("capture-{}.json", Uuid::new_v4())))
}
