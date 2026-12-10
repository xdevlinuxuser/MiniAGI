use serde_json::{json, Value};

use super::base::*;
use crate::capabilities;

pub struct CapabilityTool;

impl Tool for CapabilityTool {
    fn name(&self) -> &str {
        "capability"
    }

    fn description(&self) -> &str {
        "Report what this machine can actually do right now, derived from the registered tools and installed commands. Check here before promising work."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "show", "json"], "description": "Default list; show gives details for one capability."},
                "id": {"type": "string", "description": "Capability id for action=show, e.g. desktop or rust-build."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "list".to_string());
        let graph = capabilities::assess(&ctx.app);
        match action.as_str() {
            "json" => ToolResult::ok(
                serde_json::to_string_pretty(&graph).unwrap_or_else(|_| "{}".to_string()),
            ),
            "show" => {
                let Some(id) = string_arg(args, "id") else {
                    return ToolResult::fail("Error: 'id' is required for action=show.");
                };
                let Some(capability) = graph
                    .all()
                    .find(|capability| capability.id.eq_ignore_ascii_case(id.trim()))
                else {
                    return ToolResult::fail(format!("Error: unknown capability '{id}'."));
                };
                let mut out = format!(
                    "{}: {} — {}\n",
                    capability.id,
                    if capability.available {
                        "available"
                    } else {
                        "unavailable"
                    },
                    capability.description
                );
                if !capability.tools.is_empty() {
                    out.push_str(&format!("  tools: {}\n", capability.tools.join(", ")));
                }
                if !capability.commands.is_empty() {
                    out.push_str(&format!("  commands: {}\n", capability.commands.join(", ")));
                }
                if !capability.missing.is_empty() {
                    out.push_str(&format!("  missing: {}\n", capability.missing.join(", ")));
                }
                for note in &capability.notes {
                    out.push_str(&format!("  note: {note}\n"));
                }
                ToolResult::ok(out.trim_end().to_string())
            }
            _ => ToolResult::ok(format!("{}\n{}", graph.summary(), graph.prompt_block(6000))),
        }
    }
}
