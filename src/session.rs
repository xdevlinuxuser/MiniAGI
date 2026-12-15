use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::utils::{append_jsonl, atomic_write, now_iso, read_jsonl, slugify, stamp_id};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
    /// Provider-specific metadata that must be echoed back verbatim on the next
    /// turn. Gemini 3, for example, returns a `thought_signature` here and
    /// rejects tool loops that drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_content: Option<Value>,
}

impl ToolCall {
    pub fn new(name: &str, arguments: Value) -> Self {
        Self {
            id: format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            name: name.to_string(),
            arguments,
            extra_content: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
    }
}

/// An image attached to a message, stored as base64 so it can be replayed to
/// vision-capable models across turns.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ImageAttachment {
    #[serde(default = "default_image_mime")]
    pub mime: String,
    pub data: String,
    /// Original path (or `screenshot:<tool>`) for display and debugging.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

fn default_image_mime() -> String {
    "image/png".to_string()
}

impl ImageAttachment {
    pub fn new(mime: impl Into<String>, data: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            mime: mime.into(),
            data: data.into(),
            path: path.into(),
        }
    }

    /// `data:<mime>;base64,<payload>` for OpenAI-style image parts.
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime, self.data)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Images the model should see alongside this message (vision input).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    /// Local timestamp for transcript rendering. Older session files may omit it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ts: String,
}

impl Message {
    pub fn user(content: &str) -> Self {
        Self {
            role: "user".to_string(),
            content: content.to_string(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            images: Vec::new(),
            ts: now_iso(),
        }
    }

    pub fn user_with_images(content: &str, images: Vec<ImageAttachment>) -> Self {
        let mut message = Self::user(content);
        message.images = images;
        message
    }

    pub fn assistant(content: &str, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.to_string(),
            tool_calls,
            tool_call_id: None,
            name: None,
            images: Vec::new(),
            ts: now_iso(),
        }
    }

    pub fn tool(call: &ToolCall, content: &str) -> Self {
        Self::tool_with_images(call, content, Vec::new())
    }

    pub fn tool_with_images(call: &ToolCall, content: &str, images: Vec<ImageAttachment>) -> Self {
        Self {
            role: "tool".to_string(),
            content: content.to_string(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call.id.clone()),
            name: Some(call.name.clone()),
            images,
            ts: now_iso(),
        }
    }

    pub fn text_only(&self) -> bool {
        self.role == "assistant" && self.tool_calls.is_empty() && !self.content.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Todo {
    #[serde(default)]
    pub text: String,
    #[serde(default = "pending_status")]
    pub status: String,
}

fn pending_status() -> String {
    "pending".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub title: String,
    pub created: String,
    pub updated: String,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub todos: Vec<Todo>,
    /// File name (under `<home>/history`) for the human-readable transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_file: Option<String>,
    /// Deterministic digest of context that was compacted out of the live window.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context_summary: String,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub dir: Option<PathBuf>,
    pub meta: SessionMeta,
    pub messages: Vec<Message>,
}

impl Session {
    pub fn ephemeral() -> Self {
        let now = now_iso();
        Self {
            id: "ephemeral".to_string(),
            dir: None,
            meta: SessionMeta {
                id: "ephemeral".to_string(),
                title: "ephemeral subagent".to_string(),
                created: now.clone(),
                updated: now,
                provider: String::new(),
                model: String::new(),
                usage: Usage::default(),
                todos: Vec::new(),
                history_file: None,
                context_summary: String::new(),
            },
            messages: Vec::new(),
        }
    }

    pub fn push(&mut self, message: Message) -> io::Result<()> {
        if let Some(dir) = &self.dir {
            append_jsonl(&dir.join("messages.jsonl"), &message)?;
        }
        self.messages.push(message);
        self.meta.updated = now_iso();
        Ok(())
    }

    pub fn save_meta(&mut self) -> io::Result<()> {
        self.meta.updated = now_iso();
        if let Some(dir) = &self.dir {
            let text =
                serde_json::to_string_pretty(&self.meta).unwrap_or_else(|_| "{}".to_string());
            atomic_write(&dir.join("meta.json"), &(text + "\n"))?;
        }
        Ok(())
    }

    /// Rewrite the full message log, used after undo/retry rewinds the conversation.
    pub fn rewrite_messages(&self) -> io::Result<()> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        let mut text = String::new();
        for message in &self.messages {
            let line = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string());
            text.push_str(&line);
            text.push('\n');
        }
        atomic_write(&dir.join("messages.jsonl"), &text)
    }

    pub fn set_todos(&mut self, todos: Vec<Todo>) {
        self.meta.todos = todos;
    }

    pub fn summary_line(&self) -> String {
        format!(
            "{}  {}  ({} messages, {})",
            self.meta.id,
            truncate_title(&self.meta.title, 48),
            self.messages.len(),
            self.meta.provider
        )
    }
}

fn truncate_title(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        text.chars()
            .take(limit.saturating_sub(1))
            .collect::<String>()
            + "…"
    }
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    pub home: PathBuf,
}

impl SessionStore {
    pub fn new(home: &Path) -> Self {
        let store = Self {
            home: home.to_path_buf(),
        };
        let _ = fs::create_dir_all(store.sessions_dir());
        let _ = crate::history::ensure_dir(home);
        store
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.home.join("sessions")
    }

    pub fn create(&self, title: &str, provider: &str, model: &str) -> io::Result<Session> {
        let slug = slugify(title, 32);
        let id = format!("{}-{}", stamp_id(), slug);
        let dir = self.sessions_dir().join(&id);
        fs::create_dir_all(&dir)?;
        let now = now_iso();
        let meta = SessionMeta {
            id: id.clone(),
            title: if title.trim().is_empty() {
                "untitled session".to_string()
            } else {
                title.trim().to_string()
            },
            created: now.clone(),
            updated: now.clone(),
            provider: provider.to_string(),
            model: model.to_string(),
            usage: Usage::default(),
            todos: Vec::new(),
            history_file: Some(crate::history::unique_transcript_name(&self.home, &now)),
            context_summary: String::new(),
        };
        let session = Session {
            id,
            dir: Some(dir),
            meta,
            messages: Vec::new(),
        };
        let mut session = session;
        session.save_meta()?;
        Ok(session)
    }

    pub fn list(&self) -> Vec<SessionMeta> {
        let mut metas: Vec<SessionMeta> = Vec::new();
        if let Ok(entries) = fs::read_dir(self.sessions_dir()) {
            for entry in entries.flatten() {
                let path = entry.path().join("meta.json");
                if let Ok(text) = fs::read_to_string(path) {
                    if let Ok(meta) = serde_json::from_str::<SessionMeta>(&text) {
                        metas.push(meta);
                    }
                }
            }
        }
        metas.sort_by(|a, b| b.updated.cmp(&a.updated));
        metas
    }

    /// Resolve a session id (or unique prefix) to its directory.
    pub fn resolve_dir(&self, id: &str) -> io::Result<PathBuf> {
        if id.trim().is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid session id '{id}'"),
            ));
        }
        let exact = self.sessions_dir().join(id);
        if exact.is_dir() {
            return Ok(exact);
        }
        if let Ok(entries) = fs::read_dir(self.sessions_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with(id) && entry.path().is_dir() {
                    return Ok(entry.path());
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("session '{id}' not found"),
        ))
    }

    /// Permanently remove a session directory. Returns its meta so callers
    /// can clean up the human-readable transcript too.
    pub fn delete(&self, id: &str) -> io::Result<SessionMeta> {
        let dir = self.resolve_dir(id)?;
        let meta_text = fs::read_to_string(dir.join("meta.json"))?;
        let meta: SessionMeta = serde_json::from_str(&meta_text)?;
        fs::remove_dir_all(&dir)?;
        Ok(meta)
    }

    pub fn load(&self, id: &str) -> io::Result<Session> {
        let dir = self.resolve_dir(id)?;
        let meta_text = fs::read_to_string(dir.join("meta.json"))?;
        let meta: SessionMeta = serde_json::from_str(&meta_text)?;
        let messages = read_jsonl::<Message>(&dir.join("messages.jsonl"));
        Ok(Session {
            id: meta.id.clone(),
            dir: Some(dir),
            meta,
            messages,
        })
    }

    pub fn latest(&self) -> Option<Session> {
        let metas = self.list();
        metas.first().and_then(|meta| self.load(&meta.id).ok())
    }
}
