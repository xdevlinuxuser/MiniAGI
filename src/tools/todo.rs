use serde_json::{json, Value};

use super::base::*;
use crate::session::Todo;

fn normalize_status(status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "done" | "complete" | "completed" | "x" | "finished" => "done".to_string(),
        "in_progress" | "in-progress" | "doing" | "active" | "started" => {
            "in_progress".to_string()
        }
        _ => "pending".to_string(),
    }
}

fn render(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "_No todos._".to_string();
    }
    todos
        .iter()
        .enumerate()
        .map(|(index, todo)| {
            let marker = match todo.status.as_str() {
                "done" => "x",
                "in_progress" => "~",
                _ => " ",
            };
            format!("{}. [{}] {}", index + 1, marker, todo.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn item_to_todo(value: &Value) -> Option<Todo> {
    match value {
        Value::String(text) => Some(Todo {
            text: text.trim().to_string(),
            status: "pending".to_string(),
        }),
        Value::Object(object) => {
            let text = object
                .get("text")
                .or_else(|| object.get("title"))
                .and_then(|value| value.as_str())?
                .trim()
                .to_string();
            if text.is_empty() {
                return None;
            }
            let status = object
                .get("status")
                .and_then(|value| value.as_str())
                .map(normalize_status)
                .unwrap_or_else(|| "pending".to_string());
            Some(Todo { text, status })
        }
        _ => None,
    }
}

pub struct TodoTool;

impl Tool for TodoTool {
    fn name(&self) -> &'static str {
        "todo"
    }

    fn description(&self) -> &'static str {
        "Read or update the working todo list for this session. Use it to plan multi-step work and track progress."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["read", "write", "add", "update", "clear"], "description": "Default read."},
                "items": {"type": "array", "items": {"type": ["string", "object"]}, "description": "Full list for action=write. Items can be strings or {text,status}."},
                "text": {"type": "string", "description": "Item text for action=add."},
                "id": {"type": "integer", "description": "1-based item number for action=update."},
                "status": {"type": "string", "enum": ["pending", "in_progress", "done"], "description": "New status for action=update."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "read".to_string());
        let mut todos = ctx.todos.lock().unwrap();
        match action.as_str() {
            "read" => {}
            "write" => {
                let items = array_arg(args, "items");
                *todos = items.iter().filter_map(item_to_todo).collect();
            }
            "add" => {
                let text = match required_string(args, "text") {
                    Ok(text) => text,
                    Err(error) => return error,
                };
                let status = string_arg(args, "status")
                    .map(|status| normalize_status(&status))
                    .unwrap_or_else(|| "pending".to_string());
                todos.push(Todo {
                    text: text.trim().to_string(),
                    status,
                });
            }
            "update" => {
                let index = match u64_arg(args, "id") {
                    Some(index) if index >= 1 => index as usize,
                    _ => return ToolResult::fail("Error: 'id' must be a 1-based item number."),
                };
                if index > todos.len() {
                    return ToolResult::fail(format!(
                        "Error: todo {index} does not exist ({} items).",
                        todos.len()
                    ));
                }
                if let Some(status) = string_arg(args, "status") {
                    todos[index - 1].status = normalize_status(&status);
                }
                if let Some(text) = string_arg(args, "text") {
                    if !text.trim().is_empty() {
                        todos[index - 1].text = text.trim().to_string();
                    }
                }
            }
            "clear" => todos.clear(),
            other => return ToolResult::fail(format!("Error: unknown todo action '{other}'.")),
        }
        ToolResult::ok(render(&todos))
    }
}
