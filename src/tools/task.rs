use serde_json::{json, Value};

use super::base::*;
use crate::agent::Agent;
use crate::session::Session;
use crate::utils::truncate;

pub struct TaskTool;

impl Tool for TaskTool {
    fn name(&self) -> &'static str {
        "task"
    }

    fn description(&self) -> &'static str {
        "Delegate a self-contained subtask to a fresh subagent. The subagent shares memory, skills, and tools, but has its own context. Returns its final answer."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Short 3-5 word label for the subtask."},
                "prompt": {"type": "string", "description": "Complete instructions for the subagent."}
            },
            "required": ["description", "prompt"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        if ctx.depth >= 2 {
            return ToolResult::fail("Error: maximum subagent depth reached.");
        }
        let description = string_arg(args, "description").unwrap_or_else(|| "subtask".to_string());
        let prompt = match required_string(args, "prompt") {
            Ok(prompt) => prompt,
            Err(error) => return error,
        };
        let max_steps = ctx.app.config.max_steps.clamp(5, 20);
        let mut child = Agent::new(
            ctx.app.clone(),
            Session::ephemeral(),
            ctx.todos.clone(),
            ctx.depth + 1,
            false,
        );
        child.set_max_steps(max_steps);
        match child.run(&prompt) {
            Ok(answer) => ToolResult::ok(format!(
                "Subtask '{}' finished:\n{}",
                description,
                truncate(answer.trim(), 20_000)
            )),
            Err(error) => ToolResult::fail(format!("Subtask '{}' failed: {error:#}", description)),
        }
    }
}
