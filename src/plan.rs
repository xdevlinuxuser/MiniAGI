//! Persistent execution plans.
//!
//! A plan is the durable spine of a long-running task: the objective, the
//! ordered subtasks, what was actually observed, and how each step was
//! verified. Plans survive restarts and are exposed to the model so it can
//! resume instead of guessing what happened last time.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::utils::{now_iso, slugify, truncate};

pub const PLAN_DIR: &str = "state";
pub const PLAN_FILE: &str = "plans.json";

pub const PLAN_STATUSES: &[&str] = &["active", "paused", "done", "failed"];
pub const STEP_STATUSES: &[&str] = &["pending", "in_progress", "done", "failed", "blocked"];

fn normalize_plan_status(status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "done" | "complete" | "completed" | "finished" => "done".to_string(),
        "failed" | "error" => "failed".to_string(),
        "paused" | "hold" | "blocked" => "paused".to_string(),
        "active" | "running" | "open" | "" => "active".to_string(),
        _ => "active".to_string(),
    }
}

fn normalize_step_status(status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "done" | "complete" | "completed" | "verified" => "done".to_string(),
        "failed" | "error" => "failed".to_string(),
        "blocked" | "waiting" => "blocked".to_string(),
        "in_progress" | "doing" | "active" | "started" => "in_progress".to_string(),
        "pending" | "todo" | "" => "pending".to_string(),
        _ => "pending".to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PlanStep {
    pub text: String,
    pub status: String,
    pub result: String,
    pub verification: String,
    pub attempts: u32,
}

impl PlanStep {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            status: "pending".to_string(),
            result: String::new(),
            verification: String::new(),
            attempts: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub id: String,
    pub goal: String,
    pub created: String,
    pub updated: String,
    pub status: String,
    pub steps: Vec<PlanStep>,
    pub notes: String,
    pub last_error: String,
}

impl Default for Plan {
    fn default() -> Self {
        let now = now_iso();
        Self {
            id: String::new(),
            goal: String::new(),
            created: now.clone(),
            updated: now,
            status: "active".to_string(),
            steps: Vec::new(),
            notes: String::new(),
            last_error: String::new(),
        }
    }
}

impl Plan {
    pub fn is_open(&self) -> bool {
        self.status == "active" || self.status == "paused"
    }

    pub fn done_steps(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.status == "done")
            .count()
    }

    pub fn progress(&self) -> String {
        format!("{}/{}", self.done_steps(), self.steps.len())
    }

    pub fn next_step(&self) -> Option<(usize, &PlanStep)> {
        self.steps
            .iter()
            .enumerate()
            .find(|(_, step)| step.status == "in_progress")
            .or_else(|| {
                self.steps
                    .iter()
                    .enumerate()
                    .find(|(_, step)| step.status == "pending" || step.status == "blocked")
            })
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "Plan {} [{}] {}/{} — {}\n",
            self.id,
            self.status,
            self.done_steps(),
            self.steps.len(),
            self.goal
        );
        for (index, step) in self.steps.iter().enumerate() {
            let marker = match step.status.as_str() {
                "done" => "x",
                "in_progress" => "~",
                "failed" => "!",
                "blocked" => "-",
                _ => " ",
            };
            out.push_str(&format!(
                "  {}. [{}] {}{}\n",
                index + 1,
                marker,
                step.text,
                if step.attempts > 1 {
                    format!(" ({} attempts)", step.attempts)
                } else {
                    String::new()
                }
            ));
            if !step.result.trim().is_empty() {
                out.push_str(&format!(
                    "     result: {}\n",
                    truncate(step.result.trim(), 300)
                ));
            }
            if !step.verification.trim().is_empty() {
                out.push_str(&format!(
                    "     verified: {}\n",
                    truncate(step.verification.trim(), 300)
                ));
            }
        }
        if !self.notes.trim().is_empty() {
            out.push_str(&format!("  notes: {}\n", truncate(self.notes.trim(), 500)));
        }
        if !self.last_error.trim().is_empty() {
            out.push_str(&format!(
                "  last error: {}\n",
                truncate(self.last_error.trim(), 300)
            ));
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct PlanStore {
    pub path: PathBuf,
}

impl PlanStore {
    pub fn new(home: &Path) -> Self {
        Self {
            path: home.join(PLAN_DIR).join(PLAN_FILE),
        }
    }

    pub fn load_all(&self) -> Vec<Plan> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let mut plans: Vec<Plan> = serde_json::from_str(&text).unwrap_or_default();
        for plan in &mut plans {
            plan.status = normalize_plan_status(&plan.status);
            for step in &mut plan.steps {
                step.status = normalize_step_status(&step.status);
            }
        }
        plans
    }

    fn save_all(&self, plans: &[Plan]) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(plans).unwrap_or_else(|_| "[]".to_string());
        crate::utils::atomic_write(&self.path, &(text + "\n"))
    }

    pub fn list(&self) -> Vec<Plan> {
        let mut plans = self.load_all();
        plans.sort_by(|a, b| b.updated.cmp(&a.updated));
        plans
    }

    pub fn open(&self) -> Vec<Plan> {
        let mut plans: Vec<Plan> = self.load_all().into_iter().filter(Plan::is_open).collect();
        plans.sort_by(|a, b| b.updated.cmp(&a.updated));
        plans
    }

    pub fn get(&self, reference: &str) -> Option<Plan> {
        let reference = reference.trim();
        if reference.is_empty() {
            return self.open().into_iter().next();
        }
        let needle = reference.to_lowercase();
        self.list().into_iter().find(|plan| {
            plan.id.to_lowercase() == needle
                || plan.id.to_lowercase().starts_with(&needle)
                || plan.goal.to_lowercase().contains(&needle)
        })
    }

    pub fn create(&self, goal: &str, steps: Vec<String>) -> std::io::Result<Plan> {
        let goal = goal.trim();
        if goal.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "plan goal is empty",
            ));
        }
        let mut plans = self.load_all();
        let now = now_iso();
        let id = format!("p-{}", slugify(goal, 32));
        let id = if plans.iter().any(|plan| plan.id == id) {
            format!("{}-{}", id, &uuid::Uuid::new_v4().simple().to_string()[..4])
        } else {
            id
        };
        let steps = if steps.is_empty() {
            vec![PlanStep::new(
                "Understand the objective and inspect the environment",
            )]
        } else {
            steps.into_iter().map(PlanStep::new).collect()
        };
        let plan = Plan {
            id,
            goal: goal.to_string(),
            created: now.clone(),
            updated: now,
            status: "active".to_string(),
            steps,
            notes: String::new(),
            last_error: String::new(),
        };
        plans.push(plan.clone());
        self.save_all(&plans)?;
        Ok(plan)
    }

    pub fn update_step(
        &self,
        plan_ref: &str,
        step_ref: usize,
        status: &str,
        result: Option<&str>,
        verification: Option<&str>,
    ) -> std::io::Result<Option<Plan>> {
        let mut plans = self.load_all();
        let Some(plan) = plans.iter_mut().find(|plan| {
            plan.id.eq_ignore_ascii_case(plan_ref)
                || plan.id.to_lowercase().starts_with(&plan_ref.to_lowercase())
                || plan.goal.to_lowercase().contains(&plan_ref.to_lowercase())
        }) else {
            return Ok(None);
        };
        if step_ref == 0 || step_ref > plan.steps.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("step {step_ref} is out of range (1..={})", plan.steps.len()),
            ));
        }
        let step = &mut plan.steps[step_ref - 1];
        let status = normalize_step_status(status);
        step.status = status.clone();
        if matches!(status.as_str(), "in_progress" | "failed") {
            step.attempts = step.attempts.saturating_add(1);
        }
        if let Some(result) = result {
            step.result = result.trim().to_string();
        }
        if let Some(verification) = verification {
            step.verification = verification.trim().to_string();
        }
        if status == "failed" {
            plan.last_error = result.unwrap_or_default().trim().to_string();
        }
        plan.updated = now_iso();
        let clone = plan.clone();
        self.save_all(&plans)?;
        Ok(Some(clone))
    }

    pub fn set_status(&self, plan_ref: &str, status: &str) -> std::io::Result<Option<Plan>> {
        let mut plans = self.load_all();
        let Some(plan) = plans.iter_mut().find(|plan| {
            plan.id.eq_ignore_ascii_case(plan_ref)
                || plan.id.to_lowercase().starts_with(&plan_ref.to_lowercase())
                || plan.goal.to_lowercase().contains(&plan_ref.to_lowercase())
        }) else {
            return Ok(None);
        };
        plan.status = normalize_plan_status(status);
        plan.updated = now_iso();
        let clone = plan.clone();
        self.save_all(&plans)?;
        Ok(Some(clone))
    }

    pub fn delete(&self, plan_ref: &str) -> std::io::Result<bool> {
        let mut plans = self.load_all();
        let before = plans.len();
        plans.retain(|plan| {
            !(plan.id.eq_ignore_ascii_case(plan_ref)
                || plan.id.to_lowercase().starts_with(&plan_ref.to_lowercase())
                || plan.goal.to_lowercase().contains(&plan_ref.to_lowercase()))
        });
        if plans.len() == before {
            return Ok(false);
        }
        self.save_all(&plans)?;
        Ok(true)
    }

    /// The next concrete thing to do, preferring a step already in progress so
    /// a restart resumes rather than restarts.
    pub fn next_action(&self) -> Option<(Plan, usize, PlanStep)> {
        for plan in self.open() {
            let next = plan
                .next_step()
                .map(|(index, step)| (index + 1, step.clone()));
            if let Some((index, step)) = next {
                return Some((plan, index, step));
            }
        }
        None
    }

    pub fn prompt_block(&self, max_chars: usize) -> String {
        let plans = self.open();
        if plans.is_empty() {
            return "_No active plans._".to_string();
        }
        let lines: Vec<String> = plans
            .iter()
            .take(4)
            .map(|plan| {
                let next = plan
                    .next_step()
                    .map(|(_, step)| format!(" · next: {}", truncate(&step.text, 140)))
                    .unwrap_or_default();
                format!(
                    "- {} [{}] {}/{} {}{}",
                    plan.id,
                    plan.status,
                    plan.done_steps(),
                    plan.steps.len(),
                    truncate(&plan.goal, 180),
                    next
                )
            })
            .collect();
        truncate(&lines.join("\n"), max_chars)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_persist_and_resume() {
        let dir = std::env::temp_dir().join(format!("miniagi-plan-{}", crate::utils::random_u32()));
        fs::create_dir_all(&dir).unwrap();
        let store = PlanStore::new(&dir);
        let plan = store
            .create(
                "Ship the release",
                vec!["run tests".to_string(), "tag".to_string()],
            )
            .unwrap();
        assert_eq!(plan.steps.len(), 2);
        store
            .update_step(&plan.id, 1, "in_progress", None, None)
            .unwrap();
        let (_, index, step) = store.next_action().unwrap();
        assert_eq!(index, 1);
        assert_eq!(step.status, "in_progress");

        // A fresh store (simulating a restart) sees the same state.
        let reloaded = PlanStore::new(&dir);
        assert_eq!(reloaded.open().len(), 1);
        reloaded
            .update_step(
                &plan.id,
                1,
                "done",
                Some("tests passed"),
                Some("cargo test"),
            )
            .unwrap();
        let (_, index, step) = reloaded.next_action().unwrap();
        assert_eq!(index, 2);
        assert_eq!(step.status, "pending");
        reloaded.set_status(&plan.id, "done").unwrap();
        assert!(reloaded.open().is_empty());
        fs::remove_dir_all(dir).ok();
    }
}
