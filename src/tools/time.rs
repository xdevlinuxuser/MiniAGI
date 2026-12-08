use chrono::{Local, Utc};
use serde_json::json;
use serde_json::Value;

use crate::tools::base::{Tool, ToolContext, ToolResult};

pub struct TimeTool;

impl Tool for TimeTool {
    fn name(&self) -> &'static str {
        "time"
    }

    fn description(&self) -> &'static str {
        "Return the current date and time in the local timezone and UTC."
    }

    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    fn run(&self, _args: &Value, _ctx: &ToolContext) -> ToolResult {
        let local = Local::now();
        let utc = Utc::now();
        ToolResult::ok(format!(
            "local: {}\nutc: {}",
            local.to_rfc3339(),
            utc.to_rfc3339()
        ))
    }
}