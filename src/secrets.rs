use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::utils::read_text;

fn assignment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$")
            .expect("valid regex")
    })
}

fn sensitive_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:API_?KEY|TOKEN|SECRET|PASSWORD|PASSWD|CREDENTIAL|PRIVATE)")
            .expect("valid regex")
    })
}

#[derive(Debug, Clone, Default)]
pub struct Secrets {
    pub values: HashMap<String, String>,
    pub path: Option<PathBuf>,
}

impl Secrets {
    pub fn load(path: &Path) -> Self {
        let mut values = HashMap::new();
        if let Ok(text) = read_text(path, None) {
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                    continue;
                }
                let Some(captures) = assignment_re().captures(line) else {
                    continue;
                };
                let key = captures[1].to_string();
                let mut value = captures[2].trim().to_string();
                if value.len() >= 2 {
                    let first = value.chars().next().unwrap_or(' ');
                    let last = value.chars().last().unwrap_or(' ');
                    if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
                        value = value[1..value.len() - 1].to_string();
                    } else if let Some((head, _)) = value.split_once(" #") {
                        value = head.trim().to_string();
                    }
                }
                values.insert(key, value);
            }
        }
        Self {
            values,
            path: Some(path.to_path_buf()),
        }
    }

    /// A redacted placeholder injected by the host (e.g. `[REDACTED:GEMINI_API_KEY]`).
    fn is_redacted(value: &str) -> bool {
        let starts = value.starts_with("[REDACTED:");
        let ends = value.ends_with(']');
        starts && ends
    }

    pub fn get(&self, key: &str) -> Option<String> {
        // Secrets file values take priority so stored credentials are deterministic
        // and not shadowed by redacted host environment variables.
        if let Some(value) = self.values.get(key) {
            if !value.is_empty() {
                return Some(value.clone());
            }
        }
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() && !Self::is_redacted(&value) {
                return Some(value);
            }
        }
        None
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.values.keys().cloned().collect();
        for key in std::env::vars().map(|(key, _)| key) {
            if sensitive_re().is_match(&key) {
                names.push(key);
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Environment for tool subprocesses. Process env wins over the secrets file.
    pub fn env_for_tools(&self) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = std::env::vars().collect();
        for (key, value) in &self.values {
            if !value.is_empty() {
                env.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        env.insert("MINIAGI".to_string(), "1".to_string());
        env
    }

    pub fn redact(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (key, value) in &self.values {
            if value.len() >= 6 {
                pairs.push((value.clone(), key.clone()));
            }
        }
        for (key, value) in std::env::vars() {
            if value.len() >= 6 && sensitive_re().is_match(&key) {
                pairs.push((value, key));
            }
        }
        pairs.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        let mut out = text.to_string();
        for (value, key) in pairs {
            if out.contains(&value) {
                out = out.replace(&value, &format!("[REDACTED:{}]", key));
            }
        }
        out
    }
}

/// Insert or replace a `KEY=VALUE` line in a secrets file, preserving comments and
/// other lines. The file is written atomically and forced to mode 0600 on Unix.
pub fn upsert_file(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let existing = crate::utils::read_text(path, None).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let mut replaced = false;
    for line in &mut lines {
        let Some(captures) = assignment_re().captures(line) else {
            continue;
        };
        if captures.get(1).map(|m| m.as_str()) == Some(key) {
            *line = format!("{key}={value}");
            replaced = true;
            break;
        }
    }
    if !replaced {
        if !lines.is_empty()
            && lines
                .last()
                .map(|line| !line.trim().is_empty())
                .unwrap_or(false)
        {
            lines.push(String::new());
        }
        lines.push(format!("{key}={value}"));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    crate::utils::atomic_write(path, &text)?;
    set_private_permissions(path);
    Ok(())
}

/// Remove a `KEY=VALUE` line from a secrets file.
pub fn remove_key(path: &Path, key: &str) -> std::io::Result<bool> {
    let existing = match crate::utils::read_text(path, None) {
        Ok(text) => text,
        Err(_) => return Ok(false),
    };
    let mut removed = false;
    let lines: Vec<String> = existing
        .lines()
        .filter(|line| {
            let is_key = assignment_re()
                .captures(line)
                .map(|captures| captures.get(1).map(|m| m.as_str()) == Some(key))
                .unwrap_or(false);
            if is_key {
                removed = true;
            }
            !is_key
        })
        .map(str::to_string)
        .collect();
    if removed {
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        crate::utils::atomic_write(path, &text)?;
        set_private_permissions(path);
    }
    Ok(removed)
}

fn set_private_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_and_remove_preserve_other_lines() {
        let dir =
            std::env::temp_dir().join(format!("miniagi-secrets-{}", crate::utils::random_u32()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("SECRETS.md");
        std::fs::write(&path, "# header\nOTHER_API_KEY=keep\n").unwrap();
        upsert_file(&path, "OPENAI_API_KEY", "sk-test").unwrap();
        upsert_file(&path, "OPENAI_API_KEY", "sk-new").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("OTHER_API_KEY=keep"));
        assert!(text.contains("OPENAI_API_KEY=sk-new"));
        assert!(!text.contains("sk-test"));
        assert!(remove_key(&path, "OPENAI_API_KEY").unwrap());
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("OPENAI_API_KEY"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
