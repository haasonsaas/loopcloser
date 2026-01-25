use chrono::{DateTime, Local};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashSet;
use std::io::Read;

static URL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"https?://\S+").unwrap());
static TAG_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:^|\s)#([A-Za-z0-9_-]+)").unwrap());
static PROJECT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:^|\s)@([A-Za-z0-9 _-]+)").unwrap());
static AREA_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:^|\s)\+([A-Za-z0-9 _-]+)").unwrap());

pub fn now_rfc3339() -> String {
    let now: DateTime<Local> = Local::now();
    now.to_rfc3339()
}

pub fn timezone_offset() -> String {
    let offset_seconds = Local::now().offset().local_minus_utc();
    let sign = if offset_seconds >= 0 { '+' } else { '-' };
    let seconds = offset_seconds.abs();
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    format!("{}{:02}:{:02}", sign, hours, minutes)
}

pub fn read_stdin() -> anyhow::Result<String> {
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf)?;
    Ok(buf)
}

pub fn normalize_title(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut title = trimmed.replace("  ", " ");
    while title.contains("  ") {
        title = title.replace("  ", " ");
    }
    let title = title.trim_matches(['-', '*', ':', '.'].as_ref()).trim();
    let mut chars = title.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub fn extract_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for cap in URL_RE.find_iter(text) {
        let cleaned = cap
            .as_str()
            .trim_end_matches(|c: char| ",.;)]".contains(c))
            .to_string();
        urls.push(cleaned);
    }
    urls
}

pub fn extract_tags(text: &str) -> Vec<String> {
    let mut set = HashSet::new();
    for cap in TAG_RE.captures_iter(text) {
        if let Some(tag) = cap.get(1) {
            set.insert(tag.as_str().to_string());
        }
    }
    set.into_iter().collect()
}

pub fn extract_project(text: &str) -> Option<String> {
    PROJECT_RE
        .captures_iter(text)
        .next()
        .and_then(|cap| cap.get(1))
        .map(|m| m.as_str().trim().to_string())
}

pub fn extract_area(text: &str) -> Option<String> {
    AREA_RE
        .captures_iter(text)
        .next()
        .and_then(|cap| cap.get(1))
        .map(|m| m.as_str().trim().to_string())
}

pub fn unique_vec(mut items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.retain(|item| seen.insert(item.to_lowercase()));
    items
}

pub fn append_notes(existing: Option<String>, additions: &[String]) -> Option<String> {
    if additions.is_empty() {
        return existing;
    }
    let mut combined = existing.unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    for addition in additions {
        let trimmed = addition.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }
    if parts.is_empty() {
        return Some(combined);
    }
    if !combined.is_empty() && !combined.ends_with('\n') {
        combined.push('\n');
    }
    combined.push_str(&parts.join("\n"));
    Some(combined)
}

pub fn checklist_to_notes(items: &[String]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(format!("- [ ] {}", trimmed))
            }
        })
        .collect()
}

pub fn stable_hash64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn stable_hash_hex(input: &str) -> String {
    format!("{:016x}", stable_hash64(input))
}
