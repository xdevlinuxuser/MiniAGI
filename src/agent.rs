use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app::App;
use crate::interrupt;
use crate::learning;
use crate::llm::{is_token_limit_error, LlmResponse};
use crate::prompt::{build_compact_system_prompt, build_system_prompt};
use crate::session::{Message, Session, Todo, ToolCall, Usage};
use crate::tools::{ToolContext, ToolResult};
use crate::utils::{json_preview, truncate};

#[derive(Debug, Clone, Serialize)]
pub enum Event {
    Assistant(String),
    ToolStart {
        name: String,
        args: String,
    },
    ToolEnd {
        name: String,
        ok: bool,
        output: String,
    },
    Usage(Usage),
    Step(u32),
    Warning(String),
    Reflection(String),
}

pub struct Agent {
    app: Arc<App>,
    session: Session,
    todos: Arc<Mutex<Vec<Todo>>>,
    depth: usize,
    max_steps: u32,
    auto_reflect: bool,
    event: Option<Box<dyn FnMut(Event)>>,
}

impl Agent {
    pub fn new(
        app: Arc<App>,
        session: Session,
        todos: Arc<Mutex<Vec<Todo>>>,
        depth: usize,
        auto_reflect: bool,
    ) -> Self {
        let max_steps = app.config.max_steps.max(1);
        Self {
            app,
            session,
            todos,
            depth,
            max_steps,
            auto_reflect,
            event: None,
        }
    }

    pub fn set_max_steps(&mut self, max_steps: u32) {
        self.max_steps = max_steps.max(1);
    }

    pub fn set_event_handler(&mut self, handler: Box<dyn FnMut(Event)>) {
        self.event = Some(handler);
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    pub fn messages(&self) -> &[Message] {
        &self.session.messages
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Re-run the most recent user turn in place, dropping its previous answer
    /// and tool traffic from the session log first.
    pub fn retry_last(&mut self) -> Result<Option<String>> {
        let Some(index) = self
            .session
            .messages
            .iter()
            .rposition(|message| message.role == "user")
        else {
            return Ok(None);
        };
        let input = self.session.messages[index].content.clone();
        self.session.messages.truncate(index);
        self.session
            .rewrite_messages()
            .context("failed to rewrite session after retry")?;
        self.run(&input).map(Some)
    }

    /// Remove the most recent user turn and everything after it.
    pub fn undo_last_turn(&mut self) -> Result<Option<String>> {
        let Some(index) = self
            .session
            .messages
            .iter()
            .rposition(|message| message.role == "user")
        else {
            return Ok(None);
        };
        let removed = self.session.messages.split_off(index);
        self.session
            .rewrite_messages()
            .context("failed to rewrite session after undo")?;
        self.session
            .save_meta()
            .context("failed to save session after undo")?;
        Ok(removed.first().map(|message| message.content.clone()))
    }

    /// Force a context trim to roughly half the configured window.
    pub fn compact_now(&mut self) -> (usize, usize) {
        let before = self.session.messages.len();
        let target = (self.app.config.max_context_messages.max(4) / 2).max(2);
        self.compact_to(target);
        (before, self.session.messages.len())
    }

    pub fn run(&mut self, input: &str) -> Result<String> {
        if input.trim().is_empty() {
            bail!("input is empty");
        }
        self.session
            .push(Message::user(input))
            .context("failed to save user message")?;
        self.check_cancel()?;
        let mut final_text = String::new();
        let mut finished = false;
        let mut had_tool_calls = false;
        let mut failure_streak = 0u32;
        let mut last_failure: Option<String> = None;
        let mut compact_mode = false;

        for step in 1..=self.max_steps {
            self.check_cancel()?;
            self.emit(Event::Step(step));
            self.compact();
            // Re-read schemas each step so a tool created earlier in this run
            // (including by a subagent sharing the registry) is callable now.
            let (system, schemas) = if compact_mode {
                (
                    build_compact_system_prompt(
                        &self.app,
                        &self.session.messages,
                        &self.session.meta.context_summary,
                        self.depth,
                    ),
                    self.app.tools.compact_schemas(),
                )
            } else {
                (
                    build_system_prompt(
                        &self.app,
                        &self.session.messages,
                        &self.session.meta.context_summary,
                        self.depth,
                    ),
                    self.app.tools.schemas(),
                )
            };
            let max_tokens = Some(self.app.config.max_tokens.max(256));
            let mut response = complete_cancellable(
                &self.app,
                &system,
                &self.session.messages,
                &schemas,
                max_tokens,
            );
            if let Err(error) = &response {
                let message = format!("{error:#}");
                if !compact_mode && is_token_limit_error(&message) {
                    // Free-tier providers often cap the whole request well
                    // below the model's real context. Retrying with a small
                    // prompt and the core toolset usually fits, and staying
                    // compact for the rest of the run avoids the same wall.
                    let (before, after) = self.compact_now();
                    self.emit(Event::Warning(format!(
                        "provider token limit hit; retrying in compact mode (context {before} -> {after} messages)"
                    )));
                    let compact_system = build_compact_system_prompt(
                        &self.app,
                        &self.session.messages,
                        &self.session.meta.context_summary,
                        self.depth,
                    );
                    let compact_schemas = self.app.tools.compact_schemas();
                    let compact_max = Some(self.app.config.max_tokens.clamp(256, 1024));
                    response = complete_cancellable(
                        &self.app,
                        &compact_system,
                        &self.session.messages,
                        &compact_schemas,
                        compact_max,
                    );
                    if response.is_ok() {
                        compact_mode = true;
                    }
                }
            }
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    self.check_cancel()?;
                    return Err(error.context(format!("model call failed at step {step}")));
                }
            };
            self.check_cancel()?;

            let mut usage = self.session.meta.usage.clone();
            usage.add(&response.usage);
            self.session.meta.usage = usage.clone();
            self.emit(Event::Usage(usage));

            let calls = response.tool_calls.clone();
            let text = self.app.secrets.redact(&response.text);
            self.session
                .push(Message::assistant(&text, calls.clone()))
                .context("failed to save assistant message")?;
            if !text.trim().is_empty() {
                self.emit(Event::Assistant(text.clone()));
            }

            if calls.is_empty() {
                final_text = text;
                finished = true;
                break;
            }

            had_tool_calls = true;
            for call in &calls {
                if interrupt::cancelled() {
                    // Answer any remaining tool calls locally so the session
                    // never ends with an assistant turn missing tool results.
                    let output = "Error: cancelled by user.".to_string();
                    self.emit(Event::ToolEnd {
                        name: call.name.clone(),
                        ok: false,
                        output: output.clone(),
                    });
                    self.session
                        .push(Message::tool(call, &output))
                        .context("failed to save cancelled tool result")?;
                    continue;
                }
                let preview = self.app.secrets.redact(&json_preview(&call.arguments, 400));
                self.emit(Event::ToolStart {
                    name: call.name.clone(),
                    args: preview,
                });
                let result = self.execute_tool(call);
                let output = self.app.secrets.redact(&result.output);
                let mut output = truncate(&output, self.app.config.max_tool_output);
                if result.ok {
                    failure_streak = 0;
                    last_failure = None;
                } else {
                    let signature = format!("{}:{}", call.name, truncate(&result.output, 160));
                    if last_failure.as_deref() == Some(signature.as_str()) {
                        failure_streak = failure_streak.saturating_add(1);
                    } else {
                        failure_streak = 1;
                    }
                    last_failure = Some(signature);
                    if failure_streak >= 2 {
                        // Self-debugging: repeated identical failures mean the
                        // current approach is wrong, not that a retry will work.
                        output.push_str(
                            "\n\n[self-check] This call failed the same way more than once. \
Do not retry it unchanged: read the error carefully, verify the premise with another tool, \
and try a different approach.",
                        );
                        self.emit(Event::Warning(
                            "repeated tool failure: prompting a change of approach".to_string(),
                        ));
                    }
                }
                self.emit(Event::ToolEnd {
                    name: call.name.clone(),
                    ok: result.ok,
                    output: truncate(&output, 800),
                });
                self.session
                    .push(Message::tool_with_images(
                        call,
                        &output,
                        result.images.clone(),
                    ))
                    .context("failed to save tool result")?;
            }
            self.sync_todos();
            self.check_cancel()?;
            if let Err(error) = self.session.save_meta() {
                self.emit(Event::Warning(format!("could not save session: {error}")));
            }
        }

        if !finished {
            self.emit(Event::Warning(format!(
                "Stopped after {} steps without a final answer.",
                self.max_steps
            )));
            final_text = self
                .session
                .messages
                .last()
                .map(|message| message.content.clone())
                .unwrap_or_default();
        }

        self.sync_todos();
        if let Err(error) = self.session.save_meta() {
            self.emit(Event::Warning(format!("could not save session: {error}")));
        }

        // Deterministic learning runs after every top-level session, whether or
        // not the model chose to reflect. It only writes lessons when the
        // transcript contains real evidence.
        if self.depth == 0 && !interrupt::cancelled() {
            let learn = learning::always_learn(
                &self.app,
                &self.session.messages,
                &final_text,
                &self.session.meta.id,
            );
            if learn.created > 0 {
                self.emit(Event::Reflection(format!("learned: {}", learn.summary())));
            }
        }

        if self.depth == 0
            && self.auto_reflect
            && self.app.config.auto_reflect
            && had_tool_calls
            && !interrupt::cancelled()
        {
            match learning::reflect(&self.app, &self.session.messages) {
                Ok(Some(report)) => self.emit(Event::Reflection(report.summary())),
                Ok(None) => {}
                Err(error) => {
                    self.emit(Event::Warning(format!("reflection skipped: {error:#}")));
                }
            }
        }

        Ok(self.app.secrets.redact(&final_text))
    }

    /// Stop the current run cleanly. If cancellation happened before the
    /// model replied, close the open user turn so the next request still has
    /// alternating roles for providers that require it.
    fn check_cancel(&mut self) -> Result<()> {
        if !interrupt::cancelled() {
            return Ok(());
        }
        if self
            .session
            .messages
            .last()
            .map(|message| message.role.as_str())
            == Some("user")
        {
            let _ = self.session.push(Message::assistant(
                "Response cancelled by user.",
                Vec::new(),
            ));
            let _ = self.session.save_meta();
        }
        bail!("request cancelled by user")
    }

    fn execute_tool(&self, call: &ToolCall) -> ToolResult {
        let Some(tool) = self.app.tools.get(&call.name) else {
            return ToolResult::fail(format!("Error: unknown tool '{}'.", call.name));
        };
        let (allowed, reason) = self.app.permissions.check(
            &call.name,
            &call.arguments,
            tool.mutating_for(&call.arguments),
        );
        if !allowed {
            return ToolResult::fail(format!("Permission denied: {reason}"));
        }
        let context = ToolContext {
            app: self.app.clone(),
            todos: self.todos.clone(),
            depth: self.depth,
        };
        let arguments = call.arguments.clone();
        match std::panic::catch_unwind(AssertUnwindSafe(|| tool.run(&arguments, &context))) {
            Ok(result) => result,
            Err(_) => ToolResult::fail("Error: tool panicked while executing."),
        }
    }

    fn compact(&mut self) {
        self.compact_to(self.app.config.max_context_messages);
    }

    fn compact_to(&mut self, max: usize) {
        if max == 0 || self.session.messages.len() <= max {
            return;
        }
        let total = self.session.messages.len();
        let last_user = self
            .session
            .messages
            .iter()
            .rposition(|message| message.role == "user");
        // Cut at a user-message boundary so the request never starts with an
        // orphaned tool result or assistant turn.
        let mut cut = total.saturating_sub(max);
        while cut < total && self.session.messages[cut].role != "user" {
            cut += 1;
        }
        if cut >= total {
            cut = last_user.unwrap_or_else(|| total.saturating_sub(max));
        }
        // Never trim the turn currently being answered.
        if let Some(last_user) = last_user {
            cut = cut.min(last_user);
        }
        if cut == 0 {
            return;
        }
        let dropped: Vec<Message> = self.session.messages.drain(0..cut).collect();
        self.session.meta.context_summary =
            extend_summary(&self.session.meta.context_summary, &dropped);
        let _ = self.session.save_meta();
    }

    fn sync_todos(&mut self) {
        let todos = self.todos.lock().unwrap().clone();
        self.session.set_todos(todos);
    }

    fn emit(&mut self, event: Event) {
        if let Some(handler) = &mut self.event {
            handler(event);
        }
    }
}

/// Run a model request on a worker thread so Ctrl+C can abandon it quickly.
/// Without interrupt handling installed (non-interactive runs) the request is
/// made inline.
fn complete_cancellable(
    app: &App,
    system: &str,
    messages: &[Message],
    schemas: &[Value],
    max_tokens: Option<u32>,
) -> Result<LlmResponse> {
    interrupt::check()?;
    if !interrupt::active() {
        return app
            .provider_arc()
            .complete(system, messages, schemas, max_tokens);
    }

    let provider = app.provider_arc();
    let system = system.to_string();
    let messages = messages.to_vec();
    let schemas = schemas.to_vec();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = provider.complete(&system, &messages, &schemas, max_tokens);
        let _ = sender.send(result);
    });

    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) => interrupt::check()?,
            Err(RecvTimeoutError::Disconnected) => {
                bail!("model request worker stopped unexpectedly")
            }
        }
    }
}

pub fn value_as_object(value: &Value) -> Value {
    if value.is_object() {
        value.clone()
    } else {
        serde_json::json!({})
    }
}

/// Keep a compact, deterministic record of messages dropped from the live
/// context window. It is injected into the system prompt on later turns, so a
/// long session retains the gist of older work without another model call.
fn extend_summary(existing: &str, dropped: &[Message]) -> String {
    let mut lines = Vec::new();
    for message in dropped {
        match message.role.as_str() {
            "user" if !message.content.trim().is_empty() => {
                lines.push(format!("- user: {}", one_line(&message.content, 400)));
            }
            "assistant" if !message.content.trim().is_empty() => {
                lines.push(format!("- assistant: {}", one_line(&message.content, 320)));
            }
            "tool" => {
                if let Some(name) = &message.name {
                    lines.push(format!(
                        "- tool {name}: {} chars of output",
                        message.content.chars().count()
                    ));
                }
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        return existing.to_string();
    }
    let mut combined = String::new();
    if !existing.trim().is_empty() {
        combined.push_str(existing.trim());
        combined.push('\n');
    }
    combined.push_str(&lines.join("\n"));

    let max_chars = 6000;
    if combined.chars().count() > max_chars {
        let skip = combined.chars().count() - max_chars;
        combined = combined.chars().skip(skip).collect();
        if let Some(newline) = combined.find('\n') {
            combined = combined[newline + 1..].to_string();
        }
    }
    combined
}

fn one_line(text: &str, limit: usize) -> String {
    let squashed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if squashed.chars().count() <= limit {
        squashed
    } else {
        squashed.chars().take(limit).collect::<String>() + "…"
    }
}
