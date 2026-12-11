use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

use super::base::*;
use crate::utils::{atomic_write, now_iso, read_text, truncate};

/// Custom tools live beside the other durable state, one JSON file per tool.
pub const CUSTOM_DIR: &str = "TOOLS";
const MAX_TOOLS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomToolSpec {
    pub name: String,
    pub description: String,
    #[serde(default = "default_parameters")]
    pub parameters: Value,
    pub command: String,
    #[serde(default = "default_mutating")]
    pub mutating: bool,
    #[serde(default)]
    pub timeout: Option<u64>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
}

fn default_parameters() -> Value {
    json!({"type": "object", "properties": {}})
}

fn default_mutating() -> bool {
    true
}

impl CustomToolSpec {
    pub fn path(home: &Path, name: &str) -> PathBuf {
        home.join(CUSTOM_DIR).join(format!("{name}.json"))
    }

    pub fn validate(&self, builtin: impl Fn(&str) -> bool) -> Result<(), String> {
        validate_name(&self.name)?;
        if builtin(&self.name) {
            return Err(format!(
                "'{}' is a built-in tool and cannot be replaced",
                self.name
            ));
        }
        if self.description.trim().is_empty() {
            return Err("description must not be empty".to_string());
        }
        if self.command.trim().is_empty() {
            return Err("command must not be empty".to_string());
        }
        if !self.parameters.is_object() {
            return Err("parameters must be a JSON Schema object".to_string());
        }
        Ok(())
    }

    pub fn execute(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        if let Err(error) = self.validate(|_| false) {
            return ToolResult::fail(format!("Error: invalid custom tool: {error}"));
        }
        let args = match args {
            Value::Object(map) => map.clone(),
            Value::Null => Map::new(),
            _ => return ToolResult::fail("Error: arguments must be a JSON object."),
        };
        let command = render_command(&self.command, &args);
        let cwd = ctx.app.cwd();
        if !cwd.exists() {
            return ToolResult::fail(format!(
                "Error: working directory does not exist: {}",
                cwd.display()
            ));
        }
        let timeout = self.timeout.unwrap_or(ctx.app.config.shell_timeout).max(1);

        let stamp = format!(
            "miniagi-tool-{}-{}",
            std::process::id(),
            crate::utils::random_u32()
        );
        let out_path = std::env::temp_dir().join(format!("{stamp}.out"));
        let err_path = std::env::temp_dir().join(format!("{stamp}.err"));
        let stdout = match File::create(&out_path) {
            Ok(file) => file,
            Err(error) => {
                return ToolResult::fail(format!("Error: cannot create temp file: {error}"))
            }
        };
        let stderr = match File::create(&err_path) {
            Ok(file) => file,
            Err(error) => {
                return ToolResult::fail(format!("Error: cannot create temp file: {error}"))
            }
        };

        let mut env = ctx.app.secrets.env_for_tools();
        env.insert(
            "MINIAGI_HOME".to_string(),
            ctx.app.home.display().to_string(),
        );
        env.insert("MINIAGI_CWD".to_string(), cwd.display().to_string());
        env.insert("MINIAGI_TOOL".to_string(), self.name.clone());
        env.insert(
            "MINIAGI_ARGS".to_string(),
            serde_json::to_string(&Value::Object(args.clone()))
                .unwrap_or_else(|_| "{}".to_string()),
        );
        for (key, value) in &args {
            let env_key = format!("MINIAGI_ARG_{}", env_name(key));
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            env.insert(env_key, text);
        }

        let mut command_builder = Command::new("bash");
        command_builder
            .arg("-c")
            .arg(&command)
            .current_dir(&cwd)
            .env_clear()
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));

        let mut child = match command_builder.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = fs::remove_file(&out_path);
                let _ = fs::remove_file(&err_path);
                return ToolResult::fail(format!("Error: failed to start custom tool: {error}"));
            }
        };

        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut timed_out = false;
        let mut cancelled = false;
        let status = loop {
            if crate::interrupt::cancelled() {
                cancelled = true;
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            match child.wait_timeout(Duration::from_millis(100)) {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_file(&out_path);
                    let _ = fs::remove_file(&err_path);
                    return ToolResult::fail(format!(
                        "Error: failed waiting for custom tool: {error}"
                    ));
                }
            }
        };

        let max_output = ctx.app.config.max_tool_output;
        let stdout = read_text(&out_path, Some(max_output)).unwrap_or_default();
        let stderr = read_text(&err_path, Some(max_output)).unwrap_or_default();
        let _ = fs::remove_file(&out_path);
        let _ = fs::remove_file(&err_path);

        if cancelled {
            return ToolResult::fail("Error: cancelled by user.");
        }

        let mut parts = Vec::new();
        if timed_out {
            parts.push(format!("timed_out: after {timeout}s"));
        } else if let Some(status) = &status {
            parts.push(format!(
                "exit_code: {}",
                status
                    .code()
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "signal".to_string())
            ));
        }
        if !stdout.trim().is_empty() {
            parts.push(format!("--- stdout ---\n{}", stdout.trim_end()));
        }
        if !stderr.trim().is_empty() {
            parts.push(format!("--- stderr ---\n{}", stderr.trim_end()));
        }
        if stdout.trim().is_empty() && stderr.trim().is_empty() {
            parts.push("(no output)".to_string());
        }
        let output = truncate(&parts.join("\n"), max_output);
        ToolResult {
            output,
            ok: !timed_out && status.map(|status| status.success()).unwrap_or(false),
            images: Vec::new(),
        }
    }
}

pub struct CustomTool {
    spec: CustomToolSpec,
}

impl CustomTool {
    pub fn new(spec: CustomToolSpec) -> Self {
        Self { spec }
    }
}

impl Tool for CustomTool {
    fn name(&self) -> &str {
        &self.spec.name
    }

    fn description(&self) -> &str {
        &self.spec.description
    }

    fn parameters(&self) -> Value {
        self.spec.parameters.clone()
    }

    fn mutating(&self) -> bool {
        self.spec.mutating
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        self.spec.execute(args, ctx)
    }
}

/// Validate a tool name. Names become file names and model-visible tool names,
/// so keep them in a small, predictable alphabet.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.len() < 2 || name.len() > 48 {
        return Err("name must be 2-48 characters".to_string());
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap_or_default();
    if !first.is_ascii_lowercase() {
        return Err("name must start with a lowercase letter".to_string());
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-')
    {
        return Err("name may only contain lowercase letters, digits, '_' and '-'".to_string());
    }
    Ok(())
}

pub fn load_all(home: &Path, is_builtin: impl Fn(&str) -> bool) -> Vec<Arc<dyn Tool>> {
    let directory = home.join(CUSTOM_DIR);
    let Ok(entries) = fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut specs: Vec<CustomToolSpec> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                return None;
            }
            let text = fs::read_to_string(&path).ok()?;
            let spec: CustomToolSpec = serde_json::from_str(&text).ok()?;
            spec.validate(&is_builtin).ok()?;
            Some(spec)
        })
        .collect();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    specs.truncate(MAX_TOOLS);
    specs
        .into_iter()
        .map(|spec| Arc::new(CustomTool::new(spec)) as Arc<dyn Tool>)
        .collect()
}

pub fn load_one(home: &Path, name: &str) -> Option<CustomToolSpec> {
    validate_name(name).ok()?;
    let text = fs::read_to_string(CustomToolSpec::path(home, name)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save(home: &Path, spec: &CustomToolSpec) -> std::io::Result<PathBuf> {
    let path = CustomToolSpec::path(home, &spec.name);
    let text = serde_json::to_string_pretty(spec).unwrap_or_else(|_| "{}".to_string());
    atomic_write(&path, &(text + "\n"))?;
    Ok(path)
}

pub fn remove(home: &Path, name: &str) -> std::io::Result<bool> {
    validate_name(name).map_err(std::io::Error::other)?;
    let path = CustomToolSpec::path(home, name);
    if path.exists() {
        fs::remove_file(path)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Replace `{{name}}` placeholders with shell-quoted argument values. Unknown
/// placeholders are left untouched so a typo is visible in the command output
/// instead of silently becoming an empty string.
pub fn render_command(template: &str, args: &Map<String, Value>) -> String {
    let mut rendered = template.to_string();
    for (key, value) in args {
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        rendered = rendered.replace(&format!("{{{{{key}}}}}"), &shell_quote(&text));
    }
    rendered
}

pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    let safe = value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "-._/:@%+=,".contains(ch));
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn env_name(key: &str) -> String {
    key.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// The agent-facing meta-tool for creating and managing its own tools.
pub struct ToolTool;

impl Tool for ToolTool {
    fn name(&self) -> &str {
        "tool"
    }

    fn description(&self) -> &str {
        "Create, inspect, run, and remove persistent custom tools. A custom tool is a named \
shell command with a JSON Schema. Use this when no built-in tool fits and the capability will \
be reusable: it becomes available to you and to subagents in this run and in future sessions. \
Read-only tools may set mutating=false; anything else is gated by permissions."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "create", "show", "run", "remove"],
                    "description": "Default list."
                },
                "name": {"type": "string", "description": "Tool name, e.g. check-backup. Lowercase letters, digits, '_' and '-'."},
                "description": {"type": "string", "description": "When the tool should be used (create)."},
                "command": {
                    "type": "string",
                    "description": "Shell command to run (create). Use {{arg}} placeholders, or the MINIAGI_ARG_<NAME> / MINIAGI_ARGS / MINIAGI_CWD environment variables."
                },
                "parameters": {
                    "type": "object",
                    "description": "JSON Schema object for the tool's arguments (create). Defaults to an empty object schema."
                },
                "mutating": {"type": "boolean", "description": "Whether the tool changes state. Default true."},
                "timeout": {"type": "integer", "description": "Timeout in seconds (create). Defaults to config shell_timeout."},
                "arguments": {"type": "object", "description": "Arguments to pass when action=run."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        // Listing and showing specs is safe; creating, removing, or executing a
        // custom tool can change state.
        !matches!(
            string_arg(args, "action").as_deref(),
            Some("list" | "show") | None
        )
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "list".to_string());
        match action.as_str() {
            "list" => list_tools(ctx),
            "create" => create_tool(args, ctx),
            "show" => show_tool(args, ctx),
            "run" => run_tool(args, ctx),
            "remove" => remove_tool(args, ctx),
            other => ToolResult::fail(format!(
                "Error: unknown action '{other}'. Use list, create, show, run, or remove."
            )),
        }
    }
}

fn list_tools(ctx: &ToolContext) -> ToolResult {
    let mut lines = Vec::new();
    let mut count = 0;
    for spec in custom_specs(ctx) {
        count += 1;
        lines.push(format!(
            "- {} ({}): {}",
            spec.name,
            if spec.mutating {
                "mutating"
            } else {
                "read-only"
            },
            first_line(&spec.description)
        ));
    }
    let mut output = if count == 0 {
        "No custom tools yet.".to_string()
    } else {
        format!("{count} custom tool(s):\n{}", lines.join("\n"))
    };
    output.push_str(
        "\n\nCreate one with action=create and name/description/command. \
Use {{arg}} placeholders in the command; arguments are shell-quoted.",
    );
    ToolResult::ok(output)
}

fn create_tool(args: &Value, ctx: &ToolContext) -> ToolResult {
    let name = match required_string(args, "name") {
        Ok(name) => name.trim().to_string(),
        Err(error) => return error,
    };
    let description = match required_string(args, "description") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let command = match required_string(args, "command") {
        Ok(value) => value,
        Err(error) => return error,
    };
    if let Err(error) = validate_name(&name) {
        return ToolResult::fail(format!("Error: {error}"));
    }
    if ctx.app.tools.is_builtin(&name) {
        return ToolResult::fail(format!(
            "Error: '{name}' is a built-in tool; choose another name."
        ));
    }
    if custom_specs(ctx).len() >= MAX_TOOLS {
        return ToolResult::fail(format!(
            "Error: at most {MAX_TOOLS} custom tools are allowed."
        ));
    }

    let parameters = args
        .get("parameters")
        .cloned()
        .unwrap_or_else(default_parameters);
    let parameters = match parameters {
        Value::Object(mut map) => {
            if !map.contains_key("type") {
                map.insert("type".to_string(), Value::String("object".to_string()));
            }
            if !map.contains_key("properties") {
                map.insert("properties".to_string(), json!({}));
            }
            Value::Object(map)
        }
        _ => return ToolResult::fail("Error: parameters must be a JSON Schema object."),
    };
    let now = now_iso();
    let existing = load_one(&ctx.app.home, &name);
    let spec = CustomToolSpec {
        name: name.clone(),
        description,
        parameters,
        command,
        mutating: bool_arg(args, "mutating").unwrap_or(true),
        timeout: u64_arg(args, "timeout"),
        created: existing
            .as_ref()
            .map(|spec| spec.created.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| now.clone()),
        updated: now,
    };
    if let Err(error) = spec.validate(|name| ctx.app.tools.is_builtin(name)) {
        return ToolResult::fail(format!("Error: {error}"));
    }
    if let Err(error) = save(&ctx.app.home, &spec) {
        return ToolResult::fail(format!("Error: could not save tool: {error}"));
    }
    ctx.app.tools.reload_custom(&ctx.app.home);
    let verb = if existing.is_some() {
        "Updated"
    } else {
        "Created"
    };
    ToolResult::ok(format!(
        "{verb} custom tool '{name}' at {}. It is available now and in future sessions.\n\
Placeholders: {{argument}} is shell-quoted; env vars MINIAGI_ARG_<ARG>, MINIAGI_ARGS, MINIAGI_CWD, MINIAGI_HOME are set.\n\
Run it with action=run or call it directly by name.",
        CustomToolSpec::path(&ctx.app.home, &name).display()
    ))
}

fn show_tool(args: &Value, ctx: &ToolContext) -> ToolResult {
    let name = match required_string(args, "name") {
        Ok(name) => name,
        Err(error) => return error,
    };
    if ctx.app.tools.is_builtin(&name) {
        let Some(tool) = ctx.app.tools.get(&name) else {
            return ToolResult::fail(format!("Error: unknown tool '{name}'."));
        };
        return ToolResult::ok(format!(
            "Built-in tool '{name}' ({}): {}\nSchema:\n{}",
            if tool.mutating() {
                "mutating"
            } else {
                "read-only"
            },
            tool.description(),
            serde_json::to_string_pretty(&tool.schema()).unwrap_or_default()
        ));
    }
    let Some(spec) = load_one(&ctx.app.home, &name) else {
        return ToolResult::fail(format!("Error: no custom tool named '{name}'."));
    };
    match serde_json::to_string_pretty(&spec) {
        Ok(text) => ToolResult::ok(format!(
            "Custom tool '{name}' at {}:\n{text}",
            CustomToolSpec::path(&ctx.app.home, &name).display()
        )),
        Err(error) => ToolResult::fail(format!("Error: could not render tool: {error}")),
    }
}

fn run_tool(args: &Value, ctx: &ToolContext) -> ToolResult {
    let name = match required_string(args, "name") {
        Ok(name) => name,
        Err(error) => return error,
    };
    if ctx.app.tools.is_builtin(&name) {
        return ToolResult::fail(format!(
            "Error: '{name}' is a built-in tool; call it directly instead of through action=run."
        ));
    }
    let Some(spec) = load_one(&ctx.app.home, &name) else {
        return ToolResult::fail(format!("Error: no custom tool named '{name}'."));
    };
    let arguments = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
    spec.execute(&arguments, ctx)
}

fn remove_tool(args: &Value, ctx: &ToolContext) -> ToolResult {
    let name = match required_string(args, "name") {
        Ok(name) => name,
        Err(error) => return error,
    };
    if ctx.app.tools.is_builtin(&name) {
        return ToolResult::fail(format!("Error: '{name}' is a built-in tool."));
    }
    match remove(&ctx.app.home, &name) {
        Ok(true) => {
            ctx.app.tools.reload_custom(&ctx.app.home);
            ToolResult::ok(format!("Removed custom tool '{name}'."))
        }
        Ok(false) => ToolResult::fail(format!("Error: no custom tool named '{name}'.")),
        Err(error) => ToolResult::fail(format!("Error: could not remove tool: {error}")),
    }
}

fn custom_specs(ctx: &ToolContext) -> Vec<CustomToolSpec> {
    let directory = ctx.app.home.join(CUSTOM_DIR);
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut specs: Vec<CustomToolSpec> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                return None;
            }
            let text = fs::read_to_string(path).ok()?;
            let spec: CustomToolSpec = serde_json::from_str(&text).ok()?;
            spec.validate(|name| ctx.app.tools.is_builtin(name)).ok()?;
            Some(spec)
        })
        .collect();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    specs
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_restricted() {
        assert!(validate_name("check-backup").is_ok());
        assert!(validate_name("a1_b").is_ok());
        assert!(validate_name("A").is_err());
        assert!(validate_name("1tool").is_err());
        assert!(validate_name("has space").is_err());
        assert!(validate_name("../../etc/passwd").is_err());
    }

    #[test]
    fn placeholders_are_shell_quoted() {
        let mut args = Map::new();
        args.insert("who".to_string(), json!("world"));
        args.insert("evil".to_string(), json!("'; rm -rf /"));
        assert_eq!(
            render_command("printf 'hi %s' {{who}}", &args),
            "printf 'hi %s' world"
        );
        assert_eq!(
            render_command("echo {{evil}}", &args),
            "echo ''\\''; rm -rf /'"
        );
    }

    #[test]
    fn unknown_placeholders_are_left_alone() {
        let args = Map::new();
        assert_eq!(
            render_command("echo {{missing}}", &args),
            "echo {{missing}}"
        );
    }

    #[test]
    fn spec_rejects_builtin_names() {
        let spec = CustomToolSpec {
            name: "bash".to_string(),
            description: "x".to_string(),
            parameters: default_parameters(),
            command: "true".to_string(),
            mutating: true,
            timeout: None,
            created: String::new(),
            updated: String::new(),
        };
        assert!(spec.validate(|name| name == "bash").is_err());
    }
}
