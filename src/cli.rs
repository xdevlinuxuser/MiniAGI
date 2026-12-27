use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rustyline::error::ReadlineError;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agent::Agent;
use crate::app::App;
use crate::capabilities;
use crate::chat_tui::{self, ChatView, EntryKind, Painter};
use crate::config::{ensure_home, resolve_home, Config};
use crate::connectors::{self, Connector, ConnectorKind, ConnectorStore};
use crate::dashboard::Key;
use crate::evaluate;
use crate::goals::{Goal, GoalsStore};
use crate::history;
use crate::learning;
use crate::lessons::LessonStore;
use crate::llm::{build_provider, MockItem, MockProvider, Provider};
use crate::memory::MemoryStore;
use crate::models::{self, ModelCache};
use crate::onboarding::{self, SetupOptions};
use crate::permissions::{describe_call, ConfirmFn, ConfirmOutcome, PermissionManager};
use crate::plan::PlanStore;
use crate::providers::{self};
use crate::secrets::Secrets;
use crate::session::{Message, Session, SessionStore, ToolCall};
use crate::skill_hub;
use crate::skills::SkillStore;
use crate::tools::ToolRegistry;
use crate::triggers::TriggerQueue;
use crate::ui::UI;
use crate::update;
use crate::utils::{expand_tilde, now_iso, read_text, resolve_path, slugify, truncate};
use crate::world::WorldModel;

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
    /// Update the miniagi binary from a GitHub release.
    Update {
        /// Only check whether a newer release exists.
        #[arg(long)]
        check: bool,
        /// Reinstall even when the release is not newer.
        #[arg(long)]
        force: bool,
        /// Specific release tag, e.g. v3.2.0 (default: latest).
        #[arg(long)]
        version: Option<String>,
        /// Repository to update from (default: xdevlinuxuser/MiniAGI).
        #[arg(long)]
        repo: Option<String>,
    },
    /// List available tools.
    Tools,
    /// Inspect or edit long-term memory.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Inspect, search, or edit durable lessons learned from sessions.
    Lessons {
        #[command(subcommand)]
        action: LessonsAction,
    },
    /// Inspect or create skills.
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Connect services such as WhatsApp, Telegram, Slack, Discord, or a webhook.
    Connectors {
        #[command(subcommand)]
        action: ConnectorsAction,
    },
    /// Inspect or edit GOALS.md.
    Goals {
        #[command(subcommand)]
        action: GoalsAction,
    },
    /// Inspect or refresh the environment world model.
    World {
        /// One of: summary, refresh, json, processes, disks, network, services, tools, git, dir.
        #[arg(default_value = "summary")]
        action: String,
    },
    /// Inspect durable execution plans.
    Plans {
        #[command(subcommand)]
        action: PlansAction,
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
    /// Run due scheduled triggers and, optionally, open goals until stopped.
    Watch {
        /// Seconds to sleep between polls.
        #[arg(long, default_value_t = 15)]
        interval: u64,
        /// Stop after this many polls (0 runs until interrupted).
        #[arg(long, default_value_t = 0)]
        cycles: u64,
        /// Also work on open GOALS.md goals when no trigger is due.
        #[arg(long)]
        goals: bool,
        /// Steps per session (default: config autonomy_steps).
        #[arg(long)]
        steps: Option<u32>,
    },
    /// Queue or inspect scheduled follow-up work.
    Triggers {
        #[command(subcommand)]
        action: TriggersAction,
    },
    /// Run a scripted offline demo with a mock model.
    Demo,
    /// Run honest self-checks of memory, plans, skills, lessons, tools, and world model.
    Eval {
        /// Also send a tiny request to the model provider.
        #[arg(long)]
        ping: bool,
        /// Print the report as JSON instead of human-readable text (CI-friendly).
        #[arg(long)]
        json: bool,
        /// Run only the named self-check(s) (repeatable, e.g. --check tools --check memory).
        /// Omit to run the full suite.
        #[arg(long, value_name = "NAME")]
        check: Vec<String>,
        /// List the available self-check names and exit without running them.
        #[arg(long)]
        list: bool,
    },
    /// Chat with MiniAGI in your browser (MiniAGI Web).
    Web {
        /// Address to bind (default 127.0.0.1). Use 0.0.0.0 to allow your LAN.
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        /// Port to listen on. 0 picks a free port.
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Open the chat in your default browser.
        #[arg(long)]
        open: bool,
        /// Resume the most recent session.
        #[arg(long = "continue")]
        continue_session: bool,
        /// Access token (default: generated). Also MINIAGI_WEB_TOKEN.
        #[arg(long)]
        token: Option<String>,
    },
    /// Open the MiniAGI Dashboard, the full-screen terminal dashboard.
    #[command(name = "dashboard", alias = "tui")]
    Dashboard {
        /// Seconds between automatic data refreshes (1-60).
        #[arg(long, default_value_t = 3)]
        refresh: u64,
    },
    /// Show what this machine can actually do.
    Capabilities {
        /// Print the full graph as JSON.
        #[arg(long)]
        json: bool,
    },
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
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
        #[arg(long, default_value_t = 8)]
        limit: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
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
enum LessonsAction {
    /// List recorded lessons, newest first.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Search lessons by relevance.
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
        #[arg(long, default_value_t = 8)]
        limit: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show one lesson in full.
    Show { id: String },
    /// Record a lesson manually.
    Add {
        #[arg(required = true, num_args = 1..)]
        title: Vec<String>,
        /// Actionable rule and the evidence behind it.
        #[arg(long)]
        body: Option<String>,
        #[arg(long, default_value = "observation")]
        kind: String,
        #[arg(long)]
        tags: Option<String>,
        #[arg(long, default_value_t = 3)]
        importance: u8,
    },
    /// Remove one lesson.
    Remove { id: String },
    /// Remove every lesson.
    Clear {
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand, Debug)]
enum SkillsAction {
    /// List local skills, or the remote catalog with --online.
    List {
        /// Show only skills installed on this machine (the default).
        #[arg(long, conflicts_with = "online")]
        offline: bool,
        /// Show official and third-party skills available to download.
        #[arg(long)]
        online: bool,
    },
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
    /// List skills from the MiniAGI-Skills repo and its forks, or install one.
    Download {
        /// Skill name or slug. Use "list" (or omit) to show remote skills.
        name: Option<String>,
        /// Replace a locally modified skill; the previous body is archived.
        #[arg(long)]
        force: bool,
        /// Use a different skills repository (owner/name).
        #[arg(long)]
        source: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ConnectorsAction {
    /// List configured connectors and whether their credentials are present.
    List,
    /// Show one connector definition.
    Show { name: String },
    /// Add or update a connector. Credentials stay in SECRETS.md.
    Add {
        /// Unique connector name, for example personal or team.
        name: String,
        /// Service kind: whatsapp, telegram, slack, discord, or webhook.
        #[arg(long)]
        kind: String,
        /// Recipient, chat id, channel, or webhook URL depending on the kind.
        #[arg(long)]
        target: Option<String>,
        /// Name of the key in SECRETS.md that holds the token or webhook URL.
        #[arg(long)]
        secret: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Extra setting as key=value (repeatable), for example --set phone_number_id=123.
        #[arg(long = "set", value_name = "KEY=VALUE")]
        settings: Vec<String>,
        /// Save the connector disabled.
        #[arg(long)]
        disabled: bool,
    },
    /// Enable a connector.
    Enable { name: String },
    /// Disable a connector without deleting it.
    Disable { name: String },
    /// Delete a connector definition. Credentials in SECRETS.md are untouched.
    Remove { name: String },
    /// Check credentials and reachability without sending a message.
    Test { name: String },
    /// Send a message through a connector.
    Send {
        name: String,
        #[arg(required = true, num_args = 1..)]
        message: Vec<String>,
    },
    /// Show recent incoming messages (Telegram and Slack).
    Inbox {
        name: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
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
enum PlansAction {
    /// List all plans, newest updated first.
    List,
    /// Show one plan, or the only open plan.
    Show { id: Option<String> },
    /// Create a plan. Steps may be given after the goal.
    Add {
        #[arg(required = true, num_args = 1..)]
        parts: Vec<String>,
    },
    /// Update a step: --step N --status done --result ... --verification ...
    Step {
        id: String,
        #[arg(long)]
        step: usize,
        #[arg(long, default_value = "done")]
        status: String,
        #[arg(long)]
        result: Option<String>,
        #[arg(long)]
        verification: Option<String>,
    },
    /// Mark a whole plan done, paused, failed, or active.
    Status { id: String, status: String },
    /// Delete a plan.
    Delete { id: String },
}

#[derive(Subcommand, Debug)]
enum TriggersAction {
    /// List queued triggers.
    List,
    /// Queue a prompt now, with an optional delay or absolute time.
    Add {
        #[arg(required = true, num_args = 1..)]
        prompt: Vec<String>,
        #[arg(long)]
        in_seconds: Option<i64>,
        #[arg(long)]
        at: Option<String>,
    },
    /// Cancel a queued trigger.
    Cancel { id: String },
    /// Remove every queued trigger.
    Clear,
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

type TuiConfirm = Arc<dyn Fn(&str, &Value, bool) -> ConfirmOutcome + Send + Sync>;

#[derive(Clone)]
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
    /// When set, permission prompts are drawn by the full-screen chat instead
    /// of reading a line from stdin.
    tui_confirm: Option<TuiConfirm>,
}

impl Options {
    fn from_cli(cli: &Cli) -> Result<Self> {
        let current = std::env::current_dir().context("cannot determine current directory")?;
        let cwd = match &cli.cwd {
            Some(path) => resolve_path(&current, &path.display().to_string()),
            None => current,
        };
        if !cwd.is_dir() {
            bail!(
                "working directory does not exist or is not a directory: {}",
                cwd.display()
            );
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
            tui_confirm: None,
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
        Some(Command::Tools) => cmd_tools(&options),
        Some(Command::Memory { action }) => cmd_memory(&options, action),
        Some(Command::Lessons { action }) => cmd_lessons(&options, action),
        Some(Command::Skills { action }) => cmd_skills(&options, action),
        Some(Command::Connectors { action }) => cmd_connectors(&options, action),
        Some(Command::Update {
            check,
            force,
            version,
            repo,
        }) => cmd_update(check, force, version.as_deref(), repo.as_deref()),
        Some(Command::Goals { action }) => cmd_goals(&options, action),
        Some(Command::World { action }) => cmd_world(&options, &action),
        Some(Command::Plans { action }) => cmd_plans(&options, action),
        Some(Command::Sessions { action }) => cmd_sessions(&options, action),
        Some(Command::Config { action }) => cmd_config(&options, action),
        Some(Command::Dream) => cmd_dream(&options),
        Some(Command::Autopilot {
            cycles,
            goal,
            steps,
            interval,
        }) => cmd_autopilot(&options, cycles, goal.as_deref(), steps, interval),
        Some(Command::Watch {
            interval,
            cycles,
            goals,
            steps,
        }) => cmd_watch(&options, interval, cycles, goals, steps),
        Some(Command::Triggers { action }) => cmd_triggers(&options, action),
        Some(Command::Demo) => cmd_demo(),
        Some(Command::Eval {
            ping,
            json,
            check,
            list,
        }) => cmd_eval(&options, ping, json, &check, list),
        Some(Command::Web {
            bind,
            port,
            open,
            continue_session,
            token,
        }) => cmd_web(&mut options, bind, port, open, continue_session, token),
        Some(Command::Dashboard { refresh }) => cmd_dashboard(&options, refresh),
        Some(Command::Capabilities { json }) => cmd_capabilities(&options, json),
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
    build_app_with(options, ui, None)
}

fn build_app_with(
    options: &Options,
    ui: &UI,
    provider_override: Option<Box<dyn Provider>>,
) -> Result<Arc<App>> {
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
    let provider: Box<dyn Provider> = match provider_override {
        Some(provider) => provider,
        None => build_provider(
            &config,
            &secrets,
            options.provider.as_deref(),
            options.model.as_deref(),
            options.base_url.as_deref(),
        )?,
    };
    let confirm: Option<ConfirmFn> = if mode == "ask" {
        if options.yes {
            Some(Box::new(|_, _, _| ConfirmOutcome::Allow))
        } else if let Some(handler) = options.tui_confirm.clone() {
            Some(Box::new(
                move |tool: &str, args: &Value, dangerous: bool| handler(tool, args, dangerous),
            ))
        } else {
            let ui = ui.clone();
            Some(Box::new(
                move |tool: &str, args: &Value, dangerous: bool| {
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
                },
            ))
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
    let tools = ToolRegistry::build().with_custom(&options.home);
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

fn rebuild(options: &Options, app: &mut Arc<App>, agent: &mut Agent, ui: &UI) -> Result<()> {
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

fn chat_history_path(home: &Path) -> PathBuf {
    home.join("chat_history.txt")
}

fn chat_editor(home: &Path) -> Option<rustyline::DefaultEditor> {
    let mut editor = rustyline::DefaultEditor::new().ok()?;
    let _ = editor.load_history(&input_history_path(home));
    Some(editor)
}

fn load_chat_history(home: &Path) -> Vec<String> {
    std::fs::read_to_string(chat_history_path(home))
        .map(|text| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn save_chat_history(home: &Path, history: &[String]) {
    if history.is_empty() {
        return;
    }
    let start = history.len().saturating_sub(500);
    let mut text = String::new();
    for line in &history[start..] {
        if line.contains('\n') {
            continue;
        }
        text.push_str(line);
        text.push('\n');
    }
    let _ = crate::utils::atomic_write(&chat_history_path(home), &text);
}

fn cmd_chat(options: &mut Options, continue_session: bool, session_id: Option<&str>) -> Result<()> {
    let ui = UI::new(true);
    if onboarding::needs_setup(&options.home, options.provider.as_deref()) {
        let mut config = Config::load(&options.home);
        onboarding::interactive(&options.home, &mut config, &ui)?;
    }
    if crate::utils::is_tty_stdin() && crate::utils::is_tty_stdout() {
        match cmd_chat_tui(options, continue_session, session_id, &ui) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => return Err(error),
        }
    }
    cmd_chat_lines(options, continue_session, session_id, &ui)
}

fn chat_session(
    app: &Arc<App>,
    continue_session: bool,
    session_id: Option<&str>,
) -> Result<Session> {
    if let Some(id) = session_id {
        Ok(app.sessions.load(id)?)
    } else if continue_session {
        Ok(app.sessions.latest().unwrap_or(app.sessions.create(
            "chat",
            &app.provider_label(),
            &app.model(),
        )?))
    } else {
        Ok(app
            .sessions
            .create("chat", &app.provider_label(), &app.model())?)
    }
}

fn apply_chat_meta(view: &mut ChatView, app: &App, agent: &Agent) {
    view.update_meta(
        &app.provider_label(),
        &app.model(),
        &app.permission_mode(),
        &agent.session().id,
        &agent.session().meta.title,
        agent.session().meta.usage.total_tokens,
    );
    if let Some(def) = provider_def_for(app) {
        view.set_models(models::list(&app.home, def));
    }
    let provider_ids: Vec<String> = providers::picker_list()
        .iter()
        .map(|def| def.id.to_string())
        .collect();
    let current_provider = provider_def_for(app).map(|def| def.id).unwrap_or("");
    view.set_providers(provider_ids, current_provider);
}

fn chat_intro(app: &App, session: &Session) -> String {
    format!(
        "MiniAGI {} · by {}\nprovider: {}\nmodel: {}\nmode: {}\nhome: {}\ncwd: {}\nsession: {} · {}\n\nAsk a question, give it a task, or type /help for commands.\nCtrl+G shows keys · Ctrl+C cancels · Ctrl+C twice quits.",
        env!("CARGO_PKG_VERSION"),
        crate::config::AUTHOR,
        app.provider_label(),
        app.model(),
        app.permission_mode(),
        app.home.display(),
        app.cwd().display(),
        session.id,
        session.meta.title,
    )
}

fn fill_chat_view(view: &Arc<Mutex<ChatView>>, app: &App, agent: &Agent) {
    let mut guard = view.lock().unwrap();
    guard.clear_entries();
    guard.push_intro(&chat_intro(app, agent.session()));
    guard.load_messages(agent.messages());
    apply_chat_meta(&mut guard, app, agent);
}

fn attach_tui_handler(agent: &mut Agent, painter: &Painter) {
    let painter = painter.clone();
    agent.set_event_handler(Box::new(move |event| painter.handle_event(event)));
}

fn spawn_agent_tui(app: Arc<App>, session: Session, painter: &Painter, reflect: bool) -> Agent {
    let todos = Arc::new(Mutex::new(session.meta.todos.clone()));
    let mut agent = Agent::new(app, session, todos, 0, reflect);
    attach_tui_handler(&mut agent, painter);
    agent
}

fn save_transcript_quiet(view: &Arc<Mutex<ChatView>>, app: &App, agent: &mut Agent) {
    if let Err(error) = history::sync(&app.home, agent.session_mut()) {
        view.lock().unwrap().push(
            EntryKind::Warning,
            &format!("could not save chat transcript: {error}"),
        );
    }
}

fn cmd_chat_tui(
    options: &mut Options,
    continue_session: bool,
    session_id: Option<&str>,
    ui: &UI,
) -> Result<bool> {
    let terminal = match chat_tui::ChatTerminal::enter() {
        Ok(terminal) => terminal,
        Err(error) => {
            ui.warn(&format!(
                "full-screen chat unavailable ({error}); using the line interface"
            ));
            return Ok(false);
        }
    };
    crate::interrupt::activate();
    let home = options.home.clone();
    let mut initial = ChatView::new(&options.cwd, env!("CARGO_PKG_VERSION"), ui.clone());
    initial.set_history(load_chat_history(&home));
    let view = Arc::new(Mutex::new(initial));
    let painter = Painter::new(view.clone());
    let input = terminal.handle();

    options.tui_confirm = Some(Arc::new({
        let painter = painter.clone();
        let input = input.clone();
        move |tool: &str, args: &Value, dangerous: bool| {
            let description = describe_call(tool, args, 600);
            {
                let mut guard = painter.view().lock().unwrap();
                guard.show_confirm(tool, &description, dangerous);
                guard.set_busy(true, "waiting for permission");
            }
            painter.redraw();
            input.begin_confirm();
            let outcome = input.wait_confirm();
            input.end_confirm();
            {
                let mut guard = painter.view().lock().unwrap();
                guard.hide_confirm();
                guard.set_busy(true, "working");
            }
            painter.redraw();
            outcome
        }
    }));

    let result = (|| -> Result<bool> {
        let mut app = build_app(options, ui)?;
        let session = chat_session(&app, continue_session, session_id)?;
        let mut untitled = session.meta.title == "chat";
        let mut agent = spawn_agent_tui(app.clone(), session, &painter, !options.no_reflect);
        fill_chat_view(&view, &app, &agent);
        painter.start_spinner();
        painter.redraw();

        let mut last_interrupt: Option<Instant> = None;
        loop {
            let Some(key) = terminal.input().recv_timeout(Duration::from_millis(180)) else {
                continue;
            };
            if key == Key::CtrlC {
                if last_interrupt
                    .map(|at| at.elapsed() < Duration::from_secs(2))
                    .unwrap_or(false)
                {
                    break;
                }
                last_interrupt = Some(Instant::now());
                view.lock().unwrap().push(
                    EntryKind::Info,
                    "Press Ctrl+C again to exit, or type /quit.",
                );
                painter.redraw();
                continue;
            }
            last_interrupt = None;
            let action = view.lock().unwrap().handle_key(key);
            let text = match action {
                chat_tui::ChatAction::Submit => view.lock().unwrap().take_input(),
                chat_tui::ChatAction::ModelSelected(model) => format!("/model {model}"),
                chat_tui::ChatAction::ProviderSelected(provider) => {
                    format!("/provider {provider}")
                }
                _ => {
                    painter.redraw();
                    continue;
                }
            };
            if text.is_empty() {
                painter.redraw();
                continue;
            }
            view.lock().unwrap().push(EntryKind::User, &text);
            painter.redraw();

            if text.starts_with('/') {
                if matches!(text.as_str(), "/quit" | "/exit" | "/q") {
                    break;
                }
                let before_id = agent.session().id.clone();
                let before_len = agent.session().messages.len();
                let sink = Arc::new(Mutex::new(String::new()));
                let slash_ui = ui.with_sink(sink.clone());
                view.lock().unwrap().set_busy(true, "working");
                input.set_busy(true);
                crate::interrupt::begin();
                let handled = handle_slash(&text, options, &mut app, &mut agent, &slash_ui);
                crate::interrupt::end();
                input.set_busy(false);
                attach_tui_handler(&mut agent, &painter);
                let captured = sink.lock().unwrap().clone();
                let command = text.split_whitespace().next().unwrap_or("");
                let clear = matches!(command, "/clear" | "/cls");
                let reload = matches!(command, "/new" | "/resume" | "/undo" | "/compact")
                    || agent.session().id != before_id;
                if clear || reload {
                    fill_chat_view(&view, &app, &agent);
                    view.lock().unwrap().set_busy(false, "");
                } else {
                    let mut guard = view.lock().unwrap();
                    guard.set_busy(false, "");
                    if !captured.trim().is_empty() {
                        guard.push(EntryKind::Output, captured.trim_end());
                    }
                    if agent.session().messages.len() < before_len {
                        guard.push(
                            EntryKind::Info,
                            "session history changed; the scrollback may be out of date",
                        );
                    }
                    apply_chat_meta(&mut guard, &app, &agent);
                }
                match handled {
                    Ok(false) => break,
                    Ok(true) => {}
                    Err(error) => {
                        view.lock()
                            .unwrap()
                            .push(EntryKind::Error, &format!("{error:#}"));
                    }
                }
                painter.redraw();
                continue;
            }

            if untitled {
                agent.session_mut().meta.title = text.chars().take(60).collect();
                let _ = agent.session_mut().save_meta();
                untitled = false;
            }
            view.lock().unwrap().set_busy(true, "thinking");
            input.set_busy(true);
            crate::interrupt::begin();
            let outcome = agent.run(&text);
            let cancelled = crate::interrupt::cancelled();
            crate::interrupt::end();
            input.set_busy(false);
            {
                let mut guard = view.lock().unwrap();
                guard.set_busy(false, "");
                match &outcome {
                    Ok(_) => {}
                    Err(_) if cancelled => guard.push(EntryKind::Info, "cancelled"),
                    Err(error) => guard.push(EntryKind::Error, &format!("{error:#}")),
                }
                apply_chat_meta(&mut guard, &app, &agent);
            }
            save_transcript_quiet(&view, &app, &mut agent);
            painter.redraw();
        }

        painter.shutdown();
        save_transcript_quiet(&view, &app, &mut agent);
        let history = view.lock().unwrap().history().to_vec();
        save_chat_history(&home, &history);
        Ok(true)
    })();

    painter.shutdown();
    drop(terminal);
    options.tui_confirm = None;
    result
}

fn cmd_chat_lines(
    options: &mut Options,
    continue_session: bool,
    session_id: Option<&str>,
    ui: &UI,
) -> Result<()> {
    let mut app = build_app(options, ui)?;
    let session = chat_session(&app, continue_session, session_id)?;
    let mut untitled = session.meta.title == "chat";
    let mut agent = spawn_agent(app.clone(), session, ui, !options.no_reflect);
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
            let prompt = ui.prompt_text("You> ");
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
            ui.prompt("You> ");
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
            match handle_slash(&input, options, &mut app, &mut agent, ui) {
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
                save_transcript(&app.home, agent.session_mut(), ui);
                println!()
            }
            Err(_) if cancelled => {
                save_transcript(&app.home, agent.session_mut(), ui);
                ui.info("cancelled");
            }
            Err(error) => {
                save_transcript(&app.home, agent.session_mut(), ui);
                ui.error(&format!("{error:#}"))
            }
        }
    }
    if let Some(mut editor) = editor.take() {
        let _ = editor.save_history(&input_history_path(&app.home));
    }
    save_transcript(&app.home, agent.session_mut(), ui);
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

fn warn_if_model_unlisted(app: &App, ui: &UI) {
    let Some(def) = provider_def_for(app) else {
        return;
    };
    let cache = ModelCache::load(&app.home);
    let Some(models) = cache.get(def.id) else {
        return;
    };
    let model = app.model();
    if !models.is_empty() && !models.iter().any(|known| known == &model) {
        ui.warn(&format!(
            "model '{model}' is not in the synced list for {}. Run /models sync to refresh, or check the spelling.",
            def.label
        ));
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
                warn_if_model_unlisted(app, ui);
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

/// `/model` and `/provider` accept an optional `set` verb, so
/// `/provider set openai` works as well as `/provider openai`.
/// A bare trailing `set` means "no value".
fn setting_value(rest: &str) -> &str {
    let trimmed = rest.trim();
    let value = trimmed
        .strip_prefix("set ")
        .map(str::trim)
        .unwrap_or(trimmed);
    if value.eq_ignore_ascii_case("set") {
        ""
    } else {
        value
    }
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
            let state = if rest.is_empty() || rest == "on" {
                "on"
            } else {
                "off"
            };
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
                    ui.out(&format!(
                        "{}  {}  {}  ({})",
                        ui.cyan(&meta.id),
                        meta.title,
                        ui.dim(&meta.updated),
                        meta.provider
                    ));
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
                    ui.out(&format!("  {}. [{}] {}", index + 1, todo.status, todo.text));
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
                    ui.out(reply);
                    ui.out("");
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
                        ui.out(&format!(
                            "{} {}",
                            ui.cyan(&message.role),
                            truncate(message.content.trim(), 400)
                        ));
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
                ui.success(&format!("compacted context: {before} -> {after} messages"));
            }
        }
        "/chat" => {
            let mut chat_parts = rest.split_whitespace();
            match chat_parts.next() {
                Some("history") => match chat_parts.next() {
                    None | Some("open") => match history::open_dir(&app.home) {
                        Ok(dir) => {
                            ui.success(&format!("opened chat history folder: {}", dir.display()))
                        }
                        Err(error) => ui.warn(&format!("{error}")),
                    },
                    Some("list") => {
                        let entries = history::list(&app.home);
                        if entries.is_empty() {
                            ui.info("No saved chat transcripts.");
                        } else {
                            for entry in entries {
                                ui.out(&history::describe(&entry));
                            }
                        }
                    }
                    Some("show") => {
                        let needle = chat_parts.collect::<Vec<_>>().join(" ");
                        match history::resolve(&app.home, &needle) {
                            Some(path) => match std::fs::read_to_string(&path) {
                                Ok(text) => ui.out(&text),
                                Err(error) => ui.warn(&format!("{error}")),
                            },
                            None => ui.warn("no matching transcript found"),
                        }
                    }
                    Some("export") => {
                        let needle_and_dest: Vec<&str> = chat_parts.collect();
                        // last token is destination if more than one
                        let (needle, dest) = if needle_and_dest.len() >= 2 {
                            (
                                needle_and_dest[..needle_and_dest.len() - 1].join(" "),
                                needle_and_dest[needle_and_dest.len() - 1],
                            )
                        } else {
                            (
                                String::new(),
                                needle_and_dest.first().copied().unwrap_or(""),
                            )
                        };
                        match history::resolve(&app.home, &needle) {
                            Some(src) => {
                                if let Some(parent) = std::path::Path::new(dest).parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                match std::fs::copy(&src, dest) {
                                    Ok(_) => ui.success(&format!(
                                        "exported {} -> {}",
                                        src.display(),
                                        dest
                                    )),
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
                ui.out(&format!(
                    "  {:<12} {}{}",
                    ui.cyan(&name),
                    description,
                    if mutating {
                        ui.dim(" [mutating]")
                    } else {
                        String::new()
                    }
                ));
            }
        }
        "/memory" => {
            if rest.is_empty() {
                for entry in app.memory.recent(15) {
                    ui.out(&MemoryStore::render_line(&entry));
                }
            } else {
                for (entry, _) in app.memory.recall(rest, 10) {
                    ui.out(&MemoryStore::render_line(&entry));
                }
            }
        }
        "/skills" | "/skill" => {
            if rest.is_empty() {
                ui.out(&app.skills.index_text(8000));
            } else {
                match app.skills.get(rest) {
                    Some(skill) => {
                        ui.out(&format!(
                            "Skill: {}\nPath: {}\n\n{}",
                            skill.name,
                            skill.path.display(),
                            skill.body
                        ));
                    }
                    None => ui.warn(&format!("skill '{rest}' not found")),
                }
            }
        }
        "/connectors" | "/connector" => {
            handle_connectors_slash(rest, app, ui)?;
        }
        "/lessons" | "/lesson" => {
            if rest.is_empty() {
                let lessons = app.lessons.list();
                if lessons.is_empty() {
                    ui.out("No lessons recorded yet.");
                }
                for lesson in lessons.into_iter().take(20) {
                    ui.out(&format!(
                        "[{}] {:<17} imp {} seen {}  {}",
                        lesson.kind,
                        lesson.id,
                        lesson.importance,
                        lesson.seen,
                        truncate(&lesson.title, 100)
                    ));
                }
            } else {
                let found = app.lessons.search(rest, 8);
                if found.is_empty() {
                    ui.out(&format!("No lessons matching '{rest}'."));
                }
                for lesson in found {
                    ui.out(&format!(
                        "[{}] {} (importance {}, seen {})",
                        lesson.kind, lesson.title, lesson.importance, lesson.seen
                    ));
                    ui.out(&format!(
                        "  {}",
                        truncate(&lesson.body.replace('\n', " "), 240)
                    ));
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
        "/model" => apply_setting("model", setting_value(rest), options, app, agent, ui)?,
        "/provider" => apply_setting("provider", setting_value(rest), options, app, agent, ui)?,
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
        "/reflect" => match learning::reflect(app, agent.messages())? {
            Some(report) => ui.success(&format!("Reflection: {}", report.summary())),
            None => ui.info("Nothing to reflect on yet."),
        },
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
            ui.info(&format!(
                "open goals: {}",
                app.goals.list().iter().filter(|g| !g.done).count()
            ));
        }
        "/init" => {
            let changed = ensure_home(&app.home, false)?;
            ui.success(&format!(
                "Home ready at {} ({} files created)",
                app.home.display(),
                changed.len()
            ));
        }
        "" => {}
        other => ui.warn(&format!("unknown command '{other}'. Try /help.")),
    }
    Ok(true)
}

fn handle_connectors_slash(rest: &str, app: &Arc<App>, ui: &UI) -> Result<()> {
    let store = ConnectorStore::new(&app.home);
    let timeout = app.config.http_timeout.max(5);
    let mut parts = rest.split_whitespace();
    let action = parts.next().unwrap_or("list");

    if action == "list" {
        let connectors = store.load()?;
        if connectors.is_empty() {
            ui.info("No connectors configured. Run `miniagi connectors add` in a terminal.");
            return Ok(());
        }
        for connector in connectors {
            ui.out(&format!("- {}", connector.summary(&app.secrets)));
        }
        return Ok(());
    }

    let Some(name) = parts.next() else {
        ui.warn("usage: /connectors [list|show|test|enable|disable|send|inbox] <name> [text]");
        return Ok(());
    };

    match action {
        "show" => match store.get(name)? {
            Some(connector) => {
                ui.out(&connector.summary(&app.secrets));
                ui.out("");
                ui.out(&serde_json::to_string_pretty(&connector)?);
            }
            None => ui.warn(&format!("connector '{name}' not found")),
        },
        "enable" | "disable" => {
            let enabled = action == "enable";
            if store.set_enabled(name, enabled)? {
                ui.success(&format!("connector '{name}' {}", if enabled { "enabled" } else { "disabled" }));
            } else {
                ui.warn(&format!("connector '{name}' not found"));
            }
        }
        "test" => match store.get(name)? {
            Some(connector) => match connectors::test(&connector, &app.secrets, timeout) {
                Ok(result) => ui.success(&result),
                Err(error) => ui.warn(&format!("{error:#}")),
            },
            None => ui.warn(&format!("connector '{name}' not found")),
        },
        "send" => {
            let message = parts.collect::<Vec<_>>().join(" ");
            if message.trim().is_empty() {
                ui.warn("usage: /connectors send <name> <message>");
                return Ok(());
            }
            match store.get(name)? {
                Some(connector) => {
                    match connectors::send(&connector, &app.secrets, &message, timeout) {
                        Ok(result) => ui.success(&result),
                        Err(error) => ui.warn(&format!("{error:#}")),
                    }
                }
                None => ui.warn(&format!("connector '{name}' not found")),
            }
        }
        "inbox" => {
            let limit = parts
                .next()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(10);
            match store.get(name)? {
                Some(connector) => {
                    match connectors::inbox(&connector, &app.secrets, limit, timeout) {
                        Ok(result) => ui.out(&result),
                        Err(error) => ui.warn(&format!("{error:#}")),
                    }
                }
                None => ui.warn(&format!("connector '{name}' not found")),
            }
        }
        other => ui.warn(&format!(
            "unknown /connectors action '{other}'. Try list, show, test, send, inbox, enable, or disable."
        )),
    }
    Ok(())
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
        println!(
            "Memory, skills, sessions, goals, and audit logs also live in this home directory."
        );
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
        bail!("specify a provider id (run `miniagi providers` for the list, or `miniagi setup`)");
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
    providers::find(&app.provider_name()).or_else(|| providers::find(&app.config.provider))
}

/// Print a detailed view of a provider and its models.
///
/// Eight related inputs describe what to render; grouped into one struct
/// would add indirection without clarity, so this is deliberately kept as a
/// flat parameter list.
#[allow(clippy::too_many_arguments)]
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
    let list = match cached {
        Some(models) => models::filter_chat(models),
        None => models::filter_chat(&models::fallback(def)),
    };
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

    ui.out(&ui.bold(&format!("{} · {}", def.label, def.id)));
    ui.out(&format!(
        "  {:<10} {}",
        ui.dim("transport"),
        def.transport.label()
    ));
    ui.out(&format!("  {:<10} {}", ui.dim("auth"), def.auth.label()));
    ui.out(&format!("  {:<10} {}", ui.dim("env"), def.env_label()));
    ui.out(&format!("  {:<10} {}", ui.dim("base URL"), base));
    ui.out(&format!("  {:<10} {}", ui.dim("aliases"), aliases));
    if !def.default_model.is_empty() {
        ui.out(&format!(
            "  {:<10} {}",
            ui.dim("default"),
            def.default_model
        ));
    }
    if let Some(model) = current_model {
        ui.out(&format!("  {:<10} {}", ui.dim("current"), model));
    }
    ui.out(&format!("  {:<10} {}", ui.dim("source"), source));
    ui.out(&format!("  {:<10} {}", ui.dim("models"), list.len()));
    if !def.note.is_empty() {
        ui.out(&format!("  {:<10} {}", ui.dim("note"), def.note));
    }

    if list.is_empty() {
        ui.warn("no models known for this provider");
        return Ok(());
    }

    ui.out("");
    for model in &list {
        let is_current = current_model
            .map(|current| current == model)
            .unwrap_or(false);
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
        ui.out(&format!("  {marker} {model}{note}"));
    }

    if cached.is_none() {
        ui.out("");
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
        ui.error(&format!(
            "home missing: {} (run `miniagi init`)",
            home.display()
        ));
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
                ui.warn(&format!(
                    "SECRETS.md permissions are {mode:o} (should be 600)"
                ));
            } else {
                ui.success(&format!("SECRETS.md permissions are {mode:o}"));
            }
        }
    }

    let config = Config::load(home);
    if let Ok(text) = fs::read_to_string(home.join("config.json")) {
        match serde_json::from_str::<Config>(&text) {
            Ok(_) => ui.success("config.json parses"),
            Err(error) => {
                ui.error(&format!("config.json is invalid: {error}"));
                failures += 1;
            }
        }
    }
    ui.info(&format!("permission mode: {}", config.validate_mode()));
    ui.info(&format!(
        "model override: {}",
        config
            .model
            .clone()
            .unwrap_or_else(|| "(provider default)".to_string())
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
                    Ok(response) => {
                        ui.success(&format!("ping: {}", truncate(response.text.trim(), 200)))
                    }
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
fn cmd_tools(options: &Options) -> Result<()> {
    ensure_home(&options.home, false)?;
    let tools = ToolRegistry::build().with_custom(&options.home);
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
        MemoryAction::List { limit, json } => {
            let entries = memory.all(Some(limit));
            if json {
                println!("{}", serde_json::to_string_pretty(&entries).unwrap());
            } else {
                if entries.is_empty() {
                    println!("No memories yet.");
                }
                for entry in entries {
                    println!("{}", MemoryStore::render_line(&entry));
                }
            }
        }
        MemoryAction::Search { query, limit, json } => {
            let query = query.join(" ");
            let results = memory.recall(&query, limit);
            if json {
                let arr: Vec<_> = results
                    .into_iter()
                    .map(|(entry, score)| serde_json::json!({"score": score, "memory": entry}))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&arr).unwrap());
            } else {
                if results.is_empty() {
                    println!("No matching memories.");
                }
                for (entry, score) in results {
                    println!("{:.1}  {}", score, MemoryStore::render_line(&entry));
                }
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

// ------------------------------------------------------------------ lessons
fn cmd_lessons(options: &Options, action: LessonsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let lessons = LessonStore::new(&options.home);
    lessons
        .ensure()
        .context("could not create LESSONS directory")?;
    match action {
        LessonsAction::List { limit, json } => {
            let list = lessons.list();
            if json {
                let arr: Vec<_> = list.into_iter().take(limit).collect();
                println!("{}", serde_json::to_string_pretty(&arr).unwrap());
                return Ok(());
            }
            if list.is_empty() {
                println!(
                    "No lessons yet. They are recorded automatically after sessions \
with real evidence."
                );
            } else {
                println!("{} lesson(s):", list.len());
            }
            for lesson in list.into_iter().take(limit) {
                println!(
                    "  [{}] {:<17} imp {} seen {}  {}",
                    lesson.kind,
                    lesson.id,
                    lesson.importance,
                    lesson.seen,
                    truncate(&lesson.title, 100)
                );
            }
        }
        LessonsAction::Search { query, limit, json } => {
            let query = query.join(" ");
            let results = lessons.search(&query, limit);
            if json {
                println!("{}", serde_json::to_string_pretty(&results).unwrap());
                return Ok(());
            }
            if results.is_empty() {
                println!("No matching lessons.");
            }
            for lesson in results {
                println!(
                    "[{}] {} (importance {}, seen {})",
                    lesson.kind, lesson.title, lesson.importance, lesson.seen
                );
                println!("  {}", truncate(&lesson.body.replace('\n', " "), 240));
            }
        }
        LessonsAction::Show { id } => match lessons.get(&id) {
            Some(lesson) => {
                println!("{} · {}", lesson.title, lesson.id);
                println!(
                    "kind: {} · importance: {} · seen: {} · created: {} · updated: {}",
                    lesson.kind, lesson.importance, lesson.seen, lesson.created, lesson.updated
                );
                println!("source: {}", lesson.source);
                if !lesson.tags.is_empty() {
                    println!("tags: {}", lesson.tags.join(", "));
                }
                println!();
                println!("{}", lesson.body.trim());
            }
            None => println!("No lesson matched '{id}'."),
        },
        LessonsAction::Add {
            title,
            body,
            kind,
            tags,
            importance,
        } => {
            let tags: Vec<String> = tags
                .unwrap_or_default()
                .split(',')
                .map(|tag| tag.trim().to_string())
                .filter(|tag| !tag.is_empty())
                .collect();
            let body =
                body.unwrap_or_else(|| "(recorded from the CLI; no evidence body)".to_string());
            let (lesson, created) =
                lessons.add(&title.join(" "), &body, &kind, tags, importance, "cli")?;
            println!(
                "{} lesson {}: {}",
                if created { "Recorded" } else { "Reinforced" },
                lesson.id,
                lesson.title
            );
        }
        LessonsAction::Remove { id } => {
            if lessons.remove(&id)? {
                println!("Removed lesson '{id}'.");
            } else {
                println!("No lesson matched '{id}'.");
            }
        }
        LessonsAction::Clear { confirm } => {
            if !confirm {
                bail!("refusing to clear every lesson without --confirm");
            }
            let removed = lessons.clear()?;
            println!("Removed {removed} lesson(s).");
        }
    }
    Ok(())
}

// ------------------------------------------------------------------- skills
fn cmd_skills(options: &Options, action: SkillsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let skills = SkillStore::new(&options.home);
    match action {
        SkillsAction::List { offline, online } => {
            if online {
                let repo = skill_hub::repo_name(None);
                let listing = skill_hub::list_remote(&repo)?;
                print_remote_skills(&repo, &listing);
            } else {
                if offline {
                    println!("Installed skills (offline):");
                }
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
                        format_args!("  [{}]", skill.slug)
                    );
                }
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
        SkillsAction::Download {
            name,
            force,
            source,
        } => {
            let repo = skill_hub::repo_name(source.as_deref());
            let listing = skill_hub::list_remote(&repo)?;
            let show_list = name
                .as_deref()
                .map(|name| name.eq_ignore_ascii_case("list"))
                .unwrap_or(true);
            if show_list {
                print_remote_skills(&repo, &listing);
                return Ok(());
            }

            let name = name.unwrap();
            let Some(remote) = skill_hub::find_remote(&listing.skills, &name) else {
                bail!(
                    "skill '{name}' not found in {repo}. Run `miniagi skills list --online` to see available skills."
                );
            };
            println!(
                "Downloading '{}' from {}...",
                remote.name,
                remote.source_label()
            );
            let path = skill_hub::install(&options.home, &remote, force)?;
            println!("Installed skill '{}' at {}", remote.slug, path.display());
            if !remote.description.is_empty() {
                println!("{}", remote.description);
            }
        }
    }
    Ok(())
}

fn cmd_connectors(options: &Options, action: ConnectorsAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let ui = UI::new(true);
    let store = ConnectorStore::new(&options.home);
    let secrets = Secrets::load(&options.home.join("SECRETS.md"));
    let timeout = Config::load(&options.home).http_timeout.max(5);

    match action {
        ConnectorsAction::List => {
            let connectors = store.load()?;
            if connectors.is_empty() {
                println!(
                    "No connectors yet. Add one with:\n  miniagi connectors add personal --kind telegram --target <chat-id> --secret TELEGRAM_BOT_TOKEN"
                );
                return Ok(());
            }
            println!(
                "{} connector(s) in {}",
                connectors.len(),
                store.path().display()
            );
            for connector in connectors {
                let marker = if connector.enabled {
                    ui.green("✓")
                } else {
                    ui.dim("·")
                };
                let credential_ok =
                    connector.secret.trim().is_empty() || connector.credential_configured(&secrets);
                if !credential_ok {
                    println!("  {} {}", marker, ui.yellow(&connector.summary(&secrets)));
                } else {
                    println!("  {} {}", marker, connector.summary(&secrets));
                }
            }
            println!();
            println!(
                "{}",
                ui.dim(
                    "Use `miniagi connectors test|send|inbox <name>` or the connector tool. Credentials stay in SECRETS.md."
                )
            );
        }
        ConnectorsAction::Show { name } => {
            let connector = store
                .get(&name)?
                .ok_or_else(|| anyhow::anyhow!("connector '{name}' not found"))?;
            println!("{}", connector.summary(&secrets));
            println!();
            println!("{}", serde_json::to_string_pretty(&connector)?);
        }
        ConnectorsAction::Add {
            name,
            kind,
            target,
            secret,
            description,
            settings,
            disabled,
        } => {
            let kind = ConnectorKind::parse(&kind).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown connector kind '{kind}'; use whatsapp, telegram, slack, discord, or webhook"
                )
            })?;
            let name = connectors::normalize_name(&name);
            let mut connector = Connector::new(&name, kind);
            connector.target = target.unwrap_or_default();
            connector.secret = secret.unwrap_or_default();
            connector.description = description.unwrap_or_default();
            connector.enabled = !disabled;
            for setting in settings {
                let Some((key, value)) = setting.split_once('=') else {
                    bail!("setting '{setting}' must be key=value");
                };
                let key = key.trim();
                if key.is_empty() {
                    bail!("setting key cannot be empty");
                }
                connector
                    .settings
                    .insert(key.to_string(), value.trim().to_string());
            }
            connector.validate()?;
            store.upsert(connector.clone())?;
            ui.success(&format!(
                "saved connector '{}' ({}) at {}",
                connector.name,
                connector.kind.label(),
                store.path().display()
            ));
            if !connector.secret.trim().is_empty() && !secrets.has(connector.secret.trim()) {
                println!(
                    "Next: add {} to {}",
                    ui.bold(&connector.secret),
                    options.home.join("SECRETS.md").display()
                );
                println!(
                    "{}",
                    ui.dim("The connector file stores only the credential name, never the value.")
                );
            }
            if !connector.enabled {
                ui.info("Connector is disabled; enable it with `miniagi connectors enable`.");
            }
        }
        ConnectorsAction::Enable { name } => {
            if store.set_enabled(&name, true)? {
                ui.success(&format!("enabled connector '{name}'"));
            } else {
                bail!("connector '{name}' not found");
            }
        }
        ConnectorsAction::Disable { name } => {
            if store.set_enabled(&name, false)? {
                ui.success(&format!("disabled connector '{name}'"));
            } else {
                bail!("connector '{name}' not found");
            }
        }
        ConnectorsAction::Remove { name } => {
            if store.remove(&name)? {
                ui.success(&format!("removed connector '{name}'"));
                println!(
                    "{}",
                    ui.dim("Credentials in SECRETS.md were left untouched.")
                );
            } else {
                bail!("connector '{name}' not found");
            }
        }
        ConnectorsAction::Test { name } => {
            let connector = store
                .get(&name)?
                .ok_or_else(|| anyhow::anyhow!("connector '{name}' not found"))?;
            match connectors::test(&connector, &secrets, timeout) {
                Ok(result) => ui.success(&result),
                Err(error) => bail!("{error:#}"),
            }
        }
        ConnectorsAction::Send { name, message } => {
            let connector = store
                .get(&name)?
                .ok_or_else(|| anyhow::anyhow!("connector '{name}' not found"))?;
            let message = message.join(" ");
            match connectors::send(&connector, &secrets, &message, timeout) {
                Ok(result) => ui.success(&result),
                Err(error) => bail!("{error:#}"),
            }
        }
        ConnectorsAction::Inbox { name, limit } => {
            let connector = store
                .get(&name)?
                .ok_or_else(|| anyhow::anyhow!("connector '{name}' not found"))?;
            match connectors::inbox(&connector, &secrets, limit, timeout) {
                Ok(result) => println!("{result}"),
                Err(error) => bail!("{error:#}"),
            }
        }
    }
    Ok(())
}

fn print_remote_skills(repo: &str, listing: &skill_hub::RemoteIndex) {
    for warning in &listing.warnings {
        eprintln!("Warning: {warning}");
    }
    let forks = listing
        .sources
        .iter()
        .filter(|source| !source.is_main)
        .count();
    let official = listing
        .skills
        .iter()
        .filter(|skill| skill.is_official)
        .count();
    let thirdparty = listing.skills.len().saturating_sub(official);
    println!(
        "{} remote skills from {} ({} official, {} thirdparty, {} fork source{})",
        listing.skills.len(),
        repo,
        official,
        thirdparty,
        forks,
        if forks == 1 { "" } else { "s" }
    );
    if listing.skills.is_empty() {
        println!("No skills published yet. Add yours to {repo}");
    }
    for skill in &listing.skills {
        println!(
            "  {:<10} {:<28} v{:<3} {:<20} {}",
            skill.origin(),
            skill.slug,
            skill.version,
            truncate(&skill.author, 20),
            truncate(
                if skill.description.is_empty() {
                    "(no description)"
                } else {
                    &skill.description
                },
                90
            )
        );
        if !skill.is_official {
            println!("      source: {}", skill.repo);
        }
        if !skill.tags.is_empty() {
            println!("      tags: {}", skill.tags.join(", "));
        }
    }
    if !listing.skills.is_empty() {
        println!();
        println!(
            "Download one with `miniagi skills download <name>`. Downloads always use the network."
        );
    }
}

fn cmd_update(check: bool, force: bool, version: Option<&str>, repo: Option<&str>) -> Result<()> {
    update::run(update::UpdateOptions {
        check,
        force,
        version,
        repo,
    })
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

// -------------------------------------------------------------------- plans
fn cmd_plans(options: &Options, action: PlansAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let store = PlanStore::new(&options.home);
    match action {
        PlansAction::List => {
            let plans = store.list();
            if plans.is_empty() {
                println!("No plans yet. Create one with `miniagi plans add \"goal\"`.");
            }
            for plan in plans {
                println!(
                    "{}  [{}]  {}/{}  {}",
                    plan.id,
                    plan.status,
                    plan.done_steps(),
                    plan.steps.len(),
                    plan.goal
                );
            }
        }
        PlansAction::Show { id } => match store.get(id.as_deref().unwrap_or("")) {
            Some(plan) => print!("{}", plan.render()),
            None => bail!("plan not found"),
        },
        PlansAction::Add { parts } => {
            let mut parts = parts.into_iter();
            let goal = parts.next().unwrap_or_default();
            let plan = store.create(&goal, parts.collect())?;
            print!("{}", plan.render());
        }
        PlansAction::Step {
            id,
            step,
            status,
            result,
            verification,
        } => match store.update_step(
            &id,
            step,
            &status,
            result.as_deref(),
            verification.as_deref(),
        )? {
            Some(plan) => print!("{}", plan.render()),
            None => bail!("plan '{id}' not found"),
        },
        PlansAction::Status { id, status } => match store.set_status(&id, &status)? {
            Some(plan) => print!("{}", plan.render()),
            None => bail!("plan '{id}' not found"),
        },
        PlansAction::Delete { id } => {
            if store.delete(&id)? {
                println!("Deleted plan '{id}'.");
            } else {
                bail!("plan '{id}' not found");
            }
        }
    }
    Ok(())
}

// -------------------------------------------------------------------- world
fn cmd_world(options: &Options, action: &str) -> Result<()> {
    ensure_home(&options.home, false)?;
    let model = WorldModel::new(&options.home);
    let snapshot = if action == "refresh" {
        let (snapshot, changes) = model.refresh(&options.cwd);
        if changes.is_empty() {
            eprintln!("no changes since the last snapshot");
        } else {
            eprintln!("changes:");
            for change in changes {
                eprintln!("  - {change}");
            }
        }
        snapshot
    } else {
        let ttl = Config::load(&options.home).world_ttl;
        model.ensure_fresh(&options.cwd, ttl)
    };
    match action {
        "json" => println!("{}", serde_json::to_string_pretty(&snapshot)?),
        "processes" => {
            for process in &snapshot.processes {
                println!(
                    "{}  {:.1}% cpu  {:.1}% mem  {}",
                    process.pid, process.cpu, process.memory, process.name
                );
            }
        }
        "disks" => {
            for disk in &snapshot.disks {
                println!(
                    "{}  {:.1} GB free / {:.1} GB  ({}% used)",
                    disk.mount,
                    disk.available_kb as f64 / 1_048_576.0,
                    disk.total_kb as f64 / 1_048_576.0,
                    disk.use_percent
                );
            }
        }
        "network" => {
            println!("hostname: {}", snapshot.network.hostname);
            if !snapshot.network.default_gateway.is_empty() {
                println!("gateway: {}", snapshot.network.default_gateway);
            }
            if !snapshot.network.dns_servers.is_empty() {
                println!("dns: {}", snapshot.network.dns_servers.join(", "));
            }
            for interface in &snapshot.network.interfaces {
                println!("{interface}");
            }
        }
        "services" => {
            for service in &snapshot.services {
                println!("{}  {}", service.protocol, service.address);
            }
        }
        "tools" => {
            for (name, present) in &snapshot.applications {
                println!("{}  {name}", if *present { "yes" } else { "no " });
            }
        }
        "git" => match &snapshot.git {
            Some(git) => {
                println!("root: {}", git.root);
                println!("branch: {}", git.branch);
                println!("head: {}", git.head);
                println!("dirty files: {}", git.dirty_files);
            }
            None => println!("not inside a git repository"),
        },
        "dir" => {
            println!("{}", snapshot.cwd);
            for entry in &snapshot.cwd_entries {
                println!("  {entry}");
            }
        }
        _ => println!("{}", snapshot.prompt_block(6000)),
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
                    meta.id, meta.title, meta.updated, meta.usage.total_tokens, meta.provider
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

// --------------------------------------------------------------- evaluation
fn cmd_eval(options: &Options, ping: bool, json: bool, check: &[String], list: bool) -> Result<()> {
    if list {
        for name in evaluate::check_names(ping) {
            println!("{name}");
        }
        return Ok(());
    }
    let ui = UI::new(false);
    let app = match build_app(options, &ui) {
        Ok(app) => app,
        Err(error) if !ping => {
            ui.warn(&format!(
                "no model provider available; running offline checks only ({error})"
            ));
            let provider: Box<dyn Provider> = Box::new(MockProvider::text("offline"));
            build_app_with(options, &ui, Some(provider))?
        }
        Err(error) => return Err(error),
    };
    let filter: Vec<&str> = check.iter().map(String::as_str).collect();
    let report = evaluate::run(&app, ping, &filter);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&eval_json_value(&report))?
        );
    } else {
        println!("{}", report.summary());
    }
    if !report.ok() {
        bail!("{} self-check(s) failed", report.failed());
    }
    Ok(())
}

/// Flat, CI-friendly envelope around the serialized EvalReport.
fn eval_json_value(report: &evaluate::EvalReport) -> Value {
    json!({
        "ok": report.ok(),
        "passed": report.passed(),
        "failed": report.failed(),
        "ts": report.ts.clone(),
        "checks": report.checks.clone(),
    })
}

fn cmd_web(
    options: &mut Options,
    bind: String,
    port: u16,
    open: bool,
    continue_session: bool,
    token: Option<String>,
) -> Result<()> {
    let ui = UI::new(options.verbose);
    if onboarding::needs_setup(&options.home, options.provider.as_deref()) {
        let mut config = Config::load(&options.home);
        onboarding::interactive(&options.home, &mut config, &ui)?;
    }
    let hooks = crate::web::WebHooks::new();
    options.tui_confirm = Some(hooks.confirm_handler());
    let app = build_app(options, &ui)?;
    let result = crate::web::run(
        app,
        ui.clone(),
        hooks,
        crate::web::WebConfig {
            bind,
            port,
            open,
            continue_session,
            token,
            reflect: !options.no_reflect,
        },
    );
    options.tui_confirm = None;
    result
}

fn cmd_dashboard(options: &Options, refresh: u64) -> Result<()> {
    ensure_home(&options.home, false)?;
    crate::dashboard::run(&options.home, &options.cwd, refresh)
}

fn cmd_capabilities(options: &Options, json: bool) -> Result<()> {
    ensure_home(&options.home, false)?;
    let config = Config::load(&options.home);
    let tools = ToolRegistry::build();
    let names: std::collections::HashSet<String> = tools
        .list()
        .into_iter()
        .map(|(name, _, _)| name.to_string())
        .collect();
    let model = WorldModel::new(&options.home);
    let snapshot = model.ensure_fresh(&options.cwd, config.world_ttl);
    let graph =
        capabilities::assess_from(&names, &snapshot.applications, capabilities::gui_session());
    if json {
        println!("{}", serde_json::to_string_pretty(&graph)?);
        return Ok(());
    }
    println!("{}", graph.summary());
    for capability in &graph.available {
        println!("  yes  {:<18} {}", capability.id, capability.description);
    }
    for capability in &graph.unavailable {
        let missing = if capability.missing.is_empty() {
            "not detected".to_string()
        } else {
            capability.missing.join(", ")
        };
        println!(
            "  no   {:<18} {} (missing: {})",
            capability.id, capability.description, missing
        );
    }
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
        if let Err(error) = work_on_goal(&app, &ui, &open, max_steps, !options.no_reflect) {
            ui.error(&format!("autopilot stopped on '{}': {error:#}", title));
            break;
        }
        if interval > 0 && cycle < cycles {
            std::thread::sleep(Duration::from_secs(interval));
        }
    }
    Ok(())
}

/// Run one autonomous session for an open goal, reusing its durable plan and
/// updating plan status from the observed result. Shared by autopilot and watch.
fn work_on_goal(
    app: &Arc<App>,
    ui: &UI,
    open: &Goal,
    max_steps: u32,
    reflect: bool,
) -> Result<bool> {
    let title = format!("autopilot: {}", truncate(&open.text, 40));
    let session = app
        .sessions
        .create(&title, &app.provider_label(), &app.model())?;
    let plan = match app
        .plans
        .list()
        .into_iter()
        .find(|plan| plan.is_open() && plan.goal.eq_ignore_ascii_case(&open.text))
    {
        Some(plan) => plan,
        None => app.plans.create(
            &open.text,
            vec![
                "Inspect the environment and define what done means".to_string(),
                "Do the work with tools".to_string(),
                "Verify the result and record evidence".to_string(),
            ],
        )?,
    };
    let mut agent = spawn_agent(app.clone(), session, ui, reflect);
    agent.set_max_steps(max_steps);
    let prompt = format!(
        "You are working autonomously toward this goal:\n\n{}\n\n\
Durable plan: {} ({} of {} steps done).\n{}\n\n\
Work until it is complete. Use tools and verify the result. Keep the plan current with the plan tool: \
mark each step in_progress while working, then done with the verification evidence. \
When the goal is actually done, mark it done with the goal tool (ref \"{}\"). \
If you are blocked, record the blocker with remember, leave the goal open, and set the plan status to paused. \
Do not ask the user questions.",
        open.text,
        plan.id,
        plan.done_steps(),
        plan.steps.len(),
        plan.render(),
        open.index
    );
    agent.run(&prompt)?;
    let status = app
        .goals
        .list()
        .into_iter()
        .find(|goal| goal.index == open.index);
    match status {
        Some(goal) if goal.done => {
            let _ = app.plans.set_status(&plan.id, "done");
            ui.success("Goal marked done.");
            Ok(true)
        }
        Some(_) => {
            ui.warn("Goal remains open.");
            Ok(false)
        }
        None => {
            ui.warn("Goal was removed.");
            Ok(true)
        }
    }
}

// ------------------------------------------------------------------- watch
fn cmd_watch(
    options: &Options,
    interval: u64,
    cycles: u64,
    goals: bool,
    steps: Option<u32>,
) -> Result<()> {
    let ui = UI::new(true);
    let app = build_app(options, &ui)?;
    ui.banner(
        &app.permission_mode(),
        &app.home.display().to_string(),
        &app.cwd().display().to_string(),
        env!("CARGO_PKG_VERSION"),
    );
    let queue = TriggerQueue::new(&app.home);
    let max_steps = steps.unwrap_or(app.config.autonomy_steps).max(1);
    let interval = interval.max(1);
    let mut polls = 0u64;
    loop {
        polls += 1;
        let due = queue.due();
        if let Some(trigger) = due.first() {
            println!();
            println!(
                "{} {}",
                ui.bold(&format!("trigger {}", trigger.id)),
                ui.dim(&format!("due {}", trigger.when()))
            );
            let title = format!("trigger: {}", truncate(&trigger.prompt, 40));
            let session = app
                .sessions
                .create(&title, &app.provider_label(), &app.model())?;
            let mut agent = spawn_agent(app.clone(), session, &ui, !options.no_reflect);
            agent.set_max_steps(max_steps);
            let prompt = format!(
                "A scheduled trigger fired.\n\nCreated: {}\nSource: {}\nDue: {}\n\n{}\n\n\
Work autonomously until this is complete. Verify with tools instead of assuming, \
and record anything durable with remember. Do not ask the user questions.",
                trigger.created,
                if trigger.source.is_empty() {
                    "unknown"
                } else {
                    &trigger.source
                },
                trigger.when(),
                trigger.prompt
            );
            match agent.run(&prompt) {
                Ok(_) => {
                    queue.complete(&trigger.id)?;
                    ui.success(&format!("Trigger {} completed.", trigger.id));
                }
                Err(error) => {
                    queue.fail(&trigger.id, &format!("{error:#}"))?;
                    ui.error(&format!(
                        "Trigger {} failed (attempt {}): {error:#}",
                        trigger.id,
                        trigger.attempts + 1
                    ));
                }
            }
        } else if goals {
            match app.goals.next_open() {
                Some(open) => {
                    println!();
                    println!(
                        "{} {}",
                        ui.bold("watch"),
                        ui.dim(&format!("goal {}: {}", open.index, open.text))
                    );
                    if let Err(error) =
                        work_on_goal(&app, &ui, &open, max_steps, !options.no_reflect)
                    {
                        ui.error(&format!("goal {} failed: {error:#}", open.index));
                    }
                }
                None => ui.info("No due triggers or open goals."),
            }
        } else {
            ui.info(&format!("No due triggers ({} queued).", queue.pending()));
        }
        if cycles > 0 && polls >= cycles {
            break;
        }
        std::thread::sleep(Duration::from_secs(interval));
    }
    Ok(())
}

fn cmd_triggers(options: &Options, action: TriggersAction) -> Result<()> {
    ensure_home(&options.home, false)?;
    let queue = TriggerQueue::new(&options.home);
    match action {
        TriggersAction::List => {
            let triggers = queue.list();
            if triggers.is_empty() {
                println!("No scheduled triggers.");
            }
            for trigger in triggers {
                println!(
                    "{}  due {}  attempts {}{}",
                    trigger.id,
                    trigger.when(),
                    trigger.attempts,
                    if trigger.last_error.is_empty() {
                        String::new()
                    } else {
                        format!("  last error: {}", trigger.last_error)
                    }
                );
                println!("  {}", truncate(&trigger.prompt, 400));
            }
        }
        TriggersAction::Add {
            prompt,
            in_seconds,
            at,
        } => {
            let prompt = prompt.join(" ");
            let trigger = match in_seconds {
                Some(seconds) => queue.add_delay(&prompt, "cli", seconds)?,
                None => queue.add(&prompt, "cli", at)?,
            };
            println!("Scheduled {} — due {}.", trigger.id, trigger.when());
        }
        TriggersAction::Cancel { id } => {
            if queue.cancel(&id)? {
                println!("Cancelled {id}.");
            } else {
                bail!("trigger '{id}' not found");
            }
        }
        TriggersAction::Clear => {
            let removed = queue.clear()?;
            println!("Removed {removed} trigger(s).");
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
    let config = Config {
        auto_reflect: false,
        ..Default::default()
    };
    let secrets = Secrets::load(&home.join("SECRETS.md"));
    let permissions = Arc::new(PermissionManager::new("full", &home, None, secrets.clone()));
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
        MockItem::Text("Demo complete. I wrote hello.txt and read it back.".to_string()),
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
    let session = app
        .sessions
        .create("demo", &app.provider_label(), &app.model())?;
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

#[cfg(test)]
mod tests {
    use super::{eval_json_value, setting_value, Cli, Command, LessonsAction, MemoryAction};
    use crate::evaluate::{Check, EvalReport};
    use clap::Parser;

    #[test]
    fn setting_value_accepts_an_optional_set_verb() {
        assert_eq!(setting_value("openai"), "openai");
        assert_eq!(setting_value("set openai"), "openai");
        assert_eq!(setting_value("  set  groq  "), "groq");
        assert_eq!(setting_value("set"), "");
        assert_eq!(setting_value(""), "");
        // Only a leading verb is stripped; names containing "set" survive.
        assert_eq!(setting_value("setplay"), "setplay");
    }

    #[test]
    fn eval_json_flag_is_parsed() {
        let cli = Cli::try_parse_from(["miniagi", "eval", "--json"]).unwrap();
        match cli.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(!list);
                assert!(!ping);
                assert!(json);
                assert!(check.is_empty());
            }
            other => panic!("expected Eval, got {other:?}"),
        }
        let plain = Cli::try_parse_from(["miniagi", "eval"]).unwrap();
        match plain.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(!list);
                assert!(!ping);
                assert!(!json);
                assert!(check.is_empty());
            }
            other => panic!("expected Eval, got {other:?}"),
        }
    }

    #[test]
    fn eval_check_flag_is_parsed() {
        let with_check = Cli::try_parse_from(["miniagi", "eval", "--check", "tools"]).unwrap();
        match with_check.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(!list);
                assert!(!ping);
                assert!(!json);
                assert_eq!(check, vec!["tools".to_string()]);
            }
            other => panic!("expected Eval, got {other:?}"),
        }
        let with_check_json =
            Cli::try_parse_from(["miniagi", "eval", "--check", "plans", "--json"]).unwrap();
        match with_check_json.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(!list);
                assert!(!ping);
                assert!(json);
                assert_eq!(check, vec!["plans".to_string()]);
            }
            other => panic!("expected Eval, got {other:?}"),
        }
    }

    #[test]
    fn eval_check_multiple_flags_are_parsed() {
        let cli = Cli::try_parse_from(["miniagi", "eval", "--check", "tools", "--check", "memory"])
            .unwrap();
        match cli.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(!list);
                assert!(!ping);
                assert!(!json);
                assert_eq!(check, vec!["tools".to_string(), "memory".to_string()]);
            }
            other => panic!("expected Eval, got {other:?}"),
        }
    }

    #[test]
    fn eval_list_flag_is_parsed() {
        let with_list = Cli::try_parse_from(["miniagi", "eval", "--list"]).unwrap();
        match with_list.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(!ping);
                assert!(!json);
                assert!(check.is_empty());
                assert!(list);
            }
            other => panic!("expected Eval, got {other:?}"),
        }
        let with_list_ping = Cli::try_parse_from(["miniagi", "eval", "--list", "--ping"]).unwrap();
        match with_list_ping.command {
            Some(Command::Eval {
                ping,
                json,
                check,
                list,
            }) => {
                assert!(ping);
                assert!(!json);
                assert!(check.is_empty());
                assert!(list);
            }
            other => panic!("expected Eval, got {other:?}"),
        }
    }

    #[test]
    fn eval_json_envelope_reports_counts() {
        let report = EvalReport {
            ts: "2026-12-27T00:00:00Z".to_string(),
            checks: vec![
                Check {
                    name: "memory".to_string(),
                    ok: true,
                    detail: "ok".to_string(),
                },
                Check {
                    name: "plan".to_string(),
                    ok: false,
                    detail: "missing".to_string(),
                },
            ],
        };
        let value = eval_json_value(&report);
        assert_eq!(value["ok"], false);
        assert_eq!(value["passed"], 1);
        assert_eq!(value["failed"], 1);
        assert_eq!(value["ts"], "2026-12-27T00:00:00Z");
        assert_eq!(value["checks"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn memory_list_json_flag_is_parsed() {
        let cli = Cli::try_parse_from(["miniagi", "memory", "list", "--json"]).unwrap();
        match cli.command {
            Some(Command::Memory {
                action: MemoryAction::List { limit, json },
            }) => {
                assert_eq!(limit, 20);
                assert!(json);
            }
            other => panic!("expected Memory::List, got {other:?}"),
        }
        let plain = Cli::try_parse_from(["miniagi", "memory", "list"]).unwrap();
        match plain.command {
            Some(Command::Memory {
                action: MemoryAction::List { limit, json },
            }) => {
                assert_eq!(limit, 20);
                assert!(!json);
            }
            other => panic!("expected Memory::List, got {other:?}"),
        }
    }

    #[test]
    fn memory_search_json_flag_is_parsed() {
        let cli = Cli::try_parse_from(["miniagi", "memory", "search", "rust", "--json"]).unwrap();
        match cli.command {
            Some(Command::Memory {
                action: MemoryAction::Search { query, limit, json },
            }) => {
                assert_eq!(query, vec!["rust".to_string()]);
                assert_eq!(limit, 8);
                assert!(json);
            }
            other => panic!("expected Memory::Search, got {other:?}"),
        }
    }

    #[test]
    fn lessons_list_json_flag_is_parsed() {
        let cli = Cli::try_parse_from(["miniagi", "lessons", "list", "--json"]).unwrap();
        match cli.command {
            Some(Command::Lessons {
                action: LessonsAction::List { limit, json },
            }) => {
                assert_eq!(limit, 20);
                assert!(json);
            }
            other => panic!("expected Lessons::List, got {other:?}"),
        }
        let plain = Cli::try_parse_from(["miniagi", "lessons", "list"]).unwrap();
        match plain.command {
            Some(Command::Lessons {
                action: LessonsAction::List { limit, json },
            }) => {
                assert_eq!(limit, 20);
                assert!(!json);
            }
            other => panic!("expected Lessons::List, got {other:?}"),
        }
    }

    #[test]
    fn lessons_search_json_flag_is_parsed() {
        let cli = Cli::try_parse_from(["miniagi", "lessons", "search", "cargo", "--json"]).unwrap();
        match cli.command {
            Some(Command::Lessons {
                action: LessonsAction::Search { query, limit, json },
            }) => {
                assert_eq!(query, vec!["cargo".to_string()]);
                assert_eq!(limit, 8);
                assert!(json);
            }
            other => panic!("expected Lessons::Search, got {other:?}"),
        }
    }
}
