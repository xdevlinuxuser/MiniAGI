//! Screenshots, mouse, and keyboard control.
//!
//! These tools lean on the same small command-line utilities a desktop user
//! already has. Nothing is bundled and nothing runs hidden: the model asks for
//! a capture or an input event, and the tool shells out to the local session.

use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use super::base::*;
use super::media::load_image_bytes;
use crate::utils::resolve_path;

/// Locate an executable on `PATH` without invoking a shell.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn os() -> &'static str {
    std::env::consts::OS
}

fn on_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn screenshot_command(path: &str) -> Option<(&'static str, Vec<String>)> {
    let mut candidates: Vec<(&'static str, Vec<String>)> = Vec::new();
    if os() == "macos" {
        candidates.push(("screencapture", vec!["-x".to_string(), path.to_string()]));
    } else if os() == "linux" {
        let grim = ("grim", vec![path.to_string()]);
        let gnome = ("gnome-screenshot", vec!["-f".to_string(), path.to_string()]);
        let spectacle = (
            "spectacle",
            vec![
                "-b".to_string(),
                "-n".to_string(),
                "-o".to_string(),
                path.to_string(),
            ],
        );
        let scrot = ("scrot", vec!["-o".to_string(), path.to_string()]);
        let import = (
            "import",
            vec!["-window".to_string(), "root".to_string(), path.to_string()],
        );
        let maim = ("maim", vec![path.to_string()]);
        if on_wayland() {
            candidates.extend([grim, gnome, spectacle, scrot, import, maim]);
        } else {
            candidates.extend([scrot, gnome, spectacle, import, maim, grim]);
        }
    }
    candidates
        .into_iter()
        .find(|(name, _)| which(name).is_some())
}

pub struct ScreenshotTool;

impl Tool for ScreenshotTool {
    fn name(&self) -> &str {
        "screenshot"
    }

    fn description(&self) -> &str {
        "Capture the screen and attach it as an image you can see. Optionally pass a file path to save it somewhere specific. Linux needs grim (Wayland), scrot, gnome-screenshot, spectacle, or ImageMagick; macOS uses screencapture."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Optional PNG path. Defaults to <home>/screenshots/shot-<timestamp>.png."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let path = match string_arg(args, "path") {
            Some(raw) if !raw.trim().is_empty() => resolve_path(&ctx.app.cwd(), raw.trim()),
            _ => {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
                ctx.app
                    .home
                    .join("screenshots")
                    .join(format!("shot-{stamp}.png"))
            }
        };
        if let Some(parent) = path.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                return ToolResult::fail(format!(
                    "Error: cannot create screenshot directory: {error}"
                ));
            }
        }
        let path_text = path.display().to_string();
        let Some((program, arguments)) = screenshot_command(&path_text) else {
            return ToolResult::fail(
                "Error: no screenshot utility found. Install grim (Wayland) or scrot/gnome-screenshot/spectacle/ImageMagick (X11).",
            );
        };
        let output = match Command::new(program).args(&arguments).output() {
            Ok(output) => output,
            Err(error) => {
                return ToolResult::fail(format!("Error: could not run {program}: {error}"));
            }
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return ToolResult::fail(format!(
                "Error: {program} exited with {}: {}",
                output.status,
                stderr.trim()
            ));
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return ToolResult::fail(format!("Error: capture did not produce a file: {error}"));
            }
        };
        match load_image_bytes(bytes, &path) {
            Ok(image) => ToolResult::ok_with_images(
                format!(
                    "Screenshot saved to {} and attached for viewing.",
                    path.display()
                ),
                vec![image],
            ),
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

fn xdotool() -> Option<PathBuf> {
    which("xdotool")
}

fn ydotool() -> Option<PathBuf> {
    which("ydotool")
}

fn run_command(program: &PathBuf, args: &[String]) -> ToolResult {
    let output = match Command::new(program).args(args).output() {
        Ok(output) => output,
        Err(error) => {
            return ToolResult::fail(format!(
                "Error: could not run {}: {error}",
                program.display()
            ));
        }
    };
    if output.status.success() {
        ToolResult::ok("ok")
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        ToolResult::fail(format!(
            "Error: {} exited with {}: {}",
            program.display(),
            output.status,
            stderr.trim()
        ))
    }
}

fn button_code(name: &str) -> Option<&'static str> {
    match name {
        "left" | "primary" | "1" => Some("1"),
        "middle" | "2" => Some("2"),
        "right" | "secondary" | "3" => Some("3"),
        _ => None,
    }
}

pub struct ComputerTool;

impl Tool for ComputerTool {
    fn name(&self) -> &str {
        "computer"
    }

    fn description(&self) -> &str {
        "Control the real mouse and keyboard. Actions: move (x,y), click (button), double_click, right_click, scroll (direction, amount), type (text), key (combo such as ctrl+l). Linux uses xdotool on X11 or ydotool on Wayland."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["move", "click", "double_click", "right_click", "scroll", "type", "key"],
                    "description": "What to do."
                },
                "x": {"type": "integer", "description": "Absolute screen X for move."},
                "y": {"type": "integer", "description": "Absolute screen Y for move."},
                "button": {"type": "string", "description": "left, middle, or right. Default left."},
                "direction": {"type": "string", "description": "up, down, left, or right. Default down."},
                "amount": {"type": "integer", "description": "Scroll steps (default 3)."},
                "text": {"type": "string", "description": "Text to type."},
                "keys": {"type": "string", "description": "Key combo for key, e.g. ctrl+l or Return."}
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = match required_string(args, "action") {
            Ok(action) => action.to_ascii_lowercase(),
            Err(error) => return error,
        };
        let _ = ctx;

        if let Some(tool) = xdotool() {
            return run_xdotool(&tool, &action, args);
        }
        if let Some(tool) = ydotool() {
            return run_ydotool(&tool, &action, args);
        }
        ToolResult::fail(
            "Error: no input utility found. Install xdotool (X11) or ydotool plus its daemon (Wayland).",
        )
    }
}

fn run_xdotool(tool: &PathBuf, action: &str, args: &Value) -> ToolResult {
    match action {
        "move" => {
            let (Some(x), Some(y)) = (i64_arg(args, "x"), i64_arg(args, "y")) else {
                return ToolResult::fail("Error: move needs x and y.");
            };
            run_command(tool, &["mousemove".into(), x.to_string(), y.to_string()])
        }
        "click" | "double_click" | "right_click" => {
            let button = match action {
                "right_click" => "3",
                _ => button_code(&string_arg(args, "button").unwrap_or_else(|| "left".into()))
                    .unwrap_or("1"),
            };
            let repeat = if action == "double_click" { "2" } else { "1" };
            run_command(
                tool,
                &[
                    "click".into(),
                    "--repeat".into(),
                    repeat.into(),
                    "--delay".into(),
                    "80".into(),
                    button.into(),
                ],
            )
        }
        "scroll" => {
            let direction = string_arg(args, "direction").unwrap_or_else(|| "down".into());
            let code = match direction.as_str() {
                "up" => "4",
                "down" => "5",
                "left" => "6",
                "right" => "7",
                other => {
                    return ToolResult::fail(format!("Error: unknown scroll direction '{other}'."))
                }
            };
            let amount = i64_arg(args, "amount").unwrap_or(3).clamp(1, 50);
            run_command(
                tool,
                &[
                    "click".into(),
                    "--repeat".into(),
                    amount.to_string(),
                    "--delay".into(),
                    "20".into(),
                    code.into(),
                ],
            )
        }
        "type" => {
            let text = match required_string(args, "text") {
                Ok(text) => text,
                Err(error) => return error,
            };
            run_command(tool, &["type".into(), "--clearmodifiers".into(), text])
        }
        "key" => {
            let keys = match required_string(args, "keys") {
                Ok(keys) => keys,
                Err(error) => return error,
            };
            run_command(tool, &["key".into(), "--clearmodifiers".into(), keys])
        }
        other => ToolResult::fail(format!("Error: unknown computer action '{other}'.")),
    }
}

fn run_ydotool(tool: &PathBuf, action: &str, args: &Value) -> ToolResult {
    match action {
        "move" => {
            let (Some(x), Some(y)) = (i64_arg(args, "x"), i64_arg(args, "y")) else {
                return ToolResult::fail("Error: move needs x and y.");
            };
            run_command(
                tool,
                &[
                    "mousemove".into(),
                    "--absolute".into(),
                    x.to_string(),
                    y.to_string(),
                ],
            )
        }
        "click" | "double_click" | "right_click" => {
            let code = match action {
                "right_click" => "0xC1",
                _ => "0xC0",
            };
            let times = if action == "double_click" { 2 } else { 1 };
            let mut last = ToolResult::ok("ok");
            for _ in 0..times {
                last = run_command(tool, &["click".into(), code.into()]);
                if !last.ok {
                    break;
                }
            }
            last
        }
        "scroll" => {
            let amount = i64_arg(args, "amount").unwrap_or(3).clamp(1, 50);
            let delta = if string_arg(args, "direction").as_deref() == Some("up") {
                amount
            } else {
                -amount
            };
            run_command(
                tool,
                &[
                    "mousemove".into(),
                    "--wheel".into(),
                    "0".into(),
                    delta.to_string(),
                ],
            )
        }
        "type" => {
            let text = match required_string(args, "text") {
                Ok(text) => text,
                Err(error) => return error,
            };
            run_command(tool, &["type".into(), "--".into(), text])
        }
        "key" => {
            let keys = match required_string(args, "keys") {
                Ok(keys) => keys,
                Err(error) => return error,
            };
            run_command(tool, &["key".into(), keys])
        }
        other => ToolResult::fail(format!("Error: unknown computer action '{other}'.")),
    }
}
