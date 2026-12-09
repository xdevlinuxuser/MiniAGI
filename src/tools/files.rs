use serde_json::{json, Value};
use std::fs;
use std::path::Path;

use super::base::*;
use super::media::{is_image_path, load_image};
use crate::utils::{
    human_size, is_probably_binary, read_text, relpath, resolve_path,
};

fn resolve(ctx: &ToolContext, path: &str) -> std::path::PathBuf {
    resolve_path(&ctx.app.cwd(), path)
}

fn list_dir(path: &Path, base: &Path, hidden: bool, limit: usize) -> String {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => return format!("Error: cannot read directory: {error}"),
    };
    let mut items: Vec<String> = Vec::new();
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort_by(|a, b| {
        let a_dir = a.is_dir();
        let b_dir = b.is_dir();
        b_dir
            .cmp(&a_dir)
            .then_with(|| a.file_name().cmp(&b.file_name()))
    });
    let mut shown = 0usize;
    for item in paths {
        let name = item
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if !hidden && name.starts_with('.') {
            continue;
        }
        if shown >= limit {
            items.push(format!("… [more than {limit} entries]"));
            break;
        }
        let metadata = fs::symlink_metadata(&item).ok();
        let is_dir = metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let is_link = metadata
            .as_ref()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        let size = metadata
            .as_ref()
            .filter(|m| m.is_file())
            .map(|m| format!("  {}", human_size(m.len())))
            .unwrap_or_default();
        let suffix = if is_dir { "/" } else { "" };
        let link = if is_link { " -> link" } else { "" };
        let _ = base;
        items.push(format!("{name}{suffix}{link}{size}"));
        shown += 1;
    }
    if items.is_empty() {
        "_empty directory_".to_string()
    } else {
        items.join("\n")
    }
}

pub struct ReadTool;

impl Tool for ReadTool {
    fn name(&self) -> &'static str {
        "read"
    }

    fn description(&self) -> &'static str {
        "Read a text file with line numbers, list a directory, or attach an image (PNG, JPEG, WEBP, GIF, BMP) so you can see it. Supports offset and limit for text. Refuses other binary files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File or directory path."},
                "offset": {"type": "integer", "description": "First line to read (1-based). Default 1."},
                "limit": {"type": "integer", "description": "Maximum lines to read. Default 2000."}
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let raw_path = match required_string(args, "path") {
            Ok(path) => path,
            Err(error) => return error,
        };
        let path = resolve(ctx, &raw_path);
        if !path.exists() {
            return ToolResult::fail(format!("Error: path does not exist: {}", path.display()));
        }
        if path.is_dir() {
            let hidden = bool_arg(args, "hidden").unwrap_or(false);
            let limit = u64_arg(args, "limit").unwrap_or(500) as usize;
            let listing = list_dir(&path, &ctx.app.cwd(), hidden, limit);
            return ToolResult::ok(format!("Directory: {}\n{}", path.display(), listing));
        }
        // Images are sent to the model as vision input instead of being
        // rejected as binary data.
        if is_image_path(&path) {
            return match load_image(&path) {
                Ok(image) => ToolResult::ok_with_images(
                    format!(
                        "Image: {} ({}). Attached for viewing.",
                        path.display(),
                        image.mime
                    ),
                    vec![image],
                ),
                Err(error) => ToolResult::fail(format!("Error: {error}")),
            };
        }
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => return ToolResult::fail(format!("Error: {error}")),
        };
        if metadata.len() > 5_000_000 {
            return ToolResult::fail(format!(
                "Error: file is too large ({}). Use bash with head/tail.",
                human_size(metadata.len())
            ));
        }
        if is_probably_binary(&path) {
            return ToolResult::fail("Error: refusing to read a binary file.");
        }
        let text = match read_text(&path, Some(5_000_000)) {
            Ok(text) => text,
            Err(error) => return ToolResult::fail(format!("Error: cannot read file: {error}")),
        };
        if text.is_empty() {
            return ToolResult::ok(format!("File: {}\n(empty file)", path.display()));
        }
        let offset = u64_arg(args, "offset").unwrap_or(1).max(1) as usize;
        let limit = u64_arg(args, "limit").unwrap_or(2000).max(1) as usize;
        let lines: Vec<&str> = text.lines().collect();
        if offset > lines.len() {
            return ToolResult::ok(format!(
                "File: {}\n(offset {offset} is past the end; file has {} lines)",
                path.display(),
                lines.len()
            ));
        }
        let selected = lines
            .iter()
            .skip(offset - 1)
            .take(limit)
            .enumerate()
            .map(|(index, line)| format!("{:>6}\t{}", offset + index, line))
            .collect::<Vec<_>>();
        let mut output = format!(
            "File: {} ({} lines, {})\n{}",
            path.display(),
            lines.len(),
            human_size(metadata.len()),
            selected.join("\n")
        );
        let end = offset.saturating_sub(1) + selected.len();
        if end < lines.len() {
            output.push_str(&format!(
                "\n… [{} more lines; use offset={}]",
                lines.len() - end,
                end + 1
            ));
        }
        ToolResult::ok(output)
    }
}

pub struct WriteTool;

impl Tool for WriteTool {
    fn name(&self) -> &'static str {
        "write"
    }

    fn description(&self) -> &'static str {
        "Write a file, creating parent directories. Overwrites existing files. Use edit for small changes."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path to write."},
                "content": {"type": "string", "description": "Full file content."}
            },
            "required": ["path", "content"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let raw_path = match required_string(args, "path") {
            Ok(path) => path,
            Err(error) => return error,
        };
        let content = string_arg(args, "content").unwrap_or_default();
        let path = resolve(ctx, &raw_path);
        if path.is_dir() {
            return ToolResult::fail(format!("Error: path is a directory: {}", path.display()));
        }
        match crate::utils::atomic_write(&path, &content) {
            Ok(()) => ToolResult::ok(format!(
                "Wrote {} bytes to {}",
                content.len(),
                path.display()
            )),
            Err(error) => ToolResult::fail(format!("Error: cannot write file: {error}")),
        }
    }
}

pub struct EditTool;

impl Tool for EditTool {
    fn name(&self) -> &'static str {
        "edit"
    }

    fn description(&self) -> &'static str {
        "Replace exact text in a file. Fails if the old text is missing or ambiguous unless replace_all is true."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path to edit."},
                "old": {"type": "string", "description": "Exact text to find."},
                "new": {"type": "string", "description": "Replacement text."},
                "replace_all": {"type": "boolean", "description": "Replace every occurrence. Default false."}
            },
            "required": ["path", "old", "new"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let raw_path = match required_string(args, "path") {
            Ok(path) => path,
            Err(error) => return error,
        };
        let old = match required_string(args, "old") {
            Ok(old) => old,
            Err(error) => return error,
        };
        let new = string_arg(args, "new").unwrap_or_default();
        let replace_all = bool_arg(args, "replace_all").unwrap_or(false);
        let path = resolve(ctx, &raw_path);
        if !path.is_file() {
            return ToolResult::fail(format!("Error: not a file: {}", path.display()));
        }
        let text = match read_text(&path, Some(10_000_000)) {
            Ok(text) => text,
            Err(error) => return ToolResult::fail(format!("Error: cannot read file: {error}")),
        };
        let count = text.matches(&old).count();
        if count == 0 {
            return ToolResult::fail("Error: old text not found in file.");
        }
        if count > 1 && !replace_all {
            return ToolResult::fail(format!(
                "Error: old text occurs {count} times. Provide more context or set replace_all=true."
            ));
        }
        let updated = if replace_all {
            text.replace(&old, &new)
        } else {
            text.replacen(&old, &new, 1)
        };
        match crate::utils::atomic_write(&path, &updated) {
            Ok(()) => ToolResult::ok(format!(
                "Edited {} ({} replacement{}).",
                path.display(),
                if replace_all { count } else { 1 },
                if (replace_all && count != 1) || (!replace_all && count != 1) {
                    "s"
                } else {
                    ""
                }
            )),
            Err(error) => ToolResult::fail(format!("Error: cannot write file: {error}")),
        }
    }
}

pub struct ListTool;

impl Tool for ListTool {
    fn name(&self) -> &'static str {
        "list"
    }

    fn description(&self) -> &'static str {
        "List a directory with file sizes, or show basic information about a file."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Directory or file. Default '.'."},
                "hidden": {"type": "boolean", "description": "Include dotfiles. Default false."},
                "limit": {"type": "integer", "description": "Maximum entries. Default 500."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let raw = string_arg(args, "path").unwrap_or_else(|| ".".to_string());
        let path = resolve(ctx, &raw);
        if !path.exists() {
            return ToolResult::fail(format!("Error: path does not exist: {}", path.display()));
        }
        let hidden = bool_arg(args, "hidden").unwrap_or(false);
        let limit = u64_arg(args, "limit").unwrap_or(500) as usize;
        if path.is_file() {
            let metadata = fs::metadata(&path).ok();
            let size = metadata
                .map(|meta| human_size(meta.len()))
                .unwrap_or_else(|| "?".to_string());
            return ToolResult::ok(format!("{}  {}", path.display(), size));
        }
        let listing = list_dir(&path, &ctx.app.cwd(), hidden, limit);
        ToolResult::ok(format!("Directory: {}\n{}", path.display(), listing))
    }
}

impl ListTool {
    #[allow(dead_code)]
    fn relative(path: &Path, base: &Path) -> String {
        relpath(path, base)
    }
}
