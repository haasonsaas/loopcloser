use crate::errors::{AppError, AppResult};
use crate::types::LoopItem;
use directories::ProjectDirs;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Default)]
pub struct ExternalSourcesResult {
    pub items: Vec<LoopItem>,
    pub counts: serde_json::Map<String, serde_json::Value>,
    pub total: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SourceFile {
    name: Option<String>,
    source: Option<String>,
    enabled: Option<bool>,
    command: Option<String>,
    items: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct SourceItem {
    title: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    meta: serde_json::Value,
}

pub fn load_external_sources() -> AppResult<ExternalSourcesResult> {
    let dir = sources_dir()?;
    if !dir.exists() {
        return Ok(ExternalSourcesResult::default());
    }
    let mut result = ExternalSourcesResult::default();
    let entries = fs::read_dir(&dir)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if let Err(err) = load_source_file(&path, &mut result) {
            result.warnings.push(format!("source {} skipped: {}", path.display(), err));
        }
    }
    Ok(result)
}

fn load_source_file(path: &Path, result: &mut ExternalSourcesResult) -> AppResult<()> {
    let raw = fs::read_to_string(path)?;
    let file: SourceFile = serde_json::from_str(&raw)
        .map_err(|err| AppError::validation("source_parse", &format!("Invalid source JSON: {err}")))?;
    if matches!(file.enabled, Some(false)) {
        return Ok(());
    }
    let name = file
        .name
        .clone()
        .or_else(|| path.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()))
        .unwrap_or_else(|| "external".to_string());
    let default_source = file
        .source
        .clone()
        .unwrap_or_else(|| format!("external/{name}"));

    let mut items = Vec::new();
    if let Some(command) = file.command.as_ref() {
        let mut cmd_items = load_items_from_command(command)?;
        items.append(&mut cmd_items);
    }
    if let Some(values) = file.items.as_ref() {
        for value in values {
            if let Some(item) = parse_external_item(value.clone(), &default_source) {
                items.push(item);
            }
        }
    }

    if items.is_empty() {
        return Ok(());
    }

    let count = items.len();
    result.total += count;
    result
        .counts
        .insert(name.clone(), serde_json::Value::Number(serde_json::Number::from(count as u64)));
    result.items.extend(items);
    Ok(())
}

fn load_items_from_command(command: &str) -> AppResult<Vec<LoopItem>> {
    let output = Command::new("sh").arg("-c").arg(command).output();
    let output = match output {
        Ok(output) => output,
        Err(_) => return Err(AppError::external("source_command", "Failed to execute source command.")),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(AppError::external("source_command", &stderr));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if stdout.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(&stdout)
        .map_err(|err| AppError::validation("source_parse", &format!("Command output JSON invalid: {err}")))?;
    let items_value = if value.is_array() {
        value
    } else if let Some(items) = value.get("items") {
        items.clone()
    } else {
        return Err(AppError::validation(
            "source_parse",
            "Command output must be a JSON array or an object with an 'items' array.",
        ));
    };
    let mut items = Vec::new();
    if let Some(list) = items_value.as_array() {
        for item in list {
            if let Some(loop_item) = parse_external_item(item.clone(), "external/command") {
                items.push(loop_item);
            }
        }
    } else {
        return Err(AppError::validation(
            "source_parse",
            "Command output 'items' must be an array.",
        ));
    }
    Ok(items)
}

fn parse_external_item(value: serde_json::Value, default_source: &str) -> Option<LoopItem> {
    if let Ok(loop_item) = serde_json::from_value::<LoopItem>(value.clone()) {
        return Some(loop_item);
    }
    if let Ok(item) = serde_json::from_value::<SourceItem>(value) {
        return Some(LoopItem {
            source: default_source.to_string(),
            title: item.title,
            url: item.url,
            meta: item.meta,
        });
    }
    None
}

fn sources_dir() -> AppResult<PathBuf> {
    let dirs = ProjectDirs::from("dev", "haasonsaas", "loopcloser")
        .ok_or_else(|| AppError::validation("path_error", "Could not resolve config directory."))?;
    Ok(dirs.config_dir().join("sources.d"))
}
