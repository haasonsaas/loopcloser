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

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SourceListItem {
    pub path: PathBuf,
    pub name: Option<String>,
    pub source: Option<String>,
    pub enabled: bool,
    pub has_command: bool,
    pub has_items: bool,
    pub items_count: Option<usize>,
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SourceDetails {
    pub path: PathBuf,
    pub name: Option<String>,
    pub source: Option<String>,
    pub enabled: bool,
    pub command: Option<String>,
    pub items: Option<Vec<serde_json::Value>>,
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone)]
struct SourceRaw {
    raw: String,
    value: Option<serde_json::Value>,
    parse_error: Option<String>,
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

pub fn validate_sources(
    path: Option<PathBuf>,
    only: Option<Vec<String>>,
) -> AppResult<(PathBuf, Vec<SourceValidationResult>)> {
    let root = path.unwrap_or_else(|| sources_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let only = normalize_only(only);
    let mut results = Vec::new();
    if root.is_file() {
        if let Some(result) = validate_source_path(&root, only.as_deref())? {
            results.push(result);
        }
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
        if let Some(result) = validate_source_path(&path, only.as_deref())? {
            results.push(result);
        }
    }
    results.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((root, results))
}

pub fn list_sources(
    path: Option<PathBuf>,
    only: Option<Vec<String>>,
) -> AppResult<(PathBuf, Vec<SourceListItem>)> {
    let root = path.unwrap_or_else(|| sources_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let only = normalize_only(only);
    let mut results = Vec::new();
    if root.is_file() {
        let raw = read_source_raw(&root)?;
        if matches_only(&root, raw.value.as_ref(), only.as_deref()) {
            results.push(source_descriptor_from_raw(&root, &raw)?);
        }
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
        let raw = read_source_raw(&path)?;
        if !matches_only(&path, raw.value.as_ref(), only.as_deref()) {
            continue;
        }
        results.push(source_descriptor_from_raw(&path, &raw)?);
    }
    results.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((root, results))
}

pub fn show_source(target: &str, root: Option<PathBuf>, raw_mode: bool) -> AppResult<SourceDetails> {
    let resolved = resolve_source_path(target, root)?;
    let raw = read_source_raw(&resolved)?;
    source_details_from_raw(&resolved, &raw, !raw_mode, raw_mode)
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

fn validate_source_path(
    path: &Path,
    only: Option<&[String]>,
) -> AppResult<Option<SourceValidationResult>> {
    let raw = read_source_raw(path)?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut name = None;
    if !matches_only(path, raw.value.as_ref(), only) {
        return Ok(None);
    }
    let value = match raw.value.as_ref() {
        Some(value) => value,
        None => {
            if let Some(parse_error) = raw.parse_error.as_deref() {
                errors.push(format!("parse error: {parse_error}"));
            }
            return Ok(Some(SourceValidationResult {
                path: path.to_path_buf(),
                name,
                ok: false,
                errors,
                warnings,
            }));
        }
    };
    let (schema_errors, schema_warnings, detected_name) = validate_source_value(value)?;
    errors.extend(schema_errors);
    warnings.extend(schema_warnings);
    name = detected_name;
    Ok(Some(SourceValidationResult {
        path: path.to_path_buf(),
        name,
        ok: errors.is_empty(),
        errors,
        warnings,
    }))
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

fn read_source_raw(path: &Path) -> AppResult<SourceRaw> {
    let raw = fs::read_to_string(path)?;
    let parsed = serde_json::from_str(&raw);
    match parsed {
        Ok(value) => Ok(SourceRaw {
            raw,
            value: Some(value),
            parse_error: None,
        }),
        Err(err) => Ok(SourceRaw {
            raw,
            value: None,
            parse_error: Some(err.to_string()),
        }),
    }
}

fn normalize_only(only: Option<Vec<String>>) -> Option<Vec<String>> {
    let mut list = only?;
    list.retain(|value| !value.trim().is_empty());
    for value in &mut list {
        *value = value.trim().to_string();
    }
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

fn matches_only(path: &Path, value: Option<&serde_json::Value>, only: Option<&[String]>) -> bool {
    let Some(only) = only else { return true };
    only
        .iter()
        .any(|target| source_matches_target(path, value, target))
}

fn source_matches_target(path: &Path, value: Option<&serde_json::Value>, target: &str) -> bool {
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    let path_str = path.to_string_lossy();
    if path_str == target {
        return true;
    }
    if let Some(file_name) = path.file_name().and_then(|name| name.to_str()) {
        if file_name == target {
            return true;
        }
    }
    if let Some(stem) = path.file_stem().and_then(|name| name.to_str()) {
        if stem == target {
            return true;
        }
    }
    let Some(value) = value else { return false };
    if let Some(name) = value.get("name").and_then(|val| val.as_str()) {
        if name == target {
            return true;
        }
    }
    if let Some(source) = value.get("source").and_then(|val| val.as_str()) {
        if source == target {
            return true;
        }
        if let Some(stripped) = source.strip_prefix("external/") {
            if stripped == target {
                return true;
            }
        }
    }
    false
}

fn source_descriptor_from_raw(path: &Path, raw: &SourceRaw) -> AppResult<SourceListItem> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut name = None;
    let mut source = None;
    let mut enabled = true;
    let mut has_command = false;
    let mut has_items = false;
    let mut items_count = None;

    if let Some(parse_error) = raw.parse_error.as_deref() {
        errors.push(format!("parse error: {parse_error}"));
    }

    if let Some(value) = raw.value.as_ref() {
        let (schema_errors, schema_warnings, detected_name) = validate_source_value(value)?;
        errors.extend(schema_errors);
        warnings.extend(schema_warnings);
        name = detected_name;
        source = value
            .get("source")
            .and_then(|val| val.as_str())
            .map(|val| val.to_string());
        enabled = value.get("enabled").and_then(|val| val.as_bool()).unwrap_or(true);
        has_command = value.get("command").is_some();
        if let Some(items) = value.get("items") {
            has_items = true;
            if let Some(list) = items.as_array() {
                items_count = Some(list.len());
            }
        }
    }

    Ok(SourceListItem {
        path: path.to_path_buf(),
        name,
        source,
        enabled,
        has_command,
        has_items,
        items_count,
        ok: errors.is_empty(),
        errors,
        warnings,
    })
}

fn source_details_from_raw(
    path: &Path,
    raw: &SourceRaw,
    validate: bool,
    raw_mode: bool,
) -> AppResult<SourceDetails> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut name = None;
    let mut source = None;
    let mut enabled = true;
    let mut command = None;
    let mut items = None;
    let raw_value = if let Some(value) = raw.value.as_ref() {
        if validate {
            let (schema_errors, schema_warnings, detected_name) = validate_source_value(value)?;
            errors.extend(schema_errors);
            warnings.extend(schema_warnings);
            name = detected_name;
        } else {
            warnings.push("validation skipped (--raw)".to_string());
        }
        if name.is_none() {
            name = value
                .get("name")
                .and_then(|val| val.as_str())
                .map(|val| val.to_string());
        }
        source = value
            .get("source")
            .and_then(|val| val.as_str())
            .map(|val| val.to_string());
        enabled = value.get("enabled").and_then(|val| val.as_bool()).unwrap_or(true);
        command = value
            .get("command")
            .and_then(|val| val.as_str())
            .map(|val| val.to_string());
        items = value
            .get("items")
            .and_then(|val| val.as_array())
            .map(|list| list.to_vec());
        if raw_mode {
            serde_json::Value::String(raw.raw.clone())
        } else {
            value.clone()
        }
    } else {
        if let Some(parse_error) = raw.parse_error.as_deref() {
            errors.push(format!("parse error: {parse_error}"));
        }
        if raw_mode {
            warnings.push("validation skipped (--raw)".to_string());
        }
        serde_json::Value::String(raw.raw.clone())
    };

    Ok(SourceDetails {
        path: path.to_path_buf(),
        name,
        source,
        enabled,
        command,
        items,
        ok: errors.is_empty(),
        errors,
        warnings,
        raw: raw_value,
    })
}

fn resolve_source_path(target: &str, root: Option<PathBuf>) -> AppResult<PathBuf> {
    let target_path = PathBuf::from(target);
    if target_path.exists() {
        return Ok(target_path);
    }
    let root = root.unwrap_or_else(|| sources_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if root.is_file() {
        return Ok(root);
    }
    if !root.exists() {
        return Err(AppError::validation_field(
            "source_not_found",
            "Source root not found.",
            "path",
        ));
    }
    let mut matches = Vec::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let raw = read_source_raw(&path)?;
        if source_matches_target(&path, raw.value.as_ref(), target) {
            matches.push(path);
        }
    }
    if matches.is_empty() {
        return Err(AppError::validation_field(
            "source_not_found",
            "No matching source for target.",
            "target",
        ));
    }
    if matches.len() > 1 {
        let list = matches
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(AppError::validation_field(
            "source_ambiguous",
            &format!("Multiple sources match target: {list}"),
            "target",
        ));
    }
    Ok(matches.remove(0))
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
    use std::path::Path;

    #[test]
    fn validates_example_source() {
        let value: serde_json::Value =
            serde_json::from_str(include_str!("../schemas/external-source.example.json"))
                .expect("example JSON");
        let (errors, _warnings, name) = validate_source_value(&value).expect("validate");
        assert!(errors.is_empty());
        assert_eq!(name.as_deref(), Some("jira"));
    }

    #[test]
    fn matches_target_by_name_and_source() {
        let value = serde_json::json!({
            "name": "jira",
            "source": "external/jira"
        });
        let path = Path::new("jira.json");
        assert!(source_matches_target(path, Some(&value), "jira"));
        assert!(source_matches_target(path, Some(&value), "external/jira"));
        assert!(source_matches_target(path, Some(&value), "jira.json"));
    }
}
