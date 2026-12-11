use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::time::Duration;

use super::base::*;
use crate::utils::{resolve_path, truncate};

fn user_agent() -> String {
    format!(
        "Mozilla/5.0 (X11; Linux x86_64) MiniAGI/{}",
        env!("CARGO_PKG_VERSION")
    )
}

fn header_pairs(args: &Value) -> Vec<(String, String)> {
    args.get("headers")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| {
                    let value = value.as_str()?.to_string();
                    Some((key.clone(), value))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn status_error(code: u16, response: ureq::Response) -> ToolResult {
    let body = response.into_string().unwrap_or_default();
    ToolResult::fail(format!("HTTP {code}\n{}", truncate(body.trim(), 4000)))
}

pub struct HttpTool;

impl Tool for HttpTool {
    fn name(&self) -> &str {
        "http"
    }

    fn description(&self) -> &str {
        "Make an HTTP request with a chosen method, headers, text or JSON body, and optional file save. Supports GET, HEAD, POST, PUT, PATCH, DELETE. Use web_fetch for simple page reading and download for large files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "method": {"type": "string", "enum": ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"], "description": "Default GET."},
                "url": {"type": "string", "description": "Request URL."},
                "headers": {"type": "object", "description": "Optional header map."},
                "body": {"type": "string", "description": "Optional text body."},
                "json": {"description": "Optional JSON body. Takes precedence over body."},
                "save_to": {"type": "string", "description": "Optional file path for the response bytes."},
                "timeout": {"type": "integer", "description": "Timeout in seconds. Default config http_timeout."},
                "max_bytes": {"type": "integer", "description": "Maximum response bytes. Default 2 MiB, max 50 MiB."}
            },
            "required": ["url"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        let method = string_arg(args, "method")
            .unwrap_or_else(|| "GET".to_string())
            .to_ascii_uppercase();
        !matches!(method.as_str(), "GET" | "HEAD") || string_arg(args, "save_to").is_some()
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let url = match required_string(args, "url") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let method = string_arg(args, "method")
            .unwrap_or_else(|| "GET".to_string())
            .to_ascii_uppercase();
        let timeout = u64_arg(args, "timeout")
            .unwrap_or(ctx.app.config.http_timeout)
            .clamp(1, 600);
        let max_bytes = u64_arg(args, "max_bytes")
            .unwrap_or(2 * 1024 * 1024)
            .clamp(1, 50 * 1024 * 1024) as usize;

        let mut request = ureq::request(&method, &url)
            .set("User-Agent", &user_agent())
            .set("Accept", "*/*")
            .timeout(Duration::from_secs(timeout));
        for (key, value) in header_pairs(args) {
            request = request.set(&key, &value);
        }

        let response = if method == "GET" || method == "HEAD" {
            request.call()
        } else if let Some(body) = args.get("json") {
            request.send_json(body.clone())
        } else if let Some(body) = string_arg(args, "body") {
            request.send_string(&body)
        } else {
            request.send_string("")
        };

        let response = match response {
            Ok(response) => response,
            Err(ureq::Error::Status(code, response)) => {
                return status_error(code, response);
            }
            Err(ureq::Error::Transport(error)) => {
                return ToolResult::fail(format!("Error: network error: {error}"));
            }
        };

        let status = response.status();
        let content_type = response
            .header("content-type")
            .unwrap_or("unknown")
            .to_string();
        let mut bytes = Vec::new();
        if method != "HEAD" {
            if let Err(error) = response
                .into_reader()
                .take(max_bytes as u64 + 1)
                .read_to_end(&mut bytes)
            {
                return ToolResult::fail(format!("Error: could not read response: {error}"));
            }
            if bytes.len() > max_bytes {
                return ToolResult::fail(format!(
                    "Error: response exceeds max_bytes ({max_bytes}); use download for large files."
                ));
            }
        }

        if let Some(save_to) = string_arg(args, "save_to") {
            let path = resolve_path(&ctx.app.cwd(), &save_to);
            if let Some(parent) = path.parent() {
                if let Err(error) = fs::create_dir_all(parent) {
                    return ToolResult::fail(format!("Error: cannot create directory: {error}"));
                }
            }
            if let Err(error) = fs::write(&path, &bytes) {
                return ToolResult::fail(format!("Error: cannot write file: {error}"));
            }
            return ToolResult::ok(format!(
                "HTTP {status} · {content_type} · saved {} bytes to {}",
                bytes.len(),
                path.display()
            ));
        }

        let body = String::from_utf8_lossy(&bytes);
        ToolResult::ok(format!(
            "HTTP {status} · {content_type} · {} bytes\n{}",
            bytes.len(),
            truncate(body.trim(), 30_000)
        ))
    }
}

fn filename_from_url(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let path = without_query
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(without_query);
    // A bare host (optionally with a trailing slash) has no file name.
    let Some((_, tail)) = path.split_once('/') else {
        return "download".to_string();
    };
    let last = tail.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let decoded = last.replace("%20", " ");
    if decoded.is_empty() || decoded == "." || decoded == ".." {
        "download".to_string()
    } else {
        decoded.replace('/', "_")
    }
}

pub struct DownloadTool;

impl Tool for DownloadTool {
    fn name(&self) -> &str {
        "download"
    }

    fn description(&self) -> &str {
        "Download a URL to a file, streaming to disk with a size cap. Refuses to overwrite unless overwrite=true. Returns the saved path and byte count."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "URL to download."},
                "path": {"type": "string", "description": "Destination file. Defaults to the URL's file name in the current directory."},
                "overwrite": {"type": "boolean", "description": "Overwrite an existing file. Default false."},
                "timeout": {"type": "integer", "description": "Timeout in seconds. Default config http_timeout."},
                "max_bytes": {"type": "integer", "description": "Maximum size. Default 200 MiB."}
            },
            "required": ["url"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let url = match required_string(args, "url") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let path = resolve_path(
            &ctx.app.cwd(),
            &string_arg(args, "path").unwrap_or_else(|| filename_from_url(&url)),
        );
        if path.exists() && !bool_arg(args, "overwrite").unwrap_or(false) {
            return ToolResult::fail(format!(
                "Error: {} already exists; pass overwrite=true.",
                path.display()
            ));
        }
        let timeout = u64_arg(args, "timeout")
            .unwrap_or(ctx.app.config.http_timeout)
            .clamp(1, 3600);
        let max_bytes = u64_arg(args, "max_bytes")
            .unwrap_or(200 * 1024 * 1024)
            .clamp(1, 4 * 1024 * 1024 * 1024);

        let response = match ureq::get(&url)
            .set("User-Agent", &user_agent())
            .timeout(Duration::from_secs(timeout))
            .call()
        {
            Ok(response) => response,
            Err(ureq::Error::Status(code, response)) => return status_error(code, response),
            Err(ureq::Error::Transport(error)) => {
                return ToolResult::fail(format!("Error: network error: {error}"));
            }
        };

        if let Some(parent) = path.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                return ToolResult::fail(format!("Error: cannot create directory: {error}"));
            }
        }
        let temp = path.with_extension(format!("part-{}", std::process::id()));
        let mut file = match fs::File::create(&temp) {
            Ok(file) => file,
            Err(error) => return ToolResult::fail(format!("Error: cannot create file: {error}")),
        };
        let mut reader = response.into_reader().take(max_bytes + 1);
        let written = match std::io::copy(&mut reader, &mut file) {
            Ok(written) => written,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return ToolResult::fail(format!("Error: download failed: {error}"));
            }
        };
        if written > max_bytes {
            let _ = fs::remove_file(&temp);
            return ToolResult::fail(format!("Error: download exceeds max_bytes ({max_bytes})"));
        }
        if let Err(error) = file.flush() {
            let _ = fs::remove_file(&temp);
            return ToolResult::fail(format!("Error: flush failed: {error}"));
        }
        drop(file);
        if let Err(error) = fs::rename(&temp, &path) {
            let _ = fs::remove_file(&temp);
            return ToolResult::fail(format!("Error: cannot move download into place: {error}"));
        }
        ToolResult::ok(format!("saved {written} bytes to {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_are_derived_safely() {
        assert_eq!(
            filename_from_url("https://x.test/a/b/file.txt?x=1"),
            "file.txt"
        );
        assert_eq!(filename_from_url("https://x.test/"), "download");
        assert_eq!(filename_from_url("https://x.test/a%20b"), "a b");
    }

    #[test]
    fn headers_are_read_as_strings_only() {
        let args = json!({"headers": {"X-Test": "ok", "Bad": 3}});
        let pairs = header_pairs(&args);
        assert_eq!(pairs, vec![("X-Test".to_string(), "ok".to_string())]);
    }

    #[test]
    fn mutating_is_method_aware() {
        let tool = HttpTool;
        assert!(!tool.mutating_for(&json!({"url": "https://x", "method": "GET"})));
        assert!(tool.mutating_for(&json!({"url": "https://x", "method": "POST"})));
        assert!(tool.mutating_for(&json!({"url": "https://x", "save_to": "x"})));
    }
}
