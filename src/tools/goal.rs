use serde_json::{json, Value};

use super::base::*;

fn reference_arg(args: &Value) -> Option<String> {
    string_arg(args, "ref").or_else(|| string_arg(args, "id"))
}

pub struct GoalTool;

impl Tool for GoalTool {
    fn name(&self) -> &str {
        "goal"
    }

    fn description(&self) -> &str {
        "Read or update GOALS.md. Autopilot picks the first open goal. Mark goals done as you complete them."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "add", "done", "undo", "remove", "clear_done"], "description": "Default list."},
                "text": {"type": "string", "description": "Goal text for action=add."},
                "ref": {"type": "string", "description": "Goal number or text fragment for done/undo/remove."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "list".to_string());
        let store = &ctx.app.goals;
        let result: Result<String, String> = match action.as_str() {
            "list" => Ok(store.prompt_block()),
            "add" => {
                let text = match required_string(args, "text") {
                    Ok(text) => text,
                    Err(error) => return error,
                };
                let text = ctx.app.secrets.redact(&text);
                store
                    .add(&text)
                    .map(|_| store.prompt_block())
                    .map_err(|error| error.to_string())
            }
            "done" | "complete" => {
                let Some(reference) = reference_arg(args) else {
                    return ToolResult::fail("Error: provide 'ref' (goal number or text).");
                };
                store
                    .mark(&reference, true)
                    .map(|goal| match goal {
                        Some(goal) => format!(
                            "Marked goal done: {}\n\n{}",
                            goal.text,
                            store.prompt_block()
                        ),
                        None => format!("Goal not found: {reference}"),
                    })
                    .map_err(|error| error.to_string())
            }
            "undo" => {
                let Some(reference) = reference_arg(args) else {
                    return ToolResult::fail("Error: provide 'ref' (goal number or text).");
                };
                store
                    .mark(&reference, false)
                    .map(|goal| match goal {
                        Some(goal) => {
                            format!("Reopened goal: {}\n\n{}", goal.text, store.prompt_block())
                        }
                        None => format!("Goal not found: {reference}"),
                    })
                    .map_err(|error| error.to_string())
            }
            "remove" => {
                let Some(reference) = reference_arg(args) else {
                    return ToolResult::fail("Error: provide 'ref' (goal number or text).");
                };
                store
                    .remove(&reference)
                    .map(|goal| match goal {
                        Some(goal) => {
                            format!("Removed goal: {}\n\n{}", goal.text, store.prompt_block())
                        }
                        None => format!("Goal not found: {reference}"),
                    })
                    .map_err(|error| error.to_string())
            }
            "clear_done" => store
                .clear_done()
                .map(|count| format!("Cleared {count} done goals.\n\n{}", store.prompt_block()))
                .map_err(|error| error.to_string()),
            other => Err(format!("Unknown goal action '{other}'.")),
        };
        match result {
            Ok(output) => ToolResult::ok(output),
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}
