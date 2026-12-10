use serde_json::{json, Value};

use super::base::*;

pub struct SkillTool;

impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    fn description(&self) -> &str {
        "List saved skills, load the full procedure for one skill, inspect its version history, or record whether using it actually worked."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "load", "record", "history"], "description": "Default: load when name is given, otherwise list."},
                "name": {"type": "string", "description": "Skill name or slug."},
                "success": {"type": "boolean", "description": "For action=record: whether the skill worked this time."},
                "note": {"type": "string", "description": "For action=record: what happened, briefly."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let has_name = string_arg(args, "name").is_some();
        let action = string_arg(args, "action").unwrap_or_else(|| {
            if has_name {
                "load".to_string()
            } else {
                "list".to_string()
            }
        });
        match action.as_str() {
            "list" => ToolResult::ok(ctx.app.skills.index_text(8000)),
            "load" => {
                let Some(name) = string_arg(args, "name") else {
                    return ToolResult::fail("Error: 'name' is required for action=load.");
                };
                match ctx.app.skills.get(&name) {
                    Some(skill) => {
                        let reliability = skill
                            .stats
                            .reliability()
                            .map(|rate| {
                                format!(
                                    " · {:.0}% reliable over {} runs (last: {})",
                                    rate * 100.0,
                                    skill.stats.runs,
                                    skill.stats.last_outcome
                                )
                            })
                            .unwrap_or_else(|| " · untested".to_string());
                        ToolResult::ok(format!(
                            "Skill: {} v{}{}\nPath: {}\n\n{}",
                            skill.name,
                            skill.version,
                            reliability,
                            skill.path.display(),
                            skill.body
                        ))
                    }
                    None => ToolResult::fail(format!("Error: skill '{name}' not found.")),
                }
            }
            "record" => {
                let Some(name) = string_arg(args, "name") else {
                    return ToolResult::fail("Error: 'name' is required for action=record.");
                };
                let Some(success) = bool_arg(args, "success") else {
                    return ToolResult::fail(
                        "Error: 'success' (true/false) is required for action=record.",
                    );
                };
                let note = ctx
                    .app
                    .secrets
                    .redact(&string_arg(args, "note").unwrap_or_default());
                match ctx.app.skills.record_outcome(&name, success, &note) {
                    Some(stats) => {
                        ToolResult::ok(format!(
                        "Recorded {} for '{}': {} runs, {} successes, {} failures ({}% reliable).",
                        if success { "success" } else { "failure" },
                        name,
                        stats.runs,
                        stats.successes,
                        stats.failures,
                        stats.reliability().map(|rate| (rate * 100.0).round() as u32).unwrap_or(0)
                    ))
                    }
                    None => ToolResult::fail(format!("Error: skill '{name}' not found.")),
                }
            }
            "history" => {
                let Some(name) = string_arg(args, "name") else {
                    return ToolResult::fail("Error: 'name' is required for action=history.");
                };
                let versions = ctx.app.skills.history(&name);
                if versions.is_empty() {
                    return ToolResult::ok(format!(
                        "No archived versions for '{name}' yet. Overwriting a skill archives its previous body."
                    ));
                }
                let lines: Vec<String> = versions
                    .iter()
                    .map(|path| format!("- {}", path.display()))
                    .collect();
                ToolResult::ok(format!("Archived versions:\n{}", lines.join("\n")))
            }
            other => ToolResult::fail(format!("Error: unknown skill action '{other}'.")),
        }
    }
}

pub struct LearnTool;

impl Tool for LearnTool {
    fn name(&self) -> &str {
        "learn"
    }

    fn description(&self) -> &str {
        "Save reusable procedural knowledge as a skill, or store a lesson/insight in long-term memory. Use this after solving a recurring task."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "kind": {"type": "string", "enum": ["skill", "lesson", "insight"], "description": "What to save. Default skill."},
                "name": {"type": "string", "description": "Skill name (required for kind=skill)."},
                "description": {"type": "string", "description": "One-line description of when the skill applies."},
                "body": {"type": "string", "description": "Markdown procedure for the skill."},
                "text": {"type": "string", "description": "Lesson or insight text (for kind=lesson/insight)."},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Tags for a lesson or insight."},
                "importance": {"type": "integer", "minimum": 1, "maximum": 5},
                "overwrite": {"type": "boolean", "description": "Replace an existing skill. Default false."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let kind = string_arg(args, "kind").unwrap_or_else(|| "skill".to_string());
        let importance = u64_arg(args, "importance").unwrap_or(4).clamp(1, 5) as u8;
        if kind == "skill" {
            let name = match required_string(args, "name") {
                Ok(name) => name,
                Err(error) => return error,
            };
            let description = ctx
                .app
                .secrets
                .redact(&string_arg(args, "description").unwrap_or_default());
            let body = match required_string(args, "body") {
                Ok(body) => ctx.app.secrets.redact(&body),
                Err(error) => return error,
            };
            let overwrite = bool_arg(args, "overwrite").unwrap_or(false);
            return match ctx.app.skills.create(&name, &description, &body, overwrite) {
                Ok((path, true)) => {
                    ToolResult::ok(format!("Saved skill '{}' to {}", name, path.display()))
                }
                Ok((path, false)) => ToolResult::ok(format!(
                    "Skill '{}' already exists at {}. Set overwrite=true to replace it.",
                    name,
                    path.display()
                )),
                Err(error) => ToolResult::fail(format!("Error: {error}")),
            };
        }

        let text = match required_string(args, "text") {
            Ok(text) => text,
            Err(error) => return error,
        };
        let text = ctx.app.secrets.redact(&text);
        let mut tags = vec![kind.clone()];
        if let Some(name) = string_arg(args, "name") {
            if !name.trim().is_empty() {
                tags.push(name);
            }
        }
        if let Some(Value::Array(items)) = args.get("tags") {
            for item in items {
                if let Some(tag) = item.as_str() {
                    if !tag.trim().is_empty() {
                        tags.push(tag.trim().to_string());
                    }
                }
            }
        }
        let layer = match kind.as_str() {
            "lesson" | "insight" => "reflective",
            _ => "semantic",
        };
        match ctx
            .app
            .memory
            .add_typed(&text, tags, importance, "agent", layer)
        {
            Ok(entry) => ToolResult::ok(format!(
                "Saved {} {}: {}",
                kind,
                entry.id,
                crate::utils::truncate(&entry.text, 300)
            )),
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}
