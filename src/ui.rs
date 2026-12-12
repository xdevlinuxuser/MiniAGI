use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use crate::agent::Event;
use crate::config::AUTHOR;
use crate::utils::truncate;
use regex::Regex;

#[derive(Clone)]
pub struct UI {
    color: bool,
    pub verbose: bool,
    sink: Option<Arc<Mutex<String>>>,
}

/// Usage, one-line summary, and expanded help for every slash command.
const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "/help [command]",
        "show help for all commands or one",
        "With no argument, lists every command. With a command name, shows its usage and notes, for example /help set.",
    ),
    (
        "/clear",
        "clear the screen (keeps this conversation)",
        "Clears the terminal display only; the conversation and transcript are untouched.",
    ),
    (
        "/stream [on|off]",
        "toggle streaming responses",
        "Sets the streaming preference reported for this chat.",
    ),
    (
        "/new [title]",
        "start a new session",
        "Saves the current transcript and starts a fresh session, optionally with a title.",
    ),
    (
        "/resume <id>",
        "resume a saved session",
        "Loads a saved session by id. Run /sessions to find ids.",
    ),
    (
        "/sessions",
        "list saved sessions",
        "Prints saved session ids, titles, update times, and providers.",
    ),
    (
        "/session",
        "show current session info",
        "Shows the session id, title, message count, token usage, provider, mode, and todos.",
    ),
    (
        "/stats",
        "session, context, and transcript stats",
        "Shows message and token counts plus the current transcript path.",
    ),
    (
        "/last [n]",
        "show the last assistant response(s)",
        "Prints the most recent assistant replies; defaults to one and accepts a count.",
    ),
    (
        "/search <text>",
        "search this conversation",
        "Case-insensitive search over the messages in the current session.",
    ),
    (
        "/retry",
        "re-run the last user turn",
        "Drops the previous answer and tool traffic, then runs the last user message again.",
    ),
    (
        "/undo",
        "remove the last user turn",
        "Rewinds the current session to just before the last user message.",
    ),
    (
        "/compact",
        "trim live context (kept in history)",
        "Compacts the live context window now; dropped messages are retained in history and summarized.",
    ),
    (
        "/chat history",
        "open the chat history folder",
        "Opens the transcript folder in the system file manager.",
    ),
    (
        "/chat history list",
        "list saved chat transcripts",
        "Lists transcript files with size and modification time.",
    ),
    (
        "/chat history show [file]",
        "print a transcript (default latest)",
        "Prints a transcript by name or search text; with no argument, prints the latest.",
    ),
    (
        "/chat history export [path]",
        "copy a transcript elsewhere",
        "Copies a transcript to the given path. A leading text argument narrows which transcript to use.",
    ),
    (
        "/tools",
        "list tools",
        "Lists every tool available to the model, including whether it mutates files or the system.",
    ),
    (
        "/memory [query]",
        "show recent or matching memories",
        "With no query, shows recent memories. With text, shows the closest matches.",
    ),
    (
        "/skills [name]",
        "list skills or show one",
        "With no name, lists installed skills. With a name, prints that skill's full text.",
    ),
    (
        "/connectors [action] [name]",
        "use connected services",
        "Lists connectors with no action. Actions: show, test, enable, disable, send <name> <text>, and inbox <name> [limit]. Configure connectors from the terminal with `miniagi connectors add`.",
    ),
    (
        "/goals",
        "show goals",
        "Prints the current goal list and progress.",
    ),
    (
        "/goal add <text>",
        "add a goal",
        "Adds a new goal to GOALS.md.",
    ),
    (
        "/set <key> <value>",
        "change model, provider, mode, or cwd",
        "Keys: model, provider, mode, cwd. Both `/set model <name>` and `/set model=<name>` work. Run /set with no arguments to see current values. /model, /provider, /mode, and /cwd remain available as shortcuts.",
    ),
    (
        "/mode <full|ask|readonly>",
        "change permission mode for this chat",
        "Shortcut for /set mode. full allows everything, ask confirms mutating tools, readonly blocks them.",
    ),
    (
        "/model [set] <name>",
        "change model for this chat",
        "Shortcut for /set model. With no name, shows the current model and opens an arrow-key picker in the full-screen chat.",
    ),
    (
        "/models [sync] [provider]",
        "detailed model list",
        "Shows provider metadata and models for the current or named provider. Add sync to refresh the cached list first.",
    ),
    (
        "/provider [set] <name>",
        "change provider for this chat",
        "Shortcut for /set provider. With no name, shows the current provider and opens an arrow-key picker in the full-screen chat. Changing provider also clears the model.",
    ),
    (
        "/cwd <path>",
        "change working directory",
        "Shortcut for /set cwd. Relative paths are resolved from the current working directory.",
    ),
    (
        "/reflect",
        "reflect on this session and learn",
        "Runs a reflection pass that can store memories and propose skills.",
    ),
    (
        "/dream",
        "consolidate memories and create insights",
        "Consolidates recent memory and skills into a dream report.",
    ),
    (
        "/doctor",
        "show environment/provider status",
        "Prints the active provider, permission mode, home, cwd, and store counts.",
    ),
    (
        "/init",
        "create missing home files",
        "Creates any missing files in the MiniAGI home without overwriting existing ones.",
    ),
    (
        "/reset",
        "wipe home and reset to defaults",
        "Deletes the MiniAGI home and recreates the default scaffold. This cannot be undone.",
    ),
    (
        "/quit",
        "exit",
        "Leaves the chat. You can also press Ctrl+C twice while idle.",
    ),
];

fn canonical_command(name: &str) -> &str {
    match name {
        "?" => "help",
        "q" | "exit" => "quit",
        "cls" => "clear",
        "streem" => "stream",
        "skill" => "skills",
        "connector" => "connectors",
        other => other,
    }
}

impl UI {
    pub fn new(verbose: bool) -> Self {
        let color = crate::utils::is_tty_stdout() && std::env::var_os("NO_COLOR").is_none();
        Self {
            color,
            verbose,
            sink: None,
        }
    }

    /// Return a copy of this UI whose output is collected in memory instead of
    /// being written to the terminal. The full-screen chat uses this to show
    /// slash-command output inside its transcript.
    pub fn with_sink(&self, sink: Arc<Mutex<String>>) -> Self {
        let mut ui = self.clone();
        ui.sink = Some(sink);
        ui
    }

    fn emit_line(&self, text: &str, err: bool) {
        if let Some(sink) = &self.sink {
            let mut buffer = sink.lock().unwrap();
            buffer.push_str(text);
            buffer.push('\n');
        } else if err {
            eprintln!("{text}");
        } else {
            println!("{text}");
        }
    }

    fn emit_inline(&self, text: &str) {
        if let Some(sink) = &self.sink {
            sink.lock().unwrap().push_str(text);
        } else {
            print!("{text}");
            let _ = io::stdout().flush();
        }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn dim(&self, text: &str) -> String {
        self.paint("2", text)
    }

    pub fn bold(&self, text: &str) -> String {
        self.paint("1", text)
    }

    pub fn green(&self, text: &str) -> String {
        self.paint("32", text)
    }

    pub fn red(&self, text: &str) -> String {
        self.paint("31", text)
    }

    pub fn yellow(&self, text: &str) -> String {
        self.paint("33", text)
    }

    pub fn cyan(&self, text: &str) -> String {
        self.paint("36", text)
    }

    pub fn out(&self, text: &str) {
        self.emit_line(text, false);
    }

    pub fn info(&self, text: &str) {
        self.emit_line(&format!("{} {}", self.dim("·"), text), false);
    }

    pub fn success(&self, text: &str) {
        self.emit_line(&format!("{} {}", self.green("✓"), text), false);
    }

    pub fn warn(&self, text: &str) {
        self.emit_line(&format!("{} {}", self.yellow("!"), text), true);
    }

    pub fn error(&self, text: &str) {
        self.emit_line(&format!("{} {}", self.red("✗"), text), true);
    }

    pub fn prompt(&self, text: &str) {
        self.emit_inline(&self.cyan(text));
    }

    /// Prompt string for line editors: ANSI escapes are wrapped in `\x01` and
    /// `\x02` so cursor movement counts the visible width, not the escape bytes.
    pub fn prompt_text(&self, text: &str) -> String {
        let styled = self.cyan(text);
        if self.color {
            format!("\x01{styled}\x02")
        } else {
            styled
        }
    }

    pub fn raw_prompt(&self, text: &str) {
        self.emit_inline(text);
    }

    pub fn banner(&self, mode: &str, home: &str, cwd: &str, version: &str) {
        self.emit_line(&self.bold(&format!("MiniAGI {version}")), false);
        self.emit_line(&self.dim(&format!("by {AUTHOR}")), false);
        self.emit_line(
            &self.dim("a small self-improving agent with full access to this computer"),
            false,
        );
        self.emit_line(
            &format!(
                "{} {} {} {}",
                self.dim("mode:"),
                mode,
                self.dim("home:"),
                home
            ),
            false,
        );
        self.emit_line(&format!("{} {}", self.dim("cwd:"), cwd), false);
        self.emit_line(&self.dim("type /help for commands, /quit to exit"), false);
        self.emit_line("", false);
    }

    pub fn clear(&self) {
        if self.sink.is_some() {
            return;
        }
        if crate::utils::is_tty_stdout() {
            print!("\x1b[2J\x1b[3J\x1b[H");
            let _ = io::stdout().flush();
        }
    }

    pub fn help(&self) {
        self.emit_line(&self.bold("Commands"), false);
        for (usage, summary, _) in COMMANDS {
            self.emit_line(&format!("  {:<32} {}", self.cyan(usage), summary), false);
        }
        self.emit_line("", false);
        self.emit_line(
            &self.dim(
                "type /help <command> for details · ↑/↓ recalls earlier input · Ctrl+C cancels a response · twice when idle exits",
            ),
            false,
        );
    }

    /// Show detailed help for one command (or every entry sharing its name).
    pub fn help_command(&self, query: &str) {
        let raw = query.trim();
        if raw.is_empty() {
            return self.help();
        }
        let normalized = raw.trim_start_matches('/').to_ascii_lowercase();
        let name = canonical_command(&normalized);
        let mut found = false;
        for (usage, summary, detail) in COMMANDS {
            let first = usage
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches('/');
            if first == name || usage.trim_start_matches('/') == name {
                if found {
                    self.emit_line("", false);
                }
                found = true;
                self.emit_line(&self.bold(usage), false);
                self.emit_line(&format!("  {summary}"), false);
                self.emit_line(&format!("  {}", self.dim(detail)), false);
            }
        }
        if !found {
            self.warn(&format!("unknown command '{raw}' — run /help for the list"));
        }
    }

    pub fn handle(&self, event: &Event) {
        match event {
            Event::Assistant(text) => {
                if !text.trim().is_empty() {
                    let rendered = self.render(text);
                    self.emit_line(rendered.trim_end(), false);
                }
            }
            Event::ToolStart { name, args } => {
                if self.verbose {
                    self.emit_line(
                        &format!(
                            "{} {} {}",
                            self.dim("→"),
                            self.cyan(name),
                            self.dim(&truncate(args, 160))
                        ),
                        false,
                    );
                }
            }
            Event::ToolEnd { name, ok, output } => {
                if self.verbose {
                    let first = output.lines().next().unwrap_or("");
                    let first = truncate(first, 220);
                    let line = if *ok {
                        format!("  {} {} {}", self.green("✓"), name, self.dim(&first))
                    } else {
                        format!("  {} {} {}", self.red("✗"), name, self.dim(&first))
                    };
                    self.emit_line(&line, false);
                }
            }
            Event::Usage(usage) => {
                if self.verbose {
                    self.emit_line(
                        &self.dim(&format!(
                            "  tokens: prompt {} · completion {} · total {}",
                            usage.prompt_tokens, usage.completion_tokens, usage.total_tokens
                        )),
                        false,
                    );
                }
            }
            Event::Step(step) => {
                if self.verbose && *step > 1 {
                    self.emit_line(&self.dim(&format!("  step {step}")), false);
                }
            }
            Event::Warning(text) => {
                self.emit_line(&format!("{} {}", self.yellow("!"), text), false);
            }
            Event::Reflection(text) => {
                if self.verbose {
                    self.emit_line(&format!("{} {}", self.cyan("[learn]"), text), false);
                }
            }
        }
    }

    pub fn render(&self, text: &str) -> String {
        let mut s = text.to_string();

        // 1. Extract fenced code blocks behind placeholders so inline
        // processing doesn't touch their backticks or contents.
        let re_fence = Regex::new(r"(?s)```(\w*)\n(.*?)```").unwrap();
        let mut fences: Vec<String> = Vec::new();
        s = re_fence
            .replace_all(&s, |caps: &regex::Captures| {
                let lang = caps.get(1).map_or("", |m| m.as_str());
                let body = caps.get(2).map_or("", |m| m.as_str());
                let mut out = String::new();
                if !lang.is_empty() {
                    out.push_str(&format!("\n  {}\n", self.dim(&format!("```{lang}"))));
                }
                for line in body.lines() {
                    out.push_str(&format!("  {}\n", line));
                }
                out.push_str(&format!("  {}\n", self.dim("```")));
                let idx = fences.len();
                fences.push(out);
                format!("\u{0}FENCE{idx}\u{0}")
            })
            .to_string();

        // 2. Line-based markdown: headers, blockquotes, lists, horizontal rules.
        let mut lines: Vec<String> = Vec::new();
        for line in s.lines() {
            let trimmed = line.trim_start();
            let mut out = line.to_string();

            // Horizontal rule: --- or ***
            if trimmed.starts_with("---") || trimmed.starts_with("***") {
                out = self.dim("────────────────────────────────────────");
            } else if let Some(rest) = trimmed.strip_prefix('#') {
                // Headers # ## ###
                let level = rest.chars().take_while(|c| *c == '#').count();
                let content = rest.trim_start().trim_start_matches('#').trim();
                let label = match level {
                    1 => self.bold(&format!("# {content}")),
                    2 => self.bold(&format!("## {content}")),
                    3 => self.bold(&format!("### {content}")),
                    _ => self.bold(content),
                };
                out = label;
            } else if let Some(rest) = trimmed.strip_prefix('>') {
                // Blockquote
                out = format!("{} {}", self.dim("▌"), rest.trim_start());
            } else if let Some(rest) = trimmed.strip_prefix("- ") {
                // Bullet list
                out = format!("{} {}", self.cyan("•"), rest);
            } else if let Some(rest) = trimmed.strip_prefix("* ") {
                // Bullet list (asterisk)
                out = format!("{} {}", self.cyan("•"), rest);
            } else if trimmed.starts_with(char::is_numeric) && trimmed.contains(". ") {
                // Numbered list
                let idx = trimmed.find(". ").unwrap_or(0);
                let num = &trimmed[..idx];
                let rest = &trimmed[idx + 2..];
                let num_styled = self.cyan(&format!("{num}."));
                out = format!("{} {}", num_styled, rest);
            }
            lines.push(out);
        }
        s = lines.join("\n");

        // 3. Inline markdown: bold, italic, code, links.
        // Bold **text** (must come before italic so * inside bold isn't touched).
        let re_bold = Regex::new(r"\*\*(.+?)\*\*").unwrap();
        s = re_bold
            .replace_all(&s, |caps: &regex::Captures| self.bold(&caps[1]))
            .to_string();
        // Italic *text* (single asterisks). Bold is processed first, so any
        // remaining single asterisks are genuine italics.
        let re_italic = Regex::new(r"\*([^*]+?)\*").unwrap();
        s = re_italic
            .replace_all(&s, |caps: &regex::Captures| self.dim(&caps[1]))
            .to_string();
        // Inline code `code`
        let re_code = Regex::new(r"`([^`]+)`").unwrap();
        s = re_code
            .replace_all(&s, |caps: &regex::Captures| self.cyan(&caps[1]))
            .to_string();
        // Links [text](url)
        let re_link = Regex::new(r"\[([^\]]+)\]\(([^)]+)\)").unwrap();
        s = re_link
            .replace_all(&s, |caps: &regex::Captures| {
                format!("{} ({})", self.bold(&caps[1]), self.dim(&caps[2]))
            })
            .to_string();

        // 4. Restore fenced code blocks.
        for (idx, block) in fences.iter().enumerate() {
            s = s.replace(&format!("\u{0}FENCE{idx}\u{0}"), block);
        }

        // 5. MiniAGI-specific colored spans: [red]...[/red], [yellow], [green], [cyan], [bold]
        for (tag, color) in [
            ("red", "31"),
            ("green", "32"),
            ("yellow", "33"),
            ("cyan", "36"),
        ] {
            let re = Regex::new(&format!(r"\[{}\](.*?)\[/{}\]", tag, tag)).unwrap();
            let code = color.to_string();
            s = re
                .replace_all(&s, |caps: &regex::Captures| self.paint(&code, &caps[1]))
                .to_string();
        }
        let re_bold_tag = Regex::new(r"\[bold\](.*?)\[/bold\]").unwrap();
        s = re_bold_tag
            .replace_all(&s, |caps: &regex::Captures| self.bold(&caps[1]))
            .to_string();

        s
    }

    pub fn transcript_message(role: &str, content: &str) {
        println!("{role}: {content}");
    }
}

#[cfg(test)]
mod tests {
    use super::UI;

    fn ui() -> UI {
        UI {
            color: true,
            verbose: false,
            sink: None,
        }
    }

    #[test]
    fn renders_bold_and_italic() {
        let u = ui();
        let out = u.render("**bold** and *italic*");
        assert!(out.contains("bold"));
        assert!(out.contains("italic"));
        // bold should be ANSI-bright (code 1)
        assert!(out.contains("\x1b[1m"));
    }

    #[test]
    fn renders_inline_code() {
        let u = ui();
        let out = u.render("use `std::env`");
        assert!(out.contains("std::env"));
        assert!(out.contains("\x1b[36m")); // cyan
    }

    #[test]
    fn renders_headers() {
        let u = ui();
        let out = u.render("# Title\n## Subtitle\n### Small");
        assert!(out.contains("Title"));
        assert!(out.contains("Subtitle"));
        assert!(out.contains("Small"));
    }

    #[test]
    fn renders_bullet_list() {
        let u = ui();
        let out = u.render("- apple\n- banana\n* cherry");
        assert!(out.contains("apple"));
        assert!(out.contains("banana"));
        assert!(out.contains("cherry"));
        assert!(out.contains("•")); // bullet glyph
    }

    #[test]
    fn renders_numbered_list() {
        let u = ui();
        let out = u.render("1. first\n2. second");
        assert!(out.contains("first"));
        assert!(out.contains("second"));
    }

    #[test]
    fn renders_blockquote() {
        let u = ui();
        let out = u.render("> quoted text");
        assert!(out.contains("quoted text"));
        assert!(out.contains("▌"));
    }

    #[test]
    fn renders_horizontal_rule() {
        let u = ui();
        let out = u.render("---\n***");
        assert!(out.contains("────"));
    }

    #[test]
    fn renders_links() {
        let u = ui();
        let out = u.render("[MiniAGI](https://example.com)");
        assert!(out.contains("MiniAGI"));
        assert!(out.contains("https://example.com"));
    }

    #[test]
    fn renders_fenced_code_block() {
        let u = ui();
        let out = u.render("```rust\nfn main() {}\n```");
        assert!(out.contains("fn main()"));
        assert!(out.contains("rust"));
        assert!(out.contains("```"));
    }

    #[test]
    fn renders_miniagi_colored_spans() {
        let u = ui();
        let out = u.render("[red]danger[/red] [green]ok[/green]");
        assert!(out.contains("danger"));
        assert!(out.contains("ok"));
        assert!(out.contains("\x1b[31m"));
        assert!(out.contains("\x1b[32m"));
    }

    #[test]
    fn preserves_miniagi_bold_tag() {
        let u = ui();
        let out = u.render("[bold]important[/bold]");
        assert!(out.contains("important"));
        assert!(out.contains("\x1b[1m"));
    }
}
