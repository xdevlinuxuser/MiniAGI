use serde_json::Value;
use std::sync::{Arc, Mutex};

use crate::app::App;
use crate::session::{ImageAttachment, Todo};

#[derive(Debug, Clone)]
pub struct ToolResult {
    pub output: String,
    pub ok: bool,
    /// Images attached for vision models (screenshots, image files).
    pub images: Vec<ImageAttachment>,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ok: true,
            images: Vec::new(),
        }
    }

    pub fn ok_with_images(output: impl Into<String>, images: Vec<ImageAttachment>) -> Self {
        Self {
            output: output.into(),
            ok: true,
            images,
        }
    }

    pub fn fail(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ok: false,
            images: Vec::new(),
        }
    }
}

pub struct ToolContext {
    pub app: Arc<App>,
    pub todos: Arc<Mutex<Vec<Todo>>>,
    pub depth: usize,
}

impl ToolContext {
    pub fn new(app: Arc<App>, todos: Arc<Mutex<Vec<Todo>>>) -> Self {
        Self {
            app,
            todos,
            depth: 0,
        }
    }
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> Value;
    fn mutating(&self) -> bool {
        false
    }

    /// Per-call mutation check. Tools whose read-only actions are common
    /// (git status, package search, http GET) override this so permission
    /// modes gate only the actions that actually change state.
    fn mutating_for(&self, _args: &Value) -> bool {
        self.mutating()
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult;

    fn schema(&self) -> Value {
        serde_json::json!({
            "name": self.name(),
            "description": self.description(),
            "parameters": self.parameters(),
        })
    }
}

pub fn string_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|value| value.as_str())
        .map(|value| value.to_string())
}

pub fn required_string(args: &Value, key: &str) -> Result<String, ToolResult> {
    match string_arg(args, key) {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(ToolResult::fail(format!(
            "Error: missing required string argument '{key}'"
        ))),
    }
}

pub fn u64_arg(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|value| value.as_u64())
}

pub fn i64_arg(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|value| value.as_i64())
}

pub fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|value| value.as_bool())
}

pub fn array_arg(args: &Value, key: &str) -> Vec<Value> {
    args.get(key)
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default()
}
