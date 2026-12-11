use glob::Pattern;
use regex::RegexBuilder;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

use super::base::*;
use crate::utils::{is_probably_binary, read_text, relpath, resolve_path, truncate};

pub struct GlobTool;

impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn description(&self) -> &str {
        "Find files by glob pattern (for example '**/*.rs'). Results are sorted by modification time, newest first."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Glob pattern, e.g. '**/*.rs' or 'src/**/*.ts'."},
                "path": {"type": "string", "description": "Base directory. Default current directory."},
                "limit": {"type": "integer", "description": "Maximum results. Default 200."}
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let pattern = match required_string(args, "pattern") {
            Ok(pattern) => pattern,
            Err(error) => return error,
        };
        let base = match string_arg(args, "path") {
            Some(path) => resolve_path(&ctx.app.cwd(), &path),
            None => ctx.app.cwd(),
        };
        if !base.is_dir() {
            return ToolResult::fail(format!(
                "Error: base is not a directory: {}",
                base.display()
            ));
        }
        let limit = u64_arg(args, "limit").unwrap_or(200).max(1) as usize;
        let full = if Path::new(&pattern).is_absolute() {
            pattern.clone()
        } else {
            format!("{}/{}", base.display(), pattern)
        };
        let entries = match glob::glob(&full) {
            Ok(entries) => entries,
            Err(error) => return ToolResult::fail(format!("Error: invalid glob pattern: {error}")),
        };
        let mut matches: Vec<(PathBuf, u64)> = Vec::new();
        for entry in entries.flatten() {
            let modified = fs::metadata(&entry)
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            matches.push((entry, modified));
        }
        matches.sort_by_key(|a| std::cmp::Reverse(a.1));
        if matches.is_empty() {
            return ToolResult::ok(format!(
                "No files matched '{}' under {}",
                pattern,
                base.display()
            ));
        }
        let cwd = ctx.app.cwd();
        let lines: Vec<String> = matches
            .into_iter()
            .take(limit)
            .map(|(path, _)| {
                let rel = relpath(&path, &cwd);
                if path.is_dir() {
                    format!("{rel}/")
                } else {
                    rel
                }
            })
            .collect();
        ToolResult::ok(lines.join("\n"))
    }
}

pub struct GrepTool;

fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "node_modules"
            | "__pycache__"
            | ".venv"
            | "venv"
            | "dist"
            | "build"
            | "target"
            | ".idea"
            | ".next"
            | ".cache"
    )
}

impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search file contents with a regular expression or literal string. Skips binary files, huge files, and common build directories."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Regex (or literal string when literal=true)."},
                "path": {"type": "string", "description": "File or directory to search. Default current directory."},
                "include": {"type": "string", "description": "Only search files matching this glob, e.g. '*.rs'."},
                "literal": {"type": "boolean", "description": "Treat pattern as literal text. Default false."},
                "ignore_case": {"type": "boolean", "description": "Case-insensitive search. Default false."},
                "limit": {"type": "integer", "description": "Maximum matching lines. Default 100."}
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let raw_pattern = match required_string(args, "pattern") {
            Ok(pattern) => pattern,
            Err(error) => return error,
        };
        let literal = bool_arg(args, "literal").unwrap_or(false);
        let ignore_case = bool_arg(args, "ignore_case").unwrap_or(false);
        let pattern = if literal {
            regex::escape(&raw_pattern)
        } else {
            raw_pattern.clone()
        };
        let regex = match RegexBuilder::new(&pattern)
            .case_insensitive(ignore_case)
            .build()
        {
            Ok(regex) => regex,
            Err(error) => return ToolResult::fail(format!("Error: invalid regex: {error}")),
        };
        let include = string_arg(args, "include").and_then(|pattern| Pattern::new(&pattern).ok());
        let limit = u64_arg(args, "limit").unwrap_or(100).max(1) as usize;
        let base = match string_arg(args, "path") {
            Some(path) => resolve_path(&ctx.app.cwd(), &path),
            None => ctx.app.cwd(),
        };
        if !base.exists() {
            return ToolResult::fail(format!("Error: path does not exist: {}", base.display()));
        }
        let cwd = ctx.app.cwd();
        let mut results: Vec<String> = Vec::new();
        let mut scanned = 0usize;

        let search_file = |path: &Path, results: &mut Vec<String>| -> bool {
            if results.len() >= limit {
                return false;
            }
            let metadata = match fs::metadata(path) {
                Ok(metadata) => metadata,
                Err(_) => return true,
            };
            if metadata.len() > 2_000_000 || is_probably_binary(path) {
                return true;
            }
            let text = match read_text(path, Some(2_000_000)) {
                Ok(text) => text,
                Err(_) => return true,
            };
            let relative = relpath(path, &cwd);
            for (line_no, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    results.push(format!(
                        "{}:{}: {}",
                        relative,
                        line_no + 1,
                        truncate(line.trim_end(), 400)
                    ));
                    if results.len() >= limit {
                        return false;
                    }
                }
            }
            true
        };

        if base.is_file() {
            search_file(&base, &mut results);
        } else {
            for entry in WalkDir::new(&base)
                .follow_links(false)
                .into_iter()
                .filter_entry(|entry| {
                    if entry.file_type().is_dir() {
                        let name = entry.file_name().to_string_lossy();
                        !skip_dir(&name)
                    } else {
                        true
                    }
                })
                .flatten()
            {
                if !entry.file_type().is_file() {
                    continue;
                }
                let path = entry.path();
                if let Some(include) = &include {
                    let relative = relpath(path, &base);
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy())
                        .unwrap_or_default();
                    if !include.matches(&relative) && !include.matches(&name) {
                        continue;
                    }
                }
                scanned += 1;
                if !search_file(path, &mut results) {
                    break;
                }
            }
        }

        if results.is_empty() {
            return ToolResult::ok(format!(
                "No matches for '{}' ({} files scanned).",
                raw_pattern, scanned
            ));
        }
        ToolResult::ok(results.join("\n"))
    }
}
