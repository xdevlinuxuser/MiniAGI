use std::io::{self, Write};

use crate::agent::Event;
use crate::config::AUTHOR;
use crate::utils::truncate;
use regex::Regex;

#[derive(Clone)]
pub struct UI {
    color: bool,
    pub verbose: bool,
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
        "/model <name>",
        "change model for this chat",
        "Shortcut for /set model. With no name, shows the current model.",
    ),
    (
        "/models [sync] [provider]",
        "detailed model list",
        "Shows provider metadata and models for the current or named provider. Add sync to refresh the cached list first.",
    ),
    (
        "/provider <name>",
        "change provider for this chat",
        "Shortcut for /set provider. With no name, shows the current provider.",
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
        Self { color, verbose }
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
        println!("{text}");
    }

    pub fn info(&self, text: &str) {
        println!("{} {}", self.dim("·"), text);
    }

    pub fn success(&self, text: &str) {
        println!("{} {}", self.green("✓"), text);
    }

    pub fn warn(&self, text: &str) {
        eprintln!("{} {}", self.yellow("!"), text);
    }

    pub fn error(&self, text: &str) {
        eprintln!("{} {}", self.red("✗"), text);
    }

    pub fn prompt(&self, text: &str) {
        print!("{}", self.cyan(text));
        let _ = io::stdout().flush();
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
        print!("{text}");
        let _ = io::stdout().flush();
    }

    pub fn banner(&self, mode: &str, home: &str, cwd: &str, version: &str) {
        println!("{}", self.bold(&format!("MiniAGI {version}")));
        println!("{}", self.dim(&format!("by {AUTHOR}")));
        println!(
            "{}",
            self.dim("a small self-improving agent with full access to this computer")
        );
        println!(
            "{} {} {} {}",
            self.dim("mode:"),
            mode,
            self.dim("home:"),
            home
        );
        println!("{} {}", self.dim("cwd:"), cwd);
        println!("{}", self.dim("type /help for commands, /quit to exit"));
        println!();
    }

    pub fn clear(&self) {
        if crate::utils::is_tty_stdout() {
            print!("\x1b[2J\x1b[3J\x1b[H");
            let _ = io::stdout().flush();
        }
    }

    pub fn help(&self) {
        println!("{}", self.bold("Commands"));
        for (usage, summary, _) in COMMANDS {
            println!("  {:<32} {}", self.cyan(usage), summary);
        }
        println!();
        println!(
            "{}",
            self.dim(
                "type /help <command> for details · ↑/↓ recalls earlier input · Ctrl+C cancels a response · twice when idle exits"
            )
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
                    println!();
                }
                found = true;
                println!("{}", self.bold(usage));
                println!("  {summary}");
                println!("  {}", self.dim(detail));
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
                    println!("{}", self.render(text).trim_end());
                }
            }
            Event::ToolStart { name, args } => {
                if self.verbose {
                    println!(
                        "{} {} {}",
                        self.dim("→"),
                        self.cyan(name),
                        self.dim(&truncate(args, 160))
                    );
                }
            }
            Event::ToolEnd { name, ok, output } => {
                if self.verbose {
                    let first = output.lines().next().unwrap_or("");
                    let first = truncate(first, 220);
                    if *ok {
                        println!("  {} {} {}", self.green("✓"), name, self.dim(&first));
                    } else {
                        println!("  {} {} {}", self.red("✗"), name, self.dim(&first));
                    }
                }
            }
            Event::Usage(usage) => {
                if self.verbose {
                    println!(
                        "{}",
                        self.dim(&format!(
                            "  tokens: prompt {} · completion {} · total {}",
                            usage.prompt_tokens, usage.completion_tokens, usage.total_tokens
                        ))
                    );
                }
            }
            Event::Step(step) => {
                if self.verbose && *step > 1 {
                    println!("{}", self.dim(&format!("  step {step}")));
                }
            }
            Event::Warning(text) => {
                println!("{} {}", self.yellow("!"), text);
            }
            Event::Reflection(text) => {
                if self.verbose {
                    println!("{} {}", self.cyan("[learn]"), text);
                }
            }
        }
    }

    pub fn render(&self, text: &str) -> String {
        let mut s = text.to_string();
        // colored spans: [red]...[/red], [yellow], [green], [cyan], [bold]
        for (tag, color) in [
            ("red", "31"),
            ("green", "32"),
            ("yellow", "33"),
            ("cyan", "36"),
        ] {
            let re = Regex::new(&format!(r"\[{}\](.*?)\[/{}\]", tag, tag)).unwrap();
            // manual replacement via closure capturing color code
            let code = color.to_string();
            s = re
                .replace_all(&s, |caps: &regex::Captures| self.paint(&code, &caps[1]))
                .to_string();
        }
        let re_bold = Regex::new(r"\[bold\](.*?)\[/bold\]").unwrap();
        s = re_bold
            .replace_all(&s, |caps: &regex::Captures| self.bold(&caps[1]))
            .to_string();
        // inline code and bold markdown
        let re_code = Regex::new(r"`([^`]+)`").unwrap();
        s = re_code
            .replace_all(&s, |caps: &regex::Captures| self.cyan(&caps[1]))
            .to_string();
        let re_md = Regex::new(r"\*\*(.+?)\*\*").unwrap();
        s = re_md
            .replace_all(&s, |caps: &regex::Captures| self.bold(&caps[1]))
            .to_string();
        s
    }

    pub fn transcript_message(role: &str, content: &str) {
        println!("{role}: {content}");
    }
}
