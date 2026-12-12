//! Full-screen, interactive chat for MiniAGI.
//!
//! This is the default interactive experience on a terminal. It keeps the same
//! agent, session, slash commands, and safety model as the line-based chat, but
//! renders the conversation in the alternate screen with an editable input
//! line, live tool activity, scrollback, and in-terminal permission prompts.
//!
//! Ctrl+C is read as a key byte instead of a signal, so cancelling a response
//! and restoring the terminal never races with the line discipline.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agent::Event;
#[cfg(unix)]
use crate::dashboard::RawTerminal;
use crate::dashboard::{
    char_width, disable_mouse_reporting, draw_frame, enable_mouse_reporting, fit, read_key,
    sequence_width, terminal_size, visible_width, Key,
};
use crate::permissions::ConfirmOutcome;
use crate::session::Message;
use crate::ui::UI;
use crate::utils::is_tty_stdout;

pub const MIN_WIDTH: usize = 58;
pub const MIN_HEIGHT: usize = 14;

const STATE_IDLE: u8 = 0;
const STATE_BUSY: u8 = 1;
const STATE_CONFIRM: u8 = 2;

const MAX_ENTRIES: usize = 500;
const MAX_ENTRY_CHARS: usize = 40_000;

/// One logical piece of the visible conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    User,
    Assistant,
    ToolCall,
    ToolOk,
    ToolFail,
    Info,
    Warning,
    Error,
    Reflection,
    Output,
}

#[derive(Clone, Debug)]
struct Entry {
    kind: EntryKind,
    rendered: String,
}

/// What the main loop should do after an editing key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatAction {
    None,
    Submit,
    Interrupt,
    /// The user picked this entry from the `/model` picker.
    ModelSelected(String),
    /// The user picked this entry from the `/provider` picker.
    ProviderSelected(String),
}

/// The conversation, editor, and status shown by the chat screen.
pub struct ChatView {
    cwd: PathBuf,
    version: &'static str,
    provider: String,
    model: String,
    mode: String,
    session: String,
    title: String,
    tokens: u64,
    entries: Vec<Entry>,
    input: String,
    cursor: usize,
    history: Vec<String>,
    history_cursor: Option<usize>,
    history_draft: String,
    scroll: usize,
    busy: bool,
    spinner: usize,
    status: String,
    show_help: bool,
    confirm: Option<ConfirmPrompt>,
    models: Vec<String>,
    providers: Vec<String>,
    provider_id: String,
    picker: Option<Picker>,
    color: bool,
    renderer: UI,
    last_width: Cell<usize>,
    last_total: Cell<usize>,
    last_body: Cell<usize>,
}

#[derive(Clone, Debug)]
struct ConfirmPrompt {
    tool: String,
    description: String,
    dangerous: bool,
}

/// Arrow-key selection list shown by `/model` and `/provider`.
#[derive(Clone, Debug)]
struct Picker {
    kind: PickerKind,
    title: &'static str,
    items: Vec<String>,
    selected: usize,
    /// The entry to preselect and mark as current.
    current: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerKind {
    Model,
    Provider,
}

impl ChatView {
    pub fn new(cwd: &Path, version: &'static str, renderer: UI) -> Self {
        Self {
            cwd: cwd.to_path_buf(),
            version,
            provider: "not configured".to_string(),
            model: "auto".to_string(),
            mode: "full".to_string(),
            session: String::new(),
            title: "chat".to_string(),
            tokens: 0,
            entries: Vec::new(),
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            history_cursor: None,
            history_draft: String::new(),
            scroll: 0,
            busy: false,
            spinner: 0,
            status: String::new(),
            show_help: false,
            confirm: None,
            models: Vec::new(),
            providers: Vec::new(),
            provider_id: String::new(),
            picker: None,
            color: is_tty_stdout() && std::env::var_os("NO_COLOR").is_none(),
            renderer,
            last_width: Cell::new(80),
            last_total: Cell::new(0),
            last_body: Cell::new(1),
        }
    }

    pub fn update_meta(
        &mut self,
        provider: &str,
        model: &str,
        mode: &str,
        session: &str,
        title: &str,
        tokens: u64,
    ) {
        self.provider = provider.to_string();
        self.model = model.to_string();
        self.mode = mode.to_string();
        self.session = session.to_string();
        self.title = title.to_string();
        self.tokens = tokens;
    }

    pub fn set_history(&mut self, history: Vec<String>) {
        self.history = history;
        if self.history.len() > 200 {
            let drop = self.history.len() - 200;
            self.history.drain(0..drop);
        }
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn clear_entries(&mut self) {
        self.entries.clear();
        self.scroll = 0;
    }

    pub fn push_intro(&mut self, text: &str) {
        self.push(EntryKind::Info, text);
    }

    pub fn push(&mut self, kind: EntryKind, text: &str) {
        let mut plain = text.to_string();
        if plain.chars().count() > MAX_ENTRY_CHARS {
            plain = plain.chars().take(MAX_ENTRY_CHARS).collect();
            plain.push_str("\n… output truncated in the chat view");
        }
        let rendered = if kind == EntryKind::Assistant {
            self.renderer.render(&plain)
        } else {
            plain
        };
        self.entries.push(Entry { kind, rendered });
        if self.entries.len() > MAX_ENTRIES {
            let drop = self.entries.len() - MAX_ENTRIES;
            // Keep the same text under the cursor when old entries fall off
            // the top: dropping them pulls the view down by their height.
            if self.scroll > 0 {
                let width = self.last_width.get();
                if width > 0 {
                    let removed: usize = self.entries[..drop]
                        .iter()
                        .map(|entry| self.entry_lines(entry, width).len() + 1)
                        .sum();
                    self.scroll = self.scroll.saturating_sub(removed);
                }
            }
            self.entries.drain(0..drop);
        }
        if self.scroll > 0 {
            let width = self.last_width.get();
            if width > 0 {
                let added = self.entry_lines(self.entries.last().unwrap(), width).len() + 1;
                self.scroll = self.scroll.saturating_add(added);
            }
        }
    }

    /// Render a resumed session into the scrollback, keeping the newest turns.
    pub fn load_messages(&mut self, messages: &[Message]) {
        let start = messages.len().saturating_sub(80);
        if start > 0 {
            self.push(
                EntryKind::Info,
                &format!("… {start} earlier messages are not shown in the scrollback"),
            );
        }
        for message in &messages[start..] {
            match message.role.as_str() {
                "user" if !message.content.trim().is_empty() => {
                    self.push(EntryKind::User, &message.content);
                }
                "assistant" => {
                    if !message.content.trim().is_empty() {
                        self.push(EntryKind::Assistant, &message.content);
                    }
                    for call in &message.tool_calls {
                        let args = crate::utils::json_preview(&call.arguments, 160);
                        self.push(EntryKind::ToolCall, &format!("{} {}", call.name, args));
                    }
                }
                "tool" => {
                    let name = message.name.as_deref().unwrap_or("tool");
                    self.push(
                        EntryKind::Info,
                        &format!("{}: {}", name, first_line(&message.content, 220)),
                    );
                }
                _ => {}
            }
        }
    }

    pub fn apply_event(&mut self, event: &Event) {
        match event {
            Event::Assistant(text) => {
                if !text.trim().is_empty() {
                    self.push(EntryKind::Assistant, text);
                }
                self.status.clear();
            }
            Event::ToolStart { name, args } => {
                self.status = format!("running {name}");
                self.push(EntryKind::ToolCall, &format!("{name} {args}"));
            }
            Event::ToolEnd { name, ok, output } => {
                self.status.clear();
                let kind = if *ok {
                    EntryKind::ToolOk
                } else {
                    EntryKind::ToolFail
                };
                self.push(kind, &format!("{name}  {}", first_line(output, 220)));
            }
            Event::Usage(usage) => {
                self.tokens = usage.total_tokens;
            }
            Event::Step(step) => {
                if *step > 1 {
                    self.status = format!("step {step}");
                }
            }
            Event::Warning(text) => {
                self.push(EntryKind::Warning, text);
            }
            Event::Reflection(text) => {
                self.push(EntryKind::Reflection, text);
            }
        }
    }

    pub fn set_busy(&mut self, busy: bool, status: &str) {
        self.busy = busy;
        self.status = status.to_string();
        if !busy {
            self.spinner = 0;
        }
    }

    pub fn tick_spinner(&mut self) {
        if self.busy {
            self.spinner = self.spinner.wrapping_add(1);
        }
    }

    pub fn show_confirm(&mut self, tool: &str, description: &str, dangerous: bool) {
        self.confirm = Some(ConfirmPrompt {
            tool: tool.to_string(),
            description: description.to_string(),
            dangerous,
        });
    }

    pub fn hide_confirm(&mut self) {
        self.confirm = None;
    }

    /// Replace the list offered by the `/model` picker.
    pub fn set_models(&mut self, models: Vec<String>) {
        self.models = models;
    }

    /// Replace the list offered by the `/provider` picker and remember
    /// which provider is current so it can be preselected and marked.
    pub fn set_providers(&mut self, providers: Vec<String>, current: &str) {
        self.providers = providers;
        self.provider_id = current.to_string();
    }

    /// Open the arrow-key model picker, starting on the current model.
    pub fn open_model_picker(&mut self) {
        if self.models.is_empty() {
            self.push(
                EntryKind::Info,
                "No models are available for this provider yet. Run /models sync to refresh the list.",
            );
            return;
        }
        let items = self.models.clone();
        let current = self.model.clone();
        self.open_picker(PickerKind::Model, "model", items, &current);
    }

    /// Open the arrow-key provider picker, starting on the current provider.
    pub fn open_provider_picker(&mut self) {
        if self.providers.is_empty() {
            self.push(EntryKind::Info, "No providers are available.");
            return;
        }
        let items = self.providers.clone();
        let current = self.provider_id.clone();
        self.open_picker(PickerKind::Provider, "provider", items, &current);
    }

    fn open_picker(
        &mut self,
        kind: PickerKind,
        title: &'static str,
        items: Vec<String>,
        current: &str,
    ) {
        let selected = items.iter().position(|item| item == current).unwrap_or(0);
        self.picker = Some(Picker {
            kind,
            title,
            items,
            selected,
            current: current.to_string(),
        });
    }

    fn picker_key(&mut self, key: Key) -> ChatAction {
        let Some(picker) = self.picker.as_mut() else {
            return ChatAction::None;
        };
        let last = picker.items.len().saturating_sub(1);
        match key {
            Key::Enter => {
                let picker = self.picker.take().unwrap();
                match picker.items.get(picker.selected) {
                    Some(value) => match picker.kind {
                        PickerKind::Model => ChatAction::ModelSelected(value.clone()),
                        PickerKind::Provider => ChatAction::ProviderSelected(value.clone()),
                    },
                    None => ChatAction::None,
                }
            }
            Key::Esc => {
                self.picker = None;
                ChatAction::None
            }
            Key::Up | Key::Char('k') => {
                picker.selected = picker.selected.saturating_sub(1);
                ChatAction::None
            }
            Key::Down | Key::Char('j') => {
                picker.selected = picker.selected.saturating_add(1).min(last);
                ChatAction::None
            }
            Key::PageUp => {
                picker.selected = picker.selected.saturating_sub(10);
                ChatAction::None
            }
            Key::PageDown => {
                picker.selected = picker.selected.saturating_add(10).min(last);
                ChatAction::None
            }
            Key::Home => {
                picker.selected = 0;
                ChatAction::None
            }
            Key::End => {
                picker.selected = last;
                ChatAction::None
            }
            Key::CtrlC => ChatAction::Interrupt,
            _ => ChatAction::None,
        }
    }

    #[cfg(test)]
    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn handle_key(&mut self, key: Key) -> ChatAction {
        if self.picker.is_some() {
            return self.picker_key(key);
        }
        match key {
            Key::Enter => {
                let trimmed = self.input.trim();
                let command = trimmed.to_ascii_lowercase();
                if command == "/model" || command == "/provider" {
                    self.input.clear();
                    self.cursor = 0;
                    self.history_cursor = None;
                    self.push_history(&command);
                    if command == "/model" {
                        self.open_model_picker();
                    } else {
                        self.open_provider_picker();
                    }
                    ChatAction::None
                } else if trimmed.is_empty() {
                    ChatAction::None
                } else {
                    ChatAction::Submit
                }
            }
            Key::CtrlC => ChatAction::Interrupt,
            Key::Esc => {
                self.show_help = false;
                self.input.clear();
                self.cursor = 0;
                self.history_cursor = None;
                ChatAction::None
            }
            Key::Char(ch) => {
                self.insert(ch);
                ChatAction::None
            }
            Key::Tab => {
                self.insert_str("  ");
                ChatAction::None
            }
            Key::Backspace => {
                self.backspace();
                ChatAction::None
            }
            Key::Delete => {
                self.delete();
                ChatAction::None
            }
            Key::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                ChatAction::None
            }
            Key::Right => {
                if self.cursor < self.input.chars().count() {
                    self.cursor += 1;
                }
                ChatAction::None
            }
            Key::Home => {
                self.cursor = 0;
                ChatAction::None
            }
            Key::End => {
                self.cursor = self.input.chars().count();
                ChatAction::None
            }
            Key::Up => {
                self.history_previous();
                ChatAction::None
            }
            Key::Down => {
                self.history_next();
                ChatAction::None
            }
            Key::PageUp => {
                let page = self.page_amount();
                self.scroll_up(page);
                ChatAction::None
            }
            Key::PageDown => {
                let page = self.page_amount();
                self.scroll_down(page);
                ChatAction::None
            }
            Key::ScrollUp => {
                self.scroll_up(3);
                ChatAction::None
            }
            Key::ScrollDown => {
                self.scroll_down(3);
                ChatAction::None
            }
            Key::Ctrl('a') => {
                self.cursor = 0;
                ChatAction::None
            }
            Key::Ctrl('e') => {
                self.cursor = self.input.chars().count();
                ChatAction::None
            }
            Key::Ctrl('u') => {
                let start = self.byte_at(0);
                let end = self.byte_at(self.cursor);
                self.input.replace_range(start..end, "");
                self.cursor = 0;
                ChatAction::None
            }
            Key::Ctrl('k') => {
                let start = self.byte_at(self.cursor);
                self.input.truncate(start);
                ChatAction::None
            }
            Key::Ctrl('w') => {
                self.delete_word();
                ChatAction::None
            }
            Key::Ctrl('l') => ChatAction::None,
            Key::Ctrl('g') => {
                self.show_help = !self.show_help;
                ChatAction::None
            }
            _ => ChatAction::None,
        }
    }

    /// Take the current input and clear the editor.
    pub fn take_input(&mut self) -> String {
        let text = self.input.trim().to_string();
        self.input.clear();
        self.cursor = 0;
        self.history_cursor = None;
        self.history_draft.clear();
        if !text.is_empty() {
            self.push_history(&text);
            self.scroll = 0;
        }
        text
    }

    fn push_history(&mut self, text: &str) {
        if text.is_empty() || self.history.last().map(String::as_str) == Some(text) {
            return;
        }
        self.history.push(text.to_string());
        if self.history.len() > 200 {
            self.history.remove(0);
        }
    }

    fn page_amount(&self) -> usize {
        match self.last_body.get() {
            n if n > 1 => n,
            _ => 8,
        }
    }

    pub fn scroll_up(&mut self, amount: usize) {
        let max = self.last_total.get().saturating_sub(self.last_body.get());
        self.scroll = self.scroll.saturating_add(amount).min(max);
    }

    pub fn scroll_down(&mut self, amount: usize) {
        self.scroll = self.scroll.saturating_sub(amount);
    }

    fn insert(&mut self, ch: char) {
        let at = self.byte_at(self.cursor);
        self.input.insert(at, ch);
        self.cursor += 1;
        self.history_cursor = None;
    }

    fn insert_str(&mut self, text: &str) {
        let at = self.byte_at(self.cursor);
        self.input.insert_str(at, text);
        self.cursor += text.chars().count();
        self.history_cursor = None;
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.byte_at(self.cursor - 1);
        let end = self.byte_at(self.cursor);
        self.input.replace_range(start..end, "");
        self.cursor -= 1;
        self.history_cursor = None;
    }

    fn delete(&mut self) {
        if self.cursor >= self.input.chars().count() {
            return;
        }
        let start = self.byte_at(self.cursor);
        let end = self.byte_at(self.cursor + 1);
        self.input.replace_range(start..end, "");
        self.history_cursor = None;
    }

    fn delete_word(&mut self) {
        let chars: Vec<char> = self.input.chars().collect();
        let mut start = self.cursor;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let start_byte = self.byte_at(start);
        let end_byte = self.byte_at(self.cursor);
        self.input.replace_range(start_byte..end_byte, "");
        self.cursor = start;
        self.history_cursor = None;
    }

    fn history_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_cursor {
            None => {
                self.history_draft = self.input.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.history_cursor = Some(next);
        self.input = self.history[next].clone();
        self.cursor = self.input.chars().count();
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_cursor else {
            return;
        };
        if index + 1 < self.history.len() {
            self.history_cursor = Some(index + 1);
            self.input = self.history[index + 1].clone();
        } else {
            self.history_cursor = None;
            self.input = self.history_draft.clone();
        }
        self.cursor = self.input.chars().count();
    }

    fn byte_at(&self, char_index: usize) -> usize {
        self.input
            .char_indices()
            .nth(char_index)
            .map(|(byte, _)| byte)
            .unwrap_or(self.input.len())
    }

    pub fn frame(&self, width: usize, height: usize) -> Vec<String> {
        let width = width.max(20);
        let height = height.max(6);
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return self.small_frame(width, height);
        }

        let inner = width.saturating_sub(2);
        let body_height = height.saturating_sub(7).max(1);
        self.last_width.set(inner);
        self.last_body.set(body_height);

        let mut lines = Vec::with_capacity(height);
        lines.push(self.top_border(width));
        lines.push(format!("│{}│", fit(&self.info_line(), inner)));
        lines.push(format!("├{}┤", "─".repeat(inner)));

        let mut body = if self.show_help {
            self.help_lines(inner)
        } else {
            self.transcript_lines(inner)
        };
        let total = body.len();
        self.last_total.set(total);
        let start = total.saturating_sub(body_height.saturating_add(self.scroll));
        body = body.into_iter().skip(start).take(body_height).collect();
        if let Some(prompt) = &self.confirm {
            self.overlay_confirm(&mut body, inner, prompt);
        }
        if let Some(picker) = &self.picker {
            self.overlay_picker(&mut body, inner, picker);
        }
        body.resize(body_height, String::new());
        for line in body {
            lines.push(format!("│{}│", fit(&line, inner)));
        }

        lines.push(format!("├{}┤", "─".repeat(inner)));
        lines.push(format!("│{}│", fit(&self.input_line(inner), inner)));
        lines.push(format!("│{}│", fit(&self.status_line(), inner)));
        lines.push(format!("└{}┘", "─".repeat(inner)));
        lines
    }

    fn transcript_lines(&self, width: usize) -> Vec<String> {
        if self.entries.is_empty() {
            return vec![
                String::new(),
                self.paint("1;36", "  Welcome to MiniAGI."),
                String::new(),
                self.paint(
                    "2",
                    "  Ask a question, give it a task, or type /help for commands.",
                ),
                self.paint(
                    "2",
                    "  Ctrl+G shows keys · Ctrl+C cancels · Ctrl+C twice quits.",
                ),
            ];
        }
        let mut lines = Vec::new();
        for entry in &self.entries {
            lines.extend(self.entry_lines(entry, width));
            lines.push(String::new());
        }
        if lines.len() > 1 {
            lines.pop();
        }
        lines
    }

    fn entry_lines(&self, entry: &Entry, width: usize) -> Vec<String> {
        let (label, color) = match entry.kind {
            EntryKind::User => (" You ", "1;36"),
            EntryKind::Assistant => (" MiniAGI ", "1;32"),
            EntryKind::ToolCall => ("  → ", "2"),
            EntryKind::ToolOk => ("  ✓ ", "32"),
            EntryKind::ToolFail => ("  ✗ ", "31"),
            EntryKind::Info => ("  · ", "2"),
            EntryKind::Warning => ("  ! ", "33"),
            EntryKind::Error => ("  ✗ ", "31"),
            EntryKind::Reflection => ("  ✦ ", "36"),
            EntryKind::Output => ("", "0"),
        };
        let styled_label = if label.is_empty() {
            String::new()
        } else {
            self.paint(color, label)
        };
        let label_width = visible_width(&styled_label);
        let body_width = width.saturating_sub(label_width).max(1);
        let wrapped = wrap_styled(&entry.rendered, body_width);
        let indent = " ".repeat(label_width);
        let mut lines = Vec::with_capacity(wrapped.len());
        for (index, line) in wrapped.into_iter().enumerate() {
            if index == 0 {
                lines.push(format!("{styled_label}{line}"));
            } else {
                lines.push(format!("{indent}{line}"));
            }
        }
        if lines.is_empty() {
            lines.push(styled_label);
        }
        lines
    }

    fn help_lines(&self, width: usize) -> Vec<String> {
        vec![
            self.section("Keys", width),
            " Enter         send a message".to_string(),
            " ↑ / ↓         recall input history".to_string(),
            " PgUp / PgDn   scroll a page".to_string(),
            " wheel         scroll the conversation".to_string(),
            " ← / →         move the cursor".to_string(),
            " Home / End    start or end of the line".to_string(),
            " Ctrl+A / E    start or end of the line".to_string(),
            " Ctrl+U / K    delete before or after the cursor".to_string(),
            " Ctrl+W        delete the previous word".to_string(),
            " Ctrl+G        toggle this help".to_string(),
            " Esc           clear the input".to_string(),
            " Ctrl+C        cancel a response; twice when idle exits".to_string(),
            String::new(),
            self.section("Commands", width),
            " /help         list every command".to_string(),
            " /new          start a new session".to_string(),
            " /sessions     list saved sessions".to_string(),
            " /model        pick a model with arrow keys".to_string(),
            " /provider     pick a provider with arrow keys".to_string(),
            " /connectors   use connected services".to_string(),
            " /quit         leave the chat".to_string(),
            String::new(),
            format!(" cwd: {}", self.cwd.display()),
        ]
    }

    fn input_line(&self, width: usize) -> String {
        let prompt = self.paint("1;36", " You> ");
        let prompt_width = visible_width(&prompt);
        let available = width.saturating_sub(prompt_width).max(1);
        if self.confirm.is_some() {
            return format!(
                "{prompt}{}",
                self.paint("2", "permission prompt — choose above")
            );
        }
        if self.picker.is_some() {
            return format!(
                "{prompt}{}",
                self.paint("2", "choose above — ↑↓ then Enter")
            );
        }
        if self.busy {
            return format!("{prompt}{}", self.paint("2", "(working… Ctrl+C cancels)"));
        }
        let chars: Vec<char> = self.input.chars().collect();
        let widths: Vec<usize> = chars.iter().map(|&ch| char_width(ch)).collect();
        // Window by terminal cells, not chars, keeping the cursor visible:
        // walk back from the cursor until the cells before it fill the line,
        // then forward from the cursor with whatever budget remains.
        let mut start = self.cursor.min(chars.len());
        let mut used = 0usize;
        while start > 0 {
            let w = widths[start - 1];
            if used + w > available {
                break;
            }
            used += w;
            start -= 1;
        }
        let at_cursor = widths.get(self.cursor).copied().unwrap_or(0);
        let mut budget = available.saturating_sub(used + at_cursor);
        let mut end = self.cursor.min(chars.len());
        while end < chars.len() {
            let w = widths[end];
            if w > budget && end > self.cursor {
                break;
            }
            budget = budget.saturating_sub(w);
            end += 1;
        }
        if self.cursor >= chars.len() {
            end = chars.len();
        }
        let mut text = String::new();
        for (index, ch) in chars[start..end].iter().enumerate() {
            let absolute = start + index;
            if absolute == self.cursor {
                text.push_str("\x1b[7m");
                text.push(*ch);
                text.push_str("\x1b[0m");
            } else {
                text.push(*ch);
            }
        }
        if self.cursor >= chars.len() {
            text.push_str("\x1b[7m \x1b[0m");
        }
        if start > 0 {
            text.insert(0, '…');
        }
        if end < chars.len() {
            text.push('…');
        }
        format!("{prompt}{text}")
    }

    fn status_line(&self) -> String {
        if self.confirm.is_some() {
            return format!(
                " {}  {}  {}  {}",
                self.paint("32", "[y] allow"),
                self.paint("31", "[n] deny"),
                self.paint("33", "[a] always"),
                self.paint("2", "[Esc] cancel")
            );
        }
        if let Some(picker) = &self.picker {
            return format!(
                " {} · {} · {} · {}",
                self.paint("2", &format!("↑↓ select {}", picker.title)),
                self.paint("2", "Enter confirm"),
                self.paint("2", "Esc cancel"),
                self.paint("2", &format!("{} available", picker.items.len()))
            );
        }
        if self.busy {
            let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
            let frame = frames[self.spinner % frames.len()];
            let status = if self.status.is_empty() {
                "working".to_string()
            } else {
                self.status.clone()
            };
            return format!(
                " {} {} · {}",
                self.paint("36", &frame.to_string()),
                status,
                self.paint("2", "Ctrl+C cancels")
            );
        }
        if self.show_help {
            return format!(
                " {} · {}",
                self.paint("2", "Ctrl+G closes help"),
                self.paint("2", &format!("{} tokens", self.tokens))
            );
        }
        let scroll_hint = if self.scroll > 0 {
            self.paint("33", &format!("↑ {} lines above · PgDn ↓", self.scroll))
        } else {
            self.paint("2", "PgUp/PgDn scroll")
        };
        format!(
            " {} · {} · {} · {}",
            self.paint("2", "Enter send"),
            self.paint("2", "↑↓ history"),
            scroll_hint,
            self.paint("2", &format!("{} tokens", self.tokens))
        )
    }

    fn info_line(&self) -> String {
        let title = if self.title.trim().is_empty() {
            "chat"
        } else {
            &self.title
        };
        let provider = self
            .provider
            .split_once(':')
            .map(|(name, _)| name)
            .unwrap_or(&self.provider);
        format!(
            " {} · {} · mode {} · {} · {} ",
            self.paint("36", provider),
            self.model,
            self.mode,
            one_line(title, 30),
            self.paint("2", &format!("{} tokens", self.tokens))
        )
    }

    fn top_border(&self, width: usize) -> String {
        let inner = width.saturating_sub(2);
        let title = format!(" MiniAGI {} · chat ", self.version);
        let left = format!("─{}", self.paint("1;36", &title));
        let clock = chrono::Local::now().format("%a %d %b %H:%M:%S").to_string();
        let right = format!(" {} ─", self.paint("2", &clock));
        let used = visible_width(&left) + visible_width(&right);
        if used < inner {
            format!("┌{}{}{}┐", left, "─".repeat(inner - used), right)
        } else {
            format!(
                "┌{}┐",
                fit(&format!("─ MiniAGI {} · chat ", self.version), inner)
            )
        }
    }

    fn section(&self, title: &str, width: usize) -> String {
        let label = format!("─ {} ", title.to_ascii_uppercase());
        let styled = self.paint("1;36", &label);
        let used = visible_width(&styled);
        format!("{styled}{}", "─".repeat(width.saturating_sub(used)))
    }

    fn overlay_confirm(&self, body: &mut [String], width: usize, prompt: &ConfirmPrompt) {
        let modal_width = width.saturating_sub(4).clamp(24, 76);
        let mut modal = Vec::new();
        modal.push(self.paint(
            "1;33",
            &format!(
                "┌─ Permission {}",
                "─".repeat(modal_width.saturating_sub(16))
            ),
        ));
        modal[0].push('┐');
        modal.push(self.modal_line(&format!("Tool: {}", prompt.tool), modal_width));
        modal.push(self.modal_line(
            &format!("Call: {}", one_line(&prompt.description, 64)),
            modal_width,
        ));
        if prompt.dangerous {
            modal.push(self.modal_line("This call matches a dangerous pattern.", modal_width));
        } else {
            modal.push(self.modal_line("", modal_width));
        }
        modal.push(self.modal_line("", modal_width));
        modal.push(self.modal_line(
            "[y] allow   [n] deny   [a] always   [Esc] cancel",
            modal_width,
        ));
        modal.push(self.paint(
            "1;33",
            &format!("└{}┘", "─".repeat(modal_width.saturating_sub(2))),
        ));
        let modal_height = modal.len();
        if modal_height == 0 || body.is_empty() {
            return;
        }
        let top = body.len().saturating_sub(modal_height) / 2;
        for (index, line) in modal.into_iter().enumerate() {
            if let Some(slot) = body.get_mut(top + index) {
                let left = width.saturating_sub(modal_width) / 2;
                *slot = format!("{}{}", " ".repeat(left), line);
            }
        }
    }

    fn modal_line(&self, text: &str, width: usize) -> String {
        let inner = width.saturating_sub(2);
        format!("│{}│", fit(&format!(" {text}"), inner))
    }

    fn overlay_picker(&self, body: &mut [String], width: usize, picker: &Picker) {
        let modal_width = width.saturating_sub(4).clamp(24, 76);
        let visible = body.len().saturating_sub(5).clamp(1, 10);
        let count = picker.items.len();
        let start = if count <= visible || picker.selected < visible {
            0
        } else {
            (picker.selected + 1 - visible).min(count - visible)
        };
        let end = (start + visible).min(count);

        let mut modal = Vec::new();
        let title = format!(
            "┌─ Select {} ({}/{})",
            picker.title,
            picker.selected + 1,
            count
        );
        let dashes = modal_width.saturating_sub(visible_width(&title) + 1);
        modal.push(self.paint("1;36", &format!("{title}{}", "─".repeat(dashes))));
        modal[0].push('┐');
        if start > 0 {
            modal.push(self.modal_line("↑ more above", modal_width));
        }
        for (offset, item) in picker.items[start..end].iter().enumerate() {
            let index = start + offset;
            let current = item == &picker.current;
            let suffix = if current { "  ● current" } else { "" };
            let text = if index == picker.selected {
                self.paint("1;36", &format!("› {item}{suffix}"))
            } else {
                format!("  {item}{suffix}")
            };
            modal.push(self.modal_line(&text, modal_width));
        }
        if end < count {
            modal.push(self.modal_line("↓ more below", modal_width));
        }
        modal.push(self.modal_line("", modal_width));
        modal.push(self.modal_line("↑↓/jk select · Enter confirm · Esc cancel", modal_width));
        modal.push(self.paint(
            "1;36",
            &format!("└{}┘", "─".repeat(modal_width.saturating_sub(2))),
        ));
        let modal_height = modal.len();
        if modal_height == 0 || body.is_empty() {
            return;
        }
        let top = body.len().saturating_sub(modal_height) / 2;
        for (index, line) in modal.into_iter().enumerate() {
            if let Some(slot) = body.get_mut(top + index) {
                let left = width.saturating_sub(modal_width) / 2;
                *slot = format!("{}{}", " ".repeat(left), line);
            }
        }
    }

    fn small_frame(&self, width: usize, height: usize) -> Vec<String> {
        let inner = width.saturating_sub(2);
        let mut lines = Vec::new();
        lines.push(format!(
            "┌{}┐",
            fit(&format!("─ MiniAGI {} · chat ", self.version), inner)
        ));
        let message = [
            "Terminal too small for the chat view.".to_string(),
            format!("Need at least {MIN_WIDTH}x{MIN_HEIGHT}; resize the window."),
            "Your input is preserved while the window is small.".to_string(),
        ];
        for line in message {
            lines.push(format!("│{}│", fit(&line, inner)));
        }
        if height >= 7 {
            lines.push(format!("│{}│", fit(&self.input_line(inner), inner)));
            lines.push(format!("│{}│", fit(&self.status_line(), inner)));
        }
        while lines.len() < height.saturating_sub(1) {
            lines.push(format!("│{}│", " ".repeat(inner)));
        }
        lines.push(format!("└{}┘", "─".repeat(inner)));
        lines.truncate(height);
        lines
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

fn first_line(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(max_chars).collect();
    if line.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn one_line(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(max_chars).collect();
    if collapsed.chars().count() > max_chars {
        out.push('…');
    }
    out
}

// ------------------------------------------------------------------ wrapping

#[derive(Clone, Debug)]
struct Glyph {
    text: String,
    width: usize,
    newline: bool,
}

fn styled_cells(text: &str) -> Vec<Glyph> {
    let mut cells = Vec::new();
    let mut prev_zwj = false;
    let mut ri_run = 0u32;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            let mut sequence = String::from(ch);
            if chars.peek() == Some(&'[') {
                sequence.push(chars.next().unwrap_or('['));
                for code in chars.by_ref() {
                    sequence.push(code);
                    if code.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else if let Some(next) = chars.next() {
                sequence.push(next);
            }
            cells.push(Glyph {
                text: sequence,
                width: 0,
                newline: false,
            });
            prev_zwj = false;
            ri_run = 0;
        } else if ch == '\n' {
            cells.push(Glyph {
                text: String::new(),
                width: 0,
                newline: true,
            });
            prev_zwj = false;
            ri_run = 0;
        } else if ch == '\t' {
            for _ in 0..4 {
                cells.push(Glyph {
                    text: " ".to_string(),
                    width: 1,
                    newline: false,
                });
            }
            prev_zwj = false;
            ri_run = 0;
        } else {
            let cell_width = sequence_width(ch, prev_zwj, &mut ri_run);
            cells.push(Glyph {
                text: ch.to_string(),
                width: cell_width,
                newline: false,
            });
            prev_zwj = ch == '\u{200d}';
        }
    }
    cells
}

fn wrap_styled(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_width = 0usize;
    for cell in styled_cells(text) {
        if cell.newline {
            lines.push(std::mem::take(&mut line));
            line_width = 0;
            continue;
        }
        if cell.width == 0 {
            line.push_str(&cell.text);
            continue;
        }
        if line_width + cell.width > width && line_width > 0 {
            lines.push(std::mem::take(&mut line));
            line_width = 0;
        }
        line.push_str(&cell.text);
        line_width += cell.width;
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

// ------------------------------------------------------------------- terminal

#[derive(Clone)]
pub struct InputHandle {
    rx: Arc<Mutex<Receiver<Key>>>,
    state: Arc<AtomicU8>,
}

impl InputHandle {
    pub fn set_busy(&self, busy: bool) {
        self.state
            .store(if busy { STATE_BUSY } else { STATE_IDLE }, Ordering::SeqCst);
        if busy {
            // Drop keys typed before the run started so a stale Ctrl+C cannot
            // cancel the next request.
            if let Ok(rx) = self.rx.lock() {
                while rx.try_recv().is_ok() {}
            }
        }
    }

    pub fn begin_confirm(&self) {
        self.state.store(STATE_CONFIRM, Ordering::SeqCst);
        if let Ok(rx) = self.rx.lock() {
            while rx.try_recv().is_ok() {}
        }
    }

    pub fn end_confirm(&self) {
        self.state.store(STATE_BUSY, Ordering::SeqCst);
    }

    pub fn wait_confirm(&self) -> ConfirmOutcome {
        loop {
            let key = {
                let rx = self.rx.lock().unwrap();
                rx.recv()
            };
            match key {
                Ok(Key::Char('y' | 'Y')) => return ConfirmOutcome::Allow,
                Ok(Key::Char('a' | 'A')) => return ConfirmOutcome::Always,
                Ok(Key::Char('n' | 'N')) | Ok(Key::Enter) | Ok(Key::Esc) => {
                    return ConfirmOutcome::Deny
                }
                Ok(Key::CtrlC) => {
                    crate::interrupt::cancel();
                    return ConfirmOutcome::Deny;
                }
                Ok(_) => {}
                Err(_) => return ConfirmOutcome::Deny,
            }
        }
    }
}

pub struct Input {
    handle: InputHandle,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Input {
    fn spawn() -> Self {
        let (sender, receiver): (Sender<Key>, Receiver<Key>) = mpsc::channel();
        let rx = Arc::new(Mutex::new(receiver));
        let state = Arc::new(AtomicU8::new(STATE_IDLE));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_state = state.clone();
        let thread = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match read_key(120) {
                    Ok(Some(key)) => {
                        if thread_state.load(Ordering::SeqCst) == STATE_BUSY {
                            if key == Key::CtrlC {
                                crate::interrupt::cancel();
                            }
                            continue;
                        }
                        if sender.send(key).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        });
        Self {
            handle: InputHandle { rx, state },
            stop,
            thread: Some(thread),
        }
    }

    pub fn handle(&self) -> InputHandle {
        self.handle.clone()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<Key> {
        let rx = self.handle.rx.lock().unwrap();
        rx.recv_timeout(timeout).ok()
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct ChatTerminal {
    input: Input,
    #[cfg(unix)]
    _raw: RawTerminal,
}

impl ChatTerminal {
    pub fn enter() -> io::Result<Self> {
        #[cfg(unix)]
        {
            let raw = RawTerminal::enter()?;
            enable_mouse_reporting();
            let input = Input::spawn();
            Ok(Self { _raw: raw, input })
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the full-screen chat requires a Unix terminal",
            ))
        }
    }

    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn handle(&self) -> InputHandle {
        self.input.handle()
    }
}

impl Drop for ChatTerminal {
    fn drop(&mut self) {
        disable_mouse_reporting();
        self.input.stop();
    }
}

// -------------------------------------------------------------------- painter

#[derive(Clone)]
pub struct Painter {
    inner: Arc<PainterInner>,
}

struct PainterInner {
    view: Arc<Mutex<ChatView>>,
    draw_lock: Mutex<()>,
    stop: AtomicBool,
    spinner: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Painter {
    pub fn new(view: Arc<Mutex<ChatView>>) -> Self {
        Self {
            inner: Arc::new(PainterInner {
                view,
                draw_lock: Mutex::new(()),
                stop: AtomicBool::new(false),
                spinner: Mutex::new(None),
            }),
        }
    }

    pub fn view(&self) -> &Arc<Mutex<ChatView>> {
        &self.inner.view
    }

    pub fn redraw(&self) {
        let _draw = self.inner.draw_lock.lock().unwrap();
        let (width, height) = terminal_size();
        let frame = self.inner.view.lock().unwrap().frame(width, height);
        let _ = draw_frame(&frame);
    }

    pub fn handle_event(&self, event: Event) {
        {
            let mut view = self.inner.view.lock().unwrap();
            view.apply_event(&event);
        }
        self.redraw();
    }

    pub fn start_spinner(&self) {
        let mut slot = self.inner.spinner.lock().unwrap();
        if slot.is_some() {
            return;
        }
        let painter = self.clone();
        let handle = std::thread::spawn(move || {
            let mut last = terminal_size();
            let mut last_idle_redraw = Instant::now();
            while !painter.inner.stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(120));
                if painter.inner.stop.load(Ordering::SeqCst) {
                    break;
                }
                let busy = {
                    let mut guard = painter.inner.view.lock().unwrap();
                    if guard.busy {
                        guard.tick_spinner();
                        true
                    } else {
                        false
                    }
                };
                let size = terminal_size();
                if busy || size != last {
                    last = size;
                    last_idle_redraw = Instant::now();
                    painter.redraw();
                } else if last_idle_redraw.elapsed() >= Duration::from_secs(1) {
                    // Refresh about once a second so the seconds in the
                    // header clock keep ticking while the user is idle.
                    last_idle_redraw = Instant::now();
                    painter.redraw();
                }
            }
        });
        *slot = Some(handle);
    }

    /// Stop the repaint thread. Call this before leaving the alternate screen so
    /// the final draw cannot race with terminal restoration.
    pub fn shutdown(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.inner.spinner.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PainterInner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.spinner.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ensure_home;

    fn temp_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "miniagi-chat-tui-{}-{}",
            std::process::id(),
            crate::utils::random_u32()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        ensure_home(&dir, false).unwrap();
        dir
    }

    fn view(home: &Path) -> ChatView {
        let mut view = ChatView::new(home, "test", UI::new(false));
        view.color = false;
        view
    }

    fn confirm_handle() -> (Sender<Key>, InputHandle) {
        let (sender, receiver) = mpsc::channel();
        let handle = InputHandle {
            rx: Arc::new(Mutex::new(receiver)),
            state: Arc::new(AtomicU8::new(STATE_CONFIRM)),
        };
        (sender, handle)
    }

    #[test]
    fn confirmation_reads_allow_always_deny_and_cancel() {
        let (sender, handle) = confirm_handle();
        sender.send(Key::Char('y')).unwrap();
        assert_eq!(handle.wait_confirm(), ConfirmOutcome::Allow);
        sender.send(Key::Char('a')).unwrap();
        assert_eq!(handle.wait_confirm(), ConfirmOutcome::Always);
        sender.send(Key::Esc).unwrap();
        assert_eq!(handle.wait_confirm(), ConfirmOutcome::Deny);
        crate::interrupt::begin();
        sender.send(Key::CtrlC).unwrap();
        assert_eq!(handle.wait_confirm(), ConfirmOutcome::Deny);
        assert!(crate::interrupt::cancelled());
        crate::interrupt::end();
    }

    #[test]
    fn entering_busy_state_flushes_stale_keys() {
        let (sender, handle) = confirm_handle();
        sender.send(Key::CtrlC).unwrap();
        handle.set_busy(true);
        assert!(handle.rx.lock().unwrap().try_recv().is_err());
        handle.set_busy(false);
    }

    #[test]
    fn editing_handles_unicode_and_word_delete() {
        let home = temp_home();
        let mut v = view(&home);
        for ch in "héllo world".chars() {
            v.handle_key(Key::Char(ch));
        }
        assert_eq!(v.input(), "héllo world");
        v.handle_key(Key::Ctrl('w'));
        assert_eq!(v.input(), "héllo ");
        v.handle_key(Key::Backspace);
        assert_eq!(v.input(), "héllo");
        v.handle_key(Key::Home);
        v.handle_key(Key::Delete);
        assert_eq!(v.input(), "éllo");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn history_recalls_and_restores_draft() {
        let home = temp_home();
        let mut v = view(&home);
        v.set_history(vec!["one".to_string(), "two".to_string()]);
        v.handle_key(Key::Char('d'));
        v.handle_key(Key::Up);
        assert_eq!(v.input(), "two");
        v.handle_key(Key::Up);
        assert_eq!(v.input(), "one");
        v.handle_key(Key::Down);
        assert_eq!(v.input(), "two");
        v.handle_key(Key::Down);
        assert_eq!(v.input(), "d");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn submit_trims_and_clears() {
        let home = temp_home();
        let mut v = view(&home);
        for ch in "  hello  ".chars() {
            v.handle_key(Key::Char(ch));
        }
        assert_eq!(v.handle_key(Key::Enter), ChatAction::Submit);
        assert_eq!(v.take_input(), "hello");
        assert_eq!(v.input(), "");
        assert_eq!(v.history(), &["hello".to_string()]);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn wraps_ansi_without_counting_escape_bytes() {
        let lines = wrap_styled("\x1b[31mabcdef\x1b[0m", 3);
        assert_eq!(lines.len(), 2);
        assert!(visible_width(&lines[0]) <= 3);
        assert!(visible_width(&lines[1]) <= 3);
    }

    #[test]
    fn frame_is_bounded_and_shows_input() {
        let home = temp_home();
        let mut v = view(&home);
        v.update_meta("ollama", "test:latest", "full", "abc123", "hello", 42);
        for ch in "hi".chars() {
            v.handle_key(Key::Char(ch));
        }
        let frame = v.frame(100, 30);
        assert_eq!(frame.len(), 30);
        assert!(frame.iter().all(|line| visible_width(line) <= 100));
        assert!(frame[0].starts_with('┌'));
        assert!(frame[29].starts_with('└'));
        assert!(frame.iter().any(|line| line.contains("You>")));
        assert!(frame.iter().any(|line| line.contains("42 tokens")));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn tiny_frames_do_not_panic_or_overflow() {
        let home = temp_home();
        let v = view(&home);
        let frame = v.frame(40, 10);
        assert!(frame.len() <= 10);
        assert!(frame.iter().all(|line| visible_width(line) <= 40));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn confirmation_overlay_renders_inside_the_frame() {
        let home = temp_home();
        let mut v = view(&home);
        v.show_confirm("bash", "ls -la", true);
        let frame = v.frame(100, 30);
        let joined = frame.join("\n");
        assert!(joined.contains("Permission"));
        assert!(joined.contains("bash"));
        assert!(joined.contains("dangerous"));
        assert!(frame.iter().all(|line| visible_width(line) <= 100));
        std::fs::remove_dir_all(&home).ok();
    }

    fn type_text(v: &mut ChatView, text: &str) {
        for ch in text.chars() {
            v.handle_key(Key::Char(ch));
        }
    }

    #[test]
    fn model_picker_selects_with_arrow_keys() {
        let home = temp_home();
        let mut v = view(&home);
        v.set_models(vec![
            "alpha".to_string(),
            "beta".to_string(),
            "gamma".to_string(),
        ]);
        v.update_meta("ollama", "beta", "full", "abc123", "chat", 0);
        type_text(&mut v, "/model");
        assert_eq!(v.handle_key(Key::Enter), ChatAction::None);
        assert_eq!(v.input(), "");
        let joined = v.frame(100, 30).join("\n");
        assert!(joined.contains("Select model"));
        assert!(joined.contains("› beta"));
        assert!(joined.contains("current"));

        assert_eq!(v.handle_key(Key::Down), ChatAction::None);
        assert_eq!(
            v.handle_key(Key::Enter),
            ChatAction::ModelSelected("gamma".to_string())
        );
        // The picker is closed: typing edits the input again.
        v.handle_key(Key::Char('x'));
        assert_eq!(v.input(), "x");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn model_picker_escape_cancels_without_submitting() {
        let home = temp_home();
        let mut v = view(&home);
        v.set_models(vec!["alpha".to_string(), "beta".to_string()]);
        type_text(&mut v, "/model");
        v.handle_key(Key::Enter);
        assert_eq!(v.handle_key(Key::Esc), ChatAction::None);
        type_text(&mut v, "hi");
        assert_eq!(v.handle_key(Key::Enter), ChatAction::Submit);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn model_command_without_models_reports_instead_of_opening() {
        let home = temp_home();
        let mut v = view(&home);
        type_text(&mut v, "/model");
        assert_eq!(v.handle_key(Key::Enter), ChatAction::None);
        let joined = v.frame(100, 30).join("\n");
        assert!(joined.contains("No models"));
        assert!(!joined.contains("Select model"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn model_picker_window_stays_bounded_with_long_lists() {
        let home = temp_home();
        let mut v = view(&home);
        let models: Vec<String> = (0..25).map(|i| format!("model-{i:02}")).collect();
        v.set_models(models);
        v.open_model_picker();
        v.handle_key(Key::End);
        let frame = v.frame(100, 30);
        assert_eq!(frame.len(), 30);
        assert!(frame.iter().all(|line| visible_width(line) <= 100));
        let joined = frame.join("\n");
        assert!(joined.contains("(25/25)"));
        assert!(joined.contains("› model-24"));
        assert!(joined.contains("more above"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn provider_picker_selects_with_arrow_keys() {
        let home = temp_home();
        let mut v = view(&home);
        v.set_providers(
            vec![
                "openai".to_string(),
                "anthropic".to_string(),
                "ollama".to_string(),
            ],
            "anthropic",
        );
        type_text(&mut v, "/provider");
        assert_eq!(v.handle_key(Key::Enter), ChatAction::None);
        let joined = v.frame(100, 30).join("\n");
        assert!(joined.contains("Select provider"));
        assert!(joined.contains("› anthropic"));
        assert!(joined.contains("current"));

        assert_eq!(v.handle_key(Key::Up), ChatAction::None);
        assert_eq!(
            v.handle_key(Key::Enter),
            ChatAction::ProviderSelected("openai".to_string())
        );
        v.handle_key(Key::Char('x'));
        assert_eq!(v.input(), "x");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn provider_with_a_name_still_submits_directly() {
        let home = temp_home();
        let mut v = view(&home);
        v.set_providers(vec!["openai".to_string()], "openai");
        type_text(&mut v, "/provider ollama");
        assert_eq!(v.handle_key(Key::Enter), ChatAction::Submit);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn provider_picker_escape_cancels() {
        let home = temp_home();
        let mut v = view(&home);
        v.set_providers(vec!["openai".to_string(), "groq".to_string()], "openai");
        type_text(&mut v, "/provider");
        v.handle_key(Key::Enter);
        assert_eq!(v.handle_key(Key::Esc), ChatAction::None);
        type_text(&mut v, "hi");
        assert_eq!(v.handle_key(Key::Enter), ChatAction::Submit);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn page_and_wheel_scrolling_move_and_clamp() {
        let home = temp_home();
        let mut v = view(&home);
        for i in 0..40 {
            v.push(EntryKind::Info, &format!("entry {i}"));
        }
        v.frame(80, 20);
        // 40 one-line entries plus separators, minus the trailing blank.
        let max_scroll = v.last_total.get() - v.last_body.get();
        assert!(max_scroll > 20);

        v.handle_key(Key::PageUp);
        assert_eq!(v.scroll, v.last_body.get());
        v.handle_key(Key::ScrollUp);
        assert_eq!(v.scroll, v.last_body.get() + 3);
        v.handle_key(Key::ScrollDown);
        assert_eq!(v.scroll, v.last_body.get());
        v.handle_key(Key::PageDown);
        assert_eq!(v.scroll, 0);

        for _ in 0..10 {
            v.handle_key(Key::PageUp);
        }
        assert_eq!(v.scroll, max_scroll);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn wrap_styled_respects_wide_characters() {
        assert_eq!(wrap_styled("ab你好cd", 4), ["ab你", "好cd"]);
        let lines = wrap_styled("a😀b😀c", 4);
        assert_eq!(lines, ["a😀b", "😀c"]);
        assert!(lines.iter().all(|line| visible_width(line) <= 4));
        // A wide char that cannot fit anywhere still gets its own line.
        let lines = wrap_styled("你", 1);
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn frame_borders_align_with_wide_text_and_input() {
        let home = temp_home();
        let mut v = view(&home);
        v.push(EntryKind::Info, &"你好世界".repeat(30));
        v.push(EntryKind::Assistant, "emoji 😀🎉 and e\u{301} accents");
        type_text(&mut v, "你好世界你好世界");
        let frame = v.frame(80, 24);
        assert_eq!(frame.len(), 24);
        for line in &frame {
            assert_eq!(visible_width(line), 80, "misaligned line: {line:?}");
            assert!(
                line.ends_with(['│', '┐', '┘', '┤']),
                "border not at edge: {line:?}"
            );
        }
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn input_window_scrolls_by_cells_for_wide_chars() {
        let home = temp_home();
        let mut v = view(&home);
        type_text(&mut v, &"你".repeat(30));
        let frame = v.frame(58, 20);
        assert!(frame.iter().all(|line| visible_width(line) == 58));
        // The window scrolled: a leading ellipsis marks the hidden prefix.
        assert!(frame.join("\n").contains('…'));
        std::fs::remove_dir_all(&home).ok();
    }
}
