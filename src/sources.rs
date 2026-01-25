use crate::errors::{AppError, AppResult};
use crate::types::LoopItem;
use directories::ProjectDirs;
use jsonschema::{Draft, JSONSchema};
use serde::Deserialize;
use serde::Serialize;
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

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SourceValidationResult {
    pub path: PathBuf,
    pub name: Option<String>,
    pub ok: bool,
    pub errors: Vec<String>,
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

pub fn validate_sources(path: Option<PathBuf>) -> AppResult<(PathBuf, Vec<SourceValidationResult>)> {
    let root = path.unwrap_or_else(|| sources_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut results = Vec::new();
    if root.is_file() {
        results.push(validate_source_path(&root)?);
        return Ok((root, results));
    }
    if !root.exists() {
        return Ok((root, results));
    }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        results.push(validate_source_path(&path)?);
    }
    results.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((root, results))
}

pub fn external_source_schema() -> AppResult<serde_json::Value> {
    let contents = include_str!("../schemas/external-source.schema.json");
    let schema: serde_json::Value = serde_json::from_str(contents)
        .map_err(|err| AppError::validation("schema_parse", &format!("Invalid external source schema: {err}")))?;
    Ok(schema)
}

fn load_source_file(path: &Path, result: &mut ExternalSourcesResult) -> AppResult<()> {
    let raw = fs::read_to_string(path)?;
    let value: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|err| AppError::validation("source_parse", &format!("Invalid source JSON: {err}")))?;

    let (errors, warnings, _name) = validate_source_value(&value)?;
    for warning in warnings {
        result
            .warnings
            .push(format!("source {} warning: {}", path.display(), warning));
    }
    if !errors.is_empty() {
        return Err(AppError::validation(
            "source_invalid",
            &format!("{}", errors.join("; ")),
        ));
    }

    let file: SourceFile = serde_json::from_value(value)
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

fn validate_source_path(path: &Path) -> AppResult<SourceValidationResult> {
    let raw = fs::read_to_string(path)?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut name = None;
    let value: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(err) => {
            errors.push(format!("parse error: {err}"));
            return Ok(SourceValidationResult {
                path: path.to_path_buf(),
                name,
                ok: false,
                errors,
                warnings,
            });
        }
    };
    let (schema_errors, schema_warnings, detected_name) = validate_source_value(&value)?;
    errors.extend(schema_errors);
    warnings.extend(schema_warnings);
    name = detected_name;
    Ok(SourceValidationResult {
        path: path.to_path_buf(),
        name,
        ok: errors.is_empty(),
        errors,
        warnings,
    })
}

fn validate_source_value(
    value: &serde_json::Value,
) -> AppResult<(Vec<String>, Vec<String>, Option<String>)> {
    let schema = external_source_schema()?;
    let compiled = JSONSchema::options()
        .with_draft(Draft::Draft7)
        .compile(&schema)
        .map_err(|err| AppError::validation("schema_parse", &format!("Invalid schema: {err}")))?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut name = None;
    if let Some(iter) = compiled.validate(value).err() {
        for error in iter {
            let instance = error.instance_path.to_string();
            let schema_path = error.schema_path.to_string();
            let label = if instance.is_empty() { "$".to_string() } else { instance };
            errors.push(format!("{}: {} (schema {})", label, error, schema_path));
        }
    }
    if let Some(obj) = value.as_object() {
        if let Some(name_val) = obj.get("name").and_then(|v| v.as_str()) {
            let trimmed = name_val.trim();
            if trimmed.is_empty() {
                errors.push("name must not be empty".to_string());
            } else {
                name = Some(trimmed.to_string());
            }
        }
        let has_command = obj.get("command").is_some();
        let has_items = obj.get("items").is_some();
        if !has_command && !has_items {
            errors.push("must include command or items".to_string());
        }
        if let Some(source_val) = obj.get("source").and_then(|v| v.as_str()) {
            if !source_val.starts_with("external/") {
                warnings.push("source should start with 'external/'".to_string());
            }
        }
    }
    Ok((errors, warnings, name))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_example_source() {
        let value: serde_json::Value =
            serde_json::from_str(include_str!("../schemas/external-source.example.json"))
                .expect("example JSON");
        let (errors, _warnings, name) = validate_source_value(&value).expect("validate");
        assert!(errors.is_empty());
        assert_eq!(name.as_deref(), Some("jira"));
    }
}
