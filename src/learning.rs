use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;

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
        .provider_arc()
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
        let memory_ok = app
            .memory
            .add_typed(
                &text,
                tags.clone(),
                item.importance.clamp(1, 5),
                "reflection",
                "reflective",
            )
            .is_ok();
        let title = format!("Reflection: {}", truncate(&text, 90));
        let lesson_ok = app
            .lessons
            .add(
                &title,
                &text,
                "reflection",
                tags,
                item.importance.clamp(1, 5),
                "reflection",
            )
            .is_ok();
        if memory_ok || lesson_ok {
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

// ------------------------------------------------------- always-on learning

#[derive(Debug, Default, Clone)]
struct ToolRun {
    name: String,
    arguments: String,
    output: String,
    ok: bool,
}

#[derive(Debug, Default, Clone)]
pub struct LearnReport {
    pub tool_calls: usize,
    pub failures: usize,
    pub recovered: usize,
    pub created: usize,
    pub reinforced: usize,
}

impl LearnReport {
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("{} tool calls", self.tool_calls)];
        if self.failures > 0 {
            parts.push(format!("{} failures", self.failures));
        }
        if self.recovered > 0 {
            parts.push(format!("{} recovered", self.recovered));
        }
        if self.created + self.reinforced > 0 {
            parts.push(format!(
                "{} new / {} reinforced lessons",
                self.created, self.reinforced
            ));
        }
        parts.join(", ")
    }
}

/// The deterministic learning pass. It runs after every top-level session,
/// regardless of whether the model chose to reflect, and records lessons only
/// when the transcript contains real evidence: a failure that was recovered, a
/// user correction, or a reusable tool/procedure that actually succeeded.
pub fn always_learn(
    app: &App,
    messages: &[Message],
    final_text: &str,
    session_id: &str,
) -> LearnReport {
    let _ = app.lessons.ensure();
    let mut report = LearnReport::default();
    if messages.is_empty() {
        return report;
    }

    let mut outputs: HashMap<String, (String, bool)> = HashMap::new();
    for message in messages {
        if message.role == "tool" {
            if let Some(id) = &message.tool_call_id {
                let ok = tool_output_ok(&message.content);
                outputs.insert(id.clone(), (message.content.clone(), ok));
            }
        }
    }

    let mut runs: Vec<ToolRun> = Vec::new();
    for message in messages {
        for call in &message.tool_calls {
            if let Some((output, ok)) = outputs.get(&call.id) {
                runs.push(ToolRun {
                    name: call.name.clone(),
                    arguments: truncate(&call.arguments.to_string(), 600),
                    output: app.secrets.redact(output),
                    ok: *ok,
                });
            }
        }
    }
    report.tool_calls = runs.len();
    report.failures = runs.iter().filter(|run| !run.ok).count();

    // 1. Failure -> later success with the same tool is the strongest signal.
    let mut recorded = 0usize;
    for (index, run) in runs.iter().enumerate() {
        if run.ok {
            continue;
        }
        let recovery = runs
            .iter()
            .skip(index + 1)
            .find(|later| later.name == run.name && later.ok);
        let Some(recovery) = recovery else {
            continue;
        };
        if recorded >= 3 {
            break;
        }
        report.recovered += 1;
        let error = first_line(&run.output);
        let title = format!(
            "Recover from {} failure: {}",
            run.name,
            truncate(&error, 90)
        );
        let body = format!(
            "A `{}` call failed with:\n{}\n\nA later `{}` call succeeded with arguments:\n{}\n\n\
Read the error and change the approach instead of retrying the same call. This is the \
recovered pattern.",
            run.name,
            truncate(&run.output, 900),
            recovery.name,
            truncate(&recovery.arguments, 600)
        );
        record(
            app,
            &mut report,
            &title,
            &body,
            "failure-recovery",
            vec![run.name.clone(), "recovery".to_string()],
            4,
            session_id,
        );
        recorded += 1;
    }

    // 2. Explicit user corrections and constraints are binding.
    if let Some(user) = messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .map(|message| message.content.trim())
        .filter(|text| !text.is_empty())
    {
        let lower = user.to_ascii_lowercase();
        let correction = [
            "actually",
            "not what",
            "instead",
            "don't ",
            "do not ",
            "stop ",
            "wrong",
            "i said",
            "should have",
            "from now on",
            "always ",
            "never ",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
            || lower.starts_with("no,")
            || lower.starts_with("no ")
            || lower.starts_with("nope");
        if correction && user.chars().count() <= 700 {
            let title = format!("User correction: {}", truncate(user, 100));
            let body = format!(
                "The user corrected or constrained the work:\n\n> {}\n\nAssistant response:\n{}\n\n\
Treat this as binding for similar future work. Verify the premise before acting instead of \
repeating the corrected behavior.",
                truncate(&app.secrets.redact(user), 600),
                truncate(&app.secrets.redact(final_text), 600)
            );
            record(
                app,
                &mut report,
                &title,
                &body,
                "correction",
                vec!["user".to_string(), "correction".to_string()],
                4,
                session_id,
            );
        }
    }

    // 3. Tools and skills the agent created are durable capabilities.
    for run in &runs {
        if !run.ok {
            continue;
        }
        let Ok(args) = serde_json::from_str::<serde_json::Value>(&run.arguments) else {
            continue;
        };
        let action = args
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if run.name == "tool" && action == "create" {
            if let Some(name) = args.get("name").and_then(serde_json::Value::as_str) {
                let description = args
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("custom tool");
                record(
                    app,
                    &mut report,
                    &format!("Custom tool available: {name}"),
                    &format!(
                        "The agent created a reusable custom tool `{name}`: {description}\n\n\
Call it by name, or manage it with the `tool` tool. It lives in ~/.miniagi/TOOLS.",
                    ),
                    "procedure",
                    vec!["tool".to_string(), "custom".to_string()],
                    3,
                    session_id,
                );
            }
        }
        if run.name == "learn" {
            let kind = args
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("skill");
            if kind == "skill" {
                if let Some(name) = args.get("name").and_then(serde_json::Value::as_str) {
                    record(
                        app,
                        &mut report,
                        &format!("Skill available: {name}"),
                        &format!(
                            "A reusable skill `{name}` was captured successfully. Load it with the \
`skill` tool before repeating this kind of work."
                        ),
                        "procedure",
                        vec!["skill".to_string()],
                        3,
                        session_id,
                    );
                }
            } else if let Some(text) = args.get("text").and_then(serde_json::Value::as_str) {
                let text = app.secrets.redact(text);
                record(
                    app,
                    &mut report,
                    &format!("Agent note: {}", truncate(&first_line(&text), 90)),
                    &text,
                    kind,
                    vec!["agent".to_string()],
                    3,
                    session_id,
                );
            }
        }
        if run.name == "skill" && action == "record" {
            let success = args
                .get("success")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            let name = args
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let note = args
                .get("note")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if !success {
                record(
                    app,
                    &mut report,
                    &format!("Skill failed: {name}"),
                    &format!(
                        "Using skill `{name}` failed. Note from the run:\n{}\n\n\
Inspect the skill and its evidence before trusting it again; update it if the world changed.",
                        truncate(&app.secrets.redact(note), 600)
                    ),
                    "failure-recovery",
                    vec!["skill".to_string(), "failure".to_string()],
                    4,
                    session_id,
                );
            }
        }
    }

    // 4. A successful, non-trivial tool sequence is a reusable approach.
    if report.created == 0 && report.reinforced == 0 && runs.len() >= 5 && report.failures == 0 {
        let user = messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(|message| message.content.trim())
            .unwrap_or_default();
        if user.chars().count() >= 80 {
            let tools: Vec<String> = runs.iter().map(|run| run.name.clone()).collect();
            let headline = first_line(user);
            let title = format!("Working approach: {}", truncate(&headline, 90));
            let body = format!(
                "A non-trivial request completed without tool failures using this sequence:\n\
{}\n\nFinal answer:\n{}\n\nReuse this tool order when the task is similar, and verify it \
still applies before assuming.",
                tools
                    .iter()
                    .map(|tool| format!("- {tool}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                truncate(&app.secrets.redact(final_text), 700)
            );
            record(
                app,
                &mut report,
                &title,
                &body,
                "procedure",
                vec!["workflow".to_string()],
                2,
                session_id,
            );
        }
    }

    // Always leave a durable trace of what the pass saw, even when no lesson
    // crossed the evidence threshold.
    let _ = crate::utils::append_jsonl(
        &app.home
            .join(crate::lessons::LESSON_DIR)
            .join("sessions.jsonl"),
        &json!({
            "ts": now_iso(),
            "session": session_id,
            "messages": messages.len(),
            "tool_calls": report.tool_calls,
            "failures": report.failures,
            "recovered": report.recovered,
            "created": report.created,
            "reinforced": report.reinforced,
        }),
    );
    report
}

#[allow(clippy::too_many_arguments)]
fn record(
    app: &App,
    report: &mut LearnReport,
    title: &str,
    body: &str,
    kind: &str,
    tags: Vec<String>,
    importance: u8,
    source: &str,
) {
    match app.lessons.add(title, body, kind, tags, importance, source) {
        Ok((_, true)) => report.created += 1,
        Ok((_, false)) => report.reinforced += 1,
        Err(_) => {}
    }
}

fn tool_output_ok(output: &str) -> bool {
    let trimmed = output.trim_start();
    if trimmed.starts_with("Error:")
        || trimmed.starts_with("Permission denied:")
        || trimmed.contains("timed_out:")
        || trimmed.starts_with("cancelled by user")
    {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("exit_code: ") {
        if !rest.starts_with('0') {
            return false;
        }
    }
    if let Some(rest) = trimmed.strip_prefix("HTTP ") {
        if let Some(code) = rest
            .split_whitespace()
            .next()
            .and_then(|code| code.parse::<u16>().ok())
        {
            if code >= 400 {
                return false;
            }
        }
    }
    true
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("unknown error")
        .to_string()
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
        .provider_arc()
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
