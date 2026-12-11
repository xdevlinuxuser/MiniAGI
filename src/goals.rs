use regex::Regex;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::utils::{atomic_write, read_text};

pub const GOALS_HEADER: &str = "# GOALS\n\nActive goals for autonomous work. `miniagi autopilot` picks the first unchecked item.\n\n";

fn checkbox_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\s*[-*]\s+\[)( |x|X)(\]\s+)(.*)$").expect("valid regex"))
}

#[derive(Debug, Clone)]
pub struct Goal {
    pub index: usize,
    pub text: String,
    pub done: bool,
    pub line_no: usize,
}

#[derive(Debug, Clone)]
pub struct GoalsStore {
    pub path: PathBuf,
}

impl GoalsStore {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }

    fn lines(&self) -> Vec<String> {
        match read_text(&self.path, None) {
            Ok(text) => text.lines().map(|line| line.to_string()).collect(),
            Err(_) => GOALS_HEADER.lines().map(|line| line.to_string()).collect(),
        }
    }

    fn save(&self, lines: &[String]) -> io::Result<()> {
        atomic_write(
            &self.path,
            &(lines.join("\n").trim_end().to_string() + "\n"),
        )
    }

    pub fn list(&self) -> Vec<Goal> {
        let mut goals = Vec::new();
        for (line_no, line) in self.lines().iter().enumerate() {
            if let Some(captures) = checkbox_re().captures(line) {
                goals.push(Goal {
                    index: goals.len() + 1,
                    text: captures[4].trim().to_string(),
                    done: captures[2].eq_ignore_ascii_case("x"),
                    line_no,
                });
            }
        }
        goals
    }

    pub fn next_open(&self) -> Option<Goal> {
        self.list().into_iter().find(|goal| !goal.done)
    }

    pub fn add(&self, text: &str) -> io::Result<Goal> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "goal text is empty",
            ));
        }
        let mut lines = self.lines();
        if lines.is_empty() {
            lines = GOALS_HEADER.lines().map(|line| line.to_string()).collect();
        }
        let mut insert_at = lines.len();
        for (i, line) in lines.iter().enumerate() {
            if checkbox_re().is_match(line) {
                insert_at = i + 1;
            }
        }
        lines.insert(insert_at, format!("- [ ] {}", text));
        self.save(&lines)?;
        Ok(self.list().last().cloned().expect("goal was just added"))
    }

    fn locate(&self, reference: &str) -> Option<Goal> {
        let goals = self.list();
        let reference = reference.trim();
        if let Ok(index) = reference.parse::<usize>() {
            return goals.into_iter().find(|goal| goal.index == index);
        }
        let needle = reference.to_lowercase();
        goals
            .iter()
            .find(|goal| goal.text.to_lowercase() == needle)
            .cloned()
            .or_else(|| {
                goals
                    .into_iter()
                    .find(|goal| !needle.is_empty() && goal.text.to_lowercase().contains(&needle))
            })
    }

    pub fn mark(&self, reference: &str, done: bool) -> io::Result<Option<Goal>> {
        let Some(goal) = self.locate(reference) else {
            return Ok(None);
        };
        let mut lines = self.lines();
        if let Some(captures) = checkbox_re().captures(&lines[goal.line_no]) {
            lines[goal.line_no] = format!(
                "{}{}{}{}",
                &captures[1],
                if done { "x" } else { " " },
                &captures[3],
                &captures[4]
            );
        }
        self.save(&lines)?;
        Ok(self.locate(reference))
    }

    pub fn remove(&self, reference: &str) -> io::Result<Option<Goal>> {
        let Some(goal) = self.locate(reference) else {
            return Ok(None);
        };
        let mut lines = self.lines();
        lines.remove(goal.line_no);
        self.save(&lines)?;
        Ok(Some(goal))
    }

    pub fn clear_done(&self) -> io::Result<usize> {
        let done: Vec<Goal> = self.list().into_iter().filter(|goal| goal.done).collect();
        if done.is_empty() {
            return Ok(0);
        }
        let mut lines = self.lines();
        for goal in done.iter().rev() {
            lines.remove(goal.line_no);
        }
        self.save(&lines)?;
        Ok(done.len())
    }

    pub fn prompt_block(&self) -> String {
        let goals = self.list();
        if goals.is_empty() {
            return "_No goals yet._".to_string();
        }
        goals
            .iter()
            .map(|goal| {
                format!(
                    "- [{}] ({}) {}",
                    if goal.done { "x" } else { " " },
                    goal.index,
                    goal.text
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
