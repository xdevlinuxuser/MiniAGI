use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::utils::{atomic_write, now_iso, read_text, slugify, truncate};

fn frontmatter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)^---\s*\n(.*?)\n---\s*\n?").expect("valid regex"))
}

fn heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^#\s+(.+)$").expect("valid regex"))
}

/// First meaningful paragraph, used as a fallback description when a hand-written
/// skill omits the `description` frontmatter. Written without look-around because
/// the `regex` crate intentionally does not support it.
fn first_paragraph(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        return Some(truncate(trimmed, 180));
    }
    None
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub body: String,
    pub updated: String,
    pub version: u32,
    pub stats: SkillStats,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SkillStats {
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub successes: u32,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub last_used: String,
    #[serde(default)]
    pub last_outcome: String,
}

impl SkillStats {
    pub fn reliability(&self) -> Option<f64> {
        if self.runs == 0 {
            None
        } else {
            Some(self.successes as f64 / self.runs as f64)
        }
    }
}

fn stats_path(skill_path: &Path) -> PathBuf {
    if skill_path.file_name().and_then(|name| name.to_str()) == Some("SKILL.md") {
        skill_path.with_file_name("stats.json")
    } else {
        skill_path.with_extension("stats.json")
    }
}

fn load_stats(path: &Path) -> SkillStats {
    read_text(path, Some(64_000))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct SkillStore {
    pub root: PathBuf,
}

impl SkillStore {
    pub fn new(home: &Path) -> Self {
        let root = home.join("SKILLS");
        let _ = fs::create_dir_all(&root);
        Self { root }
    }

    fn paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let skill = path.join("SKILL.md");
                    if skill.exists() {
                        paths.push(skill);
                    }
                } else if path.extension().and_then(|ext| ext.to_str()) == Some("md")
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(|name| !name.eq_ignore_ascii_case("README.md"))
                        .unwrap_or(false)
                {
                    paths.push(path);
                }
            }
        }
        paths.sort();
        paths
    }

    pub fn list(&self) -> Vec<Skill> {
        let mut skills: Vec<Skill> = self
            .paths()
            .into_iter()
            .filter_map(|path| {
                let text = read_text(&path, None).ok()?;
                let (meta, body) = parse_skill(&text);
                let slug = if path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
                    path.parent()
                        .and_then(|parent| parent.file_name())
                        .and_then(|name| name.to_str())
                        .unwrap_or("skill")
                        .to_string()
                } else {
                    path.file_stem()
                        .and_then(|name| name.to_str())
                        .unwrap_or("skill")
                        .to_string()
                };
                let updated = meta
                    .get("updated")
                    .cloned()
                    .or_else(|| meta.get("created").cloned())
                    .unwrap_or_else(|| {
                        fs::metadata(&path)
                            .ok()
                            .and_then(|meta| meta.modified().ok())
                            .map(|time| format!("{:?}", time))
                            .unwrap_or_default()
                    });
                let version = meta
                    .get("version")
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(1);
                let stats = load_stats(&stats_path(&path));
                Some(Skill {
                    slug,
                    name: meta
                        .get("name")
                        .cloned()
                        .unwrap_or_else(|| "unnamed-skill".to_string()),
                    description: meta.get("description").cloned().unwrap_or_default(),
                    path,
                    body,
                    updated,
                    version,
                    stats,
                })
            })
            .collect();
        skills.sort_by_key(|skill| skill.name.to_lowercase());
        skills
    }

    pub fn get(&self, name: &str) -> Option<Skill> {
        let wanted = name.trim().to_lowercase();
        self.list().into_iter().find(|skill| {
            skill.slug.to_lowercase() == wanted || skill.name.to_lowercase() == wanted
        })
    }

    pub fn index_text(&self, max_chars: usize) -> String {
        let skills = self.list();
        if skills.is_empty() {
            return "_No skills saved yet. Use `learn` to create one._".to_string();
        }
        let lines: Vec<String> = skills
            .iter()
            .map(|skill| {
                let reliability = match skill.stats.reliability() {
                    Some(rate) => format!(" · {:.0}% of {} runs", rate * 100.0, skill.stats.runs),
                    None => " · untested".to_string(),
                };
                format!(
                    "- **{}** v{} — {} (`{}`{})",
                    skill.name,
                    skill.version,
                    if skill.description.is_empty() {
                        "no description"
                    } else {
                        &skill.description
                    },
                    skill.slug,
                    reliability
                )
            })
            .collect();
        truncate(&lines.join("\n"), max_chars)
    }

    pub fn create(
        &self,
        name: &str,
        description: &str,
        body: &str,
        overwrite: bool,
    ) -> io::Result<(PathBuf, bool)> {
        let name = name.trim();
        if name.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "skill name is empty",
            ));
        }
        let slug = slugify(name, 48);
        let directory = self.root.join(&slug);
        let path = directory.join("SKILL.md");
        if path.exists() && !overwrite {
            return Ok((path, false));
        }
        let (created, version) = if path.exists() {
            let old = read_text(&path, None).unwrap_or_default();
            let (meta, _) = parse_skill(&old);
            let created = meta.get("created").cloned().unwrap_or_else(now_iso);
            let version = meta
                .get("version")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(1);
            // Preserve the previous body so a bad edit can be reviewed or restored.
            let archive_dir = directory.join("versions");
            let _ = fs::create_dir_all(&archive_dir);
            let archive = archive_dir.join(format!("v{version}.md"));
            if !archive.exists() {
                let _ = atomic_write(&archive, &old);
            }
            (created, version.saturating_add(1))
        } else {
            (now_iso(), 1)
        };
        let content = format!(
            "---\nname: {}\ndescription: {}\nversion: {}\ncreated: {}\nupdated: {}\n---\n\n{}\n",
            name,
            description.trim(),
            version,
            created,
            now_iso(),
            body.trim()
        );
        atomic_write(&path, &content)?;
        Ok((path, true))
    }

    /// Record whether a skill actually worked. This is what makes reliability
    /// a measured number instead of a guess.
    pub fn record_outcome(&self, name: &str, success: bool, note: &str) -> Option<SkillStats> {
        let skill = self.get(name)?;
        let path = stats_path(&skill.path);
        let mut stats = load_stats(&path);
        stats.runs = stats.runs.saturating_add(1);
        if success {
            stats.successes = stats.successes.saturating_add(1);
            stats.last_outcome = "success".to_string();
        } else {
            stats.failures = stats.failures.saturating_add(1);
            stats.last_outcome = "failure".to_string();
        }
        stats.last_used = now_iso();
        let text = serde_json::to_string_pretty(&stats).unwrap_or_else(|_| "{}".to_string());
        let _ = atomic_write(&path, &(text + "\n"));
        if let Some(home) = self.root.parent() {
            let _ = crate::utils::append_jsonl(
                &home.join("logs").join("skill_runs.jsonl"),
                &serde_json::json!({
                    "ts": stats.last_used,
                    "skill": skill.slug,
                    "name": skill.name,
                    "success": success,
                    "note": truncate(note, 500),
                }),
            );
        }
        Some(stats)
    }

    /// Archived bodies for a skill, newest version first.
    pub fn history(&self, name: &str) -> Vec<PathBuf> {
        let Some(skill) = self.get(name) else {
            return Vec::new();
        };
        let Some(directory) = skill.path.parent() else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = fs::read_dir(directory.join("versions"))
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        paths.sort();
        paths.reverse();
        paths
    }
}

pub fn parse_skill(text: &str) -> (HashMap<String, String>, String) {
    let mut meta = HashMap::new();
    let mut body = text.to_string();
    if let Some(captures) = frontmatter_re().captures(text) {
        for line in captures[1].lines() {
            if let Some((key, value)) = line.split_once(':') {
                meta.insert(
                    key.trim().to_lowercase(),
                    value
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .to_string(),
                );
            }
        }
        body = text[captures.get(0).unwrap().end()..].to_string();
    }
    if !meta.contains_key("name") {
        if let Some(captures) = heading_re().captures(&body) {
            meta.insert("name".to_string(), captures[1].trim().to_string());
        }
    }
    if !meta.contains_key("description") {
        if let Some(paragraph) = first_paragraph(&body) {
            meta.insert("description".to_string(), paragraph);
        }
    }
    meta.entry("name".to_string())
        .or_insert_with(|| "unnamed-skill".to_string());
    meta.entry("description".to_string())
        .or_insert_with(String::new);
    (meta, body.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overwrite_bumps_version_and_archives_previous_body() {
        let dir =
            std::env::temp_dir().join(format!("miniagi-skills-{}", crate::utils::random_u32()));
        fs::create_dir_all(&dir).unwrap();
        let store = SkillStore::new(&dir);
        let (_, created) = store
            .create("deploy", "ship it", "# Steps\n1. build", false)
            .unwrap();
        assert!(created);
        let first = store.get("deploy").unwrap();
        assert_eq!(first.version, 1);

        let (_, created) = store
            .create(
                "deploy",
                "ship it safely",
                "# Steps\n1. build\n2. verify",
                true,
            )
            .unwrap();
        assert!(created);
        let second = store.get("deploy").unwrap();
        assert_eq!(second.version, 2);
        assert!(second.body.contains("verify"));
        let history = store.history("deploy");
        assert_eq!(history.len(), 1);
        assert!(fs::read_to_string(&history[0])
            .unwrap()
            .contains("1. build"));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn outcomes_update_reliability_and_log() {
        let dir = std::env::temp_dir().join(format!(
            "miniagi-skills-stats-{}",
            crate::utils::random_u32()
        ));
        fs::create_dir_all(&dir).unwrap();
        let store = SkillStore::new(&dir);
        store
            .create("build", "build the project", "run cargo build", false)
            .unwrap();
        store.record_outcome("build", true, "worked");
        store.record_outcome("build", true, "worked again");
        let stats = store
            .record_outcome("build", false, "compile error")
            .unwrap();
        assert_eq!(stats.runs, 3);
        assert_eq!(stats.successes, 2);
        assert_eq!(stats.failures, 1);
        assert_eq!(stats.reliability(), Some(2.0 / 3.0));
        let index = store.index_text(4000);
        assert!(index.contains("v1"));
        assert!(index.contains("67%"));
        let log = dir.join("logs/skill_runs.jsonl");
        assert!(log.exists());
        fs::remove_dir_all(dir).ok();
    }
}
