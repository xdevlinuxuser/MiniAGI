use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::app::App;
use crate::session::Message;
use crate::utils::{atomic_write, now_iso, read_text, truncate};

#[derive(Debug, Clone, Serialize)]
pub struct ReflectionReport {
    pub memories: usize,
    pub lessons: usize,
    pub skills: Vec<String>,
    pub goals: usize,
}

impl ReflectionReport {
    pub fn summary(&self) -> String {
        if self.memories + self.lessons + self.skills.len() + self.goals == 0 {
            return "nothing new to save".to_string();
        }
        let mut parts = Vec::new();
        if self.memories > 0 {
            parts.push(format!("{} memories", self.memories));
        }
        if self.lessons > 0 {
            parts.push(format!("{} lessons", self.lessons));
        }
        if !self.skills.is_empty() {
            parts.push(format!("{} skills", self.skills.len()));
        }
        if self.goals > 0 {
            parts.push(format!("{} goals", self.goals));
        }
        format!("saved {}", parts.join(", "))
    }
}

#[derive(Debug, Default, Deserialize)]
struct MemoryItem {
    #[serde(default)]
    text: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default = "default_importance")]
    importance: u8,
}

fn default_importance() -> u8 {
    3
}

#[derive(Debug, Default, Deserialize)]
struct SkillItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
}

#[derive(Debug, Default, Deserialize)]
struct ReflectionJson {
    #[serde(default)]
    memories: Vec<MemoryItem>,
    #[serde(default)]
    lessons: Vec<MemoryItem>,
    #[serde(default)]
    skills: Vec<SkillItem>,
    #[serde(default)]
    goals: Vec<String>,
}

fn extract_json(text: &str) -> Result<&str> {
    let start = text
        .find('{')
        .ok_or_else(|| anyhow!("model did not return JSON"))?;
    let end = text
        .rfind('}')
        .ok_or_else(|| anyhow!("model did not return JSON"))?;
    if end <= start {
        bail!("model returned malformed JSON");
    }
    Ok(&text[start..=end])
}

fn render_transcript(messages: &[Message], limit: usize) -> String {
    let start = messages.len().saturating_sub(limit);
    let mut lines = Vec::new();
    for message in &messages[start..] {
        let role = message.role.to_uppercase();
        let mut content = truncate(message.content.trim(), 1500);
        if !message.tool_calls.is_empty() {
            let calls: Vec<String> = message
                .tool_calls
                .iter()
                .map(|call| {
                    format!(
                        "{}({})",
                        call.name,
                        truncate(&call.arguments.to_string(), 400)
                    )
                })
                .collect();
            content.push_str(&format!("\n[tool calls: {}]", calls.join("; ")));
        }
        lines.push(format!("{role}: {content}"));
    }
    truncate(&lines.join("\n\n"), 28_000)
}

pub fn reflect(app: &App, messages: &[Message]) -> Result<Option<ReflectionReport>> {
    if messages.is_empty() {
        return Ok(None);
    }
    let transcript = app.secrets.redact(&render_transcript(messages, 40));
    let system = "You are MiniAGI's reflection module. Review the session transcript and extract only durable knowledge. \
Return ONLY a JSON object, no prose, with this shape:\n\
{\"memories\":[{\"text\":\"...\",\"tags\":[\"...\"],\"importance\":3}],\
\"lessons\":[{\"text\":\"...\",\"tags\":[\"...\"],\"importance\":3}],\
\"skills\":[{\"name\":\"...\",\"description\":\"...\",\"body\":\"markdown\"}],\
\"goals\":[\"...\"]}\n\
Rules: at most 5 memories, 3 lessons, 1 skill, 3 goals. Memories are facts about the user, machine, projects, or preferences. \
Lessons are hard-won procedures or mistakes to avoid. A skill is only for a repeatable task that succeeded and is worth reusing. \
Never store secrets, tokens, passwords, file contents, or transient noise. If nothing is worth saving, return empty arrays.";
    let user = format!("Session transcript:\n\n{transcript}");
    let response = app
        .provider
        .complete(system, &[Message::user(&user)], &[], Some(1800))
        .context("reflection model call failed")?;
    let data: ReflectionJson = match serde_json::from_str(extract_json(&response.text)?) {
        Ok(data) => data,
        Err(error) => {
            let _ = log_reflection(
                app,
                &json!({
                    "ts": now_iso(),
                    "error": error.to_string(),
                    "raw": truncate(&response.text, 2000),
                }),
            );
            return Err(anyhow!("could not parse reflection JSON: {error}"));
        }
    };

    let mut report = ReflectionReport {
        memories: 0,
        lessons: 0,
        skills: Vec::new(),
        goals: 0,
    };

    for item in data.memories.iter().take(5) {
        let text = app.secrets.redact(item.text.trim());
        if text.trim().is_empty() {
            continue;
        }
        let mut tags = item.tags.clone();
        tags.push("reflection".to_string());
        if app
            .memory
            .add_typed(
                &text,
                tags,
                item.importance.clamp(1, 5),
                "reflection",
                "semantic",
            )
            .is_ok()
        {
            report.memories += 1;
        }
    }
    for item in data.lessons.iter().take(3) {
        let text = app.secrets.redact(item.text.trim());
        if text.trim().is_empty() {
            continue;
        }
        let mut tags = item.tags.clone();
        tags.push("lesson".to_string());
        if app
            .memory
            .add_typed(
                &text,
                tags,
                item.importance.clamp(1, 5),
                "reflection",
                "reflective",
            )
            .is_ok()
        {
            report.lessons += 1;
        }
    }
    for skill in data.skills.iter().take(1) {
        let name = app.secrets.redact(skill.name.trim());
        let body = app.secrets.redact(&skill.body);
        if name.trim().is_empty() || body.trim().is_empty() {
            continue;
        }
        let description = app.secrets.redact(&skill.description);
        if let Ok((_, true)) = app.skills.create(&name, &description, &body, false) {
            report.skills.push(name);
        }
    }
    let existing_goals: Vec<String> = app
        .goals
        .list()
        .into_iter()
        .map(|goal| goal.text.to_lowercase())
        .collect();
    for goal in data.goals.iter().take(3) {
        let text = app.secrets.redact(goal.trim());
        let text = text.trim();
        if text.is_empty()
            || existing_goals
                .iter()
                .any(|existing| existing == &text.to_lowercase())
        {
            continue;
        }
        if app.goals.add(text).is_ok() {
            report.goals += 1;
        }
    }

    let _ = log_reflection(
        app,
        &json!({
            "ts": now_iso(),
            "memories": report.memories,
            "lessons": report.lessons,
            "skills": report.skills,
            "goals": report.goals,
        }),
    );
    Ok(Some(report))
}

fn log_reflection(app: &App, value: &serde_json::Value) -> Result<()> {
    crate::utils::append_jsonl(&app.home.join("logs").join("reflections.jsonl"), value)
        .context("could not write reflection log")
}

#[derive(Debug, Default, Deserialize)]
struct DreamJson {
    #[serde(default)]
    insights: Vec<MemoryItem>,
    #[serde(default)]
    skills: Vec<SkillItem>,
    #[serde(default)]
    forget: Vec<String>,
    #[serde(default)]
    goals: Vec<String>,
}

pub fn dream(app: &App) -> Result<String> {
    let memories = app.memory.recent(80);
    if memories.is_empty() {
        return Ok("Nothing to dream about yet. Have a session first.".to_string());
    }
    let memory_text: Vec<String> = memories
        .iter()
        .map(|entry| {
            format!(
                "- {} | {} | {} | {}",
                entry.id,
                entry.ts.chars().take(10).collect::<String>(),
                entry.tags.join(","),
                truncate(&entry.text, 500)
            )
        })
        .collect();
    let payload = format!(
        "Recent memories:\n{}\n\nSkills:\n{}\n\nGoals:\n{}",
        app.secrets
            .redact(&truncate(&memory_text.join("\n"), 16_000)),
        app.skills.index_text(4000),
        app.goals.prompt_block()
    );
    let system = "You are MiniAGI's dream/consolidation module. Find non-obvious connections, missing procedures, and stale facts. \
Return ONLY a JSON object, no prose:\n\
{\"insights\":[{\"text\":\"...\",\"tags\":[\"...\"],\"importance\":4}],\
\"skills\":[{\"name\":\"...\",\"description\":\"...\",\"body\":\"markdown\"}],\
\"forget\":[\"memory-id\"],\"goals\":[\"...\"]}\n\
Rules: at most 8 insights, 2 skills, 5 forget ids, 3 goals. Insights must be genuinely useful deductions or plans, not restatements. \
Create a skill only for a repeatable procedure that is clearly supported by memory. Only forget duplicate, obsolete, or wrong memories. \
Never include secrets. Return empty arrays when unsure.";
    let response = app
        .provider
        .complete(system, &[Message::user(&payload)], &[], Some(2200))
        .context("dream model call failed")?;
    let data: DreamJson = serde_json::from_str(extract_json(&response.text)?)
        .context("could not parse dream JSON")?;

    let mut insights = Vec::new();
    for item in data.insights.iter().take(8) {
        let text = app.secrets.redact(item.text.trim());
        if text.trim().is_empty() {
            continue;
        }
        let mut tags = item.tags.clone();
        tags.push("insight".to_string());
        if app
            .memory
            .add_typed(
                &text,
                tags,
                item.importance.clamp(1, 5),
                "dream",
                "reflective",
            )
            .is_ok()
        {
            insights.push(text);
        }
    }
    let mut skills = Vec::new();
    for skill in data.skills.iter().take(2) {
        let name = app.secrets.redact(skill.name.trim());
        let body = app.secrets.redact(&skill.body);
        if name.trim().is_empty() || body.trim().is_empty() {
            continue;
        }
        let description = app.secrets.redact(&skill.description);
        if let Ok((_, true)) = app.skills.create(&name, &description, &body, false) {
            skills.push(name);
        }
    }
    let mut forgotten = 0usize;
    for id in data.forget.iter().take(5) {
        forgotten += app.memory.forget(Some(id), None, 1).len();
    }
    let existing: Vec<String> = app
        .goals
        .list()
        .into_iter()
        .map(|goal| goal.text.to_lowercase())
        .collect();
    let mut goals = Vec::new();
    for goal in data.goals.iter().take(3) {
        let text = app.secrets.redact(goal.trim());
        let text = text.trim();
        if text.is_empty() || existing.iter().any(|item| item == &text.to_lowercase()) {
            continue;
        }
        if app.goals.add(text).is_ok() {
            goals.push(text.to_string());
        }
    }
    let consolidation = app.memory.consolidate().unwrap_or_default();

    let mut report = format!(
        "Dream complete: {} insights, {} skills, {} forgotten, {} merged duplicates, {} goals.",
        insights.len(),
        skills.len(),
        forgotten,
        consolidation.merged,
        goals.len()
    );
    if consolidation.merged > 0 {
        report.push_str(&format!(
            "\nMemory consolidated: {} → {} entries.",
            consolidation.before, consolidation.after
        ));
    }
    if !insights.is_empty() {
        report.push_str("\n\nInsights:\n");
        for insight in &insights {
            report.push_str(&format!("- {}\n", truncate(insight, 500)));
        }
    }
    if !skills.is_empty() {
        report.push_str(&format!("\nSkills: {}\n", skills.join(", ")));
    }
    if !goals.is_empty() {
        report.push_str(&format!("Goals: {}\n", goals.join(" | ")));
    }

    let dreams_path = app.home.join("DREAMS.md");
    let mut text = read_text(&dreams_path, None).unwrap_or_else(|_| {
        "# DREAMS\n\nConsolidated insights from offline reflection.\n".to_string()
    });
    text.push_str(&format!("\n## {}\n\n{}\n", now_iso(), report));
    atomic_write(&dreams_path, &text)?;
    let _ = crate::utils::append_jsonl(
        &app.home.join("logs").join("dreams.jsonl"),
        &json!({
            "ts": now_iso(),
            "insights": insights.len(),
            "skills": skills,
            "forgotten": forgotten,
            "merged": consolidation.merged,
            "goals": goals,
        }),
    );
    Ok(report)
}
