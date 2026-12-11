use regex::Regex;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use super::base::*;
use crate::utils::truncate;

fn http_get(
    url: &str,
    headers: &[(&str, String)],
    timeout: u64,
) -> Result<(u16, String, String), String> {
    let mut request = ureq::get(url)
        .set("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) MiniAGI/0.1")
        .set("Accept", "*/*")
        .timeout(Duration::from_secs(timeout));
    for (key, value) in headers {
        request = request.set(key, value);
    }
    match request.call() {
        Ok(response) => {
            let status = response.status();
            let content_type = response
                .header("content-type")
                .unwrap_or("unknown")
                .to_string();
            let mut body = String::new();
            response
                .into_reader()
                .take(2_000_000)
                .read_to_string(&mut body)
                .map_err(|error| format!("read error: {error}"))?;
            Ok((status, content_type, body))
        }
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            Err(format!("HTTP {}: {}", code, truncate(&body, 500)))
        }
        Err(ureq::Error::Transport(error)) => Err(format!("network error: {error}")),
    }
}

fn http_post_json(
    url: &str,
    payload: &Value,
    headers: &[(&str, String)],
    timeout: u64,
) -> Result<Value, String> {
    let mut request = ureq::post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", "MiniAGI/0.1")
        .timeout(Duration::from_secs(timeout));
    for (key, value) in headers {
        request = request.set(key, value);
    }
    match request.send_json(payload.clone()) {
        Ok(response) => response
            .into_json::<Value>()
            .map_err(|error| format!("invalid JSON: {error}")),
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            Err(format!("HTTP {}: {}", code, truncate(&body, 500)))
        }
        Err(ureq::Error::Transport(error)) => Err(format!("network error: {error}")),
    }
}

fn decode_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&hellip;", "…")
}

fn strip_tags(text: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"(?s)<[^>]+>").expect("valid regex"));
    decode_entities(&tag.replace_all(text, ""))
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out.trim().to_string()
}

pub fn html_to_text(html: &str) -> String {
    let mut text = html.to_string();
    for pattern in [
        r"(?is)<script.*?</script>",
        r"(?is)<style.*?</style>",
        r"(?is)<noscript.*?</noscript>",
        r"(?is)<svg.*?</svg>",
        r"(?is)<head.*?</head>",
        r"(?s)<!--.*?-->",
    ] {
        if let Ok(regex) = Regex::new(pattern) {
            text = regex.replace_all(&text, " ").into_owned();
        }
    }
    if let Ok(link) = Regex::new(r#"(?is)<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#) {
        text = link
            .replace_all(&text, |captures: &regex::Captures| {
                let label = strip_tags(&captures[2]);
                if label.trim().is_empty() {
                    captures[1].to_string()
                } else {
                    format!("{} ({})", label.trim(), captures[1].trim())
                }
            })
            .into_owned();
    }
    if let Ok(breaks) = Regex::new(r"(?i)<br\s*/?>") {
        text = breaks.replace_all(&text, "\n").into_owned();
    }
    if let Ok(blocks) =
        Regex::new(r"(?i)</(p|div|li|tr|h[1-6]|section|article|header|footer|blockquote)>")
    {
        text = blocks.replace_all(&text, "\n").into_owned();
    }
    if let Ok(items) = Regex::new(r"(?i)<li[^>]*>") {
        text = items.replace_all(&text, "\n- ").into_owned();
    }
    let text = strip_tags(&text);
    collapse_blank_lines(&text)
}

pub struct WebFetchTool;

impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "webfetch"
    }

    fn description(&self) -> &str {
        "Fetch a URL over HTTP(S). HTML is converted to readable text/markdown by default. Use for docs, pages, and raw APIs."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "HTTP or HTTPS URL."},
                "format": {"type": "string", "enum": ["markdown", "text", "html"], "description": "Output format. Default markdown."}
            },
            "required": ["url"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let url = match required_string(args, "url") {
            Ok(url) => url,
            Err(error) => return error,
        };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return ToolResult::fail("Error: only http:// and https:// URLs are supported.");
        }
        let format = string_arg(args, "format").unwrap_or_else(|| "markdown".to_string());
        match http_get(&url, &[], ctx.app.config.http_timeout) {
            Ok((status, content_type, body)) => {
                let is_html = content_type.to_ascii_lowercase().contains("html")
                    || body
                        .trim_start()
                        .to_ascii_lowercase()
                        .starts_with("<!doctype html");
                let content = if is_html && format != "html" {
                    html_to_text(&body)
                } else if content_type.contains("json") {
                    match serde_json::from_str::<Value>(&body) {
                        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or(body),
                        Err(_) => body,
                    }
                } else {
                    body
                };
                let output = format!(
                    "URL: {url}\nStatus: {status}\nContent-Type: {content_type}\n\n{}",
                    truncate(&content, ctx.app.config.max_tool_output)
                );
                ToolResult::ok(output)
            }
            Err(error) => ToolResult::fail(format!("Error fetching {url}: {error}")),
        }
    }
}

#[derive(Debug, Clone)]
struct SearchResult {
    title: String,
    url: String,
    snippet: String,
}

pub struct WebSearchTool;

impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "websearch"
    }

    fn description(&self) -> &str {
        "Search the web. Uses Tavily, Brave, or Serper when a key is configured, otherwise DuckDuckGo. Returns titled results with URLs and snippets."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Search query."},
                "max_results": {"type": "integer", "description": "Maximum results. Default 8."}
            },
            "required": ["query"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let query = match required_string(args, "query") {
            Ok(query) => query,
            Err(error) => return error,
        };
        let max_results = u64_arg(args, "max_results").unwrap_or(8).clamp(1, 20) as usize;
        let timeout = ctx.app.config.http_timeout;
        let configured = ctx.app.config.websearch_provider.to_ascii_lowercase();
        let provider = if configured != "auto" && !configured.is_empty() {
            configured
        } else if ctx.app.secrets.has("TAVILY_API_KEY") {
            "tavily".to_string()
        } else if ctx.app.secrets.has("BRAVE_API_KEY") {
            "brave".to_string()
        } else if ctx.app.secrets.has("SERPER_API_KEY") {
            "serper".to_string()
        } else {
            "duckduckgo".to_string()
        };

        let result = match provider.as_str() {
            "tavily" => search_tavily(&query, max_results, timeout, ctx),
            "brave" => search_brave(&query, max_results, timeout, ctx),
            "serper" => search_serper(&query, max_results, timeout, ctx),
            "duckduckgo" | "ddg" => search_duckduckgo(&query, max_results, timeout),
            other => Err(format!("unknown websearch provider '{other}'")),
        };

        match result {
            Ok(results) if !results.is_empty() => {
                let mut lines = vec![format!("Web search: {query} ({provider})")];
                for (index, result) in results.into_iter().take(max_results).enumerate() {
                    lines.push(format!(
                        "{}. {}\n   {}\n   {}",
                        index + 1,
                        result.title.trim(),
                        result.url.trim(),
                        truncate(result.snippet.trim(), 400)
                    ));
                }
                ToolResult::ok(lines.join("\n"))
            }
            Ok(_) => ToolResult::ok(format!("No web results for '{query}'.")),
            Err(error) => ToolResult::fail(format!("Error searching '{query}': {error}")),
        }
    }
}

fn search_tavily(
    query: &str,
    max_results: usize,
    timeout: u64,
    ctx: &ToolContext,
) -> Result<Vec<SearchResult>, String> {
    let key = ctx
        .app
        .secrets
        .get("TAVILY_API_KEY")
        .ok_or_else(|| "TAVILY_API_KEY is missing".to_string())?;
    let payload = json!({
        "api_key": key,
        "query": query,
        "max_results": max_results,
        "search_depth": "basic",
        "include_answer": false,
    });
    let data = http_post_json("https://api.tavily.com/search", &payload, &[], timeout)?;
    let mut results = Vec::new();
    if let Some(items) = data.get("results").and_then(|value| value.as_array()) {
        for item in items {
            results.push(SearchResult {
                title: item
                    .get("title")
                    .and_then(|value| value.as_str())
                    .unwrap_or("untitled")
                    .to_string(),
                url: item
                    .get("url")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
                snippet: item
                    .get("content")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    Ok(results)
}

fn search_brave(
    query: &str,
    max_results: usize,
    timeout: u64,
    ctx: &ToolContext,
) -> Result<Vec<SearchResult>, String> {
    let key = ctx
        .app
        .secrets
        .get("BRAVE_API_KEY")
        .ok_or_else(|| "BRAVE_API_KEY is missing".to_string())?;
    let url = format!(
        "https://api.search.brave.com/res/v1/web/search?q={}&count={}",
        url_encode(query),
        max_results
    );
    let headers = vec![
        ("X-Subscription-Token", key),
        ("Accept", "application/json".to_string()),
    ];
    let (_, _, body) = http_get(&url, &headers, timeout)?;
    let data: Value =
        serde_json::from_str(&body).map_err(|error| format!("invalid JSON: {error}"))?;
    let mut results = Vec::new();
    if let Some(items) = data
        .get("web")
        .and_then(|web| web.get("results"))
        .and_then(|value| value.as_array())
    {
        for item in items {
            results.push(SearchResult {
                title: item
                    .get("title")
                    .and_then(|value| value.as_str())
                    .unwrap_or("untitled")
                    .to_string(),
                url: item
                    .get("url")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
                snippet: item
                    .get("description")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    Ok(results)
}

fn search_serper(
    query: &str,
    max_results: usize,
    timeout: u64,
    ctx: &ToolContext,
) -> Result<Vec<SearchResult>, String> {
    let key = ctx
        .app
        .secrets
        .get("SERPER_API_KEY")
        .ok_or_else(|| "SERPER_API_KEY is missing".to_string())?;
    let payload = json!({"q": query, "num": max_results});
    let headers = vec![("X-API-KEY", key)];
    let data = http_post_json(
        "https://google.serper.dev/search",
        &payload,
        &headers,
        timeout,
    )?;
    let mut results = Vec::new();
    if let Some(items) = data.get("organic").and_then(|value| value.as_array()) {
        for item in items {
            results.push(SearchResult {
                title: item
                    .get("title")
                    .and_then(|value| value.as_str())
                    .unwrap_or("untitled")
                    .to_string(),
                url: item
                    .get("link")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
                snippet: item
                    .get("snippet")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    Ok(results)
}

fn search_duckduckgo(
    query: &str,
    max_results: usize,
    timeout: u64,
) -> Result<Vec<SearchResult>, String> {
    let url = format!("https://html.duckduckgo.com/html/?q={}", url_encode(query));
    let mut results = Vec::new();
    if let Ok((_, _, body)) = http_get(&url, &[], timeout) {
        static RESULT: OnceLock<Regex> = OnceLock::new();
        static SNIPPET: OnceLock<Regex> = OnceLock::new();
        static HREF: OnceLock<Regex> = OnceLock::new();
        let result_re = RESULT.get_or_init(|| {
            Regex::new(r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*>(.*?)</a>"#)
                .expect("valid regex")
        });
        let snippet_re = SNIPPET.get_or_init(|| {
            Regex::new(r#"(?is)<a[^>]*class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</a>"#)
                .expect("valid regex")
        });
        let href_re =
            HREF.get_or_init(|| Regex::new(r#"(?i)href="([^"]+)""#).expect("valid regex"));
        let titles: Vec<regex::Captures> = result_re.captures_iter(&body).collect();
        let snippets: Vec<String> = snippet_re
            .captures_iter(&body)
            .map(|captures| strip_tags(&captures[1]))
            .collect();
        for (index, captures) in titles.iter().enumerate() {
            let full = captures.get(0).map(|m| m.as_str()).unwrap_or("");
            let href = href_re
                .captures(full)
                .and_then(|caps| caps.get(1))
                .map(|m| m.as_str())
                .unwrap_or("");
            let url = normalize_duckduckgo_url(href);
            if url.is_empty() {
                continue;
            }
            results.push(SearchResult {
                title: strip_tags(&captures[1]),
                url,
                snippet: snippets.get(index).cloned().unwrap_or_default(),
            });
            if results.len() >= max_results {
                break;
            }
        }
    }
    if results.is_empty() {
        let instant = format!(
            "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
            url_encode(query)
        );
        if let Ok((_, _, body)) = http_get(&instant, &[], timeout) {
            if let Ok(data) = serde_json::from_str::<Value>(&body) {
                let abstract_text = data
                    .get("AbstractText")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let abstract_url = data
                    .get("AbstractURL")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if !abstract_text.is_empty() {
                    results.push(SearchResult {
                        title: data
                            .get("Heading")
                            .and_then(|value| value.as_str())
                            .unwrap_or(query)
                            .to_string(),
                        url: abstract_url.to_string(),
                        snippet: abstract_text.to_string(),
                    });
                }
                if let Some(topics) = data.get("RelatedTopics").and_then(|value| value.as_array()) {
                    for topic in topics {
                        if let Some(text) = topic.get("Text").and_then(|value| value.as_str()) {
                            results.push(SearchResult {
                                title: text.chars().take(80).collect(),
                                url: topic
                                    .get("FirstURL")
                                    .and_then(|value| value.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                snippet: text.to_string(),
                            });
                        }
                        if results.len() >= max_results {
                            break;
                        }
                    }
                }
            }
        }
    }
    if results.is_empty() {
        return Err("DuckDuckGo returned no parseable results (it may be rate-limiting). Configure TAVILY_API_KEY or BRAVE_API_KEY for reliable search.".to_string());
    }
    Ok(results)
}

fn normalize_duckduckgo_url(href: &str) -> String {
    let href = decode_entities(href);
    if let Some(index) = href.find("uddg=") {
        let rest = &href[index + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        return percent_decode(encoded);
    }
    if href.starts_with("//") {
        format!("https:{href}")
    } else {
        href
    }
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else if byte == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    out.push(value);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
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
    String::from_utf8_lossy(&out).into_owned()
}
