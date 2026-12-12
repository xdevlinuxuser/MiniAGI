//! Model discovery and caching.
//!
//! Onboarding asks a provider for its model list (`/models`, Gemini's
//! `v1beta/models`, or Ollama's `/api/tags`) and stores the result in
//! `~/.miniagi/models_cache.json`. When a provider has no list endpoint, or the
//! request fails, the catalog's static fallback list is used so the agent still
//! works offline.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::auth::{self, Credential};
use crate::providers::{ModelsSource, ProviderDef};
use crate::secrets::Secrets;
use crate::utils::{atomic_write, now_iso, truncate};

pub const CACHE_FILE: &str = "models_cache.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelCache {
    pub updated: String,
    #[serde(default)]
    pub providers: BTreeMap<String, Vec<String>>,
}

impl ModelCache {
    pub fn load(home: &Path) -> Self {
        let path = cache_path(home);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        let path = cache_path(home);
        let text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        atomic_write(&path, &(text + "\n"))
    }

    pub fn get(&self, provider: &str) -> Option<&Vec<String>> {
        self.providers.get(provider)
    }
}

pub fn cache_path(home: &Path) -> PathBuf {
    home.join(CACHE_FILE)
}

/// Static models from the catalog.
pub fn fallback(def: &ProviderDef) -> Vec<String> {
    let mut models = Vec::new();
    if !def.default_model.is_empty() {
        models.push(def.default_model.to_string());
    }
    for model in def.fallback_models {
        if !model.is_empty() && !models.iter().any(|existing| existing == model) {
            models.push((*model).to_string());
        }
    }
    models
}

/// Maker/model families that cannot serve a chat completion with tools.
/// Providers such as Groq list speech-to-text, TTS, guard, and embedding
/// models on the same `/models` endpoint, so they must not appear in the
/// chat model picker.
const NON_CHAT_MARKERS: &[&str] = &[
    "whisper",
    "prompt-guard",
    "orpheus",
    "playai",
    "playht",
    "tts",
    "text-to-speech",
    "text-embedding",
    "embedding",
    "rerank",
    "moderation",
    "dall-e",
    "gpt-image",
    "stable-diffusion",
    "sdxl",
    "flux-",
    "transcribe",
];

pub fn is_chat_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    !NON_CHAT_MARKERS.iter().any(|marker| id.contains(marker))
}

/// Drop non-chat models while keeping the original list if a provider uses
/// names we do not recognize; an empty picker is worse than an odd entry.
pub fn filter_chat(models: &[String]) -> Vec<String> {
    let kept: Vec<String> = models
        .iter()
        .filter(|model| is_chat_model(model))
        .cloned()
        .collect();
    if kept.is_empty() {
        models.to_vec()
    } else {
        kept
    }
}

/// Cached models if present, otherwise the static fallback.
pub fn list(home: &Path, def: &ProviderDef) -> Vec<String> {
    let cache = ModelCache::load(home);
    match cache.get(def.id) {
        Some(models) if !models.is_empty() => filter_chat(models),
        _ => fallback(def),
    }
}

/// Fetch and cache the provider's model list. Falls back to the static list but
/// still returns an error only if the fallback is empty.
pub fn sync(
    home: &Path,
    def: &ProviderDef,
    secrets: &Secrets,
    base_override: Option<&str>,
    timeout: u64,
) -> Result<Vec<String>> {
    let credential = auth::resolve(def, secrets);
    let base = base_override
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .or_else(|| base_from_env(def))
        .unwrap_or_else(|| def.base_url.to_string());

    if base.is_empty() && def.models_source != ModelsSource::Gemini {
        let models = fallback(def);
        if models.is_empty() {
            bail!(
                "provider '{}' needs a base URL before models can be discovered",
                def.id
            );
        }
        store(home, def.id, &models)?;
        return Ok(models);
    }

    let fetched = match def.models_source {
        ModelsSource::None => Ok(Vec::new()),
        ModelsSource::OpenAi => fetch_openai(&base, def, credential.as_ref(), timeout),
        ModelsSource::Anthropic => fetch_anthropic(&base, credential.as_ref(), timeout),
        ModelsSource::Gemini => fetch_gemini(&base, credential.as_ref(), timeout),
        ModelsSource::Ollama => fetch_ollama(&base, timeout),
    };

    let models = match fetched {
        Ok(models) if !models.is_empty() => filter_chat(&models),
        Ok(_) => fallback(def),
        Err(error) => {
            let models = fallback(def);
            if models.is_empty() {
                return Err(error);
            }
            models
        }
    };
    store(home, def.id, &models)?;
    Ok(models)
}

fn store(home: &Path, provider: &str, models: &[String]) -> Result<()> {
    let mut cache = ModelCache::load(home);
    cache.updated = now_iso();
    cache
        .providers
        .insert(provider.to_string(), models.to_vec());
    cache.save(home).context("failed to save models cache")
}

fn base_from_env(def: &ProviderDef) -> Option<String> {
    for name in def.base_url_env {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn get_json(url: &str, headers: &[(String, String)], timeout: u64) -> Result<Value> {
    let mut request = ureq::get(url)
        .set("Accept", "application/json")
        .set("User-Agent", "MiniAGI/0.1")
        .timeout(Duration::from_secs(timeout));
    for (key, value) in headers {
        request = request.set(key, value);
    }
    match request.call() {
        Ok(response) => response
            .into_json::<Value>()
            .context("model list endpoint returned invalid JSON"),
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            bail!("HTTP {code}: {}", truncate(&body, 500))
        }
        Err(ureq::Error::Transport(error)) => bail!("network error: {error}"),
    }
}

fn bearer(credential: Option<&Credential>, def: &ProviderDef) -> Vec<(String, String)> {
    let Some(credential) = credential else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    if def.auth_header.eq_ignore_ascii_case("api-key") {
        headers.push((def.auth_header.to_string(), credential.token.clone()));
    } else {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {}", credential.token),
        ));
    }
    headers.extend(credential.headers.iter().cloned());
    headers
}

fn models_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    format!("{base}/models")
}

fn fetch_openai(
    base: &str,
    def: &ProviderDef,
    credential: Option<&Credential>,
    timeout: u64,
) -> Result<Vec<String>> {
    let value = get_json(&models_url(base), &bearer(credential, def), timeout)?;
    Ok(parse_openai_models(&value))
}

fn parse_openai_models(value: &Value) -> Vec<String> {
    let Some(items) = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut models = Vec::new();
    for item in items {
        let id = match item {
            Value::String(id) => Some(id.as_str()),
            Value::Object(_) => item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str),
            _ => None,
        };
        if let Some(id) = id {
            push_model(&mut models, id);
        }
    }
    models
}

fn fetch_anthropic(
    base: &str,
    credential: Option<&Credential>,
    timeout: u64,
) -> Result<Vec<String>> {
    let mut models = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..10 {
        let mut url = models_url(base);
        if let Some(after) = &after {
            url.push_str(&format!("?after_id={after}"));
        }
        let mut headers = Vec::new();
        match credential {
            Some(credential) if credential.oauth || credential.token.starts_with("sk-ant-oat") => {
                headers.push((
                    "Authorization".to_string(),
                    format!("Bearer {}", credential.token),
                ));
            }
            Some(credential) => {
                headers.push(("x-api-key".to_string(), credential.token.clone()));
            }
            None => {}
        }
        headers.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
        let value = get_json(&url, &headers, timeout)?;
        if let Some(items) = value.get("data").and_then(Value::as_array) {
            for item in items {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    push_model(&mut models, id);
                }
            }
        }
        let has_more = value
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !has_more {
            break;
        }
        after = value
            .get("last_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        if after.is_none() {
            break;
        }
    }
    Ok(models)
}

fn fetch_gemini(base: &str, credential: Option<&Credential>, timeout: u64) -> Result<Vec<String>> {
    let mut url = base.trim_end_matches('/').to_string();
    if let Some(stripped) = url.strip_suffix("/openai") {
        url = stripped.to_string();
    }
    let url = format!("{url}/models");
    let cred = credential;
    let mut headers = Vec::new();
    let url = match cred {
        Some(credential) if !credential.oauth => {
            let separator = if url.contains('?') { '&' } else { '?' };
            format!("{url}{separator}key={}", credential.token)
        }
        Some(credential) => {
            headers.push((
                "Authorization".to_string(),
                format!("Bearer {}", credential.token),
            ));
            url
        }
        None => url,
    };
    let value = get_json(&url, &headers, timeout)?;
    let mut models = Vec::new();
    if let Some(items) = value.get("models").and_then(Value::as_array) {
        for item in items {
            let supported = item
                .get("supportedGenerationMethods")
                .and_then(Value::as_array)
                .map(|methods| {
                    methods
                        .iter()
                        .any(|method| method.as_str() == Some("generateContent"))
                })
                .unwrap_or(true);
            if !supported {
                continue;
            }
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                push_model(&mut models, name.strip_prefix("models/").unwrap_or(name));
            }
        }
    }
    Ok(models)
}

fn fetch_ollama(base: &str, timeout: u64) -> Result<Vec<String>> {
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    let value = get_json(&format!("{base}/api/tags"), &[], timeout)?;
    let mut models = Vec::new();
    if let Some(items) = value.get("models").and_then(Value::as_array) {
        for item in items {
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                push_model(&mut models, name);
            }
        }
    }
    Ok(models)
}

fn push_model(models: &mut Vec<String>, id: &str) {
    let id = id.trim();
    if id.is_empty() {
        return;
    }
    if !models.iter().any(|existing| existing == id) {
        models.push(id.to_string());
    }
}

/// Choose a sensible default from a list.
pub fn preferred(models: &[String], def: &ProviderDef) -> Option<String> {
    if !def.default_model.is_empty() && models.iter().any(|model| model == def.default_model) {
        return Some(def.default_model.to_string());
    }
    // The catalog default may be unavailable on this account. Prefer a
    // generally capable chat family instead of blindly taking list order.
    const HINTS: &[&str] = &[
        "gpt-oss-20b",
        "gpt-oss-120b",
        "llama-3.3-70b",
        "llama-3.1-8b",
        "qwen",
        "deepseek",
        "mistral",
        "command",
        "gemma",
        "llama",
    ];
    for hint in HINTS {
        if let Some(model) = models
            .iter()
            .find(|model| model.to_ascii_lowercase().contains(hint))
        {
            return Some(model.clone());
        }
    }
    models.first().cloned()
}

pub fn describe_sync(def: &ProviderDef, models: &[String]) -> String {
    format!(
        "{}: {} model(s) — {}",
        def.label,
        models.len(),
        models
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_non_chat_models_but_keeps_chat_models() {
        let models = vec![
            "openai/gpt-oss-20b".to_string(),
            "whisper-large-v3".to_string(),
            "prompt-guard-2-86m".to_string(),
            "text-embedding-3-small".to_string(),
            "playai-tts".to_string(),
            "llama-3.1-8b-instant".to_string(),
        ];
        let kept = filter_chat(&models);
        assert_eq!(
            kept,
            vec![
                "openai/gpt-oss-20b".to_string(),
                "llama-3.1-8b-instant".to_string()
            ]
        );
        assert!(is_chat_model("qwen/qwen3.8-27b"));
        assert!(!is_chat_model("whisper-large-v3-turbo"));
    }

    #[test]
    fn filtering_never_returns_an_empty_picker() {
        let models = vec!["whisper-1".to_string(), "tts-1".to_string()];
        assert_eq!(filter_chat(&models), models);
    }

    #[test]
    fn preferred_skips_unavailable_defaults() {
        let def = crate::providers::find("groq").expect("groq provider");
        let models = vec![
            "some-unlisted-model".to_string(),
            "llama-3.1-8b-instant".to_string(),
        ];
        assert_eq!(
            preferred(&models, def),
            Some("llama-3.1-8b-instant".to_string())
        );
    }
}
