use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::utils::{
    append_jsonl, atomic_write, now_iso, read_jsonl, read_text, tokenize, truncate,
};

/// Memory is split into layers so retrieval can prefer the right kind of
/// knowledge for the current moment instead of dumping everything at once.
pub const MEMORY_KINDS: &[&str] = &[
    "episodic",
    "semantic",
    "procedural",
    "reflective",
    "working",
];

fn default_kind() -> String {
    "semantic".to_string()
}

pub fn normalize_kind(kind: &str) -> String {
    let kind = kind.trim().to_ascii_lowercase();
    match kind.as_str() {
        "episode" | "episodes" | "experience" | "task" => "episodic".to_string(),
        "fact" | "facts" | "knowledge" => "semantic".to_string(),
        "procedure" | "procedures" | "skill" | "howto" => "procedural".to_string(),
        "lesson" | "lessons" | "reflection" | "insight" | "failure" => "reflective".to_string(),
        "now" | "context" | "temp" | "temporary" => "working".to_string(),
        other if MEMORY_KINDS.contains(&other) => other.to_string(),
        _ => "semantic".to_string(),
    }
}

fn kind_weight(kind: &str) -> f64 {
    match kind {
        "procedural" => 0.9,
        "reflective" => 0.7,
        "episodic" => 0.4,
        "working" => 0.0,
        _ => 0.2,
    }
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        intersection / union
    }
}

/// Two memories are near-duplicates when their token sets largely overlap.
/// This catches rephrasings that exact string equality misses.
fn near_duplicate(a: &str, b: &str) -> bool {
    let a_tokens = tokenize(a);
    let b_tokens = tokenize(b);
    if a_tokens.is_empty() || b_tokens.is_empty() {
        return a.trim().eq_ignore_ascii_case(b.trim());
    }
    let similarity = jaccard(&a_tokens, &b_tokens);
    if similarity >= 0.82 {
        return true;
    }
    // One memory may be a short summary of a longer one.
    let smaller = a_tokens.len().min(b_tokens.len()) as f64;
    let containment = a_tokens.intersection(&b_tokens).count() as f64 / smaller;
    containment >= 0.9 && similarity >= 0.5
}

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
    /// episodic | semantic | procedural | reflective | working
    #[serde(default = "default_kind")]
    pub kind: String,
    /// How often this memory has been reinforced or retrieved.
    #[serde(default)]
    pub hits: u32,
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
        self.kind = normalize_kind(&self.kind);
        self.tags = self
            .tags
            .iter()
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect();
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct MemoryStats {
    pub total: usize,
    pub by_kind: BTreeMap<String, usize>,
    pub average_importance: f64,
    pub tagged: usize,
    pub reinforced: usize,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ConsolidationReport {
    pub before: usize,
    pub after: usize,
    pub merged: usize,
    pub removed: usize,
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
        self.add_typed(text, tags, importance, source, "semantic")
    }

    /// Add a memory in a specific layer. Near-duplicates are merged instead of
    /// appended, so repeated reflections do not flood the store.
    pub fn add_typed(
        &self,
        text: &str,
        tags: Vec<String>,
        importance: u8,
        source: &str,
        kind: &str,
    ) -> io::Result<MemoryEntry> {
        let mut text = text.trim().to_string();
        if text.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "memory text is empty",
            ));
        }
        text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let kind = normalize_kind(kind);
        let mut entries = self.load();
        let normalized = text.to_lowercase();
        let mut duplicate = entries
            .iter()
            .position(|entry| entry.text.to_lowercase() == normalized);
        if duplicate.is_none() {
            duplicate = entries
                .iter()
                .position(|entry| entry.kind == kind && near_duplicate(&entry.text, &text));
        }
        if let Some(index) = duplicate {
            let existing = &mut entries[index];
            // Keep the more informative phrasing when one memory is a summary.
            if text.chars().count() > existing.text.chars().count() * 3 / 2 {
                existing.text = text;
            }
            existing.ts = now_iso();
            existing.importance = existing.importance.max(importance.clamp(1, 5));
            existing.kind = kind;
            existing.hits = existing.hits.saturating_add(1);
            for tag in tags {
                let tag = tag.trim().to_string();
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
            kind,
            hits: 0,
        };
        entry.normalize();
        append_jsonl(&self.jsonl_path, &entry)?;
        entries.push(entry.clone());
        self.render(&entries)?;
        Ok(entry)
    }

    pub fn forget(
        &self,
        entry_id: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> Vec<MemoryEntry> {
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
        self.recall_filtered(query, limit, None)
    }

    /// Context-aware retrieval with an optional layer filter. Higher-scoring
    /// memories win; when nothing clears the relevance floor we fall back to
    /// recency so the call is still useful.
    pub fn recall_filtered(
        &self,
        query: &str,
        limit: usize,
        kinds: Option<&[String]>,
    ) -> Vec<(MemoryEntry, f64)> {
        let entries = self.load();
        if entries.is_empty() {
            return Vec::new();
        }
        let wanted: Option<HashSet<String>> = kinds.map(|kinds| {
            kinds
                .iter()
                .map(|kind| normalize_kind(kind))
                .collect::<HashSet<_>>()
        });
        let query_tokens = tokenize(query);
        let now = Utc::now();
        let mut scored: Vec<(MemoryEntry, f64)> = entries
            .into_iter()
            .filter(|entry| {
                wanted
                    .as_ref()
                    .map(|wanted| wanted.contains(&entry.kind))
                    .unwrap_or(true)
            })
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
                        let days =
                            (now - ts.with_timezone(&Utc)).num_seconds().max(0) as f64 / 86_400.0;
                        (1.0 - days / 120.0).max(0.0)
                    })
                    .unwrap_or(0.0);
                // Repeatedly reinforced memories rank a little higher.
                let reinforcement = (entry.hits as f64 + 1.0).ln() * 0.35;
                let score = overlap * 4.0
                    + (entry.importance as f64) * 0.5
                    + recency
                    + kind_weight(&entry.kind)
                    + reinforcement;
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

    pub fn stats(&self) -> MemoryStats {
        let entries = self.load();
        let mut by_kind = BTreeMap::new();
        let mut importance_sum = 0u64;
        let mut tagged = 0usize;
        let mut reinforced = 0usize;
        for entry in &entries {
            *by_kind.entry(entry.kind.clone()).or_insert(0) += 1;
            importance_sum += entry.importance as u64;
            if !entry.tags.is_empty() {
                tagged += 1;
            }
            if entry.hits > 0 {
                reinforced += 1;
            }
        }
        MemoryStats {
            total: entries.len(),
            by_kind,
            average_importance: if entries.is_empty() {
                0.0
            } else {
                importance_sum as f64 / entries.len() as f64
            },
            tagged,
            reinforced,
        }
    }

    /// Merge duplicate and near-duplicate memories, keeping the most
    /// informative text and the strongest metadata. Rewrites the store only
    /// when something actually changed.
    pub fn consolidate(&self) -> io::Result<ConsolidationReport> {
        let mut entries = self.load();
        let before = entries.len();
        if before < 2 {
            return Ok(ConsolidationReport {
                before,
                after: before,
                merged: 0,
                removed: 0,
            });
        }
        // Newest first so recent phrasing wins ties.
        entries.sort_by(|a, b| b.ts.cmp(&a.ts));
        let mut kept: Vec<MemoryEntry> = Vec::new();
        let mut merged = 0usize;
        for entry in entries {
            let mut absorbed = false;
            for existing in kept.iter_mut() {
                if existing.kind == entry.kind && near_duplicate(&existing.text, &entry.text) {
                    if entry.text.chars().count() > existing.text.chars().count() * 3 / 2 {
                        existing.text = entry.text.clone();
                    }
                    existing.importance = existing.importance.max(entry.importance);
                    existing.hits = existing.hits.saturating_add(entry.hits).saturating_add(1);
                    for tag in &entry.tags {
                        if !tag.is_empty() && !existing.tags.contains(tag) {
                            existing.tags.push(tag.clone());
                        }
                    }
                    if entry.ts > existing.ts {
                        existing.ts = entry.ts.clone();
                    }
                    merged += 1;
                    absorbed = true;
                    break;
                }
            }
            if !absorbed {
                kept.push(entry);
            }
        }
        let removed = before.saturating_sub(kept.len());
        if merged > 0 {
            self.rewrite(&kept)?;
        }
        Ok(ConsolidationReport {
            before,
            after: kept.len(),
            merged,
            removed,
        })
    }

    pub fn render_line(entry: &MemoryEntry) -> String {
        let date = entry.ts.chars().take(10).collect::<String>();
        let tags = if entry.tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", entry.tags.join(", "))
        };
        format!(
            "- `{}` **{}** ({}){} {}",
            entry.id, date, entry.kind, tags, entry.text
        )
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
            // Relevant memories first, then recent ones that were not already
            // pulled in. Working memory is session-scoped, so keep it out of
            // the long-term block.
            let kinds = vec![
                "episodic".to_string(),
                "semantic".to_string(),
                "procedural".to_string(),
                "reflective".to_string(),
            ];
            for (entry, _) in self.recall_filtered(query, 8, Some(&kinds)) {
                if seen.insert(entry.id.clone()) {
                    chosen.push(entry);
                }
            }
        }
        for entry in self.recent(limit) {
            if entry.kind == "working" {
                continue;
            }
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
                format!("- ({}) [{}]{} {}", date, entry.kind, tags, entry.text)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (MemoryStore, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("miniagi-memory-{}", crate::utils::random_u32()));
        fs::create_dir_all(&dir).unwrap();
        (MemoryStore::new(&dir), dir)
    }

    #[test]
    fn typed_memories_are_retrievable_by_layer() {
        let (store, dir) = store();
        store
            .add_typed(
                "Deploy uses the staging bucket",
                vec![],
                4,
                "test",
                "semantic",
            )
            .unwrap();
        store
            .add_typed(
                "When cargo test fails, read the first error",
                vec![],
                5,
                "test",
                "reflective",
            )
            .unwrap();
        let procedural = store
            .add_typed(
                "Run cargo fmt before committing",
                vec![],
                4,
                "test",
                "procedural",
            )
            .unwrap();
        assert_eq!(procedural.kind, "procedural");

        let only = vec!["reflective".to_string()];
        let results = store.recall_filtered("cargo error", 5, Some(&only));
        assert_eq!(results.len(), 1);
        assert!(results[0].0.text.contains("first error"));

        let stats = store.stats();
        assert_eq!(stats.total, 3);
        assert_eq!(stats.by_kind.get("procedural"), Some(&1));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn near_duplicates_merge_instead_of_piling_up() {
        let (store, dir) = store();
        store
            .add_typed(
                "The project builds with cargo build --release",
                vec!["build".to_string()],
                3,
                "test",
                "semantic",
            )
            .unwrap();
        store
            .add_typed(
                "The project builds with cargo build --release",
                vec!["rust".to_string()],
                5,
                "test",
                "semantic",
            )
            .unwrap();
        let entries = store.load();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].importance, 5);
        assert!(entries[0].tags.contains(&"rust".to_string()));
        assert!(entries[0].hits >= 1);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn consolidation_removes_duplicates() {
        let (store, dir) = store();
        // Bypass near-duplicate merging by writing different layers, then
        // consolidate with a matching kind by rewriting the file directly.
        store
            .add_typed("alpha beta gamma delta", vec![], 3, "test", "semantic")
            .unwrap();
        let mut entries = store.load();
        let mut duplicate = entries[0].clone();
        duplicate.id = "m-duplicate".to_string();
        duplicate.text = "alpha beta gamma delta epsilon".to_string();
        entries.push(duplicate);
        store.rewrite(&entries).unwrap();
        assert_eq!(store.count(), 2);
        let report = store.consolidate().unwrap();
        assert_eq!(report.before, 2);
        assert_eq!(report.after, 1);
        assert_eq!(store.count(), 1);
        fs::remove_dir_all(dir).ok();
    }
}
