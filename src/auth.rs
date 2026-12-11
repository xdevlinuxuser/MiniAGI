//! Credential resolution for providers.
//!
//! Credentials are never printed. Resolution checks, in order:
//!   1. environment variables / `SECRETS.md` (via [`Secrets`])
//!   2. well-known auth files written by official CLIs (`~/.codex/auth.json`,
//!      `~/.gemini/oauth_creds.json`, `~/.qwen/oauth_creds.json`,
//!      `~/.claude/.credentials.json`, ...)
//!
//! OAuth access tokens imported from those files are used as bearer tokens.
//! MiniAGI does not perform OAuth refresh flows itself; rerun the official CLI
//! or export a fresh token when one expires.

use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::providers::{AuthKind, ProviderDef};
use crate::secrets::Secrets;
use crate::utils::{home_dir, read_text};

#[derive(Debug, Clone)]
pub struct Credential {
    pub token: String,
    /// Human-readable origin such as `env:OPENAI_API_KEY` or a file path.
    pub source: String,
    pub oauth: bool,
    /// Provider-specific headers derived from the credential (e.g. Codex account id).
    pub headers: Vec<(String, String)>,
    /// Optional base URL supplied by the credential source (e.g. Hermes auth state).
    pub base_url: Option<String>,
}

impl Credential {
    pub fn new(token: String, source: String, oauth: bool) -> Self {
        Self {
            token,
            source,
            oauth,
            headers: Vec::new(),
            base_url: None,
        }
    }

    pub fn describe(&self) -> String {
        let kind = if self.oauth { "oauth token" } else { "api key" };
        format!("{kind} from {}", self.source)
    }
}

/// Resolve the best credential for a provider, if one exists.
pub fn resolve(def: &ProviderDef, secrets: &Secrets) -> Option<Credential> {
    for name in def.env_vars {
        if let Some(value) = secrets.get(name) {
            let oauth = def.auth == AuthKind::OAuth
                || name.contains("ACCESS_TOKEN")
                || name.contains("OAUTH");
            let mut credential = Credential::new(value, format!("env:{name}"), oauth);
            if def.id == "openai-codex" {
                credential.headers = codex_account_headers(&credential.token);
            }
            return Some(credential);
        }
    }
    if matches!(def.auth, AuthKind::None) {
        return None;
    }
    let mut credential = import(def)?;
    if def.id == "openai-codex" {
        credential.headers = codex_account_headers(&credential.token);
    }
    Some(credential)
}

/// Try the well-known credential files for a provider.
pub fn import(def: &ProviderDef) -> Option<Credential> {
    let specific = match def.id {
        "openai-codex" => codex_import(),
        "gemini" => gemini_import(),
        "qwen-oauth" => qwen_import(),
        "anthropic" => claude_import(),
        "xai-oauth" => xai_import(),
        _ => None,
    };
    specific.or_else(|| hermes_import(def))
}

pub fn import_hint(def: &ProviderDef) -> Option<&'static str> {
    match def.id {
        "openai-codex" => Some("run `codex login`, then import ~/.codex/auth.json"),
        "gemini" => Some("use an AI Studio API key, or import ~/.gemini/oauth_creds.json"),
        "qwen-oauth" => Some("run the Qwen CLI login, then import ~/.qwen/oauth_creds.json"),
        "anthropic" => Some("export ANTHROPIC_API_KEY, or import ~/.claude/.credentials.json"),
        "xai-oauth" => Some("export XAI_ACCESS_TOKEN or import ~/.xai/auth.json"),
        "nous" => Some("run `hermes auth add nous`, then import ~/.hermes/auth.json"),
        "vertex" => Some("export VERTEX_ACCESS_TOKEN and set VERTEX_BASE_URL"),
        "bedrock" => Some("native SigV4 is not implemented; use an OpenAI-compatible gateway"),
        _ => None,
    }
}

fn candidates(relative: &str) -> Vec<PathBuf> {
    vec![home_dir().join(relative)]
}

fn read_json(path: &Path) -> Option<Value> {
    let text = read_text(path, Some(2 * 1024 * 1024)).ok()?;
    serde_json::from_str(&text).ok()
}

fn codex_import() -> Option<Credential> {
    let paths = [
        candidates(".codex/auth.json"),
        candidates(".config/codex/auth.json"),
        candidates(".config/openai-codex/auth.json"),
    ]
    .concat();
    for path in paths {
        let Some(value) = read_json(&path) else {
            continue;
        };
        let token = value
            .pointer("/tokens/access_token")
            .and_then(Value::as_str)
            .or_else(|| value.get("OPENAI_API_KEY").and_then(Value::as_str))
            .or_else(|| value.get("access_token").and_then(Value::as_str));
        let Some(token) = token else { continue };
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(Credential::new(token, path.display().to_string(), true));
        }
    }
    None
}

fn gemini_import() -> Option<Credential> {
    let json_paths = [
        candidates(".gemini/oauth_creds.json"),
        candidates(".config/gemini/oauth_creds.json"),
    ]
    .concat();
    for path in json_paths {
        let Some(value) = read_json(&path) else {
            continue;
        };
        if let Some(token) = value.get("access_token").and_then(Value::as_str) {
            if !token.trim().is_empty() {
                return Some(Credential::new(
                    token.trim().to_string(),
                    path.display().to_string(),
                    true,
                ));
            }
        }
    }
    // Google Antigravity's `agy` CLI stores a bare OAuth token.
    let raw_paths = [
        candidates(".gemini/antigravity-cli/antigravity-oauth-token"),
        candidates(".gemini/antigravity-oauth-token"),
        candidates(".config/antigravity/antigravity-oauth-token"),
    ]
    .concat();
    for path in raw_paths {
        if let Some(token) = read_raw_token(&path) {
            return Some(Credential::new(token, path.display().to_string(), true));
        }
    }
    None
}

/// Read a token from a file that may be JSON (`access_token`/`token`) or a bare
/// token string, as used by some CLI tools.
fn read_raw_token(path: &Path) -> Option<String> {
    let text = read_text(path, Some(1024 * 1024)).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed).ok()?;
        return value
            .get("access_token")
            .or_else(|| value.get("oauth_token"))
            .or_else(|| value.get("token"))
            .or_else(|| value.get("id_token"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string);
    }
    // Bare token: single line, no whitespace, plausible length.
    if trimmed.len() >= 20 && !trimmed.chars().any(char::is_whitespace) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn qwen_import() -> Option<Credential> {
    for path in candidates(".qwen/oauth_creds.json") {
        let Some(value) = read_json(&path) else {
            continue;
        };
        if let Some(token) = value.get("access_token").and_then(Value::as_str) {
            if !token.trim().is_empty() {
                return Some(Credential::new(
                    token.trim().to_string(),
                    path.display().to_string(),
                    true,
                ));
            }
        }
    }
    None
}

fn claude_import() -> Option<Credential> {
    for path in candidates(".claude/.credentials.json") {
        let Some(value) = read_json(&path) else {
            continue;
        };
        let token = value
            .pointer("/claudeAiOauth/accessToken")
            .and_then(Value::as_str)
            .or_else(|| value.get("accessToken").and_then(Value::as_str));
        let Some(token) = token else { continue };
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(Credential::new(token, path.display().to_string(), true));
        }
    }
    None
}

fn xai_import() -> Option<Credential> {
    let paths = [
        candidates(".xai/auth.json"),
        candidates(".config/xai/auth.json"),
        candidates(".grok/auth.json"),
    ]
    .concat();
    for path in paths {
        let Some(value) = read_json(&path) else {
            continue;
        };
        let token = value
            .pointer("/tokens/access_token")
            .and_then(Value::as_str)
            .or_else(|| value.get("access_token").and_then(Value::as_str));
        let Some(token) = token else { continue };
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(Credential::new(token, path.display().to_string(), true));
        }
    }
    None
}

/// Import credentials that Hermes stored in `~/.hermes/auth.json`.
///
/// This lets MiniAGI reuse an existing Hermes login (Nous device-code OAuth,
/// Codex, xAI, Qwen, ...) without asking the user to paste a token again.
fn hermes_import(def: &ProviderDef) -> Option<Credential> {
    let mut keys: Vec<&str> = vec![def.id];
    match def.id {
        "opencode-zen" => keys.push("opencode"),
        "opencode-go" => keys.push("opencode-go"),
        "vercel" => keys.push("ai-gateway"),
        "kimi" => keys.push("kimi-coding"),
        "zai" => keys.push("glm"),
        "alibaba" => keys.push("dashscope"),
        _ => {}
    }
    let home = home_dir();
    let paths = [
        home.join(".hermes/auth.json"),
        home.join(".config/hermes/auth.json"),
    ];
    for path in paths {
        let Some(value) = read_json(&path) else {
            continue;
        };
        for key in &keys {
            let pool = value
                .get("credential_pool")
                .and_then(|pool| pool.get(*key))
                .and_then(Value::as_array)
                .and_then(|items| items.first());
            let state = value
                .get("providers")
                .and_then(|providers| providers.get(*key));
            let node = pool.or(state);
            if let Some(token) =
                token_from_node(pool, def.id).or_else(|| token_from_node(state, def.id))
            {
                let mut credential = Credential::new(token, path.display().to_string(), true);
                credential.base_url = node.and_then(node_base_url);
                return Some(credential);
            }
        }
    }
    None
}

fn node_base_url(node: &Value) -> Option<String> {
    ["inference_base_url", "base_url"].iter().find_map(|key| {
        node.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

fn token_from_node(node: Option<&Value>, provider: &str) -> Option<String> {
    let node = node?;
    let keys: &[&str] = if provider == "nous" {
        &["agent_key", "api_key", "access_token"]
    } else {
        &["api_key", "secret", "access_token", "token", "agent_key"]
    };
    for key in keys {
        if let Some(token) = node.get(*key).and_then(Value::as_str) {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    None
}

/// Headers derived from a ChatGPT/Codex OAuth JWT.
pub fn codex_account_headers(token: &str) -> Vec<(String, String)> {
    let Some(payload) = jwt_payload(token) else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    if let Some(auth) = payload.get("https://api.openai.com/auth") {
        if let Some(account) = auth.get("chatgpt_account_id").and_then(Value::as_str) {
            headers.push(("ChatGPT-Account-ID".to_string(), account.to_string()));
        }
        let residency = auth
            .get("chatgpt_data_residency")
            .or_else(|| auth.get("chatgpt_compute_residency"))
            .and_then(Value::as_str);
        if let Some(residency) = residency {
            headers.push((
                "x-openai-internal-codex-residency".to_string(),
                residency.to_string(),
            ));
        }
    }
    headers
}

fn jwt_payload(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let bytes = base64url_decode(payload)?;
    serde_json::from_slice(&bytes).ok()
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64url() {
        assert_eq!(base64url_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64url_decode("aGVsbG8=").unwrap(), b"hello");
    }

    #[test]
    fn extracts_codex_account_headers() {
        // {"https://api.openai.com/auth":{"chatgpt_account_id":"acct_123"}}
        let payload = "eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdF8xMjMifX0";
        let token = format!("x.{payload}.y");
        let headers = codex_account_headers(&token);
        assert_eq!(headers[0].0, "ChatGPT-Account-ID");
        assert_eq!(headers[0].1, "acct_123");
    }

    #[test]
    fn reads_hermes_credential_nodes() {
        let node = serde_json::json!({
            "agent_key": "agent-secret",
            "access_token": "portal-secret",
            "inference_base_url": "https://welcome-api.nousresearch.com/v1",
        });
        assert_eq!(
            token_from_node(Some(&node), "nous").as_deref(),
            Some("agent-secret")
        );
        assert_eq!(
            node_base_url(&node).as_deref(),
            Some("https://welcome-api.nousresearch.com/v1")
        );
        // A missing node yields nothing rather than panicking.
        assert!(token_from_node(None, "nous").is_none());
    }

    #[test]
    fn reads_raw_token_files() {
        let dir = std::env::temp_dir().join(format!("miniagi-auth-{}", crate::utils::random_u32()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("token");
        std::fs::write(&raw, "token-value-with-no-spaces-123456\n").unwrap();
        assert_eq!(
            read_raw_token(&raw).as_deref(),
            Some("token-value-with-no-spaces-123456")
        );
        let json = dir.join("token.json");
        std::fs::write(&json, r#"{"access_token":"json-token-value"}"#).unwrap();
        assert_eq!(read_raw_token(&json).as_deref(), Some("json-token-value"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
