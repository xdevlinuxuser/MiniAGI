use serde_json::{json, Value};

use super::base::*;

fn tags_arg(args: &Value) -> Vec<String> {
    match args.get("tags") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect(),
        Some(Value::String(text)) => text
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

pub struct RememberTool;

impl Tool for RememberTool {
    fn name(&self) -> &str {
        "remember"
    }

    fn description(&self) -> &str {
        "Save a durable fact, preference, or lesson to long-term memory. Keep entries short and specific. Never store secret values. Use kind to choose the memory layer."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "The memory to store."},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Optional tags, e.g. ['user', 'preference']."},
                "importance": {"type": "integer", "minimum": 1, "maximum": 5, "description": "1-5, default 3."},
                "kind": {"type": "string", "enum": ["episodic", "semantic", "procedural", "reflective", "working"], "description": "Memory layer. Default semantic; use reflective for lessons and procedural for how-to knowledge."}
            },
            "required": ["text"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let text = match required_string(args, "text") {
            Ok(text) => text,
            Err(error) => return error,
        };
        let text = ctx.app.secrets.redact(&text);
        let importance = u64_arg(args, "importance").unwrap_or(3).clamp(1, 5) as u8;
        let kind = string_arg(args, "kind").unwrap_or_else(|| "semantic".to_string());
        match ctx
            .app
            .memory
            .add_typed(&text, tags_arg(args), importance, "agent", &kind)
        {
            Ok(entry) => ToolResult::ok(format!(
                "Remembered {} ({}): {}",
                entry.id,
                entry.kind,
                truncate_text(&entry.text, 300)
            )),
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

pub struct RecallTool;

impl Tool for RecallTool {
    fn name(&self) -> &str {
        "recall"
    }

    fn description(&self) -> &str {
        "Search long-term memory. Returns the most relevant entries, scored by keyword overlap, importance, recency, and layer. Filter with kind to search one layer."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "What to look for. Empty returns recent memories."},
                "limit": {"type": "integer", "description": "Maximum entries. Default 8."},
                "kind": {"type": "string", "enum": ["episodic", "semantic", "procedural", "reflective", "working"], "description": "Optional layer filter."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let query = string_arg(args, "query").unwrap_or_default();
        let limit = u64_arg(args, "limit").unwrap_or(8).clamp(1, 30) as usize;
        let kinds = string_arg(args, "kind").map(|kind| vec![kind]);
        let entries: Vec<_> = if query.trim().is_empty() {
            let mut recent: Vec<_> = ctx
                .app
                .memory
                .recent(limit.max(30))
                .into_iter()
                .filter(|entry| {
                    kinds
                        .as_ref()
                        .map(|kinds| {
                            kinds
                                .iter()
                                .any(|kind| crate::memory::normalize_kind(kind) == entry.kind)
                        })
                        .unwrap_or(true)
                })
                .take(limit)
                .map(|entry| (entry, 0.0))
                .collect();
            recent.shrink_to_fit();
            recent
        } else {
            ctx.app
                .memory
                .recall_filtered(&query, limit, kinds.as_deref())
        };
        if entries.is_empty() {
            return ToolResult::ok("No matching memories.");
        }
        let lines: Vec<String> = entries
            .into_iter()
            .map(|(entry, _score)| {
                let date: String = entry.ts.chars().take(10).collect();
                let tags = if entry.tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", entry.tags.join(", "))
                };
                format!(
                    "- {} ({}){} {} {}",
                    entry.id, date, entry.kind, tags, entry.text
                )
            })
            .collect();
        ToolResult::ok(lines.join("\n"))
    }
}

pub struct ForgetTool;

impl Tool for ForgetTool {
    fn name(&self) -> &str {
        "forget"
    }

    fn description(&self) -> &str {
        "Delete a memory by id, or remove the best matches for a query."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Memory id, e.g. m-abc123."},
                "query": {"type": "string", "description": "Delete memories matching this query."},
                "limit": {"type": "integer", "description": "Maximum matches to delete. Default 3."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let id = string_arg(args, "id");
        let query = string_arg(args, "query");
        if id.is_none() && query.is_none() {
            return ToolResult::fail("Error: provide 'id' or 'query'.");
        }
        let limit = u64_arg(args, "limit").unwrap_or(3).clamp(1, 20) as usize;
        let removed = ctx
            .app
            .memory
            .forget(id.as_deref(), query.as_deref(), limit);
        if removed.is_empty() {
            return ToolResult::ok("No memories removed.");
        }
        let lines: Vec<String> = removed
            .iter()
            .map(|entry| format!("- {} {}", entry.id, truncate_text(&entry.text, 160)))
            .collect();
        ToolResult::ok(format!(
            "Removed {} memories:\n{}",
            removed.len(),
            lines.join("\n")
        ))
    }
}

fn truncate_text(text: &str, limit: usize) -> String {
    crate::utils::truncate(text, limit)
}
