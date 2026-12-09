use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rustyline::error::ReadlineError;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::agent::Agent;
use crate::app::App;
use crate::config::{ensure_home, resolve_home, Config};
use crate::goals::GoalsStore;
use crate::history;
use crate::learning;
use crate::llm::{build_provider, MockItem, MockProvider, Provider};
use crate::memory::MemoryStore;
use crate::models::{self, ModelCache};
use crate::onboarding::{self, SetupOptions};
use crate::permissions::{describe_call, ConfirmFn, ConfirmOutcome, PermissionManager};
use crate::providers::{self};
use crate::secrets::Secrets;
use crate::session::{Message, Session, SessionStore, ToolCall};
use crate::skills::SkillStore;
use crate::tools::ToolRegistry;
use crate::ui::UI;
use crate::utils::{
    expand_tilde, now_iso, read_text, resolve_path, slugify, truncate,
};

#[derive(Parser, Debug)]
#[command(
    name = "miniagi",
    version,
    author = "XDev (formerly known as Nivein Amarakoon)",
    about = "MiniAGI by XDev (formerly known as Nivein Amarakoon): a minimal, self-improving personal AI agent with full access to your computer"
)]
struct Cli {
    /// MiniAGI home directory (default ~/.miniagi).
    #[arg(long, global = true)]
    home: Option<PathBuf>,

    /// Working directory for tools (default: current directory).
    #[arg(long, global = true)]
    cwd: Option<PathBuf>,

    /// Permission mode.
    #[arg(long, global = true, value_parser = ["full", "ask", "readonly"])]
    mode: Option<String>,

    /// Model provider: auto, or any id from `miniagi providers`.
    #[arg(long, global = true)]
    provider: Option<String>,

    /// Model name override.
    #[arg(long, global = true)]
    model: Option<String>,

    /// Base URL for OpenAI-compatible endpoints.
    #[arg(long, global = true)]
    base_url: Option<String>,

    /// Maximum agent steps per request.
    #[arg(long, global = true)]
    max_steps: Option<u32>,

    /// Disable automatic reflection after sessions.
    #[arg(long, global = true)]
    no_reflect: bool,

    /// Auto-approve permission prompts (ask mode).
    #[arg(long, short = 'y', global = true)]
    yes: bool,

    /// Show tool calls and token usage.
    #[arg(long, short, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Start an interactive chat (default).
    Chat {
        /// Resume the most recent session.
        #[arg(long = "continue")]
        continue_session: bool,
        /// Resume a specific session id.
        #[arg(long)]
        session: Option<String>,
    },
    /// Run one prompt non-interactively.
    Run {
        #[arg(required = true, num_args = 1..)]
        prompt: Vec<String>,
    },
    /// Create the MiniAGI home layout and template files.
    Init {
        /// Refresh SOUL.md, AGENTS.md, config, and skills README. Never overwrites secrets, memory, or goals.
        #[arg(long)]
        force: bool,
    },
    /// Check the installation, provider, and local tools.
    Doctor {
        /// Send a tiny request to the model provider.
        #[arg(long)]
        ping: bool,
    },
    /// List available tools.
    Tools,
    /// Inspect or edit long-term memory.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Inspect or create skills.
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Inspect or edit GOALS.md.
    Goals {
        #[command(subcommand)]
        action: GoalsAction,
    },
    /// List or show saved sessions.
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// Show or change config.json.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Consolidate memories into insights and skills.
    Dream,
    /// Work autonomously on open goals.
    Autopilot {
        /// Number of goal cycles to run.
        #[arg(long, default_value_t = 1)]
        cycles: u32,
        /// Add this goal before starting.
        #[arg(long)]
        goal: Option<String>,
        /// Steps per cycle (default: config autonomy_steps).
        #[arg(long)]
        steps: Option<u32>,
        /// Seconds to sleep between cycles.
        #[arg(long, default_value_t = 0)]
        interval: u64,
    },
    /// Run a scripted offline demo with a mock model.
    Demo,
    /// Configure a provider: interactive wizard or scripted flags.
    Setup {
        /// Provider id or alias (e.g. gemini, openai-codex, kilocode).
        #[arg(long)]
        provider: Option<String>,
        /// API key or OAuth access token to save in SECRETS.md.
        #[arg(long)]
        api_key: Option<String>,
        /// Default model to select.
        #[arg(long)]
        model: Option<String>,
        /// Skip live model discovery; use the catalog's static list.
        #[arg(long)]
        no_sync: bool,
    },
    /// List every known provider, alias, transport, and auth type.
    Providers,
    /// List or sync the models available to a provider.
    Models {
        #[command(subcommand)]
        action: ModelsAction,
    },
    /// Show or import provider credentials.
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
}

#[derive(Subcommand, Debug)]
enum ModelsAction {
    /// List cached or fallback models for a provider.
    List {
        /// Provider id or alias (default: configured provider).
        #[arg(id = "models_provider")]
        provider: Option<String>,
    },
    /// Refresh the model list from the provider and cache it.
    Sync {
        /// Provider id or alias (default: configured provider).
        #[arg(id = "models_provider")]
        provider: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum AuthAction {
    /// Show which providers have usable credentials (secrets or imported files).
    Status,
    /// Show where a provider's credential would be imported from.
    Import {
        /// Provider id or alias.
        provider: String,
    },
}

#[derive(Subcommand, Debug)]
enum MemoryAction {
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
        #[arg(long, default_value_t = 8)]
        limit: usize,
    },
    Add {
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        #[arg(long)]
        tags: Option<String>,
        #[arg(long, default_value_t = 4)]
        importance: u8,
    },
    Forget {
        id: String,
    },
}

#[derive(Subcommand, Debug)]
enum SkillsAction {
    List,
    Show {
        name: String,
    },
    New {
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        overwrite: bool,
    },
}

#[derive(Subcommand, Debug)]
enum GoalsAction {
    List,
    Add {
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
    },
    Done {
        reference: String,
    },
    Reopen {
        reference: String,
    },
    Remove {
        reference: String,
    },
    ClearDone,
}

#[derive(Subcommand, Debug)]
enum SessionsAction {
    List,
    Show { id: String },
}

#[derive(Subcommand, Debug)]
enum ConfigAction {
    Show,
    Path,
    Set { key: String, value: String },
}

#[derive(Clone, Debug)]
struct Options {
    home: PathBuf,
    cwd: PathBuf,
    mode: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    base_url: Option<String>,
    max_steps: Option<u32>,
    no_reflect: bool,
    yes: bool,
    verbose: bool,
}

impl Options {
    fn from_cli(cli: &Cli) -> Result<Self> {
        let current = std::env::current_dir().context("cannot determine current directory")?;
        let cwd = match &cli.cwd {
            Some(path) => resolve_path(&current, &path.display().to_string()),
            None => current,
        };
        if !cwd.is_dir() {
            bail!("working directory does not exist or is not a directory: {}", cwd.display());
        }
        Ok(Self {
            home: resolve_home(cli.home.as_deref()),
            cwd,
            mode: cli.mode.clone(),
            provider: cli.provider.clone(),
            model: cli.model.clone(),
            base_url: cli.base_url.clone(),
            max_steps: cli.max_steps,
            no_reflect: cli.no_reflect,
            yes: cli.yes,
            verbose: cli.verbose,
        })
    }
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();
    match run_inner(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let prefix = if crate::utils::is_tty_stdout() {
                "\x1b[31merror:\x1b[0m"
            } else {
                "error:"
            };
            eprintln!("{prefix} {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_inner(cli: Cli) -> Result<()> {
    let mut options = Options::from_cli(&cli)?;
    match cli.command {
        None => cmd_chat(&mut options, false, None),
        Some(Command::Chat {
            continue_session,
            session,
        }) => cmd_chat(&mut options, continue_session, session.as_deref()),
        Some(Command::Run { prompt }) => {
            let mut prompt = prompt.join(" ");
            if prompt.trim() == "-" {
                prompt.clear();
                io::stdin()
                    .read_to_string(&mut prompt)
                    .context("failed to read prompt from stdin")?;
            }
            cmd_run(&options, &prompt)
        }
        Some(Command::Init { force }) => cmd_init(&options, force),
        Some(Command::Doctor { ping }) => cmd_doctor(&options, ping),
        Some(Command::Tools) => cmd_tools(),
        Some(Command::Memory { action }) => cmd_memory(&options, action),
        Some(Command::Skills { action }) => cmd_skills(&options, action),
        Some(Command::Goals { action }) => cmd_goals(&options, action),
        Some(Command::Sessions { action }) => cmd_sessions(&options, action),
        Some(Command::Config { action }) => cmd_config(&options, action),
        Some(Command::Dream) => cmd_dream(&options),
        Some(Command::Autopilot {
            cycles,
            goal,
            steps,
            interval,
        }) => cmd_autopilot(&options, cycles, goal.as_deref(), steps, interval),
        Some(Command::Demo) => cmd_demo(),
        Some(Command::Setup {
            provider,
            api_key,
            model,
            no_sync,
        }) => cmd_setup(&options, provider, api_key, model, no_sync),
        Some(Command::Providers) => cmd_providers(),
        Some(Command::Models { action }) => cmd_models(&options, action),
        Some(Command::Auth { action }) => cmd_auth(&options, action),
    }
}

fn build_app(options: &Options, ui: &UI) -> Result<Arc<App>> {
    ensure_home(&options.home, false)?;
    let mut config = Config::load(&options.home);
    config.apply_env();
    if let Some(mode) = &options.mode {
        config.permission_mode = mode.clone();
    }
    if let Some(provider) = &options.provider {
        config.provider = provider.clone();
    }
    if let Some(model) = &options.model {
        config.model = Some(model.clone());
    }
    if let Some(base_url) = &options.base_url {
        config.base_url = Some(base_url.clone());
    }
    if let Some(max_steps) = options.max_steps {
        config.max_steps = max_steps;
    }
    if options.no_reflect {
        config.auto_reflect = false;
    }
    let mode = config.validate_mode();
    config.permission_mode = mode.clone();

    let secrets = Secrets::load(&options.home.join("SECRETS.md"));
    let provider = build_provider(
        &config,
        &secrets,
        options.provider.as_deref(),
        options.model.as_deref(),
        options.base_url.as_deref(),
    )?;
    let confirm: Option<ConfirmFn> = if mode == "ask" {
        if options.yes {
            Some(Box::new(|_, _, _| ConfirmOutcome::Allow))
        } else {
            let ui = ui.clone();
            Some(Box::new(move |tool: &str, args: &Value, dangerous: bool| {
                let label = if dangerous {
                    "DANGEROUS tool request"
                } else {
                    "Tool permission"
                };
                ui.warn(&format!("{label}: {tool}"));
                println!("  {}", describe_call(tool, args, 600));
                ui.raw_prompt("Allow? [y]es / [n]o / [a]lways: ");
                let mut line = String::new();
                if io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
                    return ConfirmOutcome::Deny;
                }
                match line.trim().to_ascii_lowercase().as_str() {
                    "y" | "yes" => ConfirmOutcome::Allow,
                    "a" | "always" => ConfirmOutcome::Always,
                    _ => ConfirmOutcome::Deny,
                }
            }))
        }
    } else {
        None
    };

    let permissions = Arc::new(PermissionManager::new(
        &mode,
        &options.home,
        confirm,
        secrets.clone(),
    ));
    let memory = Arc::new(MemoryStore::new(&options.home));
    let skills = Arc::new(SkillStore::new(&options.home));
    let goals = Arc::new(GoalsStore::new(&options.home.join("GOALS.md")));
    let sessions = SessionStore::new(&options.home);
    let tools = ToolRegistry::build();
    let app = Arc::new(App::new(
        options.home.clone(),
        options.cwd.clone(),
        config,
        secrets,
        memory,
        skills,
        goals,
        permissions,
        Arc::from(provider),
        tools,
        sessions,
    ));
    Ok(app)
}

fn spawn_agent(app: Arc<App>, session: Session, ui: &UI, reflect: bool) -> Agent {
    let todos = Arc::new(Mutex::new(session.meta.todos.clone()));
    let mut agent = Agent::new(app, session, todos, 0, reflect);
    let ui = ui.clone();
    agent.set_event_handler(Box::new(move |event| ui.handle(&event)));
    agent
}

fn rebuild(
    options: &Options,
    app: &mut Arc<App>,
    agent: &mut Agent,
    ui: &UI,
) -> Result<()> {
    let mut session = agent.session().clone();
    let new_app = build_app(options, ui)?;
    session.meta.provider = new_app.provider_label();
    session.meta.model = new_app.model();
    let _ = session.save_meta();
    *app = new_app;
    *agent = spawn_agent(app.clone(), session, ui, !options.no_reflect);
    Ok(())
}

// --------------------------------------------------------------------- chat
fn input_history_path(home: &Path) -> PathBuf {
    home.join("input_history.txt")
}

fn chat_editor(home: &Path) -> Option<rustyline::DefaultEditor> {
    let mut editor = rustyline::DefaultEditor::new().ok()?;
    let _ = editor.load_history(&input_history_path(home));
    Some(editor)
}

fn cmd_chat(options: &mut Options, continue_session: bool, session_id: Option<&str>) -> Result<()> {
    let ui = UI::new(true);
    if onboarding::needs_setup(&options.home, options.provider.as_deref()) {
        let mut config = Config::load(&options.home);
        onboarding::interactive(&options.home, &mut config, &ui)?;
    }
    let mut app = build_app(options, &ui)?;
    let session = if let Some(id) = session_id {
        app.sessions.load(id)?
    } else if continue_session {
        app.sessions.latest().unwrap_or(app.sessions.create(
            "chat",
            &app.provider_label(),
            &app.model(),
        )?)
    } else {
        app.sessions.create("chat", &app.provider_label(), &app.model())?
    };
    let mut untitled = session.meta.title == "chat";
    let mut agent = spawn_agent(app.clone(), session, &ui, !options.no_reflect);
    ui.banner(
        &app.permission_mode(),
        &app.home.display().to_string(),
        &app.cwd().display().to_string(),
        env!("CARGO_PKG_VERSION"),
    );
    if crate::utils::is_tty_stdin() {
        crate::interrupt::install();
    }
    let mut editor = if crate::utils::is_tty_stdin() && crate::utils::is_tty_stdout() {
        chat_editor(&app.home)
    } else {
        None
    };

    loop {
        let line = if let Some(editor) = editor.as_mut() {
            let prompt = ui.prompt_text("you> ");
            match editor.readline(&prompt) {
                Ok(line) => line,
                Err(ReadlineError::Interrupted) => {
                    crate::interrupt::note_idle_press();
                    continue;
                }
                Err(ReadlineError::Eof) => {
                    println!();
                    break;
                }
                Err(error) => {
                    ui.error(&format!("input error: {error}"));
                    break;
                }
            }
        } else {
            ui.prompt("you> ");
            let mut line = String::new();
            if io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
                println!();
                break;
            }
            line
        };
        crate::interrupt::reset_idle();
        let input = line.trim().to_string();
        if input.is_empty() {
            continue;
        }
        if let Some(editor) = editor.as_mut() {
            let _ = editor.add_history_entry(input.as_str());
        }
        if input.starts_with('/') {
            match handle_slash(&input, options, &mut app, &mut agent, &ui) {
                Ok(true) => {
                    untitled = agent.session().meta.title == "chat";
                    continue;
                }
                Ok(false) => break,
                Err(error) => {
                    ui.error(&format!("{error:#}"));
                    continue;
                }
            }
        }
        if untitled {
            agent.session_mut().meta.title = input.chars().take(60).collect();
            let _ = agent.session_mut().save_meta();
            untitled = false;
        }
        crate::interrupt::begin();
        let result = agent.run(&input);
        let cancelled = crate::interrupt::cancelled();
        crate::interrupt::end();
        match result {
            Ok(_) => {
                save_transcript(&app.home, agent.session_mut(), &ui);
                println!()
            }
            Err(_) if cancelled => {
                save_transcript(&app.home, agent.session_mut(), &ui);
                ui.info("cancelled");
            }
            Err(error) => {
                save_transcript(&app.home, agent.session_mut(), &ui);
                ui.error(&format!("{error:#}"))
            }
        }
    }
    if let Some(mut editor) = editor.take() {
        let _ = editor.save_history(&input_history_path(&app.home));
    }
    save_transcript(&app.home, agent.session_mut(), &ui);
    Ok(())
}

fn save_transcript(home: &Path, session: &mut Session, ui: &UI) -> Option<PathBuf> {
    match history::sync(home, session) {
        Ok(path) => Some(path),
        Err(error) => {
            ui.warn(&format!("could not save chat transcript: {error}"));
            None
        }
    }
}

/// Change an interactive setting. Shared by `/set` and the older one-off
/// commands (`/model`, `/provider`, `/mode`, `/cwd`).
fn apply_setting(
    key: &str,
    value: &str,
    options: &mut Options,
    app: &mut Arc<App>,
    agent: &mut Agent,
    ui: &UI,
) -> Result<()> {
    let key = key.trim().to_ascii_lowercase();
    let value = value.trim();
    match key.as_str() {
        "mode" | "permission" | "permissions" => {
            if value.is_empty() {
                ui.info(&format!("mode: {}", app.permission_mode()));
            } else if !matches!(value, "full" | "ask" | "readonly") {
                ui.warn("usage: /set mode full|ask|readonly");
            } else {
                options.mode = Some(value.to_string());
                rebuild(options, app, agent, ui)?;
                ui.success(&format!("Permission mode: {value}"));
            }
        }
        "model" => {
            if value.is_empty() {
                ui.info(&format!("current model: {}", app.model()));
            } else {
                options.model = Some(value.to_string());
                rebuild(options, app, agent, ui)?;
                ui.success(&format!("Model: {}", app.model()));
            }
        }
        "provider" => {
            if value.is_empty() {
                ui.info(&format!("current provider: {}", app.provider_label()));
            } else {
                options.provider = Some(value.to_string());
                options.model = None;
                rebuild(options, app, agent, ui)?;
                ui.success(&format!("Provider: {}", app.provider_label()));
            }
        }
        "cwd" | "dir" | "directory" => {
            if value.is_empty() {
                ui.info(&format!("cwd: {}", app.cwd().display()));
            } else {
                let path = resolve_path(&app.cwd(), value);
                if !path.is_dir() {
                    ui.warn(&format!("not a directory: {}", path.display()));
                } else {
                    app.set_cwd(&path);
                    options.cwd = path.clone();
                    ui.success(&format!("cwd: {}", path.display()));
                }
            }
        }
        other => ui.warn(&format!(
            "unknown setting '{other}'. Try /set model|provider|mode|cwd."
        )),
    }
    Ok(())
}

fn handle_slash(
    line: &str,
    options: &mut Options,
    app: &mut Arc<App>,
    agent: &mut Agent,
    ui: &UI,
) -> Result<bool> {
    let mut parts = line.splitn(2, char::is_whitespace);
    let command = parts.next().unwrap_or("").trim();
    let rest = parts.next().unwrap_or("").trim();
    match command {
        "/help" | "/?" => {
            if rest.is_empty() {
                ui.help();
            } else {
                ui.help_command(rest);
            }
        }
        "/clear" | "/cls" => ui.clear(),
        "/stream" | "/streem" => {
            let state = if rest.is_empty() || rest == "on" { "on" } else { "off" };
            ui.success(&format!("streaming: {state}"));
        }
        "/quit" | "/exit" | "/q" => return Ok(false),
        "/new" => {
            save_transcript(&app.home, agent.session_mut(), ui);
            let title = if rest.is_empty() { "chat" } else { rest };
            let session = app
                .sessions
                .create(title, &app.provider_label(), &app.model())?;
            let id = session.id.clone();
            *agent = spawn_agent(app.clone(), session, ui, !options.no_reflect);
            ui.success(&format!("Started new session {id}"));
        }
        "/resume" => {
            if rest.is_empty() {
                ui.warn("usage: /resume <session-id> (see /sessions)");
            } else {
                save_transcript(&app.home, agent.session_mut(), ui);
                let session = app.sessions.load(rest)?;
                let id = session.id.clone();
                *agent = spawn_agent(app.clone(), session, ui, !options.no_reflect);
                ui.success(&format!("Resumed session {id}"));
            }
        }
        "/sessions" => {
            let sessions = app.sessions.list();
            if sessions.is_empty() {
                ui.info("No saved sessions.");
            } else {
                for meta in sessions {
                    println!(
                        "{}  {}  {}  ({})",
                        ui.cyan(&meta.id),
                        meta.title,
                        ui.dim(&meta.updated),
                        meta.provider
                    );
                }
            }
        }
        "/session" => {
            let session = agent.session();
            ui.info(&format!("id: {}", session.id));
            ui.info(&format!("title: {}", session.meta.title));
            ui.info(&format!("messages: {}", session.messages.len()));
            ui.info(&format!(
                "tokens: prompt {} · completion {} · total {}",
                session.meta.usage.prompt_tokens,
                session.meta.usage.completion_tokens,
                session.meta.usage.total_tokens
            ));
            ui.info(&format!(
                "provider: {} · mode: {}",
                app.provider_label(),
                app.permission_mode()
            ));
            if !session.meta.todos.is_empty() {
                ui.info("todos:");
                for (index, todo) in session.meta.todos.iter().enumerate() {
                    println!("  {}. [{}] {}", index + 1, todo.status, todo.text);
                }
            }
        }
        "/stats" => {
            let session = agent.session();
            ui.info(&format!("session: {} · {}", session.id, session.meta.title));
            ui.info(&format!(
                "messages: {} (context limit {})",
                session.messages.len(),
                app.config.max_context_messages
            ));
            ui.info(&format!(
                "tokens: prompt {} · completion {} · total {}",
                session.meta.usage.prompt_tokens,
                session.meta.usage.completion_tokens,
                session.meta.usage.total_tokens
            ));
            ui.info(&format!(
                "provider: {} · model: {}",
                app.provider_label(),
                app.model()
            ));
            match session.meta.history_file.as_deref() {
                Some(name) if !name.trim().is_empty() => ui.info(&format!(
                    "transcript: {}",
                    history::history_dir(&app.home).join(name).display()
                )),
                _ => ui.info("transcript: not written yet"),
            }
        }
        "/last" => {
            let count = rest.trim().parse::<usize>().unwrap_or(1).clamp(1, 20);
            let mut replies: Vec<&str> = agent
                .messages()
                .iter()
                .filter(|message| message.role == "assistant" && !message.content.trim().is_empty())
                .map(|message| message.content.trim())
                .collect();
            if replies.is_empty() {
                ui.info("no assistant responses yet");
            } else {
                let start = replies.len().saturating_sub(count);
                for reply in replies.drain(start..) {
                    println!("{reply}");
                    println!();
                }
            }
        }
        "/search" => {
            if rest.is_empty() {
                ui.warn("usage: /search <text>");
            } else {
                let needle = rest.to_ascii_lowercase();
                let mut matches = 0;
                for message in agent.messages() {
                    if message.content.to_ascii_lowercase().contains(&needle) {
                        matches += 1;
                        println!(
                            "{} {}",
                            ui.cyan(&message.role),
                            truncate(message.content.trim(), 400)
                        );
                    }
                }
                if matches == 0 {
                    ui.info(&format!("no matches for '{rest}'"));
                }
            }
        }
        "/retry" => {
            crate::interrupt::begin();
            let result = agent.retry_last();
            let cancelled = crate::interrupt::cancelled();
            crate::interrupt::end();
            match result {
                Ok(Some(_)) => {
                    save_transcript(&app.home, agent.session_mut(), ui);
                    ui.success("retried the last turn");
                }
                Ok(None) => ui.info("no user turn to retry"),
                Err(_) if cancelled => {
                    save_transcript(&app.home, agent.session_mut(), ui);
                    ui.info("cancelled");
                }
                Err(error) => ui.error(&format!("{error:#}")),
            }
        }
        "/undo" => match agent.undo_last_turn()? {
            Some(text) => {
                save_transcript(&app.home, agent.session_mut(), ui);
                ui.success(&format!("removed user turn: {}", truncate(&text, 160)));
            }
            None => ui.info("no user turn to undo"),
        },
        "/compact" => {
            let (before, after) = agent.compact_now();
            save_transcript(&app.home, agent.session_mut(), ui);
            if before == after {
                ui.info("context is already compact");
            } else {
                ui.success(&format!(
                    "compacted context: {before} -> {after} messages"
                ));
            }
        }
        "/chat" => {
            let mut chat_parts = rest.split_whitespace();
            match chat_parts.next() {
                Some("history") => match chat_parts.next() {
                    None | Some("open") => match history::open_dir(&app.home) {
                        Ok(dir) => ui.success(&format!("opened chat history folder: {}", dir.display())),
                        Err(error) => ui.warn(&format!("{error}")),
                    },
                    Some("list") => {
                        let entries = history::list(&app.home);
                        if entries.is_empty() {
                            ui.info("No saved chat transcripts.");
                        } else {
                            for entry in entries {
                                println!("{}", history::describe(&entry));
                            }
                        }
                    }
                    Some("show") => {
                        let needle = chat_parts.collect::<Vec<_>>().join(" ");
                        match history::resolve(&app.home, &needle) {
                            Some(path) => match std::fs::read_to_string(&path) {
                                Ok(text) => println!("{}", text),
                                Err(error) => ui.warn(&format!("{error}")),
                            },
                            None => ui.warn("no matching transcript found"),
                        }
                    }
                    Some("export") => {
                        let needle_and_dest: Vec<&str> = chat_parts.collect();
                        // last token is destination if more than one
                        let (needle, dest) = if needle_and_dest.len() >= 2 {
                            (needle_and_dest[..needle_and_dest.len() - 1].join(" "), needle_and_dest[needle_and_dest.len() - 1])
                        } else {
                            (String::new(), needle_and_dest.first().copied().unwrap_or(""))
                        };
                        match history::resolve(&app.home, &needle) {
                            Some(src) => {
                                if let Some(parent) = std::path::Path::new(dest).parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                match std::fs::copy(&src, dest) {
                                    Ok(_) => ui.success(&format!("exported {} -> {}", src.display(), dest)),
                                    Err(error) => ui.warn(&format!("{error}")),
                                }
                            }
                            None => ui.warn("no matching transcript found"),
                        }
                    }
                    Some(other) => ui.warn(&format!("unknown /chat history subcommand: {other}")),
                },
                Some(other) => ui.warn(&format!("unknown /chat subcommand: {other}")),
                None => ui.warn("usage: /chat history [list|show|export] ..."),
            }
        }
        "/reset" => {
            let _ = std::fs::remove_dir_all(&app.home);
            std::fs::create_dir_all(&app.home)?;
            crate::config::ensure_home(&app.home, true)?;
            ui.success("reset home to defaults (restart may be needed)");
        }
        "/tools" => {
            for (name, description, mutating) in app.tools.list() {
                println!(
                    "  {:<12} {}{}",
                    ui.cyan(name),
                    description,
                    if mutating { ui.dim(" [mutating]") } else { String::new() }
                );
            }
        }
        "/memory" => {
            if rest.is_empty() {
                for entry in app.memory.recent(15) {
                    println!("{}", MemoryStore::render_line(&entry));
                }
            } else {
                for (entry, _) in app.memory.recall(rest, 10) {
                    println!("{}", MemoryStore::render_line(&entry));
                }
            }
        }
        "/skills" | "/skill" => {
            if rest.is_empty() {
                ui.out(&app.skills.index_text(8000));
            } else {
                match app.skills.get(rest) {
                    Some(skill) => {
                        println!("Skill: {}\nPath: {}\n\n{}", skill.name, skill.path.display(), skill.body);
                    }
                    None => ui.warn(&format!("skill '{rest}' not found")),
                }
            }
        }
        "/goals" => ui.out(&app.goals.prompt_block()),
        "/goal" => {
            if let Some(text) = rest.strip_prefix("add ") {
                let goal = app.goals.add(text)?;
                ui.success(&format!("Added goal {}: {}", goal.index, goal.text));
            } else {
                ui.out(&app.goals.prompt_block());
            }
        }
        "/mode" => apply_setting("mode", rest, options, app, agent, ui)?,
        "/model" => apply_setting("model", rest, options, app, agent, ui)?,
        "/provider" => apply_setting("provider", rest, options, app, agent, ui)?,
        "/set" => {
            let (key, value) = if let Some((key, value)) = rest.split_once('=') {
                (key.trim(), value.trim())
            } else {
                let mut set_parts = rest.splitn(2, char::is_whitespace);
                let key = set_parts.next().unwrap_or("").trim();
                let value = set_parts.next().unwrap_or("").trim();
                (key, value)
            };
            if key.is_empty() {
                ui.info(&format!("model: {}", app.model()));
                ui.info(&format!("provider: {}", app.provider_label()));
                ui.info(&format!("mode: {}", app.permission_mode()));
                ui.info(&format!("cwd: {}", app.cwd().display()));
                ui.info("usage: /set <model|provider|mode|cwd> <value>");
            } else {
                apply_setting(key, value, options, app, agent, ui)?;
            }
        }
        "/models" => {
            let (sync, name) = if rest == "sync" {
                (true, "")
            } else if let Some(tail) = rest.strip_prefix("sync ") {
                (true, tail.trim())
            } else {
                (false, rest)
            };
            let def = if name.is_empty() {
                provider_def_for(app)
            } else {
                providers::find(name)
            };
            let Some(def) = def else {
                if name.is_empty() {
                    ui.warn("cannot determine the current provider; try `/models <provider>`");
                } else {
                    ui.warn(&format!("unknown provider '{name}'"));
                }
                return Ok(true);
            };
            let is_current = provider_def_for(app).map(|d| d.id) == Some(def.id);
            let current = if is_current { Some(app.model()) } else { None };
            let base = if is_current {
                app.config.base_url.as_deref()
            } else {
                None
            };
            show_models(
                ui,
                &app.home,
                def,
                &app.secrets,
                base,
                current.as_deref(),
                sync,
                app.config.http_timeout,
            )?;
        }
        "/cwd" => apply_setting("cwd", rest, options, app, agent, ui)?,
        "/reflect" => {
            match learning::reflect(app, agent.messages())? {
                Some(report) => ui.success(&format!("Reflection: {}", report.summary())),
                None => ui.info("Nothing to reflect on yet."),
            }
        }
        "/dream" => {
            ui.info("dreaming…");
            let report = learning::dream(app)?;
            ui.out(&report);
        }
        "/doctor" => {
            ui.info(&format!("provider: {}", app.provider_label()));
            ui.info(&format!("mode: {}", app.permission_mode()));
            ui.info(&format!("home: {}", app.home.display()));
            ui.info(&format!("cwd: {}", app.cwd().display()));
            ui.info(&format!("memories: {}", app.memory.count()));
            ui.info(&format!("skills: {}", app.skills.list().len()));
            ui.info(&format!("open goals: {}", app.goals.list().iter().filter(|g| !g.done).count()));
        }
        "/init" => {
            let changed = ensure_home(&app.home, false)?;
            ui.success(&format!("Home ready at {} ({} files created)", app.home.display(), changed.len()));
        }
        "" => {}
        other => ui.warn(&format!("unknown command '{other}'. Try /help.")),
    }
    Ok(true)
}

// ---------------------------------------------------------------------- run
fn cmd_run(options: &Options, prompt: &str) -> Result<()> {
    if prompt.trim().is_empty() {
        bail!("prompt is empty");
    }
    let ui = UI::new(options.verbose);
    if onboarding::needs_setup(&options.home, options.provider.as_deref()) {
        let mut config = Config::load(&options.home);
        onboarding::interactive(&options.home, &mut config, &ui)?;
    }
    let app = build_app(options, &ui)?;
    let title: String = prompt.trim().chars().take(60).collect();
    let session = app
        .sessions
        .create(&title, &app.provider_label(), &app.model())?;
    let mut agent = spawn_agent(app, session, &ui, !options.no_reflect);
    agent.run(prompt)?;
    println!();
    Ok(())
}

// --------------------------------------------------------------------- init
fn cmd_init(options: &Options, force: bool) -> Result<()> {
    let ui = UI::new(false);
    fs::create_dir_all(&options.home)?;
    let changed = ensure_home(&options.home, force)?;
    ui.success(&format!("MiniAGI home: {}", options.home.display()));
    if changed.is_empty() {
        ui.info("Already initialized; nothing changed.");
    } else {
        for path in changed {
            println!("  created {}", path.display());
        }
    }
    println!();
    if onboarding::needs_setup(&options.home, options.provider.as_deref()) {
        onboarding::after_init(&options.home, &ui)?;
    } else {
        println!("Next steps:");
        println!("  Run: miniagi setup      (choose a provider and sync models)");
        println!("  Run: miniagi doctor     (verify the installation)");
        println!("  Run: miniagi            (start chatting)");
        println!();
        println!("SOUL.md defines identity, AGENTS.md defines operating rules, SECRETS.md holds credentials.");
        println!("Memory, skills, sessions, goals, and audit logs also live in this home directory.");
    }
    Ok(())
}

// -------------------------------------------------------------------- setup
fn cmd_setup(
    options: &Options,
    provider: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    no_sync: bool,
) -> Result<()> {
    let ui = UI::new(true);
    ensure_home(&options.home, false)?;
    let mut config = Config::load(&options.home);
    let has_flag = provider.is_some()
        || api_key.is_some()
        || model.is_some()
        || options.provider.is_some()
        || options.model.is_some()
        || options.base_url.is_some()
        || no_sync;
    if has_flag || !crate::utils::is_tty_stdin() {
        let setup = SetupOptions {
            provider: provider.or_else(|| options.provider.clone()),
            api_key,
            model: model.or_else(|| options.model.clone()),
            base_url: options.base_url.clone(),
            no_sync,
        };
        onboarding::scripted(&options.home, &mut config, &setup, &ui)
    } else {
        onboarding::interactive(&options.home, &mut config, &ui)
    }
}

fn cmd_providers() -> Result<()> {
    let ui = UI::new(false);
    println!(
        "{}  {}",
        ui.bold(&format!("{} providers", providers::all().len())),
        ui.dim("— ids and aliases")
    );
    for def in providers::all() {
        let aliases = if def.aliases.is_empty() {
            String::new()
        } else {
            format!("  ({})", def.aliases.join(", "))
        };
        println!(
            "  {:<20} {:<32} {:<16} {}{}",
            ui.cyan(def.id),
            def.label,
            def.transport.label(),
            def.auth.label(),
            ui.dim(&aliases)
        );
        if !def.note.is_empty() {
            println!("      {}", ui.dim(def.note));
        }
    }
    println!();
    println!(
        "{}",
        ui.dim("Run `miniagi setup --provider <id>` to configure one; `miniagi auth status` shows credentials.")
    );
    Ok(())
}

fn resolve_def(name: &str) -> Result<&'static providers::ProviderDef> {
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("auto") {
        bail!(
            "specify a provider id (run `miniagi providers` for the list, or `miniagi setup`)"
        );
    }
    providers::find(name).ok_or_else(|| anyhow::anyhow!("unknown provider '{name}'"))
}

fn models_provider_name(
    provider: Option<String>,
    options: &Options,
    config: &Config,
    secrets: &Secrets,
) -> Result<String> {
    if let Some(name) = provider.or_else(|| options.provider.clone()) {
        return Ok(name);
    }
    if config.provider.trim().is_empty() || config.provider.eq_ignore_ascii_case("auto") {
        crate::llm::detect_provider(secrets)
    } else {
        Ok(config.provider.clone())
    }
}

fn selected_provider(
    options: &Options,
    config: &Config,
    secrets: &Secrets,
) -> Option<&'static providers::ProviderDef> {
    if let Some(def) = options.provider.as_deref().and_then(providers::find) {
        return Some(def);
    }
    if config.provider.trim().is_empty() || config.provider.eq_ignore_ascii_case("auto") {
        crate::llm::detect_provider(secrets)
            .ok()
            .and_then(|id| providers::find(&id))
    } else {
        providers::find(&config.provider)
    }
}

fn current_model_for(
    def: &providers::ProviderDef,
    options: &Options,
    config: &Config,
    secrets: &Secrets,
) -> Option<String> {
    if selected_provider(options, config, secrets).map(|d| d.id) == Some(def.id) {
        options.model.clone().or_else(|| config.model.clone())
    } else {
        None
    }
}

fn provider_def_for(app: &App) -> Option<&'static providers::ProviderDef> {
    providers::find(app.provider.name()).or_else(|| providers::find(&app.config.provider))
}

/// Print a detailed view of a provider and its models.
fn show_models(
    ui: &UI,
    home: &Path,
    def: &providers::ProviderDef,
    secrets: &Secrets,
    base_override: Option<&str>,
    current_model: Option<&str>,
    sync: bool,
    timeout: u64,
) -> Result<()> {
    if sync {
        ui.info(&format!("syncing models for {}…", def.label));
        models::sync(home, def, secrets, base_override, timeout)?;
    }

    let cache = ModelCache::load(home);
    let cached = cache.get(def.id);
    let list = cached
        .cloned()
        .unwrap_or_else(|| models::fallback(def));
    let base = base_override
        .filter(|value| !value.trim().is_empty())
        .or_else(|| (!def.base_url.is_empty()).then_some(def.base_url))
        .unwrap_or("(provider default)");
    let aliases = if def.aliases.is_empty() {
        "—".to_string()
    } else {
        def.aliases.join(", ")
    };
    let source = match cached {
        Some(_) => format!(
            "cache (updated {})",
            if cache.updated.is_empty() {
                "unknown"
            } else {
                &cache.updated
            }
        ),
        None => "built-in fallback".to_string(),
    };

    println!("{}", ui.bold(&format!("{} · {}", def.label, def.id)));
    println!("  {:<10} {}", ui.dim("transport"), def.transport.label());
    println!("  {:<10} {}", ui.dim("auth"), def.auth.label());
    println!("  {:<10} {}", ui.dim("env"), def.env_label());
    println!("  {:<10} {}", ui.dim("base URL"), base);
    println!("  {:<10} {}", ui.dim("aliases"), aliases);
    if !def.default_model.is_empty() {
        println!("  {:<10} {}", ui.dim("default"), def.default_model);
    }
    if let Some(model) = current_model {
        println!("  {:<10} {}", ui.dim("current"), model);
    }
    println!("  {:<10} {}", ui.dim("source"), source);
    println!("  {:<10} {}", ui.dim("models"), list.len());
    if !def.note.is_empty() {
        println!("  {:<10} {}", ui.dim("note"), def.note);
    }

    if list.is_empty() {
        ui.warn("no models known for this provider");
        return Ok(());
    }

    println!();
    for model in &list {
        let is_current = current_model.map(|current| current == model).unwrap_or(false);
        let is_default = def.default_model == model;
        let marker = if is_current {
            ui.green("→")
        } else if is_default {
            ui.green("*")
        } else {
            " ".to_string()
        };
        let note = match (is_current, is_default) {
            (true, true) => ui.dim("  (current, default)"),
            (true, false) => ui.dim("  (current)"),
            (false, true) => ui.dim("  (default)"),
            _ => String::new(),
        };
        println!("  {marker} {model}{note}");
    }

    if cached.is_none() {
        println!();
        ui.info("run `/models sync` (or `miniagi models sync`) to fetch the live list");
    }
    Ok(())
}

fn cmd_models(options: &Options, action: ModelsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let ui = UI::new(false);
    let config = Config::load(&options.home);
    let secrets = Secrets::load(&options.home.join("SECRETS.md"));
    match action {
        ModelsAction::List { provider } => {
            let name = models_provider_name(provider, options, &config, &secrets)?;
            let def = resolve_def(&name)?;
            let base = options.base_url.clone().or_else(|| {
                (selected_provider(options, &config, &secrets).map(|d| d.id) == Some(def.id))
                    .then(|| config.base_url.clone())
                    .flatten()
            });
            let current = current_model_for(def, options, &config, &secrets);
            show_models(
                &ui,
                &options.home,
                def,
                &secrets,
                base.as_deref(),
                current.as_deref(),
                false,
                config.http_timeout.max(5),
            )?;
        }
        ModelsAction::Sync { provider } => {
            let name = models_provider_name(provider, options, &config, &secrets)?;
            let def = resolve_def(&name)?;
            let base = options.base_url.clone().or_else(|| {
                (selected_provider(options, &config, &secrets).map(|d| d.id) == Some(def.id))
                    .then(|| config.base_url.clone())
                    .flatten()
            });
            let current = current_model_for(def, options, &config, &secrets);
            show_models(
                &ui,
                &options.home,
                def,
                &secrets,
                base.as_deref(),
                current.as_deref(),
                true,
                config.http_timeout.max(5),
            )?;
            ui.info(&format!(
                "cache: {}",
                models::cache_path(&options.home).display()
            ));
        }
    }
    Ok(())
}

fn cmd_auth(options: &Options, action: AuthAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let ui = UI::new(false);
    let secrets = Secrets::load(&options.home.join("SECRETS.md"));
    match action {
        AuthAction::Status => {
            let mut configured = 0usize;
            for def in providers::all() {
                if def.needs_key() {
                    if let Some(credential) = crate::auth::resolve(def, &secrets) {
                        configured += 1;
                        println!(
                            "  {} {:<20} {}",
                            ui.green("✓"),
                            ui.cyan(def.id),
                            ui.dim(&credential.describe())
                        );
                    } else {
                        let hint = crate::auth::import_hint(def)
                            .map(|hint| format!(" — {hint}"))
                            .unwrap_or_default();
                        println!(
                            "  {} {:<20} {}{}",
                            ui.dim("·"),
                            def.id,
                            ui.dim(&format!("no credential ({})", def.env_label())),
                            ui.dim(&hint)
                        );
                    }
                } else {
                    println!(
                        "  {} {:<20} {}",
                        ui.dim("·"),
                        def.id,
                        ui.dim("no key required")
                    );
                }
            }
            println!();
            if configured == 0 {
                ui.warn("no provider credentials found. Run `miniagi setup`.");
            } else {
                ui.success(&format!("{configured} provider(s) configured"));
            }
        }
        AuthAction::Import { provider } => {
            let def = resolve_def(&provider)?;
            match crate::auth::import(def) {
                Some(credential) => {
                    ui.success(&format!("{}: {}", def.id, credential.describe()));
                    if def.default_model.is_empty() {
                        ui.info("select a model with `miniagi setup --model <name>`");
                    }
                }
                None => {
                    let hint = crate::auth::import_hint(def)
                        .unwrap_or("this provider has no supported import sources");
                    ui.warn(&format!("nothing to import for {}. {hint}", def.id));
                }
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------- doctor
fn cmd_doctor(options: &Options, ping: bool) -> Result<()> {
    let ui = UI::new(false);
    let mut failures = 0usize;
    let home = &options.home;
    println!("{}", ui.bold("MiniAGI doctor"));
    if home.exists() {
        ui.success(&format!("home exists: {}", home.display()));
    } else {
        ui.error(&format!("home missing: {} (run `miniagi init`)", home.display()));
        failures += 1;
    }
    for name in [
        "SOUL.md",
        "AGENTS.md",
        "SECRETS.md",
        "MEMORY.md",
        "GOALS.md",
        "config.json",
    ] {
        let path = home.join(name);
        if path.exists() {
            ui.success(&format!("{name} present"));
        } else {
            ui.error(&format!("{name} missing"));
            failures += 1;
        }
    }
    let secrets_path = home.join("SECRETS.md");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(&secrets_path) {
            let mode = metadata.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                ui.warn(&format!("SECRETS.md permissions are {mode:o} (should be 600)"));
            } else {
                ui.success(&format!("SECRETS.md permissions are {mode:o}"));
            }
        }
    }

    let config = Config::load(home);
    match fs::read_to_string(home.join("config.json")) {
        Ok(text) => match serde_json::from_str::<Config>(&text) {
            Ok(_) => ui.success("config.json parses"),
            Err(error) => {
                ui.error(&format!("config.json is invalid: {error}"));
                failures += 1;
            }
        },
        Err(_) => {}
    }
    ui.info(&format!("permission mode: {}", config.validate_mode()));
    ui.info(&format!(
        "model override: {}",
        config.model.clone().unwrap_or_else(|| "(provider default)".to_string())
    ));

    let secrets = Secrets::load(&secrets_path);
    let provider_result = build_provider(
        &config,
        &secrets,
        options.provider.as_deref(),
        options.model.as_deref(),
        options.base_url.as_deref(),
    );
    let mut provider: Option<Box<dyn Provider>> = None;
    match provider_result {
        Ok(built) => {
            ui.success(&format!("provider ready: {}", built.label()));
            provider = Some(built);
        }
        Err(error) => {
            ui.error(&format!("provider not ready: {error}"));
            failures += 1;
        }
    }

    for binary in ["bash", "git", "rg", "curl", "python3"] {
        match which(binary) {
            Some(path) => ui.success(&format!("{binary}: {}", path.display())),
            None => ui.warn(&format!("{binary}: not found in PATH")),
        }
    }

    if ping {
        match &provider {
            Some(provider) => {
                ui.info("sending ping…");
                match provider.complete(
                    "You are a health check. Reply with exactly OK.",
                    &[Message::user("ping")],
                    &[],
                    Some(16),
                ) {
                    Ok(response) => ui.success(&format!(
                        "ping: {}",
                        truncate(response.text.trim(), 200)
                    )),
                    Err(error) => {
                        ui.error(&format!("ping failed: {error:#}"));
                        failures += 1;
                    }
                }
            }
            None => {
                ui.error("cannot ping without a configured provider");
                failures += 1;
            }
        }
    }

    println!();
    if failures == 0 {
        ui.success("All checks passed.");
        Ok(())
    } else {
        bail!("doctor found {failures} issue(s)")
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// -------------------------------------------------------------------- tools
fn cmd_tools() -> Result<()> {
    let tools = ToolRegistry::build();
    println!("{} tools available:", tools.len());
    for (name, description, mutating) in tools.list() {
        println!(
            "  {:<12} {}{}",
            name,
            description,
            if mutating { " [mutating]" } else { "" }
        );
    }
    Ok(())
}

// ------------------------------------------------------------------- memory
fn cmd_memory(options: &Options, action: MemoryAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let memory = MemoryStore::new(&options.home);
    match action {
        MemoryAction::List { limit } => {
            let entries = memory.all(Some(limit));
            if entries.is_empty() {
                println!("No memories yet.");
            }
            for entry in entries {
                println!("{}", MemoryStore::render_line(&entry));
            }
        }
        MemoryAction::Search { query, limit } => {
            let query = query.join(" ");
            let results = memory.recall(&query, limit);
            if results.is_empty() {
                println!("No matching memories.");
            }
            for (entry, score) in results {
                println!("{:.1}  {}", score, MemoryStore::render_line(&entry));
            }
        }
        MemoryAction::Add {
            text,
            tags,
            importance,
        } => {
            let tags: Vec<String> = tags
                .unwrap_or_default()
                .split(',')
                .map(|tag| tag.trim().to_string())
                .filter(|tag| !tag.is_empty())
                .collect();
            let entry = memory.add(&text.join(" "), tags, importance, "cli")?;
            println!("Remembered {}: {}", entry.id, entry.text);
        }
        MemoryAction::Forget { id } => {
            let removed = memory.forget(Some(&id), None, 1);
            if removed.is_empty() {
                println!("No memory matched '{id}'.");
            } else {
                for entry in removed {
                    println!("Forgot {}: {}", entry.id, entry.text);
                }
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------- skills
fn cmd_skills(options: &Options, action: SkillsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let skills = SkillStore::new(&options.home);
    match action {
        SkillsAction::List => {
            let list = skills.list();
            if list.is_empty() {
                println!("No skills yet. Create one with `miniagi skills new <name>`.");
            }
            for skill in list {
                println!(
                    "{}  —  {}{}",
                    skill.name,
                    if skill.description.is_empty() {
                        "(no description)"
                    } else {
                        &skill.description
                    },
                    format!("  [{}]", skill.slug)
                );
            }
        }
        SkillsAction::Show { name } => match skills.get(&name) {
            Some(skill) => println!("{}\n\n{}", skill.path.display(), skill.body),
            None => bail!("skill '{name}' not found"),
        },
        SkillsAction::New {
            name,
            description,
            body,
            file,
            overwrite,
        } => {
            let body_text = if let Some(body) = body {
                body
            } else if let Some(file) = file {
                read_text(&file, None)?
            } else {
                format!("# {name}\n\nSteps:\n1. TODO\n")
            };
            let description = description.unwrap_or_else(|| "No description yet.".to_string());
            let (path, created) = skills.create(&name, &description, &body_text, overwrite)?;
            if created {
                println!("Created skill at {}", path.display());
            } else {
                println!(
                    "Skill already exists at {}. Use --overwrite to replace it.",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

// -------------------------------------------------------------------- goals
fn cmd_goals(options: &Options, action: GoalsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let goals = GoalsStore::new(&options.home.join("GOALS.md"));
    match action {
        GoalsAction::List => println!("{}", goals.prompt_block()),
        GoalsAction::Add { text } => {
            let goal = goals.add(&text.join(" "))?;
            println!("Added goal {}: {}", goal.index, goal.text);
        }
        GoalsAction::Done { reference } => match goals.mark(&reference, true)? {
            Some(goal) => println!("Done: {}", goal.text),
            None => bail!("goal '{reference}' not found"),
        },
        GoalsAction::Reopen { reference } => match goals.mark(&reference, false)? {
            Some(goal) => println!("Reopened: {}", goal.text),
            None => bail!("goal '{reference}' not found"),
        },
        GoalsAction::Remove { reference } => match goals.remove(&reference)? {
            Some(goal) => println!("Removed: {}", goal.text),
            None => bail!("goal '{reference}' not found"),
        },
        GoalsAction::ClearDone => {
            let count = goals.clear_done()?;
            println!("Cleared {count} completed goals.");
        }
    }
    Ok(())
}

// ----------------------------------------------------------------- sessions
fn cmd_sessions(options: &Options, action: SessionsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let store = SessionStore::new(&options.home);
    match action {
        SessionsAction::List => {
            let sessions = store.list();
            if sessions.is_empty() {
                println!("No saved sessions.");
            }
            for meta in sessions {
                println!(
                    "{}  {}  {}  ({} tokens, {})",
                    meta.id,
                    meta.title,
                    meta.updated,
                    meta.usage.total_tokens,
                    meta.provider
                );
            }
        }
        SessionsAction::Show { id } => {
            let session = store.load(&id)?;
            println!("Session: {} — {}", session.id, session.meta.title);
            println!("Created: {}", session.meta.created);
            println!("Updated: {}", session.meta.updated);
            println!("Provider: {}:{}", session.meta.provider, session.meta.model);
            println!(
                "Tokens: prompt {} · completion {} · total {}",
                session.meta.usage.prompt_tokens,
                session.meta.usage.completion_tokens,
                session.meta.usage.total_tokens
            );
            println!();
            for message in &session.messages {
                match message.role.as_str() {
                    "user" => println!("USER: {}", truncate(&message.content, 4000)),
                    "assistant" => {
                        if !message.content.is_empty() {
                            println!("ASSISTANT: {}", truncate(&message.content, 4000));
                        }
                        for call in &message.tool_calls {
                            println!(
                                "  TOOL_CALL {} {}",
                                call.name,
                                truncate(&call.arguments.to_string(), 500)
                            );
                        }
                    }
                    "tool" => println!(
                        "TOOL_RESULT {}: {}",
                        message.name.clone().unwrap_or_default(),
                        truncate(&message.content, 1200)
                    ),
                    other => println!("{other}: {}", truncate(&message.content, 1000)),
                }
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------- config
fn cmd_config(options: &Options, action: ConfigAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let path = options.home.join("config.json");
    match action {
        ConfigAction::Path => println!("{}", path.display()),
        ConfigAction::Show => {
            let config = Config::load(&options.home);
            println!("{}", serde_json::to_string_pretty(&config)?);
        }
        ConfigAction::Set { key, value } => {
            let mut config = Config::load(&options.home);
            config.set(&key, &value).map_err(anyhow::Error::msg)?;
            config.save(&options.home)?;
            println!("Set {key} = {value}");
        }
    }
    Ok(())
}

// -------------------------------------------------------------------- dream
fn cmd_dream(options: &Options) -> Result<()> {
    let ui = UI::new(false);
    let app = build_app(options, &ui)?;
    ui.info("dreaming over recent memories…");
    let report = learning::dream(&app)?;
    ui.out(&report);
    Ok(())
}

// ---------------------------------------------------------------- autopilot
fn cmd_autopilot(
    options: &Options,
    cycles: u32,
    goal: Option<&str>,
    steps: Option<u32>,
    interval: u64,
) -> Result<()> {
    if cycles == 0 {
        bail!("--cycles must be at least 1");
    }
    let ui = UI::new(true);
    let app = build_app(options, &ui)?;
    if let Some(goal) = goal {
        let added = app.goals.add(goal)?;
        ui.success(&format!("Added goal {}: {}", added.index, added.text));
    }
    ui.banner(
        &app.permission_mode(),
        &app.home.display().to_string(),
        &app.cwd().display().to_string(),
        env!("CARGO_PKG_VERSION"),
    );
    let max_steps = steps.unwrap_or(app.config.autonomy_steps).max(1);
    for cycle in 1..=cycles {
        let Some(open) = app.goals.next_open() else {
            ui.info("No open goals. Add one with `miniagi goals add ...`.");
            break;
        };
        println!();
        println!(
            "{} {}",
            ui.bold(&format!("autopilot cycle {cycle}/{cycles}")),
            ui.dim(&format!("goal {}: {}", open.index, open.text))
        );
        let title = format!("autopilot: {}", truncate(&open.text, 40));
        let session = app
            .sessions
            .create(&title, &app.provider_label(), &app.model())?;
        let mut agent = spawn_agent(app.clone(), session, &ui, !options.no_reflect);
        agent.set_max_steps(max_steps);
        let prompt = format!(
            "You are working autonomously toward this goal:\n\n{}\n\n\
Work until it is complete. Use tools and verify the result. \
When the goal is actually done, mark it done with the goal tool (ref \"{}\"). \
If you are blocked, record the blocker with remember and leave the goal open. \
Do not ask the user questions.",
            open.text, open.index
        );
        match agent.run(&prompt) {
            Ok(_) => {
                let status = app
                    .goals
                    .list()
                    .into_iter()
                    .find(|goal| goal.index == open.index);
                match status {
                    Some(goal) if goal.done => ui.success("Goal marked done."),
                    Some(_) => ui.warn("Goal remains open."),
                    None => ui.warn("Goal was removed."),
                }
            }
            Err(error) => {
                ui.error(&format!("autopilot stopped: {error:#}"));
                break;
            }
        }
        if interval > 0 && cycle < cycles {
            std::thread::sleep(Duration::from_secs(interval));
        }
    }
    Ok(())
}

// --------------------------------------------------------------------- demo
fn cmd_demo() -> Result<()> {
    let ui = UI::new(true);
    let home = std::env::temp_dir().join(format!(
        "miniagi-demo-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    ensure_home(&home, false)?;
    let work = home.join("work");
    fs::create_dir_all(&work)?;
    let mut config = Config::default();
    config.permission_mode = "full".to_string();
    config.auto_reflect = false;
    let secrets = Secrets::load(&home.join("SECRETS.md"));
    let permissions = Arc::new(PermissionManager::new(
        "full",
        &home,
        None,
        secrets.clone(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(MockProvider::new(vec![
        MockItem::Calls {
            text: String::new(),
            calls: vec![ToolCall::new(
                "write",
                json!({"path": "hello.txt", "content": "Hello from MiniAGI!\n"}),
            )],
        },
        MockItem::Calls {
            text: String::new(),
            calls: vec![ToolCall::new("read", json!({"path": "hello.txt"}))],
        },
        MockItem::Text(
            "Demo complete. I wrote hello.txt and read it back.".to_string(),
        ),
    ]));
    let app = Arc::new(App::new(
        home.clone(),
        work.clone(),
        config,
        secrets.clone(),
        Arc::new(MemoryStore::new(&home)),
        Arc::new(SkillStore::new(&home)),
        Arc::new(GoalsStore::new(&home.join("GOALS.md"))),
        permissions,
        provider,
        ToolRegistry::build(),
        SessionStore::new(&home),
    ));
    let session = app.sessions.create(
        "demo",
        &app.provider_label(),
        &app.model(),
    )?;
    let mut agent = spawn_agent(app.clone(), session, &ui, false);
    ui.banner(
        &app.permission_mode(),
        &home.display().to_string(),
        &work.display().to_string(),
        env!("CARGO_PKG_VERSION"),
    );
    agent.run(
        "Use the tools to write hello.txt with a greeting, then read it back. \
         Then tell me what you did.",
    )?;
    println!();
    ui.success(&format!("Demo home: {}", home.display()));
    let hello = work.join("hello.txt");
    if hello.exists() {
        ui.info(&format!(
            "hello.txt contains: {}",
            read_text(&hello, None)?.trim()
        ));
    }
    Ok(())
}

#[allow(dead_code)]
fn default_session_title() -> String {
    format!("chat-{}", slugify(&now_iso(), 20))
}

#[allow(dead_code)]
fn home_file(options: &Options, name: &str) -> PathBuf {
    options.home.join(name)
}

#[allow(dead_code)]
fn expand(path: &str) -> PathBuf {
    expand_tilde(path)
}

#[allow(dead_code)]
fn write_stdin() -> Result<String> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    let _ = io::stdout().flush();
    Ok(text)
}
