use serde_json::{json, Value};

use super::base::*;
use crate::triggers::TriggerQueue;

pub struct ScheduleTool;

impl Tool for ScheduleTool {
    fn name(&self) -> &str {
        "schedule"
    }

    fn description(&self) -> &str {
        "Queue a prompt for autonomous follow-up work. `miniagi watch` runs due triggers in a fresh session. Use this to check on a slow deploy, retry later, or hand future work to yourself. Provide `in_seconds` for a delay or `at` for an RFC3339 time."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["add", "list", "cancel"], "description": "Default: add when a prompt is present, otherwise list."},
                "prompt": {"type": "string", "description": "Complete instructions for the future session."},
                "in_seconds": {"type": "integer", "minimum": 0, "description": "Delay before the trigger is due."},
                "at": {"type": "string", "description": "Absolute due time (RFC3339 or YYYY-MM-DDTHH:MM:SS)."},
                "id": {"type": "string", "description": "Trigger id for action=cancel."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let queue = TriggerQueue::new(&ctx.app.home);
        let action = string_arg(args, "action")
            .unwrap_or_else(|| {
                if args.get("prompt").is_some() {
                    "add".to_string()
                } else {
                    "list".to_string()
                }
            })
            .to_ascii_lowercase();

        match action.as_str() {
            "add" => {
                let Some(prompt) =
                    string_arg(args, "prompt").filter(|value| !value.trim().is_empty())
                else {
                    return ToolResult::fail("Error: 'prompt' is required for action=add.");
                };
                let result = if let Some(seconds) = i64_arg(args, "in_seconds") {
                    queue.add_delay(&prompt, "agent", seconds)
                } else {
                    queue.add(&prompt, "agent", string_arg(args, "at"))
                };
                match result {
                    Ok(trigger) => ToolResult::ok(format!(
                        "Scheduled {} — due {}.\n`miniagi watch` will run it in a fresh session.",
                        trigger.id,
                        trigger.when()
                    )),
                    Err(error) => ToolResult::fail(format!("Error: {error:#}")),
                }
            }
            "cancel" => {
                let Some(id) = string_arg(args, "id") else {
                    return ToolResult::fail("Error: 'id' is required for action=cancel.");
                };
                match queue.cancel(&id) {
                    Ok(true) => ToolResult::ok(format!("Cancelled {id}.")),
                    Ok(false) => ToolResult::fail(format!("Error: trigger '{id}' not found.")),
                    Err(error) => ToolResult::fail(format!("Error: {error:#}")),
                }
            }
            _ => {
                let triggers = queue.list();
                if triggers.is_empty() {
                    return ToolResult::ok("No scheduled triggers.".to_string());
                }
                let mut out = format!("{} trigger(s):", triggers.len());
                for trigger in triggers {
                    out.push_str(&format!(
                        "\n{}  due {}  attempts {}{}\n  {}",
                        trigger.id,
                        trigger.when(),
                        trigger.attempts,
                        if trigger.last_error.is_empty() {
                            String::new()
                        } else {
                            format!("  last error: {}", trigger.last_error)
                        },
                        crate::utils::truncate(&trigger.prompt, 400)
                    ));
                }
                ToolResult::ok(out)
            }
        }
    }
}
