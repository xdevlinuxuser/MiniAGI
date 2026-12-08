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

impl UI {
    pub fn new(verbose: bool) -> Self {
        let color = crate::utils::is_tty_stdout()
            && std::env::var_os("NO_COLOR").is_none();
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
            "{} {}  {} {}",
            self.dim("mode:"),
            mode,
            self.dim("home:"),
            home
        );
        println!("{} {}", self.dim("cwd:  "), cwd);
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
        println!(
            "{}",
            self.bold("Commands")
        );
        for (command, description) in [
            ("/help", "show this help"),
            ("/clear", "clear the screen (keeps this conversation)"),
            ("/stream [on|off]", "toggle streaming responses"),
            ("/new [title]", "start a new session"),
            ("/resume <id>", "resume a saved session"),
            ("/sessions", "list saved sessions"),
            ("/session", "show current session info"),
            ("/stats", "session, context, and transcript stats"),
            ("/last [n]", "show the last assistant response(s)"),
            ("/search <text>", "search this conversation"),
            ("/retry", "re-run the last user turn"),
            ("/undo", "remove the last user turn"),
            ("/compact", "trim live context (kept in history)"),
            ("/chat history", "open the chat history folder"),
            ("/chat history list", "list saved chat transcripts"),
            ("/chat history show [file]", "print a transcript (default latest)"),
            ("/chat history export [path]", "copy a transcript elsewhere"),
            ("/tools", "list tools"),
            ("/memory [query]", "show recent or matching memories"),
            ("/skills [name]", "list skills or show one"),
            ("/goals", "show goals"),
            ("/goal add <text>", "add a goal"),
            ("/mode <full|ask|readonly>", "change permission mode for this chat"),
            ("/model <name>", "change model for this chat"),
            ("/models [sync] [provider]", "detailed model list"),
            ("/provider <name>", "change provider for this chat"),
            ("/cwd <path>", "change working directory"),
            ("/reflect", "reflect on this session and learn"),
            ("/dream", "consolidate memories and create insights"),
            ("/doctor", "show environment/provider status"),
            ("/init", "create missing home files"),
            ("/reset", "wipe home and reset to defaults"),
            ("/quit", "exit"),
        ] {
            println!("  {:<28} {}", self.cyan(command), description);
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
                println!("{} {}", self.cyan("[learn]"), text);
            }
        }
    }

    pub fn render(&self, text: &str) -> String {
        let mut s = text.to_string();
        // colored spans: [red]...[/red], [yellow], [green], [cyan], [bold]
        for (tag, color) in [("red","31"),("green","32"),("yellow","33"),("cyan","36")] {
            let re = Regex::new(&format!(r"\[{}\](.*?)\[/{}\]", tag, tag)).unwrap();
            // manual replacement via closure capturing color code
            let code = color.to_string();
            s = re.replace_all(&s, |caps: &regex::Captures| {
                self.paint(&code, &caps[1])
            }).to_string();
        }
        let re_bold = Regex::new(r"\[bold\](.*?)\[/bold\]").unwrap();
        s = re_bold.replace_all(&s, |caps: &regex::Captures| self.bold(&caps[1])).to_string();
        // inline code and bold markdown
        let re_code = Regex::new(r"`([^`]+)`").unwrap();
        s = re_code.replace_all(&s, |caps: &regex::Captures| self.cyan(&caps[1])).to_string();
        let re_md = Regex::new(r"\*\*(.+?)\*\*").unwrap();
        s = re_md.replace_all(&s, |caps: &regex::Captures| self.bold(&caps[1])).to_string();
        s
    }

    pub fn transcript_message(role: &str, content: &str) {
        println!("{role}: {content}");
    }
}
