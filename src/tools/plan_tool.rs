use serde_json::{json, Value};

use super::base::*;

fn plan_ref(args: &Value, ctx: &ToolContext) -> Option<String> {
    if let Some(reference) = string_arg(args, "id").or_else(|| string_arg(args, "plan")) {
        if !reference.trim().is_empty() {
            return Some(reference);
        }
    }
    // A single open plan is an unambiguous default.
    let open = ctx.app.plans.open();
    if open.len() == 1 {
        Some(open[0].id.clone())
    } else {
        None
    }
}

fn steps_arg(args: &Value) -> Vec<String> {
    match args.get("steps") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text.trim().to_string()),
                Value::Object(object) => object
                    .get("text")
                    .and_then(|value| value.as_str())
                    .map(|text| text.trim().to_string()),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect(),
        Some(Value::String(text)) => text
            .lines()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .map(|line| {
                line.trim_start_matches("- ")
                    .trim_start_matches("* ")
                    .to_string()
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub struct PlanTool;

impl Tool for PlanTool {
    fn name(&self) -> &str {
        "plan"
    }

    fn description(&self) -> &str {
        "Create and update durable execution plans that survive restarts. Use for multi-turn or long-running goals: create a plan, mark steps in progress, record what was verified, and resume with next."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "list", "show", "next", "step", "status", "delete"],
                    "description": "Default show (open plan if id is omitted)."
                },
                "goal": {"type": "string", "description": "Objective for action=create."},
                "steps": {
                    "type": "array",
                    "items": {"type": ["string", "object"]},
                    "description": "Ordered steps for action=create. Strings or {text} objects."
                },
                "id": {"type": "string", "description": "Plan id or unique prefix. Optional when only one open plan exists."},
                "step": {"type": "integer", "description": "1-based step number for action=step."},
                "status": {"type": "string", "description": "Plan status (active|paused|done|failed) or step status (pending|in_progress|done|failed|blocked)."},
                "result": {"type": "string", "description": "What actually happened, for action=step."},
                "verification": {"type": "string", "description": "How the step was verified, for action=step."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| {
            if string_arg(args, "goal").is_some() {
                "create".to_string()
            } else if string_arg(args, "step").is_some() {
                "step".to_string()
            } else {
                "show".to_string()
            }
        });
        let store = &ctx.app.plans;
        match action.as_str() {
            "create" => {
                let goal = match required_string(args, "goal") {
                    Ok(goal) => goal,
                    Err(error) => return error,
                };
                match store.create(&goal, steps_arg(args)) {
                    Ok(plan) => {
                        ToolResult::ok(format!("Created plan {}.\n{}", plan.id, plan.render()))
                    }
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "list" => {
                let plans = store.list();
                if plans.is_empty() {
                    return ToolResult::ok("No plans yet. Create one with action=create.");
                }
                let mut out = String::new();
                for plan in plans {
                    out.push_str(&plan.render());
                    out.push('\n');
                }
                ToolResult::ok(out.trim_end().to_string())
            }
            "show" => match plan_ref(args, ctx) {
                Some(reference) => match store.get(&reference) {
                    Some(plan) => ToolResult::ok(plan.render()),
                    None => ToolResult::fail(format!("Error: no plan matches '{reference}'.")),
                },
                None => {
                    let open = store.open();
                    if open.is_empty() {
                        ToolResult::ok("No active plans.")
                    } else {
                        let lines: Vec<String> = open
                            .iter()
                            .map(|plan| {
                                format!(
                                    "{} [{}] {}/{} {}",
                                    plan.id,
                                    plan.status,
                                    plan.done_steps(),
                                    plan.steps.len(),
                                    plan.goal
                                )
                            })
                            .collect();
                        ToolResult::ok(format!(
                            "{}\n\nPass id to see full steps.",
                            lines.join("\n")
                        ))
                    }
                }
            },
            "next" => match store.next_action() {
                Some((plan, index, step)) => ToolResult::ok(format!(
                    "Next: plan {} · step {index}/{} · {}\n{}",
                    plan.id,
                    plan.steps.len(),
                    step.text,
                    plan.render()
                )),
                None => ToolResult::ok("No pending plan steps."),
            },
            "step" => {
                let Some(reference) = plan_ref(args, ctx) else {
                    return ToolResult::fail(
                        "Error: 'id' is required when more than one plan is open.",
                    );
                };
                let Some(index) = u64_arg(args, "step") else {
                    return ToolResult::fail("Error: 'step' must be a 1-based step number.");
                };
                let status = string_arg(args, "status").unwrap_or_else(|| "done".to_string());
                match store.update_step(
                    &reference,
                    index as usize,
                    &status,
                    string_arg(args, "result").as_deref(),
                    string_arg(args, "verification").as_deref(),
                ) {
                    Ok(Some(plan)) => ToolResult::ok(plan.render()),
                    Ok(None) => ToolResult::fail(format!("Error: no plan matches '{reference}'.")),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "status" => {
                let Some(reference) = plan_ref(args, ctx) else {
                    return ToolResult::fail(
                        "Error: 'id' is required when more than one plan is open.",
                    );
                };
                let status = match required_string(args, "status") {
                    Ok(status) => status,
                    Err(error) => return error,
                };
                match store.set_status(&reference, &status) {
                    Ok(Some(plan)) => ToolResult::ok(plan.render()),
                    Ok(None) => ToolResult::fail(format!("Error: no plan matches '{reference}'.")),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "delete" => {
                let Some(reference) = plan_ref(args, ctx) else {
                    return ToolResult::fail(
                        "Error: 'id' is required when more than one plan is open.",
                    );
                };
                match store.delete(&reference) {
                    Ok(true) => ToolResult::ok(format!("Deleted plan '{reference}'.")),
                    Ok(false) => ToolResult::fail(format!("Error: no plan matches '{reference}'.")),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            other => ToolResult::fail(format!("Error: unknown plan action '{other}'.")),
        }
    }
}
