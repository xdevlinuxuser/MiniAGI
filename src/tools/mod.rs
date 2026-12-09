pub mod base;

mod bash;
mod desktop;
mod files;
mod goal;
mod media;
mod memory_tools;
mod search;
mod skill_tools;
mod task;
mod time;
mod todo;
mod web;

use serde_json::Value;

pub use base::{Tool, ToolContext, ToolResult};

pub struct ToolRegistry {
    tools: Vec<Box<dyn Tool>>,
}

impl ToolRegistry {
    pub fn build() -> Self {
        Self {
            tools: vec![
                Box::new(bash::BashTool),
                Box::new(files::ReadTool),
                Box::new(files::WriteTool),
                Box::new(files::EditTool),
                Box::new(files::ListTool),
                Box::new(search::GlobTool),
                Box::new(search::GrepTool),
                Box::new(web::WebFetchTool),
                Box::new(web::WebSearchTool),
                Box::new(desktop::ScreenshotTool),
                Box::new(desktop::ComputerTool),
                Box::new(task::TaskTool),
                Box::new(time::TimeTool),
                Box::new(todo::TodoTool),
                Box::new(memory_tools::RememberTool),
                Box::new(memory_tools::RecallTool),
                Box::new(memory_tools::ForgetTool),
                Box::new(skill_tools::SkillTool),
                Box::new(skill_tools::LearnTool),
                Box::new(goal::GoalTool),
            ],
        }
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        if let Some(tool) = self.tools.iter().find(|tool| tool.name() == name) {
            return Some(tool.as_ref());
        }
        for tool in &self.tools {
            if tool.name().starts_with("web_") && tool.name().replace('_', "") == name {
                return Some(tool.as_ref());
            }
        }
        None
    }

    pub fn schemas(&self) -> Vec<Value> {
        self.tools.iter().map(|tool| tool.schema()).collect()
    }

    pub fn list(&self) -> Vec<(&str, &str, bool)> {
        self.tools
            .iter()
            .map(|tool| (tool.name(), tool.description(), tool.mutating()))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}
