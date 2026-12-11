use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::utils::{atomic_write, expand_tilde};

pub const AUTHOR: &str = "XDev (formerly known as Nivein Amarakoon)";

pub const SOUL_TEMPLATE: &str = include_str!("../templates/SOUL.md");
pub const AGENTS_TEMPLATE: &str = include_str!("../templates/AGENTS.md");
pub const SECRETS_TEMPLATE: &str = include_str!("../templates/SECRETS.md");
pub const MEMORY_TEMPLATE: &str = include_str!("../templates/MEMORY.md");
pub const GOALS_TEMPLATE: &str = include_str!("../templates/GOALS.md");

/// Starter skills written into a new home. Existing files are never
/// overwritten, so user edits and learned versions always win.
pub const DEFAULT_SKILLS: &[(&str, &str)] = &[
    (
        "setup-miniagi",
        include_str!("../templates/skills/setup-miniagi/SKILL.md"),
    ),
    (
        "install-software",
        include_str!("../templates/skills/install-software/SKILL.md"),
    ),
    (
        "system-diagnostics",
        include_str!("../templates/skills/system-diagnostics/SKILL.md"),
    ),
    (
        "desktop-control",
        include_str!("../templates/skills/desktop-control/SKILL.md"),
    ),
    (
        "git-release",
        include_str!("../templates/skills/git-release/SKILL.md"),
    ),
    (
        "web-research",
        include_str!("../templates/skills/web-research/SKILL.md"),
    ),
    (
        "build-and-test-rust",
        include_str!("../templates/skills/build-and-test-rust/SKILL.md"),
    ),
];

pub const SKILLS_README: &str = r#"# SKILLS

Each skill is a directory containing a `SKILL.md` file:

```markdown
---
name: deploy-static-site
description: Build and deploy the site to the staging bucket. Use when asked to ship the website.
---

# Steps
1. ...
```

MiniAGI loads only the name, description, version, and measured reliability into its prompt.
Use the `skill` tool to read the full procedure, inspect archived versions, or record whether
a run actually worked. Create skills with the `learn` tool.

Browse the public skill repository and install a skill directly:

```bash
miniagi skills list --online
miniagi skills list --offline
miniagi skills download rust-release-tag
```

`list --online` includes `xdevlinuxuser/MiniAGI-Skills` as `official` and every
fork that publishes an `index.json` on its default branch as `thirdparty`.
`--source owner/name` selects a different repository (still marked
`thirdparty`), and `--force` archives the current body before replacing a
locally modified skill. Downloads always use the network.

Overwriting a skill archives the previous body under `versions/` and increments the version.
Outcomes are stored in `stats.json` and appended to `logs/skill_runs.jsonl`, so reliability is
a measured number rather than a guess.
"#;

/// Custom tools the agent authored for itself. One JSON file per tool. They
/// live in the MiniAGI home (`~/.miniagi/TOOLS` by default) so they survive
/// sessions and are shared with every subagent.
pub const TOOLS_README: &str = r#"# TOOLS

Self-authored tools live here as one `<name>.json` file per tool. MiniAGI
creates and manages them with the `tool` tool, e.g.:

```json
{
  "name": "check-backup",
  "description": "Report whether last night's backup completed.",
  "parameters": {"type": "object", "properties": {}},
  "command": "ls -1 \"$MINIAGI_HOME\"/backups | tail -1",
  "mutating": false,
  "timeout": 30
}
```

A tool's `command` runs through `bash`. `{{argument}}` placeholders are
shell-quoted; arguments are also available as `MINIAGI_ARG_<NAME>`, with the
full object in `MINIAGI_ARGS`. `MINIAGI_HOME` and `MINIAGI_CWD` are set.

Tools created here are available to the main agent and to subagents in the
same run, and are reloaded automatically in future sessions. Built-in tool
names cannot be replaced. Mark a tool `mutating: false` only when it is truly
read-only; everything else is gated by the permission mode.
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub provider: String,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub temperature: f64,
    pub max_tokens: u32,
    pub max_steps: u32,
    pub max_context_messages: usize,
    pub permission_mode: String,
    pub auto_reflect: bool,
    pub shell_timeout: u64,
    pub max_tool_output: usize,
    pub http_timeout: u64,
    pub websearch_provider: String,
    pub autonomy_steps: u32,
    /// How long a cached world-model snapshot stays valid, in seconds.
    pub world_ttl: u64,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: "auto".to_string(),
            model: None,
            base_url: None,
            temperature: 0.7,
            max_tokens: 4096,
            max_steps: 40,
            max_context_messages: 60,
            permission_mode: "full".to_string(),
            auto_reflect: true,
            shell_timeout: 120,
            max_tool_output: 30_000,
            http_timeout: 120,
            websearch_provider: "auto".to_string(),
            autonomy_steps: 20,
            world_ttl: 300,
            extra: HashMap::new(),
        }
    }
}

impl Config {
    pub fn load(home: &Path) -> Self {
        let path = home.join("config.json");
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(config) = serde_json::from_str::<Config>(&text) {
                return config;
            }
        }
        Config::default()
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let path = home.join("config.json");
        let text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        atomic_write(&path, &(text + "\n"))
    }

    pub fn apply_env(&mut self) {
        if let Ok(value) = std::env::var("MINIAGI_PROVIDER") {
            if !value.trim().is_empty() {
                self.provider = value;
            }
        }
        if let Ok(value) = std::env::var("MINIAGI_MODEL") {
            if !value.trim().is_empty() {
                self.model = Some(value);
            }
        }
        if let Ok(value) = std::env::var("MINIAGI_BASE_URL") {
            if !value.trim().is_empty() {
                self.base_url = Some(value);
            }
        }
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let value = value.trim();
        match key {
            "provider" => self.provider = value.to_string(),
            "model" => {
                self.model = if value.is_empty() || value == "none" || value == "null" {
                    None
                } else {
                    Some(value.to_string())
                }
            }
            "base_url" => {
                self.base_url = if value.is_empty() || value == "none" || value == "null" {
                    None
                } else {
                    Some(value.to_string())
                }
            }
            "temperature" => {
                self.temperature = value
                    .parse()
                    .map_err(|_| "temperature must be a number".to_string())?
            }
            "max_tokens" => {
                self.max_tokens = value
                    .parse()
                    .map_err(|_| "max_tokens must be an integer".to_string())?
            }
            "max_steps" => {
                self.max_steps = value
                    .parse()
                    .map_err(|_| "max_steps must be an integer".to_string())?
            }
            "max_context_messages" => {
                self.max_context_messages = value
                    .parse()
                    .map_err(|_| "max_context_messages must be an integer".to_string())?
            }
            "permission_mode" => {
                if !matches!(value, "full" | "ask" | "readonly") {
                    return Err("permission_mode must be full, ask, or readonly".to_string());
                }
                self.permission_mode = value.to_string();
            }
            "auto_reflect" => {
                self.auto_reflect = crate::utils::parse_bool(value, self.auto_reflect)
            }
            "shell_timeout" => {
                self.shell_timeout = value
                    .parse()
                    .map_err(|_| "shell_timeout must be an integer".to_string())?
            }
            "max_tool_output" => {
                self.max_tool_output = value
                    .parse()
                    .map_err(|_| "max_tool_output must be an integer".to_string())?
            }
            "http_timeout" => {
                self.http_timeout = value
                    .parse()
                    .map_err(|_| "http_timeout must be an integer".to_string())?
            }
            "websearch_provider" => self.websearch_provider = value.to_string(),
            "autonomy_steps" => {
                self.autonomy_steps = value
                    .parse()
                    .map_err(|_| "autonomy_steps must be an integer".to_string())?
            }
            "world_ttl" => {
                self.world_ttl = value
                    .parse()
                    .map_err(|_| "world_ttl must be an integer".to_string())?
            }
            _ => return Err(format!("unknown config key '{key}'")),
        }
        Ok(())
    }

    pub fn known_keys() -> &'static [&'static str] {
        &[
            "provider",
            "model",
            "base_url",
            "temperature",
            "max_tokens",
            "max_steps",
            "max_context_messages",
            "permission_mode",
            "auto_reflect",
            "shell_timeout",
            "max_tool_output",
            "http_timeout",
            "websearch_provider",
            "autonomy_steps",
            "world_ttl",
        ]
    }

    pub fn validate_mode(&self) -> String {
        match self.permission_mode.as_str() {
            "full" | "ask" | "readonly" => self.permission_mode.clone(),
            _ => "full".to_string(),
        }
    }
}

pub fn resolve_home(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return expand_tilde(&path.display().to_string());
    }
    if let Some(value) = std::env::var_os("MINIAGI_HOME") {
        return expand_tilde(&value.to_string_lossy());
    }
    crate::utils::home_dir().join(".miniagi")
}

/// Create the home layout. Secrets, memory, and goals are never overwritten.
pub fn ensure_home(home: &Path, force: bool) -> io::Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    for sub in [
        "sessions",
        "history",
        "logs",
        "SKILLS",
        "state",
        "TOOLS",
        "LESSONS",
        "CONNECTORS",
    ] {
        let path = home.join(sub);
        if !path.exists() {
            fs::create_dir_all(&path)?;
            changed.push(path);
        }
    }

    let template_files = [
        ("SOUL.md", SOUL_TEMPLATE, true),
        ("AGENTS.md", AGENTS_TEMPLATE, true),
        ("SECRETS.md", SECRETS_TEMPLATE, false),
        ("MEMORY.md", MEMORY_TEMPLATE, false),
        ("GOALS.md", GOALS_TEMPLATE, false),
    ];
    for (name, content, overwrite_on_force) in template_files {
        let path = home.join(name);
        let should_write = !path.exists() || (force && overwrite_on_force);
        if should_write {
            atomic_write(&path, content)?;
            changed.push(path);
        }
        if name == "SECRETS.md" {
            set_private_permissions(&home.join(name));
        }
    }

    let config_path = home.join("config.json");
    if !config_path.exists() || force {
        let text =
            serde_json::to_string_pretty(&Config::default()).unwrap_or_else(|_| "{}".to_string());
        atomic_write(&config_path, &(text + "\n"))?;
        changed.push(config_path);
    }

    let skills_readme = home.join("SKILLS").join("README.md");
    if !skills_readme.exists() || force {
        atomic_write(&skills_readme, SKILLS_README)?;
        changed.push(skills_readme);
    }

    let tools_readme = home.join("TOOLS").join("README.md");
    if !tools_readme.exists() || force {
        atomic_write(&tools_readme, TOOLS_README)?;
        changed.push(tools_readme);
    }

    let lessons_readme = home.join("LESSONS").join("README.md");
    if !lessons_readme.exists() || force {
        atomic_write(&lessons_readme, crate::lessons::LESSONS_README)?;
        changed.push(lessons_readme);
    }

    let connectors_readme = home.join("CONNECTORS").join("README.md");
    if !connectors_readme.exists() || force {
        atomic_write(&connectors_readme, crate::connectors::CONNECTORS_README)?;
        changed.push(connectors_readme);
    }

    for (slug, content) in DEFAULT_SKILLS {
        let directory = home.join("SKILLS").join(slug);
        if !directory.exists() {
            fs::create_dir_all(&directory)?;
            changed.push(directory.clone());
        }
        let path = directory.join("SKILL.md");
        if !path.exists() {
            atomic_write(&path, content)?;
            changed.push(path);
        }
    }

    set_private_permissions(&home.join("SECRETS.md"));
    Ok(changed)
}

fn set_private_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn home_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for name in [
        "SOUL.md",
        "AGENTS.md",
        "SECRETS.md",
        "MEMORY.md",
        "GOALS.md",
        "config.json",
        "memory.jsonl",
        "SKILLS",
        "TOOLS",
        "LESSONS",
        "CONNECTORS",
        "sessions",
        "history",
        "logs",
        "state",
    ] {
        paths.push(home.join(name));
    }
    paths
}
