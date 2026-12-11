use serde_json::{json, Value};

use super::base::*;
use crate::utils::truncate;

fn tags_arg(args: &Value) -> Vec<String> {
    array_arg(args, "tags")
        .iter()
        .filter_map(Value::as_str)
        .map(|tag| tag.trim().to_string())
        .filter(|tag| !tag.is_empty())
        .collect()
}

fn render(lesson: &crate::lessons::Lesson, full: bool) -> String {
    if full {
        format!(
            "{} · {}\nkind: {} · importance: {} · seen: {} · updated: {}\nsource: {}\ntags: {}\n\n{}",
            lesson.title,
            lesson.id,
            lesson.kind,
            lesson.importance,
            lesson.seen,
            lesson.updated,
            lesson.source,
            lesson.tags.join(", "),
            lesson.body.trim()
        )
    } else {
        format!(
            "- {} [{}] {} (importance {}, seen {})",
            lesson.id,
            lesson.kind,
            truncate(&lesson.title, 120),
            lesson.importance,
            lesson.seen
        )
    }
}

pub struct LessonTool;

impl Tool for LessonTool {
    fn name(&self) -> &str {
        "lesson"
    }

    fn description(&self) -> &str {
        "Inspect, search, add, or remove durable lessons in LESSONS. A deterministic learning pass records lessons after every session; use this to review them or add a rule the automatic pass might miss."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "search", "add", "show", "remove", "clear"], "description": "Default list."},
                "query": {"type": "string", "description": "Search query for action=search."},
                "id": {"type": "string", "description": "Lesson id or prefix for show/remove."},
                "title": {"type": "string", "description": "Short, specific lesson title for action=add."},
                "body": {"type": "string", "description": "Actionable rule and the evidence behind it."},
                "kind": {"type": "string", "description": "Category: failure-recovery, correction, procedure, observation, reflection."},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Optional tags."},
                "importance": {"type": "integer", "minimum": 1, "maximum": 5, "description": "1-5, default 3."},
                "limit": {"type": "integer", "description": "Maximum results. Default 20."},
                "confirm": {"type": "boolean", "description": "Required true for action=clear."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        matches!(
            string_arg(args, "action").as_deref(),
            Some("add" | "remove" | "clear")
        )
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "list".to_string());
        match action.as_str() {
            "list" => {
                let limit = u64_arg(args, "limit").unwrap_or(20).clamp(1, 100) as usize;
                let lessons = ctx.app.lessons.list();
                if lessons.is_empty() {
                    return ToolResult::ok(
                        "No lessons recorded yet. One will be added automatically after a session \
with a failure, recovery, correction, or reusable procedure.",
                    );
                }
                let lines: Vec<String> = lessons
                    .iter()
                    .take(limit)
                    .map(|lesson| render(lesson, false))
                    .collect();
                ToolResult::ok(format!(
                    "{} lesson(s):\n{}",
                    lessons.len(),
                    lines.join("\n")
                ))
            }
            "search" => {
                let query = string_arg(args, "query").unwrap_or_default();
                let limit = u64_arg(args, "limit").unwrap_or(8).clamp(1, 30) as usize;
                let found = ctx.app.lessons.search(&query, limit);
                if found.is_empty() {
                    return ToolResult::ok(format!("No lessons matching '{query}'."));
                }
                let lines: Vec<String> = found
                    .iter()
                    .map(|lesson| {
                        format!(
                            "{}\n  {}",
                            render(lesson, false),
                            truncate(&lesson.body, 400)
                        )
                    })
                    .collect();
                ToolResult::ok(lines.join("\n\n"))
            }
            "add" => {
                let title = match required_string(args, "title") {
                    Ok(value) => ctx.app.secrets.redact(&value),
                    Err(error) => return error,
                };
                let body = match required_string(args, "body") {
                    Ok(value) => ctx.app.secrets.redact(&value),
                    Err(error) => return error,
                };
                let kind = string_arg(args, "kind").unwrap_or_else(|| "observation".to_string());
                let importance = u64_arg(args, "importance").unwrap_or(3).clamp(1, 5) as u8;
                match ctx
                    .app
                    .lessons
                    .add(&title, &body, &kind, tags_arg(args), importance, "agent")
                {
                    Ok((lesson, created)) => ToolResult::ok(format!(
                        "{} lesson {}: {}",
                        if created { "Recorded" } else { "Reinforced" },
                        lesson.id,
                        lesson.title
                    )),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "show" => {
                let id = match required_string(args, "id") {
                    Ok(value) => value,
                    Err(error) => return error,
                };
                match ctx.app.lessons.get(&id) {
                    Some(lesson) => ToolResult::ok(render(&lesson, true)),
                    None => ToolResult::fail(format!("Error: no lesson matching '{id}'.")),
                }
            }
            "remove" => {
                let id = match required_string(args, "id") {
                    Ok(value) => value,
                    Err(error) => return error,
                };
                match ctx.app.lessons.remove(&id) {
                    Ok(true) => ToolResult::ok(format!("Removed lesson '{id}'.")),
                    Ok(false) => ToolResult::fail(format!("Error: no lesson matching '{id}'.")),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "clear" => {
                if !bool_arg(args, "confirm").unwrap_or(false) {
                    return ToolResult::fail("Error: action=clear needs confirm=true.");
                }
                match ctx.app.lessons.clear() {
                    Ok(count) => ToolResult::ok(format!("Removed {count} lesson(s).")),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            other => ToolResult::fail(format!("Error: unknown lesson action '{other}'.")),
        }
    }
}
