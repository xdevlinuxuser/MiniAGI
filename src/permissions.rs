use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};

use crate::secrets::Secrets;
use crate::utils::{append_jsonl, json_preview, now_iso, truncate};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmOutcome {
    Allow,
    Always,
    Deny,
}

pub type ConfirmFn = Box<dyn Fn(&str, &Value, bool) -> ConfirmOutcome + Send + Sync>;

fn dangerous_patterns() -> &'static Vec<Regex> {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            r"\brm\s+-[A-Za-z]*[rR][A-Za-z]*[fF]",
            r"\brm\s+-[A-Za-z]*[fF][A-Za-z]*[rR]",
            r"\bmkfs(\.[a-z0-9]+)?\b",
            r"\bdd\b.*\bof\s*=\s*/dev/",
            r"\b(shutdown|reboot|poweroff|halt|init\s+0)\b",
            r":\s*\(\s*\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;",
            r"\bchmod\s+-R\s+777\s+/",
            r">\s*/dev/(sd|nvme|hd)",
            r"\b(curl|wget)\b[^\n|]*\|\s*(sudo\s+)?(ba|z)?sh\b",
            r"\bgit\s+clean\s+-[A-Za-z]*[fF]",
            r"\bgit\s+reset\s+--hard\b",
            r"\bsudo\s+rm\b",
            r"\bsudo\b.*\b(rm|dd|mkfs|shutdown|reboot|poweroff|halt)\b",
            r"\bchmod\s+-R\b|\bchown\s+-R\b",
            r"\bkill\s+-9\s+-1\b",
            r"\buserdel\b|\bgroupdel\b",
            r"\btruncate\s+-s\s*0\b",
            r">\s*/(etc|boot|dev|sys|proc)/",
            r"^/(etc|boot|sys|proc|dev|usr|bin|sbin|lib|var/lib)(/|$)",
            r"(^|/)\.ssh(/|$)",
            r"(^|/)\.gnupg(/|$)",
            r"(^|/)\.aws/credentials$",
        ]
        .iter()
        .filter_map(|pattern| Regex::new(pattern).ok())
        .collect()
    })
}

pub fn is_dangerous(tool_name: &str, args: &Value) -> bool {
    let mut text = String::new();
    match tool_name {
        "bash" => {
            if let Some(command) = args.get("command").and_then(|value| value.as_str()) {
                text.push_str(command);
            }
        }
        "write" | "edit" => {
            if let Some(path) = args.get("path").and_then(|value| value.as_str()) {
                text.push_str(path);
            }
        }
        "task" => {
            if let Some(prompt) = args.get("prompt").and_then(|value| value.as_str()) {
                text.push_str(prompt);
            }
        }
        _ => {}
    }
    dangerous_patterns()
        .iter()
        .any(|pattern| pattern.is_match(&text))
}

pub fn describe_call(tool_name: &str, args: &Value, limit: usize) -> String {
    match tool_name {
        "bash" => truncate(
            args.get("command")
                .and_then(|value| value.as_str())
                .unwrap_or(""),
            limit,
        ),
        "read" | "write" | "edit" | "list" => args
            .get("path")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string(),
        _ => truncate(&json_preview(args, usize::MAX), limit),
    }
}

#[derive(Serialize)]
struct AuditRecord<'a> {
    ts: String,
    tool: &'a str,
    args: String,
    mutating: bool,
    allowed: bool,
    reason: String,
    dangerous: bool,
    mode: &'a str,
}

pub struct PermissionManager {
    mode: RwLock<String>,
    audit_path: Option<PathBuf>,
    confirm: Option<ConfirmFn>,
    secrets: Secrets,
    always_allow: Mutex<HashSet<String>>,
}

impl PermissionManager {
    pub fn new(mode: &str, home: &Path, confirm: Option<ConfirmFn>, secrets: Secrets) -> Self {
        let mode = match mode {
            "full" | "ask" | "readonly" => mode.to_string(),
            _ => "full".to_string(),
        };
        Self {
            mode: RwLock::new(mode),
            audit_path: Some(home.join("logs").join("audit.jsonl")),
            confirm,
            secrets,
            always_allow: Mutex::new(HashSet::new()),
        }
    }

    pub fn allow_always(&self, tool: &str) {
        self.always_allow.lock().unwrap().insert(tool.to_string());
    }

    /// Current permission mode (`full`, `ask`, or `readonly`).
    pub fn mode(&self) -> String {
        self.mode.read().unwrap().clone()
    }

    /// Switch modes at runtime (used by MiniAGI Web). Returns false for an
    /// unknown mode name.
    pub fn set_mode(&self, mode: &str) -> bool {
        if !matches!(mode, "full" | "ask" | "readonly") {
            return false;
        }
        *self.mode.write().unwrap() = mode.to_string();
        true
    }

    /// Forget all "always allow" grants for this process.
    pub fn clear_always(&self) {
        self.always_allow.lock().unwrap().clear();
    }

    pub fn check(&self, tool_name: &str, args: &Value, mutating: bool) -> (bool, String) {
        let dangerous = is_dangerous(tool_name, args);
        if self.mode() == "readonly" {
            if mutating {
                let reason = "read-only mode blocks mutating tools".to_string();
                self.audit(tool_name, args, mutating, false, &reason, dangerous);
                return (false, reason);
            }
            self.audit(tool_name, args, mutating, true, "read-only allow", false);
            return (true, String::new());
        }

        if self.mode() == "ask"
            && mutating
            && !self.always_allow.lock().unwrap().contains(tool_name)
        {
            let Some(confirm) = &self.confirm else {
                let reason = "ask mode has no confirmation handler".to_string();
                self.audit(tool_name, args, mutating, false, &reason, dangerous);
                return (false, reason);
            };
            match confirm(tool_name, args, dangerous) {
                ConfirmOutcome::Allow => {
                    self.audit(tool_name, args, mutating, true, "user approved", dangerous);
                    return (true, String::new());
                }
                ConfirmOutcome::Always => {
                    self.allow_always(tool_name);
                    self.audit(
                        tool_name,
                        args,
                        mutating,
                        true,
                        "user approved always",
                        dangerous,
                    );
                    return (true, String::new());
                }
                ConfirmOutcome::Deny => {
                    let reason = "user denied".to_string();
                    self.audit(tool_name, args, mutating, false, &reason, dangerous);
                    return (false, reason);
                }
            }
        }

        self.audit(tool_name, args, mutating, true, "allowed", dangerous);
        (true, String::new())
    }

    fn audit(
        &self,
        tool_name: &str,
        args: &Value,
        mutating: bool,
        allowed: bool,
        reason: &str,
        dangerous: bool,
    ) {
        let Some(path) = &self.audit_path else {
            return;
        };
        let preview = self.secrets.redact(&describe_call(tool_name, args, 1200));
        let mode = self.mode();
        let record = AuditRecord {
            ts: now_iso(),
            tool: tool_name,
            args: preview,
            mutating,
            allowed,
            reason: reason.to_string(),
            dangerous,
            mode: &mode,
        };
        let _ = append_jsonl(path, &record);
    }
}
