use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

use crate::auth;
use crate::config::Config;
use crate::providers::{self, Transport};
use crate::secrets::Secrets;
use crate::session::{ImageAttachment, Message, ToolCall, Usage};
use crate::utils::truncate;

pub const DEFAULT_MODELS_OPENAI: &str = "gpt-4.1-mini";
pub const DEFAULT_MODELS_ANTHROPIC: &str = "claude-sonnet-4-5";
pub const DEFAULT_MODELS_OLLAMA: &str = "llama3.2";
pub const DEFAULT_BASE_OPENAI: &str = "https://api.openai.com/v1";
pub const DEFAULT_BASE_ANTHROPIC: &str = "https://api.anthropic.com/v1";
pub const DEFAULT_BASE_OLLAMA: &str = "http://localhost:11434/v1";

const RETRYABLE: [u16; 8] = [408, 409, 425, 429, 500, 502, 503, 504];
/// Total tries per model request, including the first one.
const RETRY_ATTEMPTS: u32 = 5;

fn retry_wait_secs(attempt: u32) -> u64 {
    // 2s, 4s, 8s, 16s
    (1u64 << attempt.clamp(1, 5)).min(30)
}

fn openai_image_parts(images: &[ImageAttachment]) -> Vec<Value> {
    images
        .iter()
        .map(|image| {
            json!({
                "type": "image_url",
                "image_url": {"url": image.data_url()},
            })
        })
        .collect()
}

fn openai_user_content(message: &Message) -> Value {
    if message.images.is_empty() {
        return json!(message.content);
    }
    let mut parts = Vec::new();
    if !message.content.trim().is_empty() {
        parts.push(json!({"type": "text", "text": message.content}));
    }
    parts.extend(openai_image_parts(&message.images));
    Value::Array(parts)
}

fn anthropic_image_block(image: &ImageAttachment) -> Value {
    json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": image.mime,
            "data": image.data,
        }
    })
}

fn anthropic_tool_content(message: &Message) -> Value {
    if message.images.is_empty() {
        return json!(message.content);
    }
    let mut blocks = Vec::new();
    if !message.content.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": message.content}));
    }
    blocks.extend(message.images.iter().map(anthropic_image_block));
    Value::Array(blocks)
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub stop_reason: String,
}

impl LlmResponse {
    pub fn text(text: &str) -> Self {
        Self {
            text: text.to_string(),
            tool_calls: Vec::new(),
            usage: Usage::default(),
            stop_reason: "end_turn".to_string(),
        }
    }
}

pub trait Provider: Send + Sync {
    fn name(&self) -> &str;
    fn model(&self) -> &str;
    fn label(&self) -> String {
        format!("{}:{}", self.name(), self.model())
    }
    fn complete(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Value],
        max_tokens: Option<u32>,
    ) -> Result<LlmResponse>;
}

/// True when a provider error means the request was rejected for exceeding a
/// token or context limit. Providers word this differently, so match the
/// stable fragments rather than one vendor's message.
pub fn is_token_limit_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "request too large",
        "request_too_large",
        "context_length_exceeded",
        "maximum context length",
        "context length",
        "too many tokens",
        "reduce the length",
        "input is too long",
        "prompt is too long",
        "token limit",
        "tokens per request",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

fn post_json(
    url: &str,
    payload: &Value,
    headers: &[(&str, String)],
    timeout_secs: u64,
) -> Result<Value> {
    let mut last_error = String::new();
    for attempt in 1..=RETRY_ATTEMPTS {
        let mut request = ureq::post(url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .set("User-Agent", "MiniAGI/0.1")
            .timeout(Duration::from_secs(timeout_secs));
        for (key, value) in headers {
            request = request.set(key, value);
        }
        match request.send_json(payload.clone()) {
            Ok(response) => {
                let value: Value = response
                    .into_json()
                    .context("provider returned invalid JSON")?;
                if let Some(error) = value.get("error") {
                    bail!("provider error: {}", truncate(&error.to_string(), 800));
                }
                return Ok(value);
            }
            Err(ureq::Error::Status(code, response)) => {
                let retry_after = response
                    .header("Retry-After")
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .map(|secs| secs.min(30));
                let body = response.into_string().unwrap_or_default();
                last_error = format!("HTTP {}: {}", code, truncate(&body, 1000));
                if RETRYABLE.contains(&code) && attempt < RETRY_ATTEMPTS {
                    let wait = retry_after.unwrap_or_else(|| retry_wait_secs(attempt));
                    std::thread::sleep(Duration::from_secs(wait));
                    continue;
                }
                bail!(last_error);
            }
            Err(ureq::Error::Transport(error)) => {
                last_error = format!("network error: {}", error);
                if attempt < RETRY_ATTEMPTS {
                    std::thread::sleep(Duration::from_millis(900 * attempt as u64));
                    continue;
                }
                bail!(last_error);
            }
        }
    }
    Err(anyhow!(last_error))
}

pub struct OpenAiCompatibleProvider {
    name: String,
    model: String,
    base_url: String,
    api_key: String,
    timeout: u64,
    temperature: f64,
    auth_header: String,
}

impl OpenAiCompatibleProvider {
    pub fn new(
        name: &str,
        model: &str,
        base_url: &str,
        api_key: &str,
        timeout: u64,
        temperature: f64,
    ) -> Self {
        Self {
            name: name.to_string(),
            model: model.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            timeout,
            temperature,
            auth_header: "Authorization".to_string(),
        }
    }

    pub fn with_auth_header(mut self, header: &str) -> Self {
        self.auth_header = header.to_string();
        self
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }

    /// Convert internal tool schemas (`{name, description, parameters}`) into the
    /// OpenAI Chat Completions shape (`{type: "function", function: {...}}`).
    fn convert_tools(tools: &[Value]) -> Vec<Value> {
        tools
            .iter()
            .filter_map(|tool| {
                // Already wrapped by a caller: pass through untouched.
                if tool.get("function").is_some() {
                    return Some(tool.clone());
                }
                let name = tool.get("name").and_then(Value::as_str)?;
                Some(json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": tool.get("description").cloned().unwrap_or_else(|| json!("")),
                        "parameters": tool
                            .get("parameters")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    }
                }))
            })
            .collect()
    }

    fn convert_messages(messages: &[Message]) -> Vec<Value> {
        let mut converted = Vec::new();
        let mut index = 0usize;
        while index < messages.len() {
            let message = &messages[index];
            if message.role == "tool" {
                // Chat-completions tool messages are text-only, so send the
                // whole tool block first and attach any images in one user
                // message afterwards.
                let mut images = Vec::new();
                while index < messages.len() && messages[index].role == "tool" {
                    let tool_message = &messages[index];
                    converted.push(json!({
                        "role": "tool",
                        "tool_call_id": tool_message.tool_call_id.clone().unwrap_or_default(),
                        "content": tool_message.content,
                    }));
                    images.extend(tool_message.images.iter().cloned());
                    index += 1;
                }
                if !images.is_empty() {
                    let mut parts = vec![json!({
                        "type": "text",
                        "text": "Image output from the tool results above. Inspect it and continue."
                    })];
                    parts.extend(openai_image_parts(&images));
                    converted.push(json!({"role": "user", "content": parts}));
                }
                continue;
            }
            match message.role.as_str() {
                "assistant" => {
                    let content = if message.content.is_empty() {
                        Value::Null
                    } else {
                        json!(message.content)
                    };
                    let mut object = json!({"role": "assistant", "content": content});
                    if !message.tool_calls.is_empty() {
                        let calls: Vec<Value> = message
                            .tool_calls
                            .iter()
                            .map(|call| {
                                let mut converted = json!({
                                    "id": call.id,
                                    "type": "function",
                                    "function": {
                                        "name": call.name,
                                        "arguments": serde_json::to_string(&call.arguments)
                                            .unwrap_or_else(|_| "{}".to_string())
                                    }
                                });
                                // Echo provider metadata (e.g. Gemini thought
                                // signatures) back on the next turn.
                                if let Some(extra) = &call.extra_content {
                                    converted["extra_content"] = extra.clone();
                                }
                                converted
                            })
                            .collect();
                        object["tool_calls"] = Value::Array(calls);
                    }
                    converted.push(object);
                }
                "system" => converted.push(json!({"role": "system", "content": message.content})),
                _ => converted.push(json!({
                    "role": "user",
                    "content": openai_user_content(message),
                })),
            }
            index += 1;
        }
        converted
    }
}

impl Provider for OpenAiCompatibleProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn complete(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Value],
        max_tokens: Option<u32>,
    ) -> Result<LlmResponse> {
        let mut payload = json!({
            "model": self.model,
            "messages": [json!({"role": "system", "content": system})],
            "temperature": self.temperature.clamp(0.0, 2.0),
        });
        let converted = Self::convert_messages(messages);
        payload["messages"] = Value::Array(
            std::iter::once(json!({"role": "system", "content": system}))
                .chain(converted)
                .collect(),
        );
        if !tools.is_empty() {
            let converted_tools = Self::convert_tools(tools);
            if !converted_tools.is_empty() {
                payload["tools"] = Value::Array(converted_tools);
                payload["tool_choice"] = json!("auto");
            }
        }
        if let Some(max_tokens) = max_tokens {
            payload["max_tokens"] = json!(max_tokens);
        }
        let headers = if self.api_key.is_empty() {
            Vec::new()
        } else if self.auth_header.eq_ignore_ascii_case("api-key") {
            vec![(self.auth_header.as_str(), self.api_key.clone())]
        } else {
            vec![("Authorization", format!("Bearer {}", self.api_key))]
        };
        let data = post_json(&self.endpoint(), &payload, &headers, self.timeout)?;

        let choice = data
            .get("choices")
            .and_then(|choices| choices.get(0))
            .ok_or_else(|| {
                anyhow!(
                    "provider returned no choices: {}",
                    truncate(&data.to_string(), 500)
                )
            })?;
        let message = choice.get("message").cloned().unwrap_or_else(|| json!({}));
        let text = match message.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(|text| text.as_str()))
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        };

        let mut tool_calls = Vec::new();
        if let Some(calls) = message.get("tool_calls").and_then(|calls| calls.as_array()) {
            for (index, call) in calls.iter().enumerate() {
                let function = call.get("function").cloned().unwrap_or_else(|| json!({}));
                let name = function
                    .get("name")
                    .and_then(|name| name.as_str())
                    .unwrap_or_default()
                    .to_string();
                let arguments = parse_arguments(function.get("arguments"));
                tool_calls.push(ToolCall {
                    id: call
                        .get("id")
                        .and_then(|id| id.as_str())
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| {
                            format!("call_{}_{}", index, crate::utils::random_u32())
                        }),
                    name,
                    arguments,
                    // Gemini 3 (via the OpenAI shim) returns `extra_content`
                    // with a thought signature that must be echoed back.
                    extra_content: call.get("extra_content").cloned(),
                });
            }
        }
        if tool_calls.is_empty() {
            if let Some(function) = message.get("function_call") {
                let name = function
                    .get("name")
                    .and_then(|name| name.as_str())
                    .unwrap_or_default()
                    .to_string();
                tool_calls.push(ToolCall {
                    id: format!("call_{}", crate::utils::random_u32()),
                    name,
                    arguments: parse_arguments(function.get("arguments")),
                    extra_content: None,
                });
            }
        }

        let usage = parse_usage(&data, "prompt_tokens", "completion_tokens", "total_tokens");
        let stop_reason = choice
            .get("finish_reason")
            .and_then(|reason| reason.as_str())
            .unwrap_or_default()
            .to_string();
        Ok(LlmResponse {
            text,
            tool_calls,
            usage,
            stop_reason,
        })
    }
}

fn parse_arguments(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(text)) => {
            serde_json::from_str(text).unwrap_or_else(|_| json!({"__raw_arguments__": text}))
        }
        Some(value @ Value::Object(_)) => value.clone(),
        Some(value) => json!({"__raw_arguments__": value}),
        None => json!({}),
    }
}

fn parse_usage(data: &Value, prompt_key: &str, completion_key: &str, total_key: &str) -> Usage {
    let usage = data.get("usage").cloned().unwrap_or_else(|| json!({}));
    let number = |key: &str| usage.get(key).and_then(|value| value.as_u64()).unwrap_or(0);
    let prompt_tokens = number(prompt_key);
    let completion_tokens = number(completion_key);
    let reported_total = number(total_key);
    Usage {
        prompt_tokens,
        completion_tokens,
        total_tokens: if reported_total > 0 {
            reported_total
        } else {
            prompt_tokens + completion_tokens
        },
    }
}

pub struct AnthropicProvider {
    model: String,
    base_url: String,
    api_key: String,
    timeout: u64,
    temperature: f64,
    oauth: bool,
}

impl AnthropicProvider {
    pub fn new(model: &str, base_url: &str, api_key: &str, timeout: u64, temperature: f64) -> Self {
        Self {
            model: model.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            timeout,
            temperature,
            oauth: false,
        }
    }

    pub fn with_oauth(mut self, oauth: bool) -> Self {
        self.oauth = oauth;
        self
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/messages") {
            self.base_url.clone()
        } else {
            format!("{}/messages", self.base_url)
        }
    }

    fn convert_messages(messages: &[Message]) -> Vec<Value> {
        let mut converted: Vec<Value> = Vec::new();
        let mut index = 0usize;
        while index < messages.len() {
            let message = &messages[index];
            if message.role == "tool" {
                let mut blocks = Vec::new();
                while index < messages.len() && messages[index].role == "tool" {
                    let tool_message = &messages[index];
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool_message.tool_call_id.clone().unwrap_or_default(),
                        "content": anthropic_tool_content(tool_message),
                    }));
                    index += 1;
                }
                if let Some(last) = converted.last_mut() {
                    if last.get("role").and_then(|role| role.as_str()) == Some("user") {
                        if let Some(array) = last
                            .get_mut("content")
                            .and_then(|value| value.as_array_mut())
                        {
                            array.extend(blocks);
                            continue;
                        }
                    }
                }
                converted.push(json!({"role": "user", "content": blocks}));
                continue;
            }
            if message.role == "assistant" {
                let mut blocks = Vec::new();
                if !message.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": message.content}));
                }
                for call in &message.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": call.arguments,
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({"type": "text", "text": ""}));
                }
                converted.push(json!({"role": "assistant", "content": blocks}));
            } else {
                let mut blocks = Vec::new();
                if !message.content.trim().is_empty() {
                    blocks.push(json!({"type": "text", "text": message.content}));
                }
                blocks.extend(message.images.iter().map(anthropic_image_block));
                if blocks.is_empty() {
                    blocks.push(json!({"type": "text", "text": ""}));
                }
                if let Some(last) = converted.last_mut() {
                    if last.get("role").and_then(|role| role.as_str()) == Some("user") {
                        if let Some(array) = last
                            .get_mut("content")
                            .and_then(|value| value.as_array_mut())
                        {
                            array.extend(blocks);
                            index += 1;
                            continue;
                        }
                    }
                }
                converted.push(json!({"role": "user", "content": blocks}));
            }
            index += 1;
        }
        while converted
            .first()
            .map(|message| message.get("role").and_then(|role| role.as_str()) != Some("user"))
            .unwrap_or(false)
        {
            converted.remove(0);
        }
        converted
    }
}

impl Provider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn complete(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Value],
        max_tokens: Option<u32>,
    ) -> Result<LlmResponse> {
        let mut payload = json!({
            "model": self.model,
            "system": system,
            "messages": Self::convert_messages(messages),
            "max_tokens": max_tokens.unwrap_or(4096),
            "temperature": self.temperature.clamp(0.0, 1.0),
        });
        if !tools.is_empty() {
            let tools: Vec<Value> = tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.get("name").cloned().unwrap_or_else(|| json!("")),
                        "description": tool.get("description").cloned().unwrap_or_else(|| json!("")),
                        "input_schema": tool.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    })
                })
                .collect();
            payload["tools"] = Value::Array(tools);
        }
        let headers = if self.oauth || self.api_key.starts_with("sk-ant-oat") {
            vec![
                ("Authorization", format!("Bearer {}", self.api_key)),
                ("anthropic-version", "2023-06-01".to_string()),
                ("anthropic-beta", "oauth-2025-04-20".to_string()),
            ]
        } else {
            vec![
                ("x-api-key", self.api_key.clone()),
                ("anthropic-version", "2023-06-01".to_string()),
            ]
        };
        let data = post_json(&self.endpoint(), &payload, &headers, self.timeout)?;

        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();
        if let Some(blocks) = data.get("content").and_then(|content| content.as_array()) {
            for block in blocks {
                match block.get("type").and_then(|kind| kind.as_str()) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(|text| text.as_str()) {
                            text_parts.push(text.to_string());
                        }
                    }
                    Some("tool_use") => {
                        tool_calls.push(ToolCall {
                            id: block
                                .get("id")
                                .and_then(|id| id.as_str())
                                .unwrap_or("toolu")
                                .to_string(),
                            name: block
                                .get("name")
                                .and_then(|name| name.as_str())
                                .unwrap_or_default()
                                .to_string(),
                            arguments: block
                                .get("input")
                                .cloned()
                                .filter(|value| value.is_object())
                                .unwrap_or_else(|| json!({})),
                            extra_content: None,
                        });
                    }
                    _ => {}
                }
            }
        }
        let usage = parse_usage(&data, "input_tokens", "output_tokens", "total_tokens");
        Ok(LlmResponse {
            text: text_parts.join("\n").trim().to_string(),
            tool_calls,
            usage,
            stop_reason: data
                .get("stop_reason")
                .and_then(|reason| reason.as_str())
                .unwrap_or_default()
                .to_string(),
        })
    }
}

/// OpenAI Responses API client used by ChatGPT/Codex and xAI OAuth.
///
/// The official Codex endpoint streams server-sent events. We assemble the
/// stream into the same `LlmResponse` shape as the other providers.
pub struct CodexResponsesProvider {
    name: String,
    model: String,
    base_url: String,
    token: String,
    extra_headers: Vec<(String, String)>,
    timeout: u64,
    temperature: f64,
}

#[derive(Default, Clone)]
struct PendingCall {
    call_id: String,
    name: String,
    arguments: String,
}

impl CodexResponsesProvider {
    pub fn new(
        name: &str,
        model: &str,
        base_url: &str,
        token: &str,
        extra_headers: Vec<(String, String)>,
        timeout: u64,
        temperature: f64,
    ) -> Self {
        Self {
            name: name.to_string(),
            model: model.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            token: token.to_string(),
            extra_headers,
            timeout,
            temperature,
        }
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/responses") {
            self.base_url.clone()
        } else {
            format!("{}/responses", self.base_url)
        }
    }

    fn is_official_codex(&self) -> bool {
        self.base_url.contains("chatgpt.com/backend-api/codex")
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Accept".to_string(), "text/event-stream".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ),
            ("originator".to_string(), "codex_cli_rs".to_string()),
        ];
        if self.is_official_codex() {
            headers.push((
                "User-Agent".to_string(),
                "codex_cli_rs/0.0.0 (MiniAGI)".to_string(),
            ));
            headers.push((
                "OpenAI-Beta".to_string(),
                "responses=experimental".to_string(),
            ));
        }
        headers.extend(self.extra_headers.iter().cloned());
        headers
    }

    fn convert_messages(messages: &[Message]) -> Vec<Value> {
        let mut items = Vec::new();
        let mut index = 0usize;
        while index < messages.len() {
            let message = &messages[index];
            match message.role.as_str() {
                "system" => {}
                "tool" => {
                    // Responses function output is text-only; attach images in
                    // a follow-up user message after the tool block.
                    let mut images = Vec::new();
                    while index < messages.len() && messages[index].role == "tool" {
                        let tool_message = &messages[index];
                        items.push(json!({
                            "type": "function_call_output",
                            "call_id": tool_message.tool_call_id.clone().unwrap_or_default(),
                            "output": tool_message.content,
                        }));
                        images.extend(tool_message.images.iter().cloned());
                        index += 1;
                    }
                    if !images.is_empty() {
                        let mut content = vec![json!({
                            "type": "input_text",
                            "text": "Image output from the tool results above. Inspect it and continue."
                        })];
                        content.extend(images.iter().map(
                            |image| json!({"type": "input_image", "image_url": image.data_url()}),
                        ));
                        items.push(json!({
                            "type": "message",
                            "role": "user",
                            "content": content,
                        }));
                    }
                    continue;
                }
                "assistant" => {
                    if !message.content.is_empty() {
                        items.push(json!({
                            "type": "message",
                            "role": "assistant",
                            "content": [{"type": "output_text", "text": message.content}],
                        }));
                    }
                    for call in &message.tool_calls {
                        items.push(json!({
                            "type": "function_call",
                            "call_id": call.id,
                            "name": call.name,
                            "arguments": serde_json::to_string(&call.arguments)
                                .unwrap_or_else(|_| "{}".to_string()),
                        }));
                    }
                }
                _ => {
                    let mut content = Vec::new();
                    if !message.content.trim().is_empty() {
                        content.push(json!({"type": "input_text", "text": message.content}));
                    }
                    content.extend(message.images.iter().map(
                        |image| json!({"type": "input_image", "image_url": image.data_url()}),
                    ));
                    if !content.is_empty() {
                        items.push(json!({
                            "type": "message",
                            "role": "user",
                            "content": content,
                        }));
                    }
                }
            }
            index += 1;
        }
        items
    }

    fn convert_tools(tools: &[Value]) -> Vec<Value> {
        tools
            .iter()
            .filter_map(|tool| {
                let name = tool.get("name").and_then(Value::as_str)?;
                Some(json!({
                    "type": "function",
                    "name": name,
                    "description": tool.get("description").cloned().unwrap_or_else(|| json!("")),
                    "strict": false,
                    "parameters": tool
                        .get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                }))
            })
            .collect()
    }

    fn request(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Value],
        max_tokens: Option<u32>,
    ) -> Value {
        let mut payload = json!({
            "model": self.model,
            "instructions": system,
            "input": Self::convert_messages(messages),
            "store": false,
            "stream": true,
            "temperature": self.temperature.clamp(0.0, 2.0),
        });
        let converted_tools = Self::convert_tools(tools);
        if !converted_tools.is_empty() {
            payload["tools"] = Value::Array(converted_tools);
            payload["tool_choice"] = json!("auto");
            payload["parallel_tool_calls"] = json!(true);
        }
        if let Some(max_tokens) = max_tokens {
            payload["max_output_tokens"] = json!(max_tokens);
        }
        payload
    }

    fn send(&self, payload: &Value) -> Result<LlmResponse> {
        let mut request = ureq::post(&self.endpoint())
            .set("Content-Type", "application/json")
            .timeout(Duration::from_secs(self.timeout));
        for (key, value) in self.headers() {
            request = request.set(&key, &value);
        }
        let response = match request.send_json(payload.clone()) {
            Ok(response) => response,
            Err(ureq::Error::Status(code, response)) => {
                let body = response.into_string().unwrap_or_default();
                bail!("HTTP {code}: {}", truncate(&body, 1200));
            }
            Err(ureq::Error::Transport(error)) => bail!("network error: {error}"),
        };

        let reader = BufReader::new(response.into_reader());
        let mut text = String::new();
        let mut item_text = String::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut pending: std::collections::HashMap<String, PendingCall> =
            std::collections::HashMap::new();
        let mut usage = Usage::default();
        let mut stop_reason = String::new();
        let mut terminal: Option<Value> = None;
        let mut saw_terminal = false;
        let mut event_name = String::new();

        for line in reader.lines() {
            let line = line.context("failed to read provider stream")?;
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                event_name.clear();
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                event_name = rest.trim().to_string();
                continue;
            }
            let data = match line.strip_prefix("data:") {
                Some(data) => data.trim(),
                None => {
                    // Some gateways answer with a plain JSON response instead of SSE.
                    if line.trim_start().starts_with('{') {
                        let value: Value = serde_json::from_str(line.trim())
                            .context("provider returned invalid JSON")?;
                        return Ok(parse_responses_object(&value));
                    }
                    continue;
                }
            };
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                break;
            }
            let Ok(value) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .filter(|kind| !kind.is_empty())
                .unwrap_or(event_name.as_str());

            if kind == "error" || value.get("error").is_some() && kind.is_empty() {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("message").and_then(Value::as_str))
                    .unwrap_or("provider stream error");
                bail!("provider error: {}", truncate(message, 800));
            }

            if kind.contains("output_text.delta") || kind == "response.refusal.delta" {
                if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                    text.push_str(delta);
                }
                continue;
            }

            if kind == "response.output_item.added" {
                if let Some(item) = value.get("item") {
                    if item
                        .get("type")
                        .and_then(Value::as_str)
                        .map(|kind| kind.contains("function_call"))
                        .unwrap_or(false)
                    {
                        let key = item_key(item, &value);
                        pending.insert(key, pending_from_item(item));
                    }
                }
                continue;
            }

            if kind.contains("function_call_arguments.delta") {
                let key = value
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        value
                            .get("call_id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .or_else(|| value.get("output_index").map(|index| index.to_string()));
                if let Some(key) = key {
                    if let Some(call) = pending.get_mut(&key) {
                        if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                            call.arguments.push_str(delta);
                        }
                    }
                }
                continue;
            }

            if kind.contains("function_call_arguments.done") {
                let key = value
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        value
                            .get("call_id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    });
                if let (Some(key), Some(arguments)) =
                    (key, value.get("arguments").and_then(Value::as_str))
                {
                    if let Some(call) = pending.get_mut(&key) {
                        call.arguments = arguments.to_string();
                    }
                }
                continue;
            }

            if kind == "response.output_item.done" {
                if let Some(item) = value.get("item") {
                    if item
                        .get("type")
                        .and_then(Value::as_str)
                        .map(|kind| kind.contains("function_call"))
                        .unwrap_or(false)
                    {
                        let key = item_key(item, &value);
                        let fallback = pending.remove(&key);
                        push_call(&mut calls, item, fallback);
                    } else if item.get("type").and_then(Value::as_str) == Some("message") {
                        let part = message_text(item);
                        if !part.is_empty() {
                            item_text.push_str(&part);
                        }
                    }
                }
                continue;
            }

            if matches!(
                kind,
                "response.completed" | "response.incomplete" | "response.failed"
            ) {
                if kind == "response.failed" {
                    let message = value
                        .pointer("/response/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("provider response failed");
                    bail!("provider error: {}", truncate(message, 800));
                }
                if let Some(response) = value.get("response") {
                    usage = parse_usage(response, "input_tokens", "output_tokens", "total_tokens");
                    stop_reason = response
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or(kind)
                        .to_string();
                    terminal = Some(response.clone());
                } else {
                    stop_reason = kind.to_string();
                }
                saw_terminal = true;
                break;
            }
        }

        for (_, call) in pending {
            if !call.name.is_empty() {
                push_pending_call(&mut calls, call);
            }
        }

        if text.trim().is_empty() && !item_text.is_empty() {
            text = item_text;
        }
        if text.trim().is_empty() && calls.is_empty() {
            if let Some(response) = terminal {
                let fallback = parse_responses_object(&response);
                if !fallback.text.trim().is_empty() || !fallback.tool_calls.is_empty() {
                    return Ok(fallback);
                }
            }
        }
        if !saw_terminal && text.trim().is_empty() && calls.is_empty() {
            bail!("provider stream ended without content");
        }
        if stop_reason.is_empty() {
            stop_reason = if calls.is_empty() {
                "completed".to_string()
            } else {
                "tool_calls".to_string()
            };
        }
        Ok(LlmResponse {
            text: text.trim().to_string(),
            tool_calls: calls,
            usage,
            stop_reason,
        })
    }
}

impl Provider for CodexResponsesProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn complete(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Value],
        max_tokens: Option<u32>,
    ) -> Result<LlmResponse> {
        let payload = self.request(system, messages, tools, max_tokens);
        self.send(&payload)
    }
}

fn item_key(item: &Value, event: &Value) -> String {
    item.get("id")
        .and_then(Value::as_str)
        .or_else(|| item.get("call_id").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| event.get("output_index").map(|index| index.to_string()))
        .unwrap_or_else(|| format!("item_{}", crate::utils::random_u32()))
}

fn pending_from_item(item: &Value) -> PendingCall {
    PendingCall {
        call_id: item
            .get("call_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        name: item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        arguments: item
            .get("arguments")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }
}

fn push_call(calls: &mut Vec<ToolCall>, item: &Value, fallback: Option<PendingCall>) {
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| fallback.as_ref().map(|call| call.name.clone()))
        .unwrap_or_default();
    if name.is_empty() {
        return;
    }
    let call_id = item
        .get("call_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| fallback.as_ref().map(|call| call.call_id.clone()))
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("call_{}", crate::utils::random_u32()));
    let arguments = item
        .get("arguments")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| fallback.as_ref().map(|call| call.arguments.clone()))
        .unwrap_or_default();
    if calls.iter().any(|call| call.id == call_id) {
        return;
    }
    calls.push(ToolCall {
        id: call_id,
        name,
        arguments: parse_arguments(Some(&Value::String(arguments))),
        extra_content: None,
    });
}

fn push_pending_call(calls: &mut Vec<ToolCall>, call: PendingCall) {
    if call.name.is_empty() {
        return;
    }
    let id = if call.call_id.is_empty() {
        format!("call_{}", crate::utils::random_u32())
    } else {
        call.call_id
    };
    if calls.iter().any(|existing| existing.id == id) {
        return;
    }
    calls.push(ToolCall {
        id,
        name: call.name,
        arguments: parse_arguments(Some(&Value::String(call.arguments))),
        extra_content: None,
    });
}

fn message_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.get("output_text").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn parse_responses_object(value: &Value) -> LlmResponse {
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(items) = value.get("output").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => text.push_str(&message_text(item)),
                kind if kind
                    .map(|kind| kind.contains("function_call"))
                    .unwrap_or(false) =>
                {
                    push_call(&mut tool_calls, item, None);
                }
                _ => {}
            }
        }
    }
    if text.is_empty() {
        if let Some(output_text) = value.get("output_text").and_then(Value::as_str) {
            text = output_text.to_string();
        }
    }
    let usage = parse_usage(value, "input_tokens", "output_tokens", "total_tokens");
    let stop_reason = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed")
        .to_string();
    LlmResponse {
        text: text.trim().to_string(),
        tool_calls,
        usage,
        stop_reason,
    }
}

pub enum MockItem {
    Text(String),
    Calls { text: String, calls: Vec<ToolCall> },
    Response(LlmResponse),
}

pub struct MockProvider {
    script: Mutex<VecDeque<MockItem>>,
    pub calls: Mutex<u32>,
}

impl MockProvider {
    pub fn new(items: Vec<MockItem>) -> Self {
        Self {
            script: Mutex::new(items.into()),
            calls: Mutex::new(0),
        }
    }

    pub fn text(text: &str) -> Self {
        Self::new(vec![MockItem::Text(text.to_string())])
    }
}

impl Provider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }

    fn model(&self) -> &str {
        "mock"
    }

    fn complete(
        &self,
        _system: &str,
        _messages: &[Message],
        _tools: &[Value],
        _max_tokens: Option<u32>,
    ) -> Result<LlmResponse> {
        *self.calls.lock().unwrap() += 1;
        let item = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| anyhow!("MockProvider script exhausted"))?;
        Ok(match item {
            MockItem::Text(text) => LlmResponse::text(&text),
            MockItem::Calls { text, calls } => LlmResponse {
                text,
                tool_calls: calls,
                usage: Usage {
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                },
                stop_reason: "tool_calls".to_string(),
            },
            MockItem::Response(response) => response,
        })
    }
}

pub fn ollama_alive() -> bool {
    tcp_alive("127.0.0.1:11434")
}

fn lmstudio_alive() -> bool {
    tcp_alive("127.0.0.1:1234")
}

fn tcp_alive(address: &str) -> bool {
    let Ok(mut addresses) = address.to_socket_addrs() else {
        return false;
    };
    match addresses.next() {
        Some(address) => TcpStream::connect_timeout(&address, Duration::from_millis(350)).is_ok(),
        None => false,
    }
}

pub fn detect_provider(secrets: &Secrets) -> Result<String> {
    if let Some(def) = providers::detect_with_secrets(secrets) {
        return Ok(def.id.to_string());
    }
    if let Some(def) = providers::detect_imported() {
        return Ok(def.id.to_string());
    }
    if secrets.has("MINIAGI_API_KEY") {
        return Ok("custom".to_string());
    }
    if ollama_alive() {
        return Ok("ollama".to_string());
    }
    if lmstudio_alive() {
        return Ok("lmstudio".to_string());
    }
    bail!(
        "No model provider configured.\n  \
         1. Run `miniagi setup` to pick a provider and paste an API key.\n  \
         2. Or add a key to SECRETS.md (OPENAI_API_KEY, ANTHROPIC_API_KEY, GEMINI_API_KEY, OPENROUTER_API_KEY, ...).\n  \
         3. Or run a local model: `ollama serve` + `ollama pull llama3.2`.\n  \
         4. Then run `miniagi doctor` to verify."
    )
}

fn env_or_secret(secrets: &Secrets, name: &str) -> Option<String> {
    secrets.get(name).filter(|value| !value.trim().is_empty())
}

fn first_base_env(def: &providers::ProviderDef, secrets: &Secrets) -> Option<String> {
    def.base_url_env
        .iter()
        .find_map(|name| env_or_secret(secrets, name))
}

pub fn build_provider(
    config: &Config,
    secrets: &Secrets,
    provider_override: Option<&str>,
    model_override: Option<&str>,
    base_url_override: Option<&str>,
) -> Result<Box<dyn Provider>> {
    let requested = provider_override
        .unwrap_or(&config.provider)
        .trim()
        .to_lowercase();
    let requested = if requested.is_empty() {
        "auto".to_string()
    } else {
        requested
    };
    let selected = if requested == "auto" {
        detect_provider(secrets)?
    } else {
        requested
    };

    // When the user explicitly switches provider, do not reuse a model/base URL
    // that belonged to the previous provider.
    let provider_changed = provider_override
        .map(|value| providers::normalize(value) != providers::normalize(&config.provider))
        .unwrap_or(false);

    let Some(def) = providers::find(&selected) else {
        // Unknown names are allowed as custom OpenAI-compatible endpoints when a
        // base URL is supplied.
        let base = base_url_override
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                if provider_changed {
                    None
                } else {
                    config
                        .base_url
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                }
            })
            .unwrap_or_default();
        if base.is_empty() {
            bail!(
                "Unknown provider '{selected}'. Run `miniagi providers` to list known ids, \
                 or pass --base-url for a custom OpenAI-compatible endpoint."
            );
        }
        let model = model_override
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                if provider_changed {
                    None
                } else {
                    config
                        .model
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                }
            })
            .unwrap_or_else(|| "local-model".to_string());
        let key = secrets
            .get("MINIAGI_API_KEY")
            .or_else(|| secrets.get("OPENAI_API_KEY"))
            .unwrap_or_default();
        return Ok(Box::new(OpenAiCompatibleProvider::new(
            &selected,
            &model,
            &base,
            &key,
            config.http_timeout,
            config.temperature,
        )));
    };

    let credential = auth::resolve(def, secrets);
    let base = base_url_override
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            if provider_changed {
                None
            } else {
                config
                    .base_url
                    .clone()
                    .filter(|value| !value.trim().is_empty())
            }
        })
        .or_else(|| first_base_env(def, secrets))
        .or_else(|| {
            credential
                .as_ref()
                .and_then(|credential| credential.base_url.clone())
        })
        .unwrap_or_else(|| def.base_url.to_string());

    if base.is_empty() {
        let needs_base = matches!(def.id, "custom" | "azure" | "vertex" | "bedrock");
        if needs_base {
            bail!(
                "Provider '{}' needs a base URL. Pass --base-url or set {}",
                def.id,
                if def.base_url_env.is_empty() {
                    "config.base_url".to_string()
                } else {
                    def.base_url_env.join(" / ")
                }
            );
        }
    }

    let model = model_override
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            if provider_changed {
                None
            } else {
                config
                    .model
                    .clone()
                    .filter(|value| !value.trim().is_empty())
            }
        })
        .unwrap_or_else(|| {
            if def.default_model.is_empty() {
                "local-model".to_string()
            } else {
                def.default_model.to_string()
            }
        });

    let token = credential
        .as_ref()
        .map(|credential| credential.token.clone())
        .unwrap_or_default();
    let oauth = credential
        .as_ref()
        .map(|credential| credential.oauth)
        .unwrap_or(false);
    let extra_headers = credential
        .as_ref()
        .map(|credential| credential.headers.clone())
        .unwrap_or_default();

    if def.needs_key() && token.trim().is_empty() {
        let hint = auth::import_hint(def)
            .map(|hint| format!(" ({hint})"))
            .unwrap_or_default();
        bail!(
            "No credential for provider '{}'. Set {}{}.\nRun `miniagi setup --provider {}` or add it to SECRETS.md.",
            def.id,
            def.env_label(),
            hint,
            def.id
        );
    }

    match def.transport {
        Transport::OpenAiChat => Ok(Box::new(
            OpenAiCompatibleProvider::new(
                def.id,
                &model,
                &base,
                &token,
                config.http_timeout,
                config.temperature,
            )
            .with_auth_header(def.auth_header),
        )),
        Transport::AnthropicMessages => Ok(Box::new(
            AnthropicProvider::new(
                &model,
                &base,
                &token,
                config.http_timeout,
                config.temperature,
            )
            .with_oauth(oauth || token.starts_with("sk-ant-oat")),
        )),
        Transport::CodexResponses => {
            if token.trim().is_empty() {
                bail!(
                    "Provider '{}' needs an OAuth access token. {}",
                    def.id,
                    auth::import_hint(def).unwrap_or("Provide an access token.")
                );
            }
            Ok(Box::new(CodexResponsesProvider::new(
                def.id,
                &model,
                &base,
                &token,
                extra_headers,
                config.http_timeout.max(120),
                config.temperature,
            )))
        }
        Transport::Bedrock => {
            if !base.is_empty() && !def.base_url.is_empty() && base != def.base_url {
                // A user-provided gateway can speak OpenAI chat on our behalf.
                return Ok(Box::new(
                    OpenAiCompatibleProvider::new(
                        def.id,
                        &model,
                        &base,
                        &token,
                        config.http_timeout,
                        config.temperature,
                    )
                    .with_auth_header(def.auth_header),
                ));
            }
            bail!(
                "Native AWS Bedrock SigV4 is not implemented yet. \
                 Use an OpenAI-compatible gateway and set BEDROCK_BASE_URL, \
                 or choose another provider with `miniagi setup`."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_openai_tool_schemas() {
        let tools = vec![json!({
            "name": "read",
            "description": "Read a file",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
        })];
        let converted = OpenAiCompatibleProvider::convert_tools(&tools);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0]["type"], "function");
        assert_eq!(converted[0]["function"]["name"], "read");
        assert_eq!(converted[0]["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn passes_images_to_each_transport() {
        let call = ToolCall::new("read", json!({"path": "pixel.png"}));
        let message = Message::tool_with_images(
            &call,
            "Image attached.",
            vec![ImageAttachment::new("image/png", "AAAA", "pixel.png")],
        );

        let openai = OpenAiCompatibleProvider::convert_messages(std::slice::from_ref(&message));
        assert_eq!(openai[0]["role"], "tool");
        assert_eq!(openai[1]["role"], "user");
        assert_eq!(openai[1]["content"][1]["type"], "image_url");
        assert!(openai[1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));

        let anthropic = AnthropicProvider::convert_messages(std::slice::from_ref(&message));
        assert_eq!(anthropic[0]["role"], "user");
        assert_eq!(anthropic[0]["content"][0]["content"][1]["type"], "image");

        let codex = CodexResponsesProvider::convert_messages(&[message]);
        assert_eq!(codex[0]["type"], "function_call_output");
        assert_eq!(codex[1]["content"][1]["type"], "input_image");
    }

    #[test]
    fn user_images_use_content_parts() {
        let message = Message::user_with_images(
            "what is this?",
            vec![ImageAttachment::new("image/jpeg", "BBBB", "photo.jpg")],
        );
        let openai = OpenAiCompatibleProvider::convert_messages(std::slice::from_ref(&message));
        assert_eq!(openai[0]["content"][0]["text"], "what is this?");
        assert_eq!(openai[0]["content"][1]["type"], "image_url");

        let anthropic = AnthropicProvider::convert_messages(&[message]);
        assert_eq!(anthropic[0]["content"][1]["type"], "image");
    }

    #[test]
    fn preserves_tool_call_extra_content() {
        let call = ToolCall {
            id: "call_1".to_string(),
            name: "read".to_string(),
            arguments: json!({"path": "a.txt"}),
            extra_content: Some(json!({"google": {"thought_signature": "sig"}})),
        };
        let encoded = serde_json::to_string(&call).unwrap();
        assert!(encoded.contains("thought_signature"));
        let decoded: ToolCall = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.extra_content.unwrap()["google"]["thought_signature"],
            "sig"
        );

        // Sessions written before this field existed still load.
        let legacy: ToolCall =
            serde_json::from_str(r#"{"id":"a","name":"b","arguments":{}}"#).unwrap();
        assert!(legacy.extra_content.is_none());
    }

    #[test]
    fn recognizes_token_limit_errors() {
        assert!(is_token_limit_error(
            r#"HTTP 413: {"error":{"message":"Request too large for model `openai/gpt-oss-20b`... Limit 8000, Requested 9356"}}"#
        ));
        assert!(is_token_limit_error(
            "provider error: context_length_exceeded: maximum context length is 8192 tokens"
        ));
        assert!(is_token_limit_error("input is too long for this model"));
        assert!(!is_token_limit_error("HTTP 401: invalid api key"));
        assert!(!is_token_limit_error("network error: timed out"));
    }
}
