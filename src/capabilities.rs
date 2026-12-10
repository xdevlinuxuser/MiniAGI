//! Capability graph: what MiniAGI can actually do on this machine right now.
//!
//! The graph is derived from three real sources — the registered tools, the
//! executables found by the world model, and the environment (GUI/headless).
//! It is deliberately conservative: a capability is only marked available when
//! every required piece is present. This stops the model from promising work it
//! cannot perform.

use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

use crate::app::App;

#[derive(Debug, Clone, Copy)]
struct CapabilityDef {
    id: &'static str,
    description: &'static str,
    tools: &'static [&'static str],
    commands: &'static [&'static str],
    /// Each inner slice is a group where any one executable will do; every
    /// group must be satisfied. This keeps capabilities conservative without
    /// pretending unrelated utilities are interchangeable.
    command_groups: &'static [&'static [&'static str]],
    needs_gui: bool,
}

const CAPABILITIES: &[CapabilityDef] = &[
    CapabilityDef {
        id: "shell",
        description: "Run arbitrary shell commands with full access",
        tools: &["bash"],
        commands: &["bash"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "files",
        description: "Read, write, edit, list, glob, and grep files",
        tools: &["read", "write", "edit", "list", "glob", "grep"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "web",
        description: "Fetch pages and search the web",
        tools: &["webfetch", "websearch"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "desktop",
        description: "See the screen and control mouse/keyboard",
        tools: &["screenshot", "computer"],
        commands: &[],
        command_groups: &[
            &["xdotool", "ydotool"],
            &[
                "grim",
                "scrot",
                "gnome-screenshot",
                "spectacle",
                "maim",
                "import",
                "screencapture",
            ],
        ],
        needs_gui: true,
    },
    CapabilityDef {
        id: "delegation",
        description: "Run focused subagents in parallel with the parent",
        tools: &["task"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "memory",
        description: "Persist and retrieve layered long-term memory",
        tools: &["remember", "recall", "forget"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "planning",
        description: "Track todos, durable plans, and scheduled follow-ups",
        tools: &["todo", "plan", "schedule"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "skills",
        description: "Load, create, version, and evaluate reusable skills",
        tools: &["skill", "learn"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "goals",
        description: "Track long-running objectives across sessions",
        tools: &["goal"],
        commands: &[],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "git",
        description: "Inspect and change git repositories",
        tools: &[],
        commands: &["git"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "github",
        description: "Manage GitHub repositories, PRs, issues, and workflows",
        tools: &[],
        commands: &["gh"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "rust-build",
        description: "Compile and test Rust projects",
        tools: &[],
        commands: &["cargo", "rustc"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "node",
        description: "Build and run Node.js projects",
        tools: &[],
        commands: &["node", "npm"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "python",
        description: "Run Python code and install packages",
        tools: &[],
        commands: &["python3"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "containers",
        description: "Build and run containers",
        tools: &[],
        commands: &[],
        command_groups: &[&["docker", "podman"]],
        needs_gui: false,
    },
    CapabilityDef {
        id: "system-services",
        description: "Inspect and manage system services",
        tools: &[],
        commands: &[],
        command_groups: &[&["systemctl", "journalctl"]],
        needs_gui: false,
    },
    CapabilityDef {
        id: "archives",
        description: "Create and extract archives",
        tools: &[],
        commands: &[],
        command_groups: &[&["tar", "zip", "unzip"]],
        needs_gui: false,
    },
    CapabilityDef {
        id: "media",
        description: "Convert and inspect audio/video",
        tools: &[],
        commands: &["ffmpeg"],
        command_groups: &[],
        needs_gui: false,
    },
    CapabilityDef {
        id: "browsers",
        description: "Launch a graphical browser",
        tools: &[],
        commands: &[],
        command_groups: &[&["firefox", "chromium", "google-chrome"]],
        needs_gui: true,
    },
    CapabilityDef {
        id: "editors",
        description: "Open a graphical code editor",
        tools: &[],
        commands: &[],
        command_groups: &[&["code"]],
        needs_gui: true,
    },
];

#[derive(Debug, Clone, Serialize)]
pub struct Capability {
    pub id: String,
    pub description: String,
    pub available: bool,
    pub tools: Vec<String>,
    pub commands: Vec<String>,
    pub missing: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CapabilityGraph {
    pub available: Vec<Capability>,
    pub unavailable: Vec<Capability>,
}

impl CapabilityGraph {
    pub fn all(&self) -> impl Iterator<Item = &Capability> {
        self.available.iter().chain(self.unavailable.iter())
    }

    pub fn summary(&self) -> String {
        format!(
            "{} available, {} unavailable",
            self.available.len(),
            self.unavailable.len()
        )
    }

    pub fn prompt_block(&self, max_chars: usize) -> String {
        let mut lines = Vec::new();
        if !self.available.is_empty() {
            let ids: Vec<&str> = self
                .available
                .iter()
                .map(|capability| capability.id.as_str())
                .collect();
            lines.push(format!("- Available: {}", ids.join(", ")));
        }
        for capability in &self.unavailable {
            let reason = if capability.missing.is_empty() {
                "no matching environment".to_string()
            } else {
                capability.missing.join(", ")
            };
            lines.push(format!("- Unavailable: {} ({})", capability.id, reason));
        }
        crate::utils::truncate(&lines.join("\n"), max_chars)
    }
}

/// Whether a graphical session is available. macOS always has one; on Linux
/// the display server variables are the honest signal.
pub fn gui_session() -> bool {
    cfg!(target_os = "macos")
        || std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Assess capabilities from the real tool registry and world model.
pub fn assess(app: &App) -> CapabilityGraph {
    let tools: HashSet<String> = app
        .tools
        .list()
        .into_iter()
        .map(|(name, _, _)| name.to_string())
        .collect();
    let cwd = app.cwd();
    let snapshot = app.world.ensure_fresh(&cwd, app.config.world_ttl);
    let applications: BTreeMap<String, bool> = snapshot.applications.clone();
    assess_from(&tools, &applications, gui_session())
}

/// Pure assessment helper, kept separate so it can be tested without a full
/// app or a running machine.
pub fn assess_from(
    tools: &HashSet<String>,
    applications: &BTreeMap<String, bool>,
    gui: bool,
) -> CapabilityGraph {
    let mut available = Vec::new();
    let mut unavailable = Vec::new();
    for def in CAPABILITIES {
        let mut missing = Vec::new();
        let mut present_tools = Vec::new();
        for tool in def.tools {
            if tools.contains(*tool) {
                present_tools.push((*tool).to_string());
            } else {
                missing.push(format!("tool:{tool}"));
            }
        }
        let mut present_commands = Vec::new();
        for command in def.commands {
            if command_present(command, applications) {
                present_commands.push((*command).to_string());
            } else {
                missing.push(format!("command:{command}"));
            }
        }
        for group in def.command_groups {
            let found: Vec<String> = group
                .iter()
                .filter(|command| command_present(command, applications))
                .map(|command| (*command).to_string())
                .collect();
            if found.is_empty() {
                missing.push(format!("one of:{}", group.join("/")));
            } else {
                present_commands.extend(found);
            }
        }
        let mut notes = Vec::new();
        if def.needs_gui && !gui {
            missing.push("graphical session".to_string());
        }
        if def.needs_gui && gui {
            notes.push("needs a graphical session".to_string());
        }
        let capability = Capability {
            id: def.id.to_string(),
            description: def.description.to_string(),
            available: missing.is_empty(),
            tools: present_tools,
            commands: present_commands,
            missing,
            notes,
        };
        if capability.available {
            available.push(capability);
        } else {
            unavailable.push(capability);
        }
    }
    CapabilityGraph {
        available,
        unavailable,
    }
}

fn command_present(command: &str, applications: &BTreeMap<String, bool>) -> bool {
    if let Some(present) = applications.get(command) {
        return *present;
    }
    crate::world::which(command).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools(names: &[&str]) -> HashSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn full_environment_reports_core_capabilities() {
        let tools = tools(&[
            "bash",
            "read",
            "write",
            "edit",
            "list",
            "glob",
            "grep",
            "webfetch",
            "websearch",
            "screenshot",
            "computer",
            "task",
            "remember",
            "recall",
            "forget",
            "todo",
            "plan",
            "schedule",
            "skill",
            "learn",
            "goal",
        ]);
        let mut apps = BTreeMap::new();
        for name in ["bash", "git", "cargo", "rustc", "xdotool", "scrot"] {
            apps.insert(name.to_string(), true);
        }
        let graph = assess_from(&tools, &apps, true);
        assert!(graph.available.iter().any(|cap| cap.id == "shell"));
        assert!(graph.available.iter().any(|cap| cap.id == "planning"));
        assert!(graph.available.iter().any(|cap| cap.id == "desktop"));
        assert!(graph.available.iter().any(|cap| cap.id == "git"));
    }

    #[test]
    fn desktop_needs_both_input_and_capture_utilities() {
        let tools = tools(&["screenshot", "computer"]);
        let mut apps = BTreeMap::new();
        apps.insert("xdotool".to_string(), true);
        for name in [
            "grim",
            "scrot",
            "gnome-screenshot",
            "spectacle",
            "maim",
            "import",
            "screencapture",
        ] {
            apps.insert(name.to_string(), false);
        }
        let graph = assess_from(&tools, &apps, true);
        let desktop = graph
            .all()
            .find(|capability| capability.id == "desktop")
            .unwrap();
        assert!(!desktop.available);
        assert!(desktop
            .missing
            .iter()
            .any(|item| item.starts_with("one of:grim")));

        apps.insert("scrot".to_string(), true);
        let graph = assess_from(&tools, &apps, true);
        let desktop = graph
            .all()
            .find(|capability| capability.id == "desktop")
            .unwrap();
        assert!(desktop.available, "missing: {:?}", desktop.missing);
    }

    #[test]
    fn missing_pieces_mark_capability_unavailable() {
        let tools = tools(&["bash"]);
        let apps = BTreeMap::new();
        let graph = assess_from(&tools, &apps, false);
        let files = graph
            .all()
            .find(|capability| capability.id == "files")
            .unwrap();
        assert!(!files.available);
        assert!(files.missing.iter().any(|item| item.starts_with("tool:")));
        let desktop = graph
            .all()
            .find(|capability| capability.id == "desktop")
            .unwrap();
        assert!(!desktop.available);
        assert!(desktop
            .missing
            .iter()
            .any(|item| item == "graphical session"));
    }
}
