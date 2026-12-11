//! Durable lessons learned from real sessions.
//!
//! A lesson is a small, evidence-backed rule for future behavior. Lessons live
//! in `<home>/LESSONS` as one JSON file each, plus a human-readable digest. The
//! deterministic learning pass in `learning.rs` records them after every
//! session, and the system prompt injects the most relevant ones.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::utils::{atomic_write, now_iso, random_u32, slugify, truncate};

pub const LESSON_DIR: &str = "LESSONS";

pub const LESSONS_README: &str = r#"# LESSONS

Lessons learned from real sessions. MiniAGI records these automatically after
every session (a deterministic pass) and, when reflection is enabled, from the
model-assisted reflection pass.

Each lesson is a JSON file named `<id>.json`; `LESSONS.md` is a human-readable
digest. Lessons are injected into the system prompt by relevance, and can be
inspected or edited with the `lesson` tool or `miniagi lessons`.

A good lesson is specific, evidence-backed, and actionable:

- "When `apt-get install` says 'Unable to locate package', run
  `apt-cache search <name>` first; the package may have a different name."
- "This repository's integration tests need `--all-targets`; plain
  `cargo test` misses them."

Never store secrets, tokens, passwords, or large file contents.
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lesson {
    pub id: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_importance")]
    pub importance: u8,
    pub created: String,
    pub updated: String,
    #[serde(default = "default_seen")]
    pub seen: u32,
    #[serde(default)]
    pub source: String,
}

fn default_importance() -> u8 {
    3
}

fn default_seen() -> u32 {
    1
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| token.len() > 2)
        .collect()
}

pub struct LessonStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl LessonStore {
    pub fn new(home: &Path) -> Self {
        Self {
            dir: home.join(LESSON_DIR),
            lock: Mutex::new(()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let readme = self.dir.join("README.md");
        if !readme.exists() {
            atomic_write(&readme, LESSONS_README)?;
        }
        Ok(())
    }

    fn lesson_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn load_all(&self) -> Vec<Lesson> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut lessons: Vec<Lesson> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension().and_then(|value| value.to_str()) != Some("json") {
                    return None;
                }
                let text = fs::read_to_string(path).ok()?;
                serde_json::from_str::<Lesson>(&text).ok()
            })
            .collect();
        lessons.sort_by(|a, b| b.updated.cmp(&a.updated).then(a.title.cmp(&b.title)));
        lessons
    }

    pub fn list(&self) -> Vec<Lesson> {
        self.load_all()
    }

    pub fn count(&self) -> usize {
        self.load_all().len()
    }

    pub fn get(&self, reference: &str) -> Option<Lesson> {
        let reference = reference.trim();
        if reference.is_empty() {
            return None;
        }
        let all = self.load_all();
        if let Some(exact) = all.iter().find(|lesson| lesson.id == reference) {
            return Some(exact.clone());
        }
        if let Some(prefix) = all.iter().find(|lesson| lesson.id.starts_with(reference)) {
            return Some(prefix.clone());
        }
        let wanted = normalize(reference);
        all.into_iter()
            .find(|lesson| normalize(&lesson.title) == wanted)
            .or_else(|| {
                let all = self.load_all();
                all.into_iter()
                    .find(|lesson| normalize(&lesson.title).contains(&wanted))
            })
    }

    /// Add or reinforce a lesson. Duplicate titles are merged, not repeated.
    /// Returns `(lesson, created)`.
    pub fn add(
        &self,
        title: &str,
        body: &str,
        kind: &str,
        tags: Vec<String>,
        importance: u8,
        source: &str,
    ) -> std::io::Result<(Lesson, bool)> {
        let title = title.trim();
        let body = body.trim();
        if title.is_empty() {
            return Err(std::io::Error::other("lesson title is empty"));
        }
        let _guard = self.lock.lock().unwrap_or_else(|error| error.into_inner());
        self.ensure()?;
        let now = now_iso();
        let wanted = normalize(title);
        let existing = self
            .load_all()
            .into_iter()
            .find(|lesson| normalize(&lesson.title) == wanted);
        if let Some(mut lesson) = existing {
            lesson.seen = lesson.seen.saturating_add(1);
            lesson.updated = now;
            lesson.importance = lesson.importance.max(importance.clamp(1, 5));
            if lesson.body.trim().is_empty() || body.len() > lesson.body.len() {
                lesson.body = body.to_string();
            }
            if !kind.trim().is_empty() && lesson.kind != kind {
                lesson.kind = kind.to_string();
            }
            if !source.trim().is_empty() {
                lesson.source = source.to_string();
            }
            for tag in tags {
                let tag = tag.trim().to_string();
                if !tag.is_empty() && !lesson.tags.contains(&tag) {
                    lesson.tags.push(tag);
                }
            }
            self.write(&lesson)?;
            return Ok((lesson, false));
        }

        let id = format!("l-{}-{:04x}", slugify(title, 32), random_u32() & 0xffff);
        let lesson = Lesson {
            id,
            title: title.to_string(),
            body: body.to_string(),
            kind: if kind.trim().is_empty() {
                "observation".to_string()
            } else {
                kind.trim().to_string()
            },
            tags: tags
                .into_iter()
                .map(|tag| tag.trim().to_string())
                .filter(|tag| !tag.is_empty())
                .collect(),
            importance: importance.clamp(1, 5),
            created: now.clone(),
            updated: now,
            seen: 1,
            source: source.to_string(),
        };
        self.write(&lesson)?;
        Ok((lesson, true))
    }

    fn write(&self, lesson: &Lesson) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(lesson).unwrap_or_else(|_| "{}".to_string());
        atomic_write(&self.lesson_path(&lesson.id), &(text + "\n"))?;
        self.write_digest()
    }

    pub fn remove(&self, reference: &str) -> std::io::Result<bool> {
        let _guard = self.lock.lock().unwrap_or_else(|error| error.into_inner());
        let Some(lesson) = self.get(reference) else {
            return Ok(false);
        };
        let path = self.lesson_path(&lesson.id);
        if path.exists() {
            fs::remove_file(path)?;
            self.write_digest()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn clear(&self) -> std::io::Result<usize> {
        let _guard = self.lock.lock().unwrap_or_else(|error| error.into_inner());
        let all = self.load_all();
        let mut removed = 0;
        for lesson in all {
            if fs::remove_file(self.lesson_path(&lesson.id)).is_ok() {
                removed += 1;
            }
        }
        self.write_digest()?;
        Ok(removed)
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<Lesson> {
        let all = self.load_all();
        let words = tokens(query);
        if words.is_empty() {
            return all.into_iter().take(limit.max(1)).collect();
        }
        let mut scored: Vec<(usize, Lesson)> = all
            .into_iter()
            .filter_map(|lesson| {
                let haystack =
                    format!("{} {} {}", lesson.title, lesson.body, lesson.tags.join(" "));
                let haystack = haystack.to_ascii_lowercase();
                let mut score = 0usize;
                for word in &words {
                    if haystack.contains(word) {
                        score += 1;
                    }
                    if lesson.title.to_ascii_lowercase().contains(word) {
                        score += 2;
                    }
                }
                if score == 0 {
                    None
                } else {
                    score += lesson.importance as usize;
                    Some((score, lesson))
                }
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated.cmp(&a.1.updated)));
        scored
            .into_iter()
            .take(limit.max(1))
            .map(|(_, lesson)| lesson)
            .collect()
    }

    pub fn prompt_block(&self, query: &str, limit: usize, max_chars: usize) -> String {
        let lessons = if query.trim().is_empty() {
            self.load_all()
        } else {
            let found = self.search(query, limit);
            if found.is_empty() {
                self.load_all()
            } else {
                found
            }
        };
        let mut out = String::new();
        for lesson in lessons.into_iter().take(limit.max(1)) {
            let line = format!(
                "- [{}] {}: {} (seen {})\n",
                lesson.kind,
                lesson.title,
                truncate(lesson.body.replace('\n', " ").trim(), 320),
                lesson.seen
            );
            if out.chars().count() + line.chars().count() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        if out.is_empty() {
            "none recorded yet".to_string()
        } else {
            out.trim_end().to_string()
        }
    }

    fn write_digest(&self) -> std::io::Result<()> {
        let lessons = self.load_all();
        let mut text = String::from(
            "# LESSONS\n\nAuto-recorded lessons. Each lesson also lives in its own JSON file.\n\n",
        );
        if lessons.is_empty() {
            text.push_str("_No lessons yet._\n");
        }
        for lesson in lessons {
            text.push_str(&format!(
                "## {} · {}\n\nkind: {} · importance: {} · seen: {} · updated: {}\n\n{}\n\n",
                lesson.title,
                lesson.id,
                lesson.kind,
                lesson.importance,
                lesson.seen,
                lesson.updated,
                lesson.body.trim()
            ));
            if !lesson.tags.is_empty() {
                text.push_str(&format!("tags: {}\n\n", lesson.tags.join(", ")));
            }
        }
        atomic_write(&self.dir.join("LESSONS.md"), &text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn lessons_are_recorded_merged_and_reloaded() {
        let temp = TempDir::new().unwrap();
        let store = LessonStore::new(temp.path());

        let (first, created) = store
            .add(
                "Use --all-targets for tests",
                "Plain cargo test misses integration targets in this repo.",
                "procedure",
                vec!["rust".to_string(), "testing".to_string()],
                4,
                "session:one",
            )
            .unwrap();
        assert!(created);
        assert!(store.ensure().is_ok());
        assert!(store.dir().join("LESSONS.md").exists());

        let (again, created) = store
            .add(
                "Use --all-targets for tests",
                "Plain cargo test misses integration targets in this repo. This happened twice.",
                "procedure",
                vec!["rust".to_string()],
                5,
                "session:two",
            )
            .unwrap();
        assert!(!created);
        assert_eq!(again.id, first.id);
        assert_eq!(again.seen, 2);
        assert_eq!(again.importance, 5);

        let reloaded = LessonStore::new(temp.path());
        assert_eq!(reloaded.count(), 1);
        assert!(reloaded.get(&first.id).is_some());
        assert!(reloaded
            .prompt_block("cargo all-targets", 5, 2000)
            .contains("--all-targets"));

        assert!(reloaded.remove(&first.id).unwrap());
        assert_eq!(reloaded.count(), 0);
    }

    #[test]
    fn search_prefers_title_matches() {
        let temp = TempDir::new().unwrap();
        let store = LessonStore::new(temp.path());
        store
            .add(
                "Podman needs the socket",
                "Start the user socket before talking to the API.",
                "failure-recovery",
                vec![],
                3,
                "test",
            )
            .unwrap();
        store
            .add(
                "Use rg for search",
                "ripgrep is faster than grep for large trees.",
                "procedure",
                vec![],
                2,
                "test",
            )
            .unwrap();
        let found = store.search("podman socket", 5);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Podman needs the socket");
    }

    #[test]
    fn clear_removes_all_lessons() {
        let temp = TempDir::new().unwrap();
        let store = LessonStore::new(temp.path());
        store
            .add("One", "body", "observation", vec![], 2, "t")
            .unwrap();
        store
            .add("Two", "body", "observation", vec![], 2, "t")
            .unwrap();
        assert_eq!(store.count(), 2);
        assert_eq!(store.clear().unwrap(), 2);
        assert_eq!(store.count(), 0);
    }
}
