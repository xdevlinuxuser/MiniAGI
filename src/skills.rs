use regex::Regex;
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

fn paragraph_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^(?!\s*#)(\S.*)$").expect("valid regex"))
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub body: String,
    pub updated: String,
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
                Some(Skill {
                    slug,
                    name: meta.get("name").cloned().unwrap_or_else(|| "unnamed-skill".to_string()),
                    description: meta.get("description").cloned().unwrap_or_default(),
                    path,
                    body,
                    updated,
                })
            })
            .collect();
        skills.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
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
                format!(
                    "- **{}** — {} (`{}`)",
                    skill.name,
                    if skill.description.is_empty() {
                        "no description"
                    } else {
                        &skill.description
                    },
                    skill.slug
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
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "skill name is empty"));
        }
        let slug = slugify(name, 48);
        let directory = self.root.join(&slug);
        let path = directory.join("SKILL.md");
        if path.exists() && !overwrite {
            return Ok((path, false));
        }
        let created = if path.exists() {
            read_text(&path, None)
                .ok()
                .and_then(|text| parse_skill(&text).0.get("created").cloned())
                .unwrap_or_else(now_iso)
        } else {
            now_iso()
        };
        let content = format!(
            "---\nname: {}\ndescription: {}\ncreated: {}\nupdated: {}\n---\n\n{}\n",
            name,
            description.trim(),
            created,
            now_iso(),
            body.trim()
        );
        atomic_write(&path, &content)?;
        Ok((path, true))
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
                    value.trim().trim_matches('"').trim_matches('\'').to_string(),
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
        if let Some(captures) = paragraph_re().captures(&body) {
            meta.insert("description".to_string(), truncate(captures[1].trim(), 180));
        }
    }
    meta.entry("name".to_string())
        .or_insert_with(|| "unnamed-skill".to_string());
    meta.entry("description".to_string())
        .or_insert_with(String::new);
    (meta, body.trim().to_string())
}
