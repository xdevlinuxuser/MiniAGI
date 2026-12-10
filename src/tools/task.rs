use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

use super::base::*;
use crate::agent::Agent;
use crate::app::App;
use crate::session::{Session, Todo};
use crate::utils::truncate;

pub struct TaskTool;

const MAX_TASKS: usize = 8;
const ROLES: &[&str] = &["explore", "implement", "review", "verify"];

impl Tool for TaskTool {
    fn name(&self) -> &str {
        "task"
    }

    fn description(&self) -> &str {
        "Delegate self-contained subtasks to fresh subagents. Pass `prompt` for one child or \
`tasks` to run up to eight children in parallel; each has its own context but shares memory, \
skills, and tools. Optional role: explore, implement, review, or verify."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Short 3-5 word label for a single subtask."},
                "prompt": {"type": "string", "description": "Complete instructions for one subagent. Omit when using `tasks`."},
                "role": {"type": "string", "enum": ROLES, "description": "Optional focus for a single subtask."},
                "max_steps": {"type": "integer", "description": "Step budget per child (default: config max_steps, clamped 5-20)."},
                "tasks": {
                    "type": "array",
                    "maxItems": MAX_TASKS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "description": {"type": "string"},
                            "prompt": {"type": "string"},
                            "role": {"type": "string", "enum": ROLES}
                        },
                        "required": ["prompt"]
                    },
                    "description": "Run these subtasks in parallel."
                }
            },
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
        let max_steps = u64_arg(args, "max_steps")
            .map(|value| value as u32)
            .unwrap_or(ctx.app.config.max_steps)
            .clamp(5, 20);
        let default_role = string_arg(args, "role").unwrap_or_default();

        let mut jobs: Vec<Job> = Vec::new();
        for task in array_arg(args, "tasks").into_iter().take(MAX_TASKS) {
            let Some(prompt) = task
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
            else {
                return ToolResult::fail(
                    "Error: every item in `tasks` needs a non-empty `prompt`.",
                );
            };
            jobs.push(Job {
                description: task
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("subtask")
                    .to_string(),
                role: task
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or(&default_role)
                    .to_string(),
                prompt,
            });
        }

        if jobs.is_empty() {
            let Some(prompt) = string_arg(args, "prompt").filter(|value| !value.trim().is_empty())
            else {
                return ToolResult::fail("Error: pass `prompt` or a non-empty `tasks` array.");
            };
            jobs.push(Job {
                description: string_arg(args, "description")
                    .unwrap_or_else(|| "subtask".to_string()),
                role: default_role,
                prompt,
            });
        }

        if jobs.len() == 1 {
            let job = jobs.pop().unwrap();
            let (ok, text) = run_job(ctx, job, max_steps);
            return if ok {
                ToolResult::ok(text)
            } else {
                ToolResult::fail(text)
            };
        }

        let results: Vec<(bool, String)> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for job in jobs {
                let app = ctx.app.clone();
                let todos = ctx.todos.clone();
                let depth = ctx.depth;
                handles.push(scope.spawn(move || run_job_parts(app, todos, depth, job, max_steps)));
            }
            handles
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        (
                            false,
                            "Subtask panicked before returning a result.".to_string(),
                        )
                    })
                })
                .collect()
        });

        let failures = results.iter().filter(|(ok, _)| !ok).count();
        let mut output = format!(
            "{} subtasks ran in parallel ({} ok, {} failed).",
            results.len(),
            results.len() - failures,
            failures
        );
        for (_, text) in &results {
            output.push_str("\n\n");
            output.push_str(text);
        }
        if failures > 0 {
            ToolResult::fail(output)
        } else {
            ToolResult::ok(output)
        }
    }
}

struct Job {
    description: String,
    role: String,
    prompt: String,
}

fn run_job(ctx: &ToolContext, job: Job, max_steps: u32) -> (bool, String) {
    run_job_parts(
        ctx.app.clone(),
        ctx.todos.clone(),
        ctx.depth,
        job,
        max_steps,
    )
}

fn run_job_parts(
    app: Arc<App>,
    todos: Arc<Mutex<Vec<Todo>>>,
    depth: usize,
    job: Job,
    max_steps: u32,
) -> (bool, String) {
    let Job {
        description,
        role,
        prompt,
    } = job;
    let role = normalize_role(&role);
    let mut child = Agent::new(app, Session::ephemeral(), todos, depth + 1, false);
    child.set_max_steps(max_steps);
    let input = if role.is_empty() {
        prompt
    } else {
        format!("{}\n\nTask:\n{}", role_instruction(&role), prompt)
    };
    match child.run(&input) {
        Ok(answer) => {
            let label = if role.is_empty() {
                format!("Subtask '{description}' finished:")
            } else {
                format!("Subtask '{description}' finished (role: {role}):")
            };
            (
                true,
                format!("{label}\n{}", truncate(answer.trim(), 20_000)),
            )
        }
        Err(error) => (false, format!("Subtask '{description}' failed: {error:#}")),
    }
}

fn normalize_role(role: &str) -> String {
    let role = role.trim().to_ascii_lowercase();
    if ROLES.contains(&role.as_str()) {
        role
    } else {
        String::new()
    }
}

fn role_instruction(role: &str) -> &'static str {
    match role {
        "explore" => {
            "You are an exploration subagent. Search the codebase and environment, then report \
concrete findings with file paths and evidence. Do not change files."
        }
        "implement" => {
            "You are an implementation subagent. Make the smallest correct change, run the \
relevant build or tests, and report exactly what changed and how you verified it."
        }
        "review" => {
            "You are a review subagent. Look for bugs, regressions, and missing tests in the \
specified area. Report findings by severity with file paths; do not change files."
        }
        "verify" => {
            "You are a verification subagent. Independently check the claimed result using \
commands and tools. Report pass or fail with the evidence you actually observed."
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_roles_are_dropped_instead_of_trusted() {
        assert_eq!(normalize_role("explore"), "explore");
        assert_eq!(normalize_role(" ADMIN "), "");
        assert!(role_instruction("not-a-role").is_empty());
    }

    #[test]
    fn every_role_has_instructions() {
        for role in ROLES {
            assert!(!role_instruction(role).is_empty(), "{role}");
        }
    }
}
