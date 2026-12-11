//! Remote skill discovery and installation.
//!
//! The curated repository at [`DEFAULT_REPO`] publishes an `index.json`. Forks
//! of that repository are discovered through the GitHub forks API, so a fork
//! that keeps a valid `index.json` on its default branch appears in
//! `miniagi skills download list` without any central registration step.
//! Downloading a skill only writes the files it declares; nothing is executed.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::skills::parse_skill;
use crate::utils::{atomic_write, now_iso, slugify, truncate};

pub const DEFAULT_REPO: &str = "xdevlinuxuser/MiniAGI-Skills";
const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_TOTAL: u64 = 8 * 1024 * 1024;
const MAX_FORK_PAGES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub repo: String,
    pub branch: String,
    pub is_main: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct IndexFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub skills: Vec<IndexSkill>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct IndexSkill {
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub version: Option<u32>,
    /// Directory in the repository that contains `SKILL.md`.
    #[serde(default)]
    pub dir: Option<String>,
    /// Files to download, relative to `dir`. Defaults to `["SKILL.md"]`.
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RemoteSkill {
    pub name: String,
    pub slug: String,
    pub description: String,
    pub author: String,
    pub tags: Vec<String>,
    pub version: u32,
    pub dir: String,
    pub files: Vec<String>,
    pub repo: String,
    pub branch: String,
    /// True only for the curated repository, never for forks or custom sources.
    pub is_official: bool,
}

impl RemoteSkill {
    pub fn source_label(&self) -> String {
        if self.is_official {
            format!("official · {}", self.repo)
        } else {
            format!("thirdparty · {}", self.repo)
        }
    }

    pub fn origin(&self) -> &'static str {
        if self.is_official {
            "official"
        } else {
            "thirdparty"
        }
    }

    pub fn raw_url(&self, file: &str) -> String {
        raw_url(&self.repo, &self.branch, &format!("{}/{}", self.dir, file))
    }
}

pub struct RemoteIndex {
    pub skills: Vec<RemoteSkill>,
    pub sources: Vec<Source>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RepoInfo {
    #[serde(default)]
    default_branch: String,
}

#[derive(Debug, Deserialize)]
struct ForkInfo {
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    default_branch: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("miniagi-skillhub/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn download_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(180))
        .user_agent(concat!("miniagi-skillhub/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn token() -> Option<String> {
    ["MINIAGI_GITHUB_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn github_get(url: &str) -> ureq::Request {
    let request = agent()
        .get(url)
        .set("Accept", "application/vnd.github+json");
    match token() {
        Some(token) => request.set("Authorization", &format!("Bearer {token}")),
        None => request,
    }
}

pub fn repo_name(explicit: Option<&str>) -> String {
    explicit
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var("MINIAGI_SKILLS_REPO")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_REPO.to_string())
}

fn default_branch(repo: &str) -> String {
    let url = format!("https://api.github.com/repos/{repo}");
    if let Ok(response) = github_get(&url).call() {
        if let Ok(info) = response.into_json::<RepoInfo>() {
            let branch = info.default_branch.trim();
            if !branch.is_empty() {
                return branch.to_string();
            }
        }
    }
    "main".to_string()
}

fn extra_sources() -> Vec<(String, Option<String>)> {
    let Ok(value) = std::env::var("MINIAGI_SKILLS_SOURCES") else {
        return Vec::new();
    };
    value
        .split(',')
        .filter_map(|entry| {
            let entry = entry.trim().trim_matches('/');
            if entry.is_empty() {
                return None;
            }
            let (repo, branch) = match entry.split_once('@') {
                Some((repo, branch)) => (repo, Some(branch.trim().to_string())),
                None => (entry, None),
            };
            if repo.split('/').count() != 2 {
                return None;
            }
            Some((repo.to_string(), branch))
        })
        .collect()
}

/// The main repository plus every fork whose default branch may publish an
/// index, plus optional `MINIAGI_SKILLS_SOURCES` entries (`owner/name[@branch]`).
pub fn discover_sources(repo: &str) -> Vec<Source> {
    let repo = repo.trim().trim_matches('/');
    let mut sources = vec![Source {
        repo: repo.to_string(),
        branch: default_branch(repo),
        is_main: true,
    }];
    let mut seen: Vec<String> = vec![repo.to_lowercase()];

    for page in 1..=MAX_FORK_PAGES {
        let url = format!(
            "https://api.github.com/repos/{repo}/forks?per_page=100&sort=newest&page={page}"
        );
        let forks: Vec<ForkInfo> = match github_get(&url).call() {
            Ok(response) => response.into_json().unwrap_or_default(),
            Err(_) => break,
        };
        let count = forks.len();
        for fork in forks {
            let name = fork.full_name.trim().to_lowercase();
            if name.is_empty() || seen.iter().any(|seen| seen == &name) {
                continue;
            }
            seen.push(name);
            sources.push(Source {
                repo: fork.full_name.trim().to_string(),
                branch: if fork.default_branch.trim().is_empty() {
                    "main".to_string()
                } else {
                    fork.default_branch.trim().to_string()
                },
                is_main: false,
            });
        }
        if count < 100 {
            break;
        }
    }

    for (extra, branch) in extra_sources() {
        let name = extra.to_lowercase();
        if seen.iter().any(|seen| seen == &name) {
            continue;
        }
        seen.push(name);
        sources.push(Source {
            repo: extra.clone(),
            branch: branch.unwrap_or_else(|| default_branch(&extra)),
            is_main: false,
        });
    }
    sources
}

pub fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn raw_url(repo: &str, branch: &str, path: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/{}/{}/{}",
        repo.trim_matches('/'),
        encode_path(branch.trim_matches('/')),
        encode_path(path.trim_start_matches('/'))
    )
}

/// A safe relative path with no `..`, root, or prefix components.
pub fn safe_relative(path: &str) -> Option<PathBuf> {
    let path = path.trim().trim_start_matches("./");
    if path.is_empty() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(value) => {
                let value = value.to_str()?;
                if value.is_empty() {
                    return None;
                }
                out.push(value);
            }
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        && slug
            .chars()
            .next()
            .map(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
            .unwrap_or(false)
}

fn resolve(entry: IndexSkill, source: &Source, warnings: &mut Vec<String>) -> Option<RemoteSkill> {
    let name = entry.name.trim().to_string();
    if name.is_empty() {
        warnings.push(format!("{}: skipped a skill with no name", source.repo));
        return None;
    }
    let slug = entry
        .slug
        .as_deref()
        .filter(|slug| !slug.trim().is_empty())
        .map(|slug| slug.trim().to_string())
        .unwrap_or_else(|| slugify(&name, 48));
    if !valid_slug(&slug) {
        warnings.push(format!(
            "{}: skipped '{}' because slug '{}' is not lowercase letters, digits, '-' or '_'",
            source.repo, name, slug
        ));
        return None;
    }
    let dir = entry
        .dir
        .as_deref()
        .filter(|dir| !dir.trim().is_empty())
        .map(|dir| dir.trim().trim_matches('/').to_string())
        .unwrap_or_else(|| format!("skills/{slug}"));
    if safe_relative(&dir).is_none() {
        warnings.push(format!(
            "{}: skipped '{}' because directory '{}' is unsafe",
            source.repo, name, dir
        ));
        return None;
    }
    let mut files: Vec<String> = entry
        .files
        .iter()
        .map(|file| file.trim().trim_start_matches('/').to_string())
        .filter(|file| !file.is_empty())
        .collect();
    if files.is_empty() {
        files.push("SKILL.md".to_string());
    }
    if !files.iter().any(|file| file == "SKILL.md") {
        files.insert(0, "SKILL.md".to_string());
    }
    for file in &files {
        if safe_relative(file).is_none() {
            warnings.push(format!(
                "{}: skipped '{}' because file '{}' is unsafe",
                source.repo, name, file
            ));
            return None;
        }
    }
    Some(RemoteSkill {
        name,
        slug,
        description: entry.description.trim().to_string(),
        author: entry.author.unwrap_or_else(|| {
            source
                .repo
                .split('/')
                .next()
                .unwrap_or("unknown")
                .to_string()
        }),
        tags: entry.tags,
        version: entry.version.unwrap_or(1),
        dir,
        files,
        repo: source.repo.clone(),
        branch: source.branch.clone(),
        is_official: source.is_main && source.repo.eq_ignore_ascii_case(DEFAULT_REPO),
    })
}

pub fn parse_index(
    repo: &str,
    branch: &str,
    text: &str,
    is_main: bool,
) -> Result<Vec<RemoteSkill>> {
    let index: IndexFile =
        serde_json::from_str(text).with_context(|| format!("invalid skill index from {repo}"))?;
    let source = Source {
        repo: repo.to_string(),
        branch: branch.to_string(),
        is_main,
    };
    let mut warnings = Vec::new();
    let skills: Vec<RemoteSkill> = index
        .skills
        .into_iter()
        .filter_map(|entry| resolve(entry, &source, &mut warnings))
        .collect();
    if !warnings.is_empty() {
        for warning in warnings {
            eprintln!("Warning: {warning}");
        }
    }
    Ok(skills)
}

pub fn list_remote(repo: &str) -> Result<RemoteIndex> {
    let repo = repo.trim().trim_matches('/');
    if repo.split('/').count() != 2 {
        bail!("skills repository must look like owner/name (got '{repo}')");
    }
    let sources = discover_sources(repo);
    let mut skills = Vec::new();
    let mut warnings = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut skipped_forks = 0usize;

    for source in &sources {
        let url = raw_url(&source.repo, &source.branch, "index.json");
        let text = match agent().get(&url).call() {
            Ok(response) => response.into_string().unwrap_or_default(),
            Err(error) => {
                if source.is_main {
                    bail!(
                        "could not fetch {url}: {error}. Check MINIAGI_SKILLS_REPO or your network."
                    );
                }
                skipped_forks += 1;
                continue;
            }
        };
        let entries = match parse_index(&source.repo, &source.branch, &text, source.is_main) {
            Ok(entries) => entries,
            Err(error) => {
                if source.is_main {
                    return Err(error);
                }
                skipped_forks += 1;
                warnings.push(format!(
                    "skipped fork {}: {}",
                    source.repo,
                    truncate(&error.to_string(), 160)
                ));
                continue;
            }
        };
        for entry in entries {
            // Keep one copy per repository. A fork may intentionally publish a
            // skill with the same name as the official one; both stay visible.
            let key = format!(
                "{}::{}",
                entry.repo.to_lowercase(),
                entry.slug.to_lowercase()
            );
            if seen.iter().any(|seen| seen == &key) {
                continue;
            }
            seen.push(key);
            skills.push(entry);
        }
    }
    if skipped_forks > 0 {
        warnings.push(format!(
            "skipped {skipped_forks} fork{} without a valid index.json",
            if skipped_forks == 1 { "" } else { "s" }
        ));
    }

    skills.sort_by(|a, b| {
        b.is_official
            .cmp(&a.is_official)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.repo.cmp(&b.repo))
    });
    Ok(RemoteIndex {
        skills,
        sources,
        warnings,
    })
}

pub fn find_remote(skills: &[RemoteSkill], name: &str) -> Option<RemoteSkill> {
    let wanted = name.trim().to_lowercase();
    let matches = |skill: &&RemoteSkill| {
        skill.slug.to_lowercase() == wanted || skill.name.to_lowercase() == wanted
    };
    // Prefer the official repository; a fork is only selected when it is the
    // sole match. `skills` is already sorted official-first.
    skills.iter().find(matches).cloned()
}

fn fetch_bytes(url: &str) -> Result<Vec<u8>> {
    let response = download_agent()
        .get(url)
        .call()
        .with_context(|| format!("could not download {url}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("could not read {url}"))?;
    if bytes.len() as u64 > MAX_FILE {
        bail!("{url} is larger than the {} byte limit", MAX_FILE);
    }
    if bytes.is_empty() {
        bail!("{url} downloaded as an empty file");
    }
    Ok(bytes)
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", crate::utils::random_u32()));
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn archive_existing(skill_path: &Path) -> Result<()> {
    let Ok(existing) = fs::read_to_string(skill_path) else {
        return Ok(());
    };
    let (meta, _) = parse_skill(&existing);
    let version = meta
        .get("version")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1);
    let versions = skill_path
        .parent()
        .map(|parent| parent.join("versions"))
        .unwrap_or_else(|| PathBuf::from("versions"));
    fs::create_dir_all(&versions)?;
    let archive = versions.join(format!("v{version}.md"));
    if !archive.exists() {
        atomic_write(&archive, &existing)?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct Provenance<'a> {
    repo: &'a str,
    branch: &'a str,
    dir: &'a str,
    files: &'a [String],
    installed_at: String,
}

/// Download every declared file for one remote skill into `SKILLS/<slug>/`.
/// Existing local skills are preserved unless `force` is set; forcing archives
/// the previous `SKILL.md` under `versions/`.
pub fn install(home: &Path, skill: &RemoteSkill, force: bool) -> Result<PathBuf> {
    let root = home.join("SKILLS");
    let skill_dir = root.join(&skill.slug);
    let skill_path = skill_dir.join("SKILL.md");
    if skill_path.exists() && !force {
        bail!(
            "skill '{}' is already installed at {}. Use --force to replace it.",
            skill.slug,
            skill_path.display()
        );
    }

    // Fetch everything first so a failed download cannot leave a half-written
    // skill directory behind.
    let mut payloads: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total = 0u64;
    for file in &skill.files {
        let bytes = fetch_bytes(&skill.raw_url(file))?;
        total += bytes.len() as u64;
        if total > MAX_TOTAL {
            bail!(
                "skill '{}' exceeds the {MAX_TOTAL} byte total limit",
                skill.slug
            );
        }
        payloads.push((file.clone(), bytes));
    }

    let skill_md = payloads
        .iter()
        .find(|(file, _)| file == "SKILL.md")
        .map(|(_, bytes)| bytes)
        .context("downloaded skill has no SKILL.md")?;
    let text = String::from_utf8_lossy(skill_md);
    let (meta, _) = parse_skill(&text);
    if meta
        .get("name")
        .map(|name| name.trim().is_empty())
        .unwrap_or(true)
    {
        bail!("downloaded SKILL.md from {} has no name", skill.repo);
    }

    if skill_path.exists() && force {
        archive_existing(&skill_path)?;
    }
    fs::create_dir_all(&skill_dir)?;
    for (file, bytes) in payloads {
        let relative = safe_relative(&file).context("unsafe file path in skill index")?;
        atomic_write_bytes(&skill_dir.join(relative), &bytes)?;
    }

    let provenance = Provenance {
        repo: &skill.repo,
        branch: &skill.branch,
        dir: &skill.dir,
        files: &skill.files,
        installed_at: now_iso(),
    };
    atomic_write(
        &skill_dir.join(".source.json"),
        &(serde_json::to_string_pretty(&provenance)? + "\n"),
    )?;
    Ok(skill_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index() -> String {
        serde_json::json!({
            "version": 1,
            "skills": [
                {
                    "name": "Rust Release",
                    "description": "Ship a Rust project.",
                    "tags": ["rust", "git"],
                    "version": 2,
                    "dir": "skills/rust-release",
                    "files": ["SKILL.md", "scripts/check.sh"]
                }
            ]
        })
        .to_string()
    }

    #[test]
    fn index_parsing_resolves_slug_dir_and_files() {
        let skills = parse_index("owner/skills", "main", &sample_index(), true).unwrap();
        assert_eq!(skills.len(), 1);
        let skill = &skills[0];
        assert_eq!(skill.slug, "rust-release");
        assert_eq!(skill.version, 2);
        assert_eq!(skill.files, vec!["SKILL.md", "scripts/check.sh"]);
        assert_eq!(skill.author, "owner");
        assert!(skill
            .raw_url("SKILL.md")
            .ends_with("/owner/skills/main/skills/rust-release/SKILL.md"));
    }

    #[test]
    fn source_labels_distinguish_official_and_thirdparty() {
        let official = parse_index(DEFAULT_REPO, "main", &sample_index(), true).unwrap();
        assert_eq!(official[0].origin(), "official");
        assert!(official[0].source_label().starts_with("official · "));
        let fork = parse_index("someone/skills", "main", &sample_index(), false).unwrap();
        assert_eq!(fork[0].origin(), "thirdparty");
        assert!(fork[0].source_label().starts_with("thirdparty · "));
        // A custom --source is the root repository for that call, but it is not
        // the curated catalog, so its skills are still thirdparty.
        let custom = parse_index("someone/skills", "main", &sample_index(), true).unwrap();
        assert_eq!(custom[0].origin(), "thirdparty");
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        assert!(safe_relative("SKILL.md").is_some());
        assert!(safe_relative("scripts/check.sh").is_some());
        assert!(safe_relative("../escape").is_none());
        assert!(safe_relative("/etc/passwd").is_none());
        assert!(safe_relative("a/../../b").is_none());
        assert!(safe_relative("").is_none());
    }

    #[test]
    fn slugs_are_strict() {
        assert!(valid_slug("rust-release"));
        assert!(valid_slug("docker2"));
        assert!(!valid_slug("Rust-Release"));
        assert!(!valid_slug("rust release"));
        assert!(!valid_slug("../rust"));
        assert!(!valid_slug(""));
    }

    #[test]
    fn raw_urls_encode_spaces_but_keep_slashes() {
        assert_eq!(
            raw_url("o/r", "main", "skills/a b/SKILL.md"),
            "https://raw.githubusercontent.com/o/r/main/skills/a%20b/SKILL.md"
        );
    }
}
