use serde_json::{json, Value};

use super::base::*;

pub struct SkillTool;

impl Tool for SkillTool {
    fn name(&self) -> &'static str {
        "skill"
    }

    fn description(&self) -> &'static str {
        "List saved skills, or load the full procedure for one skill by name."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Skill name or slug. Omit to list all skills."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        match string_arg(args, "name") {
            Some(name) => match ctx.app.skills.get(&name) {
                Some(skill) => ToolResult::ok(format!(
                    "Skill: {}\nPath: {}\n\n{}",
                    skill.name,
                    skill.path.display(),
                    skill.body
                )),
                None => ToolResult::fail(format!("Error: skill '{name}' not found.")),
            },
            None => ToolResult::ok(ctx.app.skills.index_text(8000)),
        }
    }
}

pub struct LearnTool;

impl Tool for LearnTool {
    fn name(&self) -> &'static str {
        "learn"
    }

    fn description(&self) -> &'static str {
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
                Ok((path, true)) => ToolResult::ok(format!(
                    "Saved skill '{}' to {}",
                    name,
                    path.display()
                )),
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
        match ctx.app.memory.add(&text, tags, importance, "agent") {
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
