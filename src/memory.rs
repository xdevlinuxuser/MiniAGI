use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::utils::{
    append_jsonl, atomic_write, now_iso, read_jsonl, read_text, tokenize, truncate,
};

pub const MEMORY_HEADER: &str = r#"# MEMORY

Long-term memory. This file is a human-readable rendering of `memory.jsonl`.

- Add entries with the `remember` tool, `miniagi memory add "..."`, or let
  MiniAGI write them automatically after sessions and dreams.
- Entries are tagged, timestamped, and scored by relevance when recalled.
- Never store secret values here. Store where they live, not what they are.
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub ts: String,
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_importance")]
    pub importance: u8,
    #[serde(default)]
    pub source: String,
}

fn default_importance() -> u8 {
    3
}

impl MemoryEntry {
    fn normalize(&mut self) {
        if self.id.is_empty() {
            self.id = format!("m-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        }
        if self.ts.is_empty() {
            self.ts = now_iso();
        }
        self.importance = self.importance.clamp(1, 5);
        if self.source.is_empty() {
            self.source = "agent".to_string();
        }
        self.tags = self
            .tags
            .iter()
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect();
    }
}

#[derive(Debug, Clone)]
pub struct MemoryStore {
    pub home: PathBuf,
    pub jsonl_path: PathBuf,
    pub markdown_path: PathBuf,
}

impl MemoryStore {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            jsonl_path: home.join("memory.jsonl"),
            markdown_path: home.join("MEMORY.md"),
        }
    }

    pub fn load(&self) -> Vec<MemoryEntry> {
        let mut entries: Vec<MemoryEntry> = read_jsonl::<MemoryEntry>(&self.jsonl_path)
            .into_iter()
            .filter(|entry| !entry.text.trim().is_empty())
            .collect();
        for entry in &mut entries {
            entry.normalize();
        }
        entries
    }

    pub fn add(
        &self,
        text: &str,
        tags: Vec<String>,
        importance: u8,
        source: &str,
    ) -> io::Result<MemoryEntry> {
        let mut text = text.trim().to_string();
        if text.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "memory text is empty"));
        }
        text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut entries = self.load();
        let normalized = text.to_lowercase();
        if let Some(existing) = entries
            .iter_mut()
            .find(|entry| entry.text.to_lowercase() == normalized)
        {
            existing.ts = now_iso();
            existing.importance = existing.importance.max(importance.clamp(1, 5));
            for tag in tags {
                if !tag.is_empty() && !existing.tags.contains(&tag) {
                    existing.tags.push(tag);
                }
            }
            let clone = existing.clone();
            self.rewrite(&entries)?;
            return Ok(clone);
        }
        let mut entry = MemoryEntry {
            id: format!("m-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            ts: now_iso(),
            text,
            tags,
            importance: importance.clamp(1, 5),
            source: source.to_string(),
        };
        entry.normalize();
        append_jsonl(&self.jsonl_path, &entry)?;
        entries.push(entry.clone());
        self.render(&entries)?;
        Ok(entry)
    }

    pub fn forget(&self, entry_id: Option<&str>, query: Option<&str>, limit: usize) -> Vec<MemoryEntry> {
        let mut entries = self.load();
        let mut removed = Vec::new();
        if let Some(id) = entry_id {
            entries.retain(|entry| {
                let matches = entry.id == id || entry.id.ends_with(id);
                if matches {
                    removed.push(entry.clone());
                }
                !matches
            });
        } else if let Some(query) = query {
            let ids: Vec<String> = self
                .recall(query, limit)
                .into_iter()
                .map(|(entry, _)| entry.id)
                .collect();
            entries.retain(|entry| {
                let matches = ids.contains(&entry.id);
                if matches {
                    removed.push(entry.clone());
                }
                !matches
            });
        }
        if !removed.is_empty() {
            let _ = self.rewrite(&entries);
        }
        removed
    }

    pub fn all(&self, limit: Option<usize>) -> Vec<MemoryEntry> {
        let mut entries = self.load();
        entries.sort_by(|a, b| b.ts.cmp(&a.ts));
        if let Some(limit) = limit {
            entries.truncate(limit);
        }
        entries
    }

    pub fn recent(&self, limit: usize) -> Vec<MemoryEntry> {
        self.all(Some(limit))
    }

    pub fn count(&self) -> usize {
        self.load().len()
    }

    pub fn recall(&self, query: &str, limit: usize) -> Vec<(MemoryEntry, f64)> {
        let entries = self.load();
        if entries.is_empty() {
            return Vec::new();
        }
        let query_tokens = tokenize(query);
        let now = Utc::now();
        let mut scored: Vec<(MemoryEntry, f64)> = entries
            .into_iter()
            .map(|entry| {
                let mut haystack = entry.text.clone();
                haystack.push(' ');
                haystack.push_str(&entry.tags.join(" "));
                let entry_tokens = tokenize(&haystack);
                let overlap = if query_tokens.is_empty() {
                    0
                } else {
                    query_tokens.intersection(&entry_tokens).count()
                } as f64;
                let recency = DateTime::parse_from_rfc3339(&entry.ts)
                    .map(|ts| {
                        let days = (now - ts.with_timezone(&Utc)).num_seconds().max(0) as f64 / 86_400.0;
                        (1.0 - days / 120.0).max(0.0)
                    })
                    .unwrap_or(0.0);
                let score = overlap * 4.0 + (entry.importance as f64) * 0.5 + recency;
                (entry, score)
            })
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        if !query_tokens.is_empty() {
            let matched: Vec<(MemoryEntry, f64)> = scored
                .iter()
                .filter(|(_, score)| *score > 1.0)
                .cloned()
                .collect();
            if !matched.is_empty() {
                return matched.into_iter().take(limit).collect();
            }
        }
        scored.into_iter().take(limit).collect()
    }

    pub fn render_line(entry: &MemoryEntry) -> String {
        let date = entry.ts.chars().take(10).collect::<String>();
        let tags = if entry.tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", entry.tags.join(", "))
        };
        format!("- `{}` **{}**{} {}", entry.id, date, tags, entry.text)
    }

    pub fn render_markdown(&self, entries: &[MemoryEntry]) -> String {
        let mut parts = vec![
            MEMORY_HEADER.trim_end().to_string(),
            String::new(),
            format!("_Entries: {} · updated {}_", entries.len(), now_iso()),
            String::new(),
        ];
        if entries.is_empty() {
            parts.push("_No memories yet._".to_string());
        } else {
            let mut sorted = entries.to_vec();
            sorted.sort_by(|a, b| b.ts.cmp(&a.ts));
            for entry in &sorted {
                parts.push(Self::render_line(entry));
            }
        }
        parts.push(String::new());
        parts.join("\n")
    }

    pub fn prompt_block(&self, query: &str, limit: usize, max_chars: usize) -> String {
        let mut chosen: Vec<MemoryEntry> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if !query.is_empty() {
            for (entry, _) in self.recall(query, 8) {
                if seen.insert(entry.id.clone()) {
                    chosen.push(entry);
                }
            }
        }
        for entry in self.recent(limit) {
            if seen.insert(entry.id.clone()) {
                chosen.push(entry);
            }
        }
        if chosen.is_empty() {
            return "_No long-term memories yet._".to_string();
        }
        let lines: Vec<String> = chosen
            .into_iter()
            .take(limit)
            .map(|entry| {
                let tags = if entry.tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", entry.tags.join(", "))
                };
                let date: String = entry.ts.chars().take(10).collect();
                format!("- ({}){} {}", date, tags, entry.text)
            })
            .collect();
        truncate(&lines.join("\n"), max_chars)
    }

    fn rewrite(&self, entries: &[MemoryEntry]) -> io::Result<()> {
        let mut jsonl = String::new();
        for entry in entries {
            jsonl.push_str(&serde_json::to_string(entry).unwrap_or_else(|_| "{}".to_string()));
            jsonl.push('\n');
        }
        atomic_write(&self.jsonl_path, &jsonl)?;
        self.render(entries)
    }

    fn render(&self, entries: &[MemoryEntry]) -> io::Result<()> {
        atomic_write(&self.markdown_path, &self.render_markdown(entries))
    }
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new(Path::new("."))
    }
}

pub fn load_memory_text(path: &Path) -> Option<String> {
    if path.exists() {
        read_text(path, None).ok()
    } else {
        let _ = fs::metadata(path);
        None
    }
}

pub fn local_today() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}
