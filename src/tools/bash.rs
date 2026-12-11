use serde_json::{json, Value};
use std::fs::File;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

use super::base::*;
use crate::utils::{read_text, resolve_path, truncate};

pub struct BashTool;

impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        "Run a shell command with full access to the computer (no sandbox). Use for git, builds, tests, package managers, processes, and anything not covered by a dedicated tool. Returns exit code and combined output."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "The bash command to run."},
                "workdir": {"type": "string", "description": "Working directory. Defaults to the current directory."},
                "timeout": {"type": "integer", "description": "Timeout in seconds. Defaults to the configured shell_timeout."}
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let command = match required_string(args, "command") {
            Ok(command) => command,
            Err(error) => return error,
        };
        let cwd = match string_arg(args, "workdir") {
            Some(workdir) => resolve_path(&ctx.app.cwd(), &workdir),
            None => ctx.app.cwd(),
        };
        if !cwd.exists() {
            return ToolResult::fail(format!(
                "Error: working directory does not exist: {}",
                cwd.display()
            ));
        }
        let timeout = u64_arg(args, "timeout")
            .unwrap_or(ctx.app.config.shell_timeout)
            .max(1);

        let stamp = format!(
            "miniagi-{}-{}",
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
                let _ = std::fs::remove_file(&out_path);
                let _ = std::fs::remove_file(&err_path);
                return ToolResult::fail(format!("Error: failed to start bash: {error}"));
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
                    let _ = std::fs::remove_file(&out_path);
                    let _ = std::fs::remove_file(&err_path);
                    return ToolResult::fail(format!("Error: failed waiting for command: {error}"));
                }
            }
        };

        let max_output = ctx.app.config.max_tool_output;
        let stdout = read_text(&out_path, Some(max_output)).unwrap_or_default();
        let stderr = read_text(&err_path, Some(max_output)).unwrap_or_default();
        let _ = std::fs::remove_file(&out_path);
        let _ = std::fs::remove_file(&err_path);

        if cancelled {
            let mut detail = String::from("Error: cancelled by user.");
            if !stdout.trim().is_empty() {
                detail.push_str(&format!("\n--- stdout ---\n{}", stdout.trim_end()));
            }
            if !stderr.trim().is_empty() {
                detail.push_str(&format!("\n--- stderr ---\n{}", stderr.trim_end()));
            }
            return ToolResult::fail(detail);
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
