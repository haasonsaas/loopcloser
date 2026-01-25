use crate::errors::{AppError, AppResult};
use directories::ProjectDirs;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Policy {
    pub allow_create: bool,
    pub allow_deadline: bool,
    pub mirror_pr_status: bool,
    pub stale_days: i64,
    pub waiting_days: i64,
    pub rules: Vec<PolicyRule>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyFile {
    pub allow_create: Option<bool>,
    pub allow_deadline: Option<bool>,
    pub mirror_pr_status: Option<bool>,
    pub stale_days: Option<i64>,
    pub waiting_days: Option<i64>,
    pub rules: Option<Vec<PolicyRule>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRule {
    pub name: Option<String>,
    pub if_text_contains: Option<String>,
    pub if_title_contains: Option<String>,
    pub add_tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRuleMatch {
    pub name: String,
    pub matched_on: Vec<String>,
    pub add_tags: Vec<String>,
}

const DEFAULT_POLICY_YAML: &str = "allow_create: false\nallow_deadline: false\nmirror_pr_status: false\nstale_days: 14\nwaiting_days: 7\nrules:\n  - name: waiting-tag\n    if_text_contains: \"waiting on\"\n    add_tags: [\"waiting\"]\n";

const DEFAULT_RULES: &str = "Never create tasks unless explicitly asked\nNever touch deadlines unless asked\nTag waiting if title contains 'waiting on'\nIf a task has a URL to GitHub PR, mirror status in notes\nIf task is older than 14 days and not pinned, propose defer/someday\n";

impl Policy {
    pub fn load(path_override: Option<PathBuf>) -> AppResult<Self> {
        let path = resolve_policy_path(path_override)?;
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let contents = if is_yaml(&path) {
                DEFAULT_POLICY_YAML
            } else {
                DEFAULT_RULES
            };
            fs::write(&path, contents)?;
        }

        let raw = fs::read_to_string(&path)?;
        if is_yaml(&path) {
            parse_yaml_policy(&raw, path)
        } else {
            Ok(parse_legacy_policy(&raw, path))
        }
    }

    pub fn apply_capture_rules(&self, text: &str, title: Option<&str>, tags: &mut Vec<String>) {
        let text_lower = text.to_lowercase();
        let title_lower = title.unwrap_or("").to_lowercase();
        for rule in &self.rules {
            let mut matched = false;
            if let Some(needle) = &rule.if_text_contains {
                if text_lower.contains(&needle.to_lowercase()) {
                    matched = true;
                }
            }
            if let Some(needle) = &rule.if_title_contains {
                if title_lower.contains(&needle.to_lowercase()) {
                    matched = true;
                }
            }
            if matched {
                if let Some(add) = &rule.add_tags {
                    tags.extend(add.clone());
                }
            }
        }
    }

    pub fn explain_capture_rules(&self, text: &str, title: Option<&str>) -> Vec<PolicyRuleMatch> {
        let text_lower = text.to_lowercase();
        let title_lower = title.unwrap_or("").to_lowercase();
        let mut matches = Vec::new();
        for (idx, rule) in self.rules.iter().enumerate() {
            let mut matched_on = Vec::new();
            if let Some(needle) = &rule.if_text_contains {
                if text_lower.contains(&needle.to_lowercase()) {
                    matched_on.push("text".to_string());
                }
            }
            if let Some(needle) = &rule.if_title_contains {
                if title_lower.contains(&needle.to_lowercase()) {
                    matched_on.push("title".to_string());
                }
            }
            if !matched_on.is_empty() {
                let name = rule
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("rule-{}", idx + 1));
                let add_tags = rule.add_tags.clone().unwrap_or_default();
                matches.push(PolicyRuleMatch {
                    name,
                    matched_on,
                    add_tags,
                });
            }
        }
        matches
    }
}

pub fn lint_policy(policy: &Policy) -> Vec<String> {
    let mut warnings = Vec::new();
    if policy.stale_days <= 0 {
        warnings.push("stale_days should be > 0".to_string());
    }
    if policy.waiting_days <= 0 {
        warnings.push("waiting_days should be > 0".to_string());
    }
    if policy.rules.is_empty() {
        warnings.push("no policy rules defined".to_string());
    }
    let mut names = std::collections::HashSet::new();
    for (idx, rule) in policy.rules.iter().enumerate() {
        let rule_name = rule
            .name
            .clone()
            .unwrap_or_else(|| format!("rule-{}", idx + 1));
        if !names.insert(rule_name.clone()) {
            warnings.push(format!("duplicate rule name: {}", rule_name));
        }
        if rule.if_text_contains.as_ref().map(|s| s.trim().is_empty()).unwrap_or(true)
            && rule
                .if_title_contains
                .as_ref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
        {
            warnings.push(format!("rule '{}' has no match condition", rule_name));
        }
        if let Some(tags) = &rule.add_tags {
            if tags.is_empty() {
                warnings.push(format!("rule '{}' has empty add_tags", rule_name));
            }
        } else {
            warnings.push(format!("rule '{}' has no add_tags", rule_name));
        }
    }
    warnings
}

fn resolve_policy_path(path_override: Option<PathBuf>) -> AppResult<PathBuf> {
    if let Some(path) = path_override {
        return Ok(path);
    }
    let dirs = ProjectDirs::from("dev", "haasonsaas", "loopcloser")
        .ok_or_else(|| AppError::validation("path_error", "Could not resolve config directory."))?;
    let config = dirs.config_dir();
    let yaml = config.join("policy.yaml");
    let legacy = config.join("policy.rules");

    if yaml.exists() {
        Ok(yaml)
    } else if legacy.exists() {
        Ok(legacy)
    } else {
        Ok(yaml)
    }
}

fn parse_yaml_policy(contents: &str, path: PathBuf) -> AppResult<Policy> {
    let file: PolicyFile = serde_yaml::from_str(contents)
        .map_err(|err| AppError::validation("policy_parse", &format!("YAML policy error: {err}")))?;

    let mut rules = file.rules.unwrap_or_default();
    if rules.is_empty() {
        rules.push(PolicyRule {
            name: Some("waiting-tag".to_string()),
            if_text_contains: Some("waiting on".to_string()),
            if_title_contains: None,
            add_tags: Some(vec!["waiting".to_string()]),
        });
    }

    Ok(Policy {
        allow_create: file.allow_create.unwrap_or(false),
        allow_deadline: file.allow_deadline.unwrap_or(false),
        mirror_pr_status: file.mirror_pr_status.unwrap_or(false),
        stale_days: file.stale_days.unwrap_or(14),
        waiting_days: file.waiting_days.unwrap_or(7),
        rules,
        path,
    })
}

fn parse_legacy_policy(contents: &str, path: PathBuf) -> Policy {
    let mut policy = Policy {
        allow_create: false,
        allow_deadline: false,
        mirror_pr_status: false,
        stale_days: 14,
        waiting_days: 7,
        rules: Vec::new(),
        path,
    };

    let number_re = Regex::new(r"(\d+)").unwrap();

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_lowercase();
        if lower.contains("never create tasks") {
            policy.allow_create = false;
        }
        if lower.contains("never touch deadlines") {
            policy.allow_deadline = false;
        }
        if lower.contains("tag waiting") {
            policy.rules.push(PolicyRule {
                name: Some("waiting-tag".to_string()),
                if_text_contains: Some("waiting on".to_string()),
                if_title_contains: None,
                add_tags: Some(vec!["waiting".to_string()]),
            });
        }
        if lower.contains("mirror status") && lower.contains("github") {
            policy.mirror_pr_status = true;
        }
        if lower.contains("older than") && lower.contains("days") {
            if let Some(cap) = number_re.captures(&lower) {
                if let Ok(value) = cap[1].parse::<i64>() {
                    policy.stale_days = value;
                }
            }
        }
        if lower.contains("waiting") && lower.contains("days") && lower.contains("hasn't moved") {
            if let Some(cap) = number_re.captures(&lower) {
                if let Ok(value) = cap[1].parse::<i64>() {
                    policy.waiting_days = value;
                }
            }
        }
    }

    if policy.rules.is_empty() {
        policy.rules.push(PolicyRule {
            name: Some("waiting-tag".to_string()),
            if_text_contains: Some("waiting on".to_string()),
            if_title_contains: None,
            add_tags: Some(vec!["waiting".to_string()]),
        });
    }

    policy
}

fn is_yaml(path: &Path) -> bool {
    match path.extension().and_then(|s| s.to_str()) {
        Some("yaml") | Some("yml") => true,
        _ => false,
    }
}

pub fn policy_path() -> AppResult<PathBuf> {
    resolve_policy_path(None)
}

pub fn ensure_policy_file(path: Option<PathBuf>) -> AppResult<PathBuf> {
    let policy = Policy::load(path)?;
    Ok(policy.path)
}

pub fn policy_exists(path: &Path) -> bool {
    path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loads_default_policy_when_missing() {
        let tmp = std::env::temp_dir().join(format!("loopcloser-policy-{}.yaml", uuid::Uuid::new_v4()));
        if tmp.exists() {
            fs::remove_file(&tmp).ok();
        }
        let policy = Policy::load(Some(tmp.clone())).expect("policy load");
        assert!(!policy.rules.is_empty());
        assert!(policy.stale_days >= 14);
        assert!(tmp.exists());
    }

    #[test]
    fn applies_rules() {
        let rule = PolicyRule {
            name: Some("waiting".to_string()),
            if_text_contains: Some("waiting on".to_string()),
            if_title_contains: None,
            add_tags: Some(vec!["waiting".to_string()]),
        };
        let policy = Policy {
            allow_create: false,
            allow_deadline: false,
            mirror_pr_status: false,
            stale_days: 14,
            waiting_days: 7,
            rules: vec![rule],
            path: PathBuf::from("/tmp/policy.yaml"),
        };
        let mut tags = Vec::new();
        policy.apply_capture_rules("Still waiting on legal", Some("Follow up"), &mut tags);
        assert_eq!(tags, vec!["waiting".to_string()]);
    }
}
