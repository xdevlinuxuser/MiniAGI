use base64::Engine;
use regex::{Regex, RegexBuilder};
use serde_json::{json, Value};
use std::fs;
use std::io::Read;

use super::base::*;
use super::exec;
use crate::utils::{random_u32, resolve_path, truncate};

fn read_input(args: &Value, ctx: &ToolContext, key: &str) -> Result<String, ToolResult> {
    if let Some(text) = string_arg(args, key) {
        return Ok(text);
    }
    if let Some(path) = string_arg(args, "path") {
        let path = resolve_path(&ctx.app.cwd(), &path);
        return exec::read_limited(&path, 4_000_000).map_err(ToolResult::fail);
    }
    Err(ToolResult::fail(format!(
        "Error: pass `{key}` text or `path`."
    )))
}

fn value_at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let path = path.trim();
    if path.is_empty() || path == "." || path == "$" {
        return Some(root);
    }
    if path.starts_with('/') {
        return root.pointer(path);
    }
    let mut current = root;
    for segment in path
        .trim_start_matches('$')
        .trim_start_matches('.')
        .split('.')
    {
        if segment.is_empty() {
            continue;
        }
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(array) => array.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub struct JsonTool;

impl Tool for JsonTool {
    fn name(&self) -> &str {
        "json"
    }

    fn description(&self) -> &str {
        "Parse, inspect, query, and format JSON without leaving the agent. Actions: get, keys, type, validate, pretty, compact. Accepts inline `data` or a `path`; `pointer` is a dot path like items.0.name or a JSON Pointer like /items/0/name."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["get", "keys", "type", "validate", "pretty", "compact"], "description": "Default get."},
                "data": {"type": "string", "description": "Inline JSON."},
                "path": {"type": "string", "description": "File containing JSON."},
                "pointer": {"type": "string", "description": "Dot path or JSON Pointer for get/keys/type."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "get".to_string());
        let text = match read_input(args, ctx, "data") {
            Ok(text) => text,
            Err(error) => return error,
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => return ToolResult::fail(format!("Error: invalid JSON: {error}")),
        };
        let pointer = string_arg(args, "pointer").unwrap_or_default();
        match action.as_str() {
            "validate" => ToolResult::ok(format!(
                "valid JSON: {} ({} bytes)",
                json_type(&value),
                text.len()
            )),
            "pretty" => ToolResult::ok(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| text.clone()),
            ),
            "compact" => {
                ToolResult::ok(serde_json::to_string(&value).unwrap_or_else(|_| text.clone()))
            }
            "keys" => {
                let Some(target) = value_at(&value, &pointer) else {
                    return ToolResult::fail(format!("Error: path not found: {pointer}"));
                };
                match target {
                    Value::Object(map) => {
                        let keys: Vec<&String> = map.keys().collect();
                        ToolResult::ok(format!(
                            "{} keys: {}",
                            keys.len(),
                            keys.iter()
                                .map(|key| key.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    }
                    Value::Array(array) => ToolResult::ok(format!(
                        "array with {} items (indices 0..{})",
                        array.len(),
                        array.len().saturating_sub(1)
                    )),
                    other => ToolResult::ok(format!("{} has no keys", json_type(other))),
                }
            }
            "type" => {
                let Some(target) = value_at(&value, &pointer) else {
                    return ToolResult::fail(format!("Error: path not found: {pointer}"));
                };
                ToolResult::ok(json_type(target).to_string())
            }
            "get" | "" => {
                let Some(target) = value_at(&value, &pointer) else {
                    return ToolResult::fail(format!("Error: path not found: {pointer}"));
                };
                ToolResult::ok(
                    serde_json::to_string_pretty(target).unwrap_or_else(|_| "null".to_string()),
                )
            }
            other => ToolResult::fail(format!("Error: unknown json action '{other}'.")),
        }
    }
}

fn transform_text(text: &str, mode: &str) -> Result<String, String> {
    match mode {
        "upper" | "uppercase" => Ok(text.to_uppercase()),
        "lower" | "lowercase" => Ok(text.to_lowercase()),
        "trim" => Ok(text.trim().to_string()),
        "title" => Ok(text
            .split_whitespace()
            .map(|word| {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ")),
        "snake" => Ok(text
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect::<String>()
            .split('_')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("_")),
        "kebab" => Ok(text
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-")),
        other => Err(format!("unknown transform '{other}'")),
    }
}

pub struct TextTool;

impl Tool for TextTool {
    fn name(&self) -> &str {
        "text"
    }

    fn description(&self) -> &str {
        "Inspect and transform text: stats, transform (upper/lower/trim/title/snake/kebab), replace, sort (dedupe/reverse), grep (literal or regex), head, tail. Accepts inline `text` or a `path`."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["stats", "transform", "replace", "sort", "grep", "head", "tail"], "description": "Default stats."},
                "text": {"type": "string", "description": "Inline text."},
                "path": {"type": "string", "description": "File to read."},
                "mode": {"type": "string", "description": "Transform mode."},
                "find": {"type": "string", "description": "Text to replace or pattern to grep."},
                "replace": {"type": "string", "description": "Replacement for action=replace."},
                "regex": {"type": "boolean", "description": "Treat grep pattern as a regex. Default false."},
                "ignore_case": {"type": "boolean", "description": "Case-insensitive grep. Default false."},
                "invert": {"type": "boolean", "description": "Invert grep matches. Default false."},
                "unique": {"type": "boolean", "description": "Deduplicate lines for action=sort."},
                "reverse": {"type": "boolean", "description": "Reverse the sorted lines."},
                "lines": {"type": "integer", "description": "Line count for head/tail. Default 10."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "stats".to_string());
        let text = match read_input(args, ctx, "text") {
            Ok(text) => text,
            Err(error) => return error,
        };
        match action.as_str() {
            "stats" => ToolResult::ok(format!(
                "bytes: {}\nchars: {}\nwords: {}\nlines: {}\nnon-empty lines: {}",
                text.len(),
                text.chars().count(),
                text.split_whitespace().count(),
                text.lines().count(),
                text.lines().filter(|line| !line.trim().is_empty()).count()
            )),
            "transform" => {
                let mode = string_arg(args, "mode").unwrap_or_else(|| "trim".to_string());
                match transform_text(&text, &mode) {
                    Ok(value) => ToolResult::ok(value),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "replace" => {
                let Some(find) = string_arg(args, "find").filter(|value| !value.is_empty()) else {
                    return ToolResult::fail("Error: action=replace needs a non-empty `find`.");
                };
                let replacement = string_arg(args, "replace").unwrap_or_default();
                ToolResult::ok(text.replace(&find, &replacement))
            }
            "sort" => {
                let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
                if bool_arg(args, "unique").unwrap_or(false) {
                    let mut seen = std::collections::HashSet::new();
                    lines.retain(|line| seen.insert(line.clone()));
                }
                lines.sort();
                if bool_arg(args, "reverse").unwrap_or(false) {
                    lines.reverse();
                }
                ToolResult::ok(lines.join("\n"))
            }
            "grep" => {
                let Some(pattern) = string_arg(args, "find").filter(|value| !value.is_empty())
                else {
                    return ToolResult::fail("Error: action=grep needs a non-empty `find`.");
                };
                let ignore_case = bool_arg(args, "ignore_case").unwrap_or(false);
                let invert = bool_arg(args, "invert").unwrap_or(false);
                let matcher = if bool_arg(args, "regex").unwrap_or(false) {
                    let pattern = if ignore_case {
                        format!("(?i){pattern}")
                    } else {
                        pattern.clone()
                    };
                    match Regex::new(&pattern) {
                        Ok(regex) => Some(regex),
                        Err(error) => {
                            return ToolResult::fail(format!("Error: invalid regex: {error}"))
                        }
                    }
                } else {
                    None
                };
                let needle = if ignore_case {
                    pattern.to_lowercase()
                } else {
                    pattern.clone()
                };
                let mut out = Vec::new();
                for (index, line) in text.lines().enumerate() {
                    let haystack = if ignore_case {
                        line.to_lowercase()
                    } else {
                        line.to_string()
                    };
                    let hit = matcher
                        .as_ref()
                        .map(|regex| regex.is_match(line))
                        .unwrap_or_else(|| haystack.contains(&needle));
                    if hit != invert {
                        out.push(format!("{}:{}", index + 1, line));
                    }
                }
                if out.is_empty() {
                    ToolResult::ok("(no matching lines)")
                } else {
                    ToolResult::ok(truncate(&out.join("\n"), 30_000))
                }
            }
            "head" | "tail" => {
                let count = u64_arg(args, "lines").unwrap_or(10).clamp(1, 1000) as usize;
                let lines: Vec<&str> = text.lines().collect();
                let selected: Vec<&str> = if action == "head" {
                    lines.into_iter().take(count).collect()
                } else {
                    let start = lines.len().saturating_sub(count);
                    lines[start..].to_vec()
                };
                ToolResult::ok(selected.join("\n"))
            }
            other => ToolResult::fail(format!("Error: unknown text action '{other}'.")),
        }
    }
}

pub struct RegexTool;

impl Tool for RegexTool {
    fn name(&self) -> &str {
        "regex"
    }

    fn description(&self) -> &str {
        "Test, capture, and replace with regular expressions. Actions: test, capture, replace. Supports case_insensitive, multiline, and dot_matches_new_line flags."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["test", "capture", "replace"], "description": "Default test."},
                "pattern": {"type": "string", "description": "Rust regex pattern."},
                "text": {"type": "string", "description": "Inline text."},
                "path": {"type": "string", "description": "File to read."},
                "replacement": {"type": "string", "description": "Replacement for action=replace; $1 style groups work."},
                "case_insensitive": {"type": "boolean"},
                "multiline": {"type": "boolean"},
                "dot_matches_new_line": {"type": "boolean"}
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let pattern = match required_string(args, "pattern") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let text = match read_input(args, ctx, "text") {
            Ok(text) => text,
            Err(error) => return error,
        };
        let mut builder = RegexBuilder::new(&pattern);
        builder
            .case_insensitive(bool_arg(args, "case_insensitive").unwrap_or(false))
            .multi_line(bool_arg(args, "multiline").unwrap_or(false))
            .dot_matches_new_line(bool_arg(args, "dot_matches_new_line").unwrap_or(false));
        let regex = match builder.build() {
            Ok(regex) => regex,
            Err(error) => return ToolResult::fail(format!("Error: invalid regex: {error}")),
        };
        let action = string_arg(args, "action").unwrap_or_else(|| "test".to_string());
        match action.as_str() {
            "replace" => {
                let replacement = string_arg(args, "replacement").unwrap_or_default();
                let count = regex.find_iter(&text).count();
                let replaced = regex.replace_all(&text, replacement.as_str());
                ToolResult::ok(format!(
                    "replaced {count} match(es):\n{}",
                    truncate(&replaced, 30_000)
                ))
            }
            "capture" => {
                let mut out = Vec::new();
                for (index, caps) in regex.captures_iter(&text).take(50).enumerate() {
                    let mut parts = vec![format!("match {}", index + 1)];
                    for group in caps.iter() {
                        parts.push(match group {
                            Some(value) => value.as_str().to_string(),
                            None => "(none)".to_string(),
                        });
                    }
                    out.push(parts.join(" | "));
                }
                if out.is_empty() {
                    ToolResult::ok("no matches")
                } else {
                    ToolResult::ok(out.join("\n"))
                }
            }
            "test" | "" => {
                let matches: Vec<&str> = regex
                    .find_iter(&text)
                    .take(50)
                    .map(|found| found.as_str())
                    .collect();
                if matches.is_empty() {
                    ToolResult::ok("no match")
                } else {
                    ToolResult::ok(format!(
                        "{} match(es):\n{}",
                        regex.find_iter(&text).count(),
                        matches
                            .iter()
                            .map(|value| format!("- {value}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ))
                }
            }
            other => ToolResult::fail(format!("Error: unknown regex action '{other}'.")),
        }
    }
}

pub struct DiffTool;

impl Tool for DiffTool {
    fn name(&self) -> &str {
        "diff"
    }

    fn description(&self) -> &str {
        "Compare two files or two inline texts with a unified diff. Use left/right for text or left_path/right_path for files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "left": {"type": "string", "description": "Left inline text."},
                "right": {"type": "string", "description": "Right inline text."},
                "left_path": {"type": "string", "description": "Left file."},
                "right_path": {"type": "string", "description": "Right file."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let left_path = string_arg(args, "left_path");
        let right_path = string_arg(args, "right_path");
        let stamp = format!("miniagi-diff-{}-{}", std::process::id(), random_u32());
        let mut temp_files = Vec::new();
        let left = if let Some(path) = left_path {
            resolve_path(&ctx.app.cwd(), &path)
        } else {
            let Some(text) = string_arg(args, "left") else {
                return ToolResult::fail("Error: pass left or left_path.");
            };
            let path = std::env::temp_dir().join(format!("{stamp}-left.txt"));
            if let Err(error) = fs::write(&path, text) {
                return ToolResult::fail(format!("Error: cannot write temp file: {error}"));
            }
            temp_files.push(path.clone());
            path
        };
        let right = if let Some(path) = right_path {
            resolve_path(&ctx.app.cwd(), &path)
        } else {
            let Some(text) = string_arg(args, "right") else {
                return ToolResult::fail("Error: pass right or right_path.");
            };
            let path = std::env::temp_dir().join(format!("{stamp}-right.txt"));
            if let Err(error) = fs::write(&path, text) {
                return ToolResult::fail(format!("Error: cannot write temp file: {error}"));
            }
            temp_files.push(path.clone());
            path
        };
        let command = format!(
            "diff -u --label left --label right {} {}",
            super::custom::shell_quote(&left.display().to_string()),
            super::custom::shell_quote(&right.display().to_string())
        );
        let env = ctx.app.secrets.env_for_tools();
        let result = exec::capture(&command, &ctx.app.cwd(), 30, &env, None);
        for path in temp_files {
            let _ = fs::remove_file(path);
        }
        let captured = match result {
            Ok(captured) => captured,
            Err(error) => return ToolResult::fail(format!("Error: {error}")),
        };
        if captured.code == Some(0) {
            ToolResult::ok("no differences")
        } else if captured.code == Some(1) {
            ToolResult::ok(captured.stdout)
        } else {
            ToolResult::fail(format!("diff failed:\n{}", captured.combined(4000)))
        }
    }
}

fn hash_command(algorithm: &str) -> Vec<(&'static str, &'static str)> {
    match algorithm {
        "sha256" => vec![
            ("sha256sum", ""),
            ("shasum", "-a 256"),
            ("openssl", "dgst -sha256"),
        ],
        "sha1" => vec![
            ("sha1sum", ""),
            ("shasum", "-a 1"),
            ("openssl", "dgst -sha1"),
        ],
        "md5" => vec![("md5sum", ""), ("md5", ""), ("openssl", "dgst -md5")],
        _ => Vec::new(),
    }
}

fn extract_hash(output: &str) -> String {
    let trimmed = output.trim();
    if let Some((_, tail)) = trimmed.rsplit_once("= ") {
        return tail.trim().to_string();
    }
    trimmed
        .split_whitespace()
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

pub struct HashTool;

impl Tool for HashTool {
    fn name(&self) -> &str {
        "hash"
    }

    fn description(&self) -> &str {
        "Hash text or a file with sha256, sha1, or md5 using the system's available tool."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "algorithm": {"type": "string", "enum": ["sha256", "sha1", "md5"], "description": "Default sha256."},
                "text": {"type": "string", "description": "Inline text to hash."},
                "path": {"type": "string", "description": "File to hash."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let algorithm = string_arg(args, "algorithm").unwrap_or_else(|| "sha256".to_string());
        if hash_command(&algorithm).is_empty() {
            return ToolResult::fail("Error: algorithm must be sha256, sha1, or md5.");
        }
        let env = ctx.app.secrets.env_for_tools();
        let cwd = ctx.app.cwd();
        let mut attempts = Vec::new();
        for (program, extra) in hash_command(&algorithm) {
            let (command, stdin) = if let Some(path) = string_arg(args, "path") {
                let path = resolve_path(&cwd, &path);
                if !path.exists() {
                    return ToolResult::fail(format!(
                        "Error: file does not exist: {}",
                        path.display()
                    ));
                }
                (
                    format!(
                        "{} {} {}",
                        program,
                        extra,
                        super::custom::shell_quote(&path.display().to_string())
                    ),
                    None,
                )
            } else if let Some(text) = string_arg(args, "text") {
                (format!("{program} {extra}"), Some(text.into_bytes()))
            } else {
                return ToolResult::fail("Error: pass text or path.");
            };
            match exec::capture(&command, &cwd, 30, &env, stdin.as_deref()) {
                Ok(captured) if captured.ok => {
                    return ToolResult::ok(format!(
                        "{}  {}",
                        algorithm,
                        extract_hash(&captured.stdout)
                    ))
                }
                Ok(captured) => attempts.push(format!("{program}: {}", captured.combined(300))),
                Err(error) => attempts.push(format!("{program}: {error}")),
            }
        }
        ToolResult::fail(format!(
            "Error: no working {} hash command.\n{}",
            algorithm,
            attempts.join("\n")
        ))
    }
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn url_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3])
                    .map_err(|_| "invalid percent escape".to_string())?;
                let byte = u8::from_str_radix(hex, 16)
                    .map_err(|_| "invalid percent escape".to_string())?;
                out.push(byte);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn hex_decode(text: &str) -> Result<String, String> {
    let cleaned: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if cleaned.len() & 1 == 1 {
        return Err("hex input must have an even number of digits".to_string());
    }
    let mut bytes = Vec::new();
    let chars: Vec<char> = cleaned.chars().collect();
    for pair in chars.chunks(2) {
        let text: String = pair.iter().collect();
        let byte = u8::from_str_radix(&text, 16).map_err(|_| format!("invalid hex: {text}"))?;
        bytes.push(byte);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn hex_encode(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

pub struct EncodeTool;

impl Tool for EncodeTool {
    fn name(&self) -> &str {
        "encode"
    }

    fn description(&self) -> &str {
        "Encode or decode text as base64, hex, or URL percent-encoding. Accepts inline `text` or a `path`."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["base64", "base64-decode", "hex", "hex-decode", "url", "url-decode"], "description": "Default base64."},
                "text": {"type": "string", "description": "Inline input."},
                "path": {"type": "string", "description": "File input for encoding."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "base64".to_string());
        let text = match read_input(args, ctx, "text") {
            Ok(text) => text,
            Err(error) => return error,
        };
        match action.as_str() {
            "base64" => {
                ToolResult::ok(base64::engine::general_purpose::STANDARD.encode(text.as_bytes()))
            }
            "base64-decode" => {
                match base64::engine::general_purpose::STANDARD.decode(text.trim()) {
                    Ok(bytes) => ToolResult::ok(String::from_utf8_lossy(&bytes).into_owned()),
                    Err(error) => ToolResult::fail(format!("Error: invalid base64: {error}")),
                }
            }
            "hex" => ToolResult::ok(hex_encode(&text)),
            "hex-decode" => match hex_decode(&text) {
                Ok(decoded) => ToolResult::ok(decoded),
                Err(error) => ToolResult::fail(format!("Error: {error}")),
            },
            "url" => ToolResult::ok(url_encode(&text)),
            "url-decode" => match url_decode(&text) {
                Ok(decoded) => ToolResult::ok(decoded),
                Err(error) => ToolResult::fail(format!("Error: {error}")),
            },
            other => ToolResult::fail(format!("Error: unknown encode action '{other}'.")),
        }
    }
}

// ------------------------------------------------------------------- math

struct MathParser {
    chars: Vec<char>,
    pos: usize,
}

impl MathParser {
    fn new(input: &str) -> Self {
        Self {
            chars: input.chars().filter(|ch| !ch.is_whitespace()).collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse(&mut self) -> Result<f64, String> {
        let value = self.expression()?;
        if self.pos != self.chars.len() {
            return Err(format!("unexpected input at position {}", self.pos));
        }
        Ok(value)
    }

    fn expression(&mut self) -> Result<f64, String> {
        let mut value = self.term()?;
        loop {
            if self.eat('+') {
                value += self.term()?;
            } else if self.eat('-') {
                value -= self.term()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn term(&mut self) -> Result<f64, String> {
        let mut value = self.power()?;
        loop {
            if self.eat('*') {
                value *= self.power()?;
            } else if self.eat('/') {
                let divisor = self.power()?;
                if divisor == 0.0 {
                    return Err("division by zero".to_string());
                }
                value /= divisor;
            } else if self.eat('%') {
                let divisor = self.power()?;
                if divisor == 0.0 {
                    return Err("modulo by zero".to_string());
                }
                value %= divisor;
            } else {
                return Ok(value);
            }
        }
    }

    fn power(&mut self) -> Result<f64, String> {
        let base = self.unary()?;
        if self.eat('^') {
            let exponent = self.power()?;
            Ok(base.powf(exponent))
        } else {
            Ok(base)
        }
    }

    fn unary(&mut self) -> Result<f64, String> {
        if self.eat('-') {
            return Ok(-self.unary()?);
        }
        if self.eat('+') {
            return self.unary();
        }
        self.atom()
    }

    fn atom(&mut self) -> Result<f64, String> {
        if self.eat('(') {
            let value = self.expression()?;
            if !self.eat(')') {
                return Err("missing ')'".to_string());
            }
            return Ok(value);
        }
        if let Some(ch) = self.peek() {
            if ch.is_ascii_alphabetic() {
                return self.ident();
            }
        }
        self.number()
    }

    fn number(&mut self) -> Result<f64, String> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() || ch == '.' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if start == self.pos {
            return Err(format!("expected a number at position {}", self.pos));
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse::<f64>()
            .map_err(|_| format!("invalid number '{text}'"))
    }

    fn ident(&mut self) -> Result<f64, String> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let name: String = self.chars[start..self.pos]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if name == "pi" {
            return Ok(std::f64::consts::PI);
        }
        if name == "e" {
            return Ok(std::f64::consts::E);
        }
        if !self.eat('(') {
            return Err(format!("unknown constant '{name}'"));
        }
        let mut args = Vec::new();
        if !self.eat(')') {
            loop {
                args.push(self.expression()?);
                if self.eat(')') {
                    break;
                }
                if !self.eat(',') {
                    return Err("expected ',' or ')'".to_string());
                }
            }
        }
        let one = |f: fn(f64) -> f64| -> Result<f64, String> {
            if args.len() != 1 {
                return Err(format!("{name} expects 1 argument"));
            }
            Ok(f(args[0]))
        };
        match name.as_str() {
            "sqrt" => one(f64::sqrt),
            "abs" => one(f64::abs),
            "sin" => one(f64::sin),
            "cos" => one(f64::cos),
            "tan" => one(f64::tan),
            "asin" => one(f64::asin),
            "acos" => one(f64::acos),
            "atan" => one(f64::atan),
            "ln" => one(f64::ln),
            "log" => one(f64::log10),
            "log2" => one(f64::log2),
            "exp" => one(f64::exp),
            "floor" => one(f64::floor),
            "ceil" => one(f64::ceil),
            "round" => one(f64::round),
            "min" => {
                if args.len() != 2 {
                    return Err("min expects 2 arguments".to_string());
                }
                Ok(args[0].min(args[1]))
            }
            "max" => {
                if args.len() != 2 {
                    return Err("max expects 2 arguments".to_string());
                }
                Ok(args[0].max(args[1]))
            }
            "pow" => {
                if args.len() != 2 {
                    return Err("pow expects 2 arguments".to_string());
                }
                Ok(args[0].powf(args[1]))
            }
            other => Err(format!("unknown function '{other}'")),
        }
    }
}

fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value.fract().abs() < 1e-10 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.10}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub struct MathTool;

impl Tool for MathTool {
    fn name(&self) -> &str {
        "math"
    }

    fn description(&self) -> &str {
        "Evaluate an arithmetic expression safely (no shell): + - * / % ^, parentheses, pi/e, and sqrt, abs, sin, cos, tan, asin, acos, atan, ln, log, log2, exp, floor, ceil, round, min, max, pow."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "expression": {"type": "string", "description": "Expression, e.g. (2+3)*sqrt(16)."}
            },
            "required": ["expression"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, _ctx: &ToolContext) -> ToolResult {
        let expression = match required_string(args, "expression") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let mut parser = MathParser::new(&expression);
        match parser.parse() {
            Ok(value) => ToolResult::ok(format!("{} = {}", expression, format_number(value))),
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

// ----------------------------------------------------------------- random

fn random_bytes(count: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; count];
    if let Ok(mut file) = fs::File::open("/dev/urandom") {
        if file.read_exact(&mut bytes).is_ok() {
            return bytes;
        }
    }
    let mut state = random_u32();
    for chunk in bytes.chunks_mut(4) {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let value = state.to_le_bytes();
        for (index, byte) in chunk.iter_mut().enumerate() {
            *byte = value[index];
        }
    }
    bytes
}

fn random_u64() -> u64 {
    let bytes = random_bytes(8);
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

pub struct RandomTool;

impl Tool for RandomTool {
    fn name(&self) -> &str {
        "random"
    }

    fn description(&self) -> &str {
        "Generate random values: secure tokens, UUIDs, numbers in a range, a random choice, or a shuffled list. Uses /dev/urandom when available."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["token", "uuid", "int", "float", "choice"], "description": "Default token."},
                "length": {"type": "integer", "description": "Token length, default 24 (max 256)."},
                "min": {"type": "integer", "description": "Minimum for action=int. Default 0."},
                "max": {"type": "integer", "description": "Maximum for action=int. Default 100."},
                "items": {"type": "array", "items": {}, "description": "Choices for action=choice."},
                "count": {"type": "integer", "description": "Number of results for action=choice. Default 1."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, _ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "token".to_string());
        match action.as_str() {
            "token" | "" => {
                let length = u64_arg(args, "length").unwrap_or(24).clamp(1, 256) as usize;
                let charset = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
                let bytes = random_bytes(length);
                let token: String = bytes
                    .iter()
                    .map(|byte| charset[*byte as usize % charset.len()] as char)
                    .collect();
                ToolResult::ok(token)
            }
            "uuid" => ToolResult::ok(uuid::Uuid::new_v4().to_string()),
            "int" => {
                let min = i64_arg(args, "min").unwrap_or(0);
                let max = i64_arg(args, "max").unwrap_or(100);
                let (low, high) = if min <= max { (min, max) } else { (max, min) };
                let span = (high as i128 - low as i128 + 1).max(1) as u128;
                let value = (random_u64() as u128 % span) as i128 + low as i128;
                ToolResult::ok(value.to_string())
            }
            "float" => {
                let value = random_u64() as f64 / u64::MAX as f64;
                ToolResult::ok(format!("{value:.10}"))
            }
            "choice" => {
                let items = array_arg(args, "items");
                if items.is_empty() {
                    return ToolResult::fail("Error: action=choice needs a non-empty items array.");
                }
                let count = u64_arg(args, "count").unwrap_or(1).clamp(1, 100) as usize;
                let picks: Vec<String> = (0..count)
                    .map(|_| {
                        let index = (random_u64() as usize) % items.len();
                        items[index]
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| items[index].to_string())
                    })
                    .collect();
                ToolResult::ok(picks.join("\n"))
            }
            other => ToolResult::fail(format!("Error: unknown random action '{other}'.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_paths_work() {
        let value: Value = serde_json::from_str(r#"{"a":{"b":[10,20]},"x":true}"#).unwrap();
        assert_eq!(value_at(&value, "a.b.1"), Some(&json!(20)));
        assert_eq!(value_at(&value, "/a/b/0"), Some(&json!(10)));
        assert_eq!(value_at(&value, "missing"), None);
    }

    #[test]
    fn math_evaluates_real_expressions() {
        for (input, expected) in [
            ("1+2*3", 7.0),
            ("(1+2)*3", 9.0),
            ("2^3^2", 512.0),
            ("sqrt(16)+abs(-2)", 6.0),
            ("max(3, 8) / 2", 4.0),
        ] {
            let mut parser = MathParser::new(input);
            let value = parser.parse().unwrap();
            assert!((value - expected).abs() < 1e-9, "{input} -> {value}");
        }
        assert!(MathParser::new("1/0").parse().is_err());
        assert!(MathParser::new("__import__('os')").parse().is_err());
    }

    #[test]
    fn encoding_round_trips() {
        assert_eq!(
            url_decode(&url_encode("a b/c?d=e&f")).unwrap(),
            "a b/c?d=e&f"
        );
        assert_eq!(hex_decode(&hex_encode("hi ✓")).unwrap(), "hi ✓");
        let encoded = base64::engine::general_purpose::STANDARD.encode("hello");
        assert_eq!(encoded, "aGVsbG8=");
    }

    #[test]
    fn text_transforms_are_sane() {
        assert_eq!(
            transform_text("hello World", "snake").unwrap(),
            "hello_world"
        );
        assert_eq!(
            transform_text("hello World", "title").unwrap(),
            "Hello World"
        );
    }

    #[test]
    fn hash_extraction_handles_both_formats() {
        assert_eq!(extract_hash("abc123  file\n"), "abc123");
        assert_eq!(extract_hash("SHA256(file)= abc123"), "abc123");
    }

    #[test]
    fn random_bytes_have_requested_length() {
        let bytes = random_bytes(32);
        assert_eq!(bytes.len(), 32);
        assert!(!uuid::Uuid::new_v4().to_string().is_empty());
    }

    #[test]
    fn random_values_are_not_all_equal() {
        let values: std::collections::HashSet<u64> = (0..20).map(|_| random_u64()).collect();
        assert!(values.len() > 1);
    }
}
