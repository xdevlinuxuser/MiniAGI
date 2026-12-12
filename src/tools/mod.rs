pub mod base;

mod bash;
mod capability;
mod chart;
mod connector;
mod custom;
mod data_tools;
mod desktop;
mod exec;
mod files;
mod goal;
mod http_tools;
mod lesson_tool;
mod media;
mod memory_tools;
mod plan_tool;
mod schedule;
mod search;
mod skill_tools;
mod system_tools;
mod task;
mod time;
mod todo;
mod web;
mod world;

use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, RwLock};

pub use base::{Tool, ToolContext, ToolResult};
pub use custom::CustomToolSpec;

/// The built-in tool set plus any custom tools the agent has authored.
///
/// Built-ins are immutable for the life of the process; custom tools are
/// reloaded from `<home>/TOOLS` so a tool created during a run is immediately
/// visible to the parent agent and to subagents sharing this registry.
pub struct ToolRegistry {
    builtins: Vec<Arc<dyn Tool>>,
    custom: RwLock<Vec<Arc<dyn Tool>>>,
}

impl ToolRegistry {
    pub fn build() -> Self {
        Self {
            builtins: vec![
                Arc::new(bash::BashTool),
                Arc::new(files::ReadTool),
                Arc::new(files::WriteTool),
                Arc::new(files::EditTool),
                Arc::new(files::ListTool),
                Arc::new(search::GlobTool),
                Arc::new(search::GrepTool),
                Arc::new(web::WebFetchTool),
                Arc::new(web::WebSearchTool),
                Arc::new(desktop::ScreenshotTool),
                Arc::new(desktop::ComputerTool),
                Arc::new(task::TaskTool),
                Arc::new(time::TimeTool),
                Arc::new(todo::TodoTool),
                Arc::new(memory_tools::RememberTool),
                Arc::new(memory_tools::RecallTool),
                Arc::new(memory_tools::ForgetTool),
                Arc::new(plan_tool::PlanTool),
                Arc::new(world::WorldTool),
                Arc::new(capability::CapabilityTool),
                Arc::new(connector::ConnectorTool),
                Arc::new(schedule::ScheduleTool),
                Arc::new(skill_tools::SkillTool),
                Arc::new(skill_tools::LearnTool),
                Arc::new(goal::GoalTool),
                Arc::new(custom::ToolTool),
                Arc::new(data_tools::JsonTool),
                Arc::new(data_tools::TextTool),
                Arc::new(data_tools::RegexTool),
                Arc::new(data_tools::DiffTool),
                Arc::new(data_tools::HashTool),
                Arc::new(data_tools::EncodeTool),
                Arc::new(data_tools::MathTool),
                Arc::new(data_tools::RandomTool),
                Arc::new(chart::ChartTool),
                Arc::new(system_tools::ProcessTool),
                Arc::new(system_tools::KillTool),
                Arc::new(system_tools::NetworkTool),
                Arc::new(system_tools::PackageTool),
                Arc::new(system_tools::ArchiveTool),
                Arc::new(system_tools::ClipboardTool),
                Arc::new(system_tools::NotifyTool),
                Arc::new(system_tools::OpenTool),
                Arc::new(system_tools::WaitTool),
                Arc::new(system_tools::GitTool),
                Arc::new(system_tools::DocumentTool),
                Arc::new(http_tools::HttpTool),
                Arc::new(http_tools::DownloadTool),
                Arc::new(lesson_tool::LessonTool),
            ],
            custom: RwLock::new(Vec::new()),
        }
    }

    /// Load custom tools from `<home>/TOOLS` into this registry.
    pub fn with_custom(self, home: &Path) -> Self {
        self.reload_custom(home);
        self
    }

    /// Re-read `<home>/TOOLS`, replacing the current custom tool set.
    /// Returns the number of tools loaded.
    pub fn reload_custom(&self, home: &Path) -> usize {
        let loaded = custom::load_all(home, |name| self.is_builtin(name));
        let mut guard = self
            .custom
            .write()
            .unwrap_or_else(|error| error.into_inner());
        *guard = loaded;
        guard.len()
    }

    fn custom_snapshot(&self) -> Vec<Arc<dyn Tool>> {
        self.custom
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        if let Some(tool) = self.builtins.iter().find(|tool| tool.name() == name) {
            return Some(tool.clone());
        }
        let custom = self.custom_snapshot();
        if let Some(tool) = custom.iter().find(|tool| tool.name() == name) {
            return Some(tool.clone());
        }
        // The web tools are registered as `webfetch`/`websearch`, but models
        // frequently emit `web_fetch`/`web-search`. Accept any separator and
        // casing rather than failing the call on spelling.
        let normalize = |value: &str| -> String {
            value
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase()
        };
        let wanted = normalize(name);
        if wanted.is_empty() {
            return None;
        }
        if let Some(tool) = custom.iter().find(|tool| normalize(tool.name()) == wanted) {
            return Some(tool.clone());
        }
        for tool in &self.builtins {
            if tool.name().starts_with("web") && normalize(tool.name()) == wanted {
                return Some(tool.clone());
            }
        }
        None
    }

    pub fn is_builtin(&self, name: &str) -> bool {
        if self.builtins.iter().any(|tool| tool.name() == name) {
            return true;
        }
        let normalize = |value: &str| -> String {
            value
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase()
        };
        let wanted = normalize(name);
        name.starts_with("web")
            && self
                .builtins
                .iter()
                .any(|tool| tool.name().starts_with("web") && normalize(tool.name()) == wanted)
    }

    pub fn schemas(&self) -> Vec<Value> {
        self.builtins
            .iter()
            .chain(self.custom_snapshot().iter())
            .map(|tool| tool.schema())
            .collect()
    }

    /// A small core toolset used when a provider rejects a request for being
    /// too large. Keeping the schemas short often brings the request back
    /// under the limit without losing the tools needed to finish the task.
    pub fn compact_schemas(&self) -> Vec<Value> {
        const CORE: &[&str] = &[
            "bash",
            "read",
            "write",
            "edit",
            "list",
            "glob",
            "grep",
            "todo",
            "remember",
            "plan",
            "websearch",
            "webfetch",
            "connector",
        ];
        self.builtins
            .iter()
            .chain(self.custom_snapshot().iter())
            .filter(|tool| CORE.contains(&tool.name()))
            .map(|tool| tool.schema())
            .collect()
    }

    pub fn list(&self) -> Vec<(String, String, bool)> {
        self.builtins
            .iter()
            .chain(self.custom_snapshot().iter())
            .map(|tool| {
                (
                    tool.name().to_string(),
                    tool.description().to_string(),
                    tool.mutating(),
                )
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.builtins.len() + self.custom_snapshot().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
