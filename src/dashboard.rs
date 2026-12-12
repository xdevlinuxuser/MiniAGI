//! The MiniAGI Dashboard: a full-screen terminal dashboard.
//!
//! The dashboard is intentionally read-only. It reads the same stores as the
//! agent and renders them in a live, keyboard-driven view. No provider request
//! is made, so it works before credentials are configured and cannot change
//! state just by opening it.
//!
//! It uses the alternate screen and raw input only when both stdin and stdout
//! are terminals. Piping the command prints a static frame instead, which keeps
//! scripts and CI predictable.

use anyhow::Result;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::connectors::{Connector, ConnectorStore};
use crate::goals::{Goal, GoalsStore};
use crate::lessons::{Lesson, LessonStore};
use crate::memory::{MemoryEntry, MemoryStore};
use crate::plan::{Plan, PlanStore};
use crate::secrets::Secrets;
use crate::session::{SessionMeta, SessionStore};
use crate::skills::{Skill, SkillStore};
use crate::tools::ToolRegistry;
use crate::triggers::{Trigger, TriggerQueue};
use crate::utils::{is_tty_stdin, is_tty_stdout};
use crate::world::{WorldModel, WorldSnapshot};

const TABS: &[&str] = &[
    "Overview",
    "Sessions",
    "Connectors",
    "Skills",
    "Work",
    "Tools",
    "Knowledge",
];

const MIN_WIDTH: usize = 58;
const MIN_HEIGHT: usize = 14;

pub fn run(home: &Path, cwd: &Path, refresh_secs: u64) -> Result<()> {
    let mut dashboard = Dashboard::new(home, cwd, refresh_secs);
    if !is_tty_stdin() || !is_tty_stdout() {
        let (width, height) = terminal_size();
        for line in dashboard.frame(width, height) {
            println!("{line}");
        }
        return Ok(());
    }

    #[cfg(unix)]
    {
        let _terminal = RawTerminal::enter()?;
        dashboard.event_loop()
    }

    #[cfg(not(unix))]
    {
        anyhow::bail!("the interactive dashboard requires a Unix terminal")
    }
}

struct Snapshot {
    provider: String,
    model: String,
    mode: String,
    sessions: Vec<SessionMeta>,
    connectors: Vec<Connector>,
    skills: Vec<Skill>,
    goals: Vec<Goal>,
    plans: Vec<Plan>,
    triggers: Vec<Trigger>,
    tools: Vec<(String, String, bool)>,
    lessons: Vec<Lesson>,
    memories: Vec<MemoryEntry>,
    memory_count: usize,
    world: Option<WorldSnapshot>,
    secrets: Secrets,
}

impl Snapshot {
    fn load(home: &Path) -> Self {
        let config = Config::load(home);
        let secrets = Secrets::load(&home.join("SECRETS.md"));
        let provider = if config.provider.trim().is_empty()
            || config.provider.eq_ignore_ascii_case("auto")
        {
            crate::llm::detect_provider(&secrets).unwrap_or_else(|_| "not configured".to_string())
        } else {
            config.provider.clone()
        };
        let model = config
            .model
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "auto".to_string());
        let memory = MemoryStore::new(home);
        let memory_count = memory.count();
        Self {
            provider,
            model,
            mode: config.validate_mode(),
            sessions: SessionStore::new(home).list(),
            connectors: ConnectorStore::new(home).load().unwrap_or_default(),
            skills: SkillStore::new(home).list(),
            goals: GoalsStore::new(&home.join("GOALS.md")).list(),
            plans: PlanStore::new(home).list(),
            triggers: TriggerQueue::new(home).list(),
            tools: ToolRegistry::build().with_custom(home).list(),
            lessons: LessonStore::new(home).list(),
            memories: memory.recent(8),
            memory_count,
            world: WorldModel::new(home).current(),
            secrets,
        }
    }

    fn open_goals(&self) -> usize {
        self.goals.iter().filter(|goal| !goal.done).count()
    }

    fn active_plans(&self) -> usize {
        self.plans
            .iter()
            .filter(|plan| plan.status == "active")
            .count()
    }

    fn due_triggers(&self) -> usize {
        self.triggers
            .iter()
            .filter(|trigger| trigger.is_due())
            .count()
    }

    fn ready_connectors(&self) -> usize {
        self.connectors
            .iter()
            .filter(|connector| connector.credential_configured(&self.secrets))
            .count()
    }
}

struct Dashboard {
    home: PathBuf,
    cwd: PathBuf,
    version: &'static str,
    snapshot: Snapshot,
    tab: usize,
    show_help: bool,
    refresh: Duration,
    last_refresh: Instant,
    color: bool,
}

impl Dashboard {
    fn new(home: &Path, cwd: &Path, refresh_secs: u64) -> Self {
        Self {
            home: home.to_path_buf(),
            cwd: cwd.to_path_buf(),
            version: env!("CARGO_PKG_VERSION"),
            snapshot: Snapshot::load(home),
            tab: 0,
            show_help: false,
            refresh: Duration::from_secs(refresh_secs.clamp(1, 60)),
            last_refresh: Instant::now(),
            color: is_tty_stdout() && std::env::var_os("NO_COLOR").is_none(),
        }
    }

    #[cfg(unix)]
    fn event_loop(&mut self) -> Result<()> {
        loop {
            let (width, height) = terminal_size();
            let frame = self.frame(width, height);
            draw_frame(&frame)?;

            if let Some(key) = read_key(750)? {
                if !self.handle_key(key) {
                    break;
                }
            }

            if self.last_refresh.elapsed() >= self.refresh {
                self.snapshot = Snapshot::load(&self.home);
                self.last_refresh = Instant::now();
            }
        }
        Ok(())
    }

    fn handle_key(&mut self, key: Key) -> bool {
        match key {
            Key::Char('q') | Key::CtrlC => return false,
            Key::Char('?') => self.show_help = !self.show_help,
            Key::Esc => self.show_help = false,
            Key::Char(value @ '1'..='7') => {
                self.tab = (value as u8 - b'1') as usize;
                self.show_help = false;
            }
            Key::Tab | Key::Right | Key::Char('l') => {
                self.tab = (self.tab + 1) % TABS.len();
                self.show_help = false;
            }
            Key::BackTab | Key::Left | Key::Char('h') => {
                self.tab = (self.tab + TABS.len() - 1) % TABS.len();
                self.show_help = false;
            }
            Key::Char('r') | Key::Char('R') => {
                self.snapshot = Snapshot::load(&self.home);
                self.last_refresh = Instant::now();
            }
            _ => {}
        }
        true
    }

    fn frame(&self, width: usize, height: usize) -> Vec<String> {
        let width = width.max(20);
        let height = height.max(6);
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return self.small_frame(width, height);
        }

        let mut lines = Vec::with_capacity(height);
        lines.push(self.top_border(width));
        lines.push(self.info_line(width));
        lines.push(format!("├{}┤", "─".repeat(width - 2)));

        let body_height = height - 6;
        let content = self.content(body_height, width);
        let sidebar = self.sidebar(body_height);
        let show_sidebar = width >= 78;
        let left_width = if show_sidebar { 23.min(width / 3) } else { 0 };
        let right_width = if show_sidebar {
            width.saturating_sub(left_width + 5)
        } else {
            width.saturating_sub(2)
        };

        for index in 0..body_height {
            let right = content.get(index).map(String::as_str).unwrap_or("");
            if show_sidebar {
                let left = sidebar.get(index).map(String::as_str).unwrap_or("");
                lines.push(format!(
                    "│{}│ {}{} │",
                    fit(left, left_width),
                    fit(right, right_width),
                    ""
                ));
            } else {
                lines.push(format!("│{}│", fit(right, right_width)));
            }
        }

        lines.push(format!("├{}┤", "─".repeat(width - 2)));
        lines.push(format!("│{}│", fit(&self.footer(), width - 2)));
        lines.push(format!("└{}┘", "─".repeat(width - 2)));
        lines
    }

    fn small_frame(&self, width: usize, height: usize) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(format!(
            "┌{}┐",
            fit(
                &format!("─ MiniAGI Dashboard {} ", self.version),
                width.saturating_sub(2)
            )
        ));
        let message = [
            "Terminal too small.".to_string(),
            format!("Need at least {MIN_WIDTH}x{MIN_HEIGHT}."),
            "Resize the window or press q.".to_string(),
        ];
        for line in message {
            lines.push(format!("│{}│", fit(&line, width.saturating_sub(2))));
        }
        while lines.len() < height.saturating_sub(1) {
            lines.push(format!("│{}│", " ".repeat(width.saturating_sub(2))));
        }
        lines.push(format!("└{}┘", "─".repeat(width.saturating_sub(2))));
        lines.truncate(height);
        lines
    }

    fn top_border(&self, width: usize) -> String {
        let inner = width.saturating_sub(2);
        let title = format!(" MiniAGI Dashboard {} ", self.version);
        let left = format!("─{}", self.paint("1;36", &title));
        let clock = chrono::Local::now().format("%a %d %b %H:%M:%S").to_string();
        let right = format!(" {} ─", self.paint("2", &clock));
        let used = visible_width(&left) + visible_width(&right);
        if used < inner {
            format!("┌{}{}{}┐", left, "─".repeat(inner - used), right)
        } else {
            format!(
                "┌{}┐",
                fit(&format!("─ MiniAGI Dashboard {} ", self.version), inner)
            )
        }
    }

    fn info_line(&self, width: usize) -> String {
        let info = format!(
            " {} · {} · mode {} · {} ",
            self.snapshot.provider,
            self.snapshot.model,
            self.snapshot.mode,
            self.home.display()
        );
        format!("│{}│", fit(&info, width.saturating_sub(2)))
    }

    fn footer(&self) -> String {
        let age = self.last_refresh.elapsed().as_secs();
        if self.show_help {
            format!(" ? or Esc closes help · q quits · refreshed {age}s ago")
        } else {
            format!(
                " 1-7 tabs · tab/←→ switch · r refresh · ? help · q quit · refreshed {age}s ago"
            )
        }
    }

    fn sidebar(&self, height: usize) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(self.paint("1;36", " NAVIGATION"));
        lines.push(self.paint("2", " ──────────"));
        for (index, label) in TABS.iter().enumerate() {
            let count = self.tab_count(index);
            let marker = if index == self.tab { "▸" } else { " " };
            let text = if count > 0 {
                format!(" {marker} {} {:<10} {:>3}", index + 1, label, count)
            } else {
                format!(" {marker} {} {}", index + 1, label)
            };
            if index == self.tab && !self.show_help {
                lines.push(self.paint("1;36", &text));
            } else {
                lines.push(self.paint("2", &text));
            }
        }
        lines.push(String::new());
        lines.push(self.paint("2", " r  reload stores"));
        lines.push(self.paint("2", " ?  keyboard help"));
        lines.resize(height, String::new());
        lines.truncate(height);
        lines
    }

    fn tab_count(&self, tab: usize) -> usize {
        match tab {
            1 => self.snapshot.sessions.len(),
            2 => self.snapshot.connectors.len(),
            3 => self.snapshot.skills.len(),
            4 => {
                self.snapshot.open_goals()
                    + self.snapshot.active_plans()
                    + self.snapshot.due_triggers()
            }
            5 => self.snapshot.tools.len(),
            6 => self.snapshot.memory_count + self.snapshot.lessons.len(),
            _ => 0,
        }
    }

    fn content(&self, height: usize, width: usize) -> Vec<String> {
        let content_width = if width >= 78 {
            width.saturating_sub(23.min(width / 3) + 5)
        } else {
            width.saturating_sub(2)
        };
        let mut lines = if self.show_help {
            self.render_help(content_width)
        } else {
            match self.tab {
                1 => self.render_sessions(content_width, height),
                2 => self.render_connectors(content_width, height),
                3 => self.render_skills(content_width, height),
                4 => self.render_work(content_width, height),
                5 => self.render_tools(content_width, height),
                6 => self.render_knowledge(content_width, height),
                _ => self.render_overview(content_width, height),
            }
        };
        lines.resize(height, String::new());
        lines.truncate(height);
        lines
    }

    fn render_overview(&self, width: usize, height: usize) -> Vec<String> {
        let snapshot = &self.snapshot;
        let mut lines = vec![
            self.section("Runtime", width),
            format!(" provider   {}", snapshot.provider),
            format!(" model      {}", snapshot.model),
            format!(" mode       {}", snapshot.mode),
            format!(" home       {}", self.home.display()),
            format!(" cwd        {}", self.cwd.display()),
            String::new(),
            self.section("Activity", width),
            format!(
                " connectors {} ({} ready) · memories {} · skills {} · lessons {}",
                snapshot.connectors.len(),
                snapshot.ready_connectors(),
                snapshot.memory_count,
                snapshot.skills.len(),
                snapshot.lessons.len()
            ),
            format!(
                " goals {} open / {} total · plans {} active · triggers {} due / {} queued",
                snapshot.open_goals(),
                snapshot.goals.len(),
                snapshot.active_plans(),
                snapshot.due_triggers(),
                snapshot.triggers.len()
            ),
            format!(" tools      {}", snapshot.tools.len()),
            String::new(),
            self.section("World", width),
        ];
        match &snapshot.world {
            Some(world) => {
                for line in world.prompt_block(1400).lines().take(7) {
                    lines.push(format!(" {line}"));
                }
            }
            None => lines.push(
                " No world snapshot yet. Run `miniagi world refresh` for a live environment model."
                    .to_string(),
            ),
        }
        lines.push(String::new());
        lines.push(self.section("Recent sessions", width));
        if snapshot.sessions.is_empty() {
            lines.push(" No sessions yet. Start a chat with `miniagi`.".to_string());
        } else {
            for session in snapshot
                .sessions
                .iter()
                .take(height.saturating_sub(16).max(2))
            {
                lines.push(format!(
                    " {}  {}  {}  {} tokens",
                    session.id,
                    one_line(&session.title, 36),
                    session.updated,
                    session.usage.total_tokens
                ));
            }
        }
        lines
    }

    fn render_sessions(&self, width: usize, height: usize) -> Vec<String> {
        let sessions = &self.snapshot.sessions;
        let mut lines = vec![self.section(&format!("Saved sessions ({})", sessions.len()), width)];
        if sessions.is_empty() {
            lines.push(" No saved sessions. Start one with `miniagi`.".to_string());
        } else {
            for session in sessions.iter().take(height.saturating_sub(2)) {
                lines.push(format!(
                    " {}  {}  {}  {}:{}  {} tokens",
                    session.id,
                    one_line(&session.title, 42),
                    session.updated,
                    session.provider,
                    one_line(&session.model, 28),
                    session.usage.total_tokens
                ));
            }
        }
        lines
    }

    fn render_connectors(&self, width: usize, height: usize) -> Vec<String> {
        let connectors = &self.snapshot.connectors;
        let mut lines =
            vec![self.section(&format!("Service connectors ({})", connectors.len()), width)];
        if connectors.is_empty() {
            lines.push(" No connectors configured.".to_string());
            lines.push(String::new());
            lines.push(" Add one from a terminal:".to_string());
            lines.push(
                "   miniagi connectors add personal --kind telegram --target <id> --secret TELEGRAM_BOT_TOKEN"
                    .to_string(),
            );
            return lines;
        }
        for connector in connectors.iter().take(height.saturating_sub(2)) {
            let state = if connector.enabled { "on" } else { "off" };
            let credential = if connector.secret.trim().is_empty() {
                "no credential"
            } else if connector.credential_configured(&self.snapshot.secrets) {
                "credential ready"
            } else {
                "credential missing"
            };
            let target = if connector.target.trim().is_empty() {
                String::new()
            } else {
                format!(" · {}", one_line(&connector.target, 32))
            };
            lines.push(format!(
                " {} [{}] {} · {}{} · {}",
                connector.name,
                connector.kind.id(),
                state,
                credential,
                target,
                connector.kind.capabilities()
            ));
        }
        lines.push(String::new());
        lines.push(
            " Test with `miniagi connectors test <name>`; send with `/connectors send <name> <text>`."
                .to_string(),
        );
        lines
    }

    fn render_skills(&self, width: usize, height: usize) -> Vec<String> {
        let skills = &self.snapshot.skills;
        let mut lines = vec![self.section(&format!("Installed skills ({})", skills.len()), width)];
        if skills.is_empty() {
            lines.push(" No skills installed.".to_string());
        } else {
            for skill in skills.iter().take(height.saturating_sub(2)) {
                let reliability = skill
                    .stats
                    .reliability()
                    .map(|value| format!("{:.0}%", value * 100.0))
                    .unwrap_or_else(|| "untested".to_string());
                lines.push(format!(
                    " {} v{} · {} · {}",
                    skill.name,
                    skill.version,
                    reliability,
                    one_line(&skill.description, 72)
                ));
            }
        }
        lines
    }

    fn render_work(&self, width: usize, height: usize) -> Vec<String> {
        let snapshot = &self.snapshot;
        let open_goals: Vec<&Goal> = snapshot.goals.iter().filter(|goal| !goal.done).collect();
        let active_plans: Vec<&Plan> = snapshot
            .plans
            .iter()
            .filter(|plan| plan.status == "active")
            .collect();
        let due: Vec<&Trigger> = snapshot
            .triggers
            .iter()
            .filter(|trigger| trigger.is_due())
            .collect();

        let mut lines = vec![self.section(&format!("Open goals ({})", open_goals.len()), width)];
        if open_goals.is_empty() {
            lines.push(" No open goals.".to_string());
        } else {
            for goal in open_goals.iter().take(4) {
                lines.push(format!(" {}. {}", goal.index, one_line(&goal.text, 80)));
            }
        }
        lines.push(String::new());
        lines.push(self.section(&format!("Active plans ({})", active_plans.len()), width));
        if active_plans.is_empty() {
            lines.push(" No active plans.".to_string());
        } else {
            for plan in active_plans.iter().take(4) {
                let done = plan
                    .steps
                    .iter()
                    .filter(|step| step.status == "done")
                    .count();
                lines.push(format!(
                    " {}  {}  ({}/{})",
                    plan.id,
                    one_line(&plan.goal, 64),
                    done,
                    plan.steps.len()
                ));
            }
        }
        lines.push(String::new());
        lines.push(self.section(&format!("Due triggers ({})", due.len()), width));
        if due.is_empty() {
            lines.push(" Nothing due. `miniagi watch` drains the queue.".to_string());
        } else {
            for trigger in due.iter().take(height.saturating_sub(14).max(2)) {
                lines.push(format!(
                    " {}  {}",
                    trigger.id,
                    one_line(&trigger.prompt, 80)
                ));
            }
        }
        lines
    }

    fn render_tools(&self, width: usize, height: usize) -> Vec<String> {
        let tools = &self.snapshot.tools;
        let mut lines = vec![self.section(&format!("Tools ({})", tools.len()), width)];
        for (name, description, mutating) in tools.iter().take(height.saturating_sub(2)) {
            lines.push(format!(
                " {} {}{}",
                name,
                if *mutating { "[mutating] " } else { "" },
                one_line(description, 100)
            ));
        }
        lines
    }

    fn render_knowledge(&self, width: usize, height: usize) -> Vec<String> {
        let snapshot = &self.snapshot;
        let mut lines = vec![self.section(
            &format!("Long-term memory ({})", snapshot.memory_count),
            width,
        )];
        if snapshot.memories.is_empty() {
            lines.push(" No memories stored yet.".to_string());
        } else {
            for memory in snapshot.memories.iter().take(4) {
                lines.push(format!(" [{}] {}", memory.kind, one_line(&memory.text, 90)));
            }
        }
        lines.push(String::new());
        lines.push(self.section(&format!("Lessons ({})", snapshot.lessons.len()), width));
        if snapshot.lessons.is_empty() {
            lines.push(" No lessons recorded yet.".to_string());
        } else {
            for lesson in snapshot
                .lessons
                .iter()
                .take(height.saturating_sub(10).max(2))
            {
                lines.push(format!(
                    " {} [{}] {}",
                    lesson.id,
                    lesson.kind,
                    one_line(&lesson.title, 84)
                ));
            }
        }
        lines
    }

    fn render_help(&self, width: usize) -> Vec<String> {
        vec![
            self.section("Keyboard", width),
            " 1-7            switch view".to_string(),
            " Tab / → / l    next view".to_string(),
            " Shift-Tab / ← / h  previous view".to_string(),
            " r / R          reload stores".to_string(),
            " ? / Esc        toggle this help".to_string(),
            " q / Ctrl+C     quit".to_string(),
            String::new(),
            self.section("Views", width),
            " 1  Overview   provider, runtime, world, recent sessions".to_string(),
            " 2  Sessions   saved transcripts and token totals".to_string(),
            " 3  Connectors services, targets, and credential status".to_string(),
            " 4  Skills     versions, reliability, and descriptions".to_string(),
            " 5  Work       open goals, active plans, due triggers".to_string(),
            " 6  Tools      built-in and custom tool names".to_string(),
            " 7  Knowledge  memories and durable lessons".to_string(),
            String::new(),
            " This dashboard is read-only. Chat and changes stay in `miniagi`.".to_string(),
        ]
    }

    fn section(&self, title: &str, width: usize) -> String {
        let label = format!("─ {} ", title.to_ascii_uppercase());
        let styled = self.paint("1;36", &label);
        let used = visible_width(&styled);
        format!("{styled}{}", "─".repeat(width.saturating_sub(used)))
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

pub(crate) fn one_line(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(max_chars).collect();
    if collapsed.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// Terminal cell width of one char, ignoring ANSI sequences and tabs
/// (callers expand tabs themselves). This is a wcwidth-style approximation:
/// East Asian Wide/Fullwidth and emoji pictographs take 2 cells, combining
/// marks and joiners take 0, everything else printable takes 1.
pub(crate) fn char_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp < 0x20 || (0x7f..0xa0).contains(&cp) {
        return 0;
    }
    // Zero-width: combining marks, variation selectors, joiners, and
    // emoji modifiers (skin tones would otherwise fall in an emoji range).
    if matches!(
        ch,
        '\u{0300}'..='\u{036f}'
            | '\u{0483}'..='\u{0489}'
            | '\u{0591}'..='\u{05bd}'
            | '\u{05bf}'
            | '\u{05c1}'..='\u{05c2}'
            | '\u{05c4}'..='\u{05c7}'
            | '\u{0610}'..='\u{061a}'
            | '\u{064b}'..='\u{065f}'
            | '\u{0670}'
            | '\u{06d6}'..='\u{06dc}'
            | '\u{06df}'..='\u{06e4}'
            | '\u{06e7}'..='\u{06e8}'
            | '\u{06ea}'..='\u{06ed}'
            | '\u{0711}'
            | '\u{0730}'..='\u{074a}'
            | '\u{07a6}'..='\u{07b0}'
            | '\u{07eb}'..='\u{07f3}'
            | '\u{0816}'..='\u{0819}'
            | '\u{081b}'..='\u{0823}'
            | '\u{0825}'..='\u{0827}'
            | '\u{0829}'..='\u{082d}'
            | '\u{0859}'..='\u{085b}'
            | '\u{08d3}'..='\u{08e1}'
            | '\u{093a}'
            | '\u{093c}'
            | '\u{0941}'..='\u{0948}'
            | '\u{094d}'
            | '\u{0951}'..='\u{0957}'
            | '\u{0962}'..='\u{0963}'
            | '\u{0981}'
            | '\u{09bc}'
            | '\u{09c1}'..='\u{09c4}'
            | '\u{09cd}'
            | '\u{09e2}'..='\u{09e3}'
            | '\u{0e31}'
            | '\u{0e34}'..='\u{0e3a}'
            | '\u{0e47}'..='\u{0e4e}'
            | '\u{1ab0}'..='\u{1ace}'
            | '\u{1dc0}'..='\u{1dff}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{20d0}'..='\u{20f0}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{fe20}'..='\u{fe2f}'
            | '\u{feff}'
            | '\u{1f3fb}'..='\u{1f3ff}'
            | '\u{e0100}'..='\u{e01ef}'
    ) {
        return 0;
    }
    // Wide: East Asian Wide/Fullwidth and emoji presentation ranges.
    if matches!(
        ch,
        '\u{1100}'..='\u{115f}'
            | '\u{231a}'..='\u{231b}'
            | '\u{2329}'..='\u{232a}'
            | '\u{23e9}'..='\u{23ec}'
            | '\u{23f0}'
            | '\u{23f3}'
            | '\u{25fd}'..='\u{25fe}'
            | '\u{2614}'..='\u{2615}'
            | '\u{2648}'..='\u{2653}'
            | '\u{267f}'
            | '\u{2693}'
            | '\u{26a1}'
            | '\u{26aa}'..='\u{26ab}'
            | '\u{26bd}'..='\u{26be}'
            | '\u{26c4}'..='\u{26c5}'
            | '\u{26ce}'
            | '\u{26d4}'
            | '\u{26ea}'
            | '\u{26f2}'..='\u{26f3}'
            | '\u{26f5}'
            | '\u{26fa}'
            | '\u{26fd}'
            | '\u{2705}'
            | '\u{270a}'..='\u{270b}'
            | '\u{2728}'
            | '\u{274c}'
            | '\u{274e}'
            | '\u{2753}'..='\u{2755}'
            | '\u{2757}'
            | '\u{2795}'..='\u{2797}'
            | '\u{27b0}'
            | '\u{27bf}'
            | '\u{2b1b}'..='\u{2b1c}'
            | '\u{2b50}'
            | '\u{2b55}'
            | '\u{2e80}'..='\u{a4cf}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{f900}'..='\u{faff}'
            | '\u{fe10}'..='\u{fe19}'
            | '\u{fe30}'..='\u{fe6f}'
            | '\u{ff00}'..='\u{ff60}'
            | '\u{ffe0}'..='\u{ffe6}'
            | '\u{16fe0}'..='\u{16fe4}'
            | '\u{17000}'..='\u{187f7}'
            | '\u{18800}'..='\u{18cd5}'
            | '\u{18d00}'..='\u{18d08}'
            | '\u{1b000}'..='\u{1b152}'
            | '\u{1b164}'..='\u{1b167}'
            | '\u{1b170}'..='\u{1b2fb}'
            | '\u{1f000}'..='\u{1f64f}'
            | '\u{1f680}'..='\u{1f6ff}'
            | '\u{1f900}'..='\u{1f9ff}'
            | '\u{1fa70}'..='\u{1faff}'
            | '\u{20000}'..='\u{2fffd}'
            | '\u{30000}'..='\u{3fffd}'
    ) {
        return 2;
    }
    1
}

pub(crate) fn is_regional_indicator(ch: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch)
}

/// Width of `ch` given the preceding visible char was a ZWJ or a regional
/// indicator (sequence-aware zero widths: joined emoji and flag pairs
/// render as a single glyph). `ri_run` counts consecutive indicators.
pub(crate) fn sequence_width(ch: char, prev_zwj: bool, ri_run: &mut u32) -> usize {
    let width = if prev_zwj {
        0
    } else if is_regional_indicator(ch) {
        *ri_run += 1;
        if *ri_run % 2 == 0 {
            0
        } else {
            char_width(ch)
        }
    } else {
        char_width(ch)
    };
    if !is_regional_indicator(ch) {
        *ri_run = 0;
    }
    width
}

pub(crate) fn visible_width(text: &str) -> usize {
    let mut width = 0;
    let mut prev_zwj = false;
    let mut ri_run = 0u32;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for code in chars.by_ref() {
                    if code.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                chars.next();
            }
            prev_zwj = false;
            ri_run = 0;
            continue;
        }
        if ch == '\t' {
            width += 4;
            prev_zwj = false;
            ri_run = 0;
            continue;
        }
        width += sequence_width(ch, prev_zwj, &mut ri_run);
        prev_zwj = ch == '\u{200d}';
    }
    width
}

pub(crate) fn truncate_visible(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    let mut prev_zwj = false;
    let mut ri_run = 0u32;
    let mut chars = text.chars().peekable();
    'outer: while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if chars.peek() == Some(&'[') {
                out.push(chars.next().unwrap_or('['));
                for code in chars.by_ref() {
                    out.push(code);
                    if code.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else if let Some(next) = chars.next() {
                out.push(next);
            }
            prev_zwj = false;
            ri_run = 0;
            continue;
        }
        if ch == '\t' {
            for _ in 0..4 {
                if used >= width {
                    break 'outer;
                }
                out.push(' ');
                used += 1;
            }
            prev_zwj = false;
            ri_run = 0;
            continue;
        }
        let cell = sequence_width(ch, prev_zwj, &mut ri_run);
        if used + cell > width {
            break;
        }
        out.push(ch);
        used += cell;
        prev_zwj = ch == '\u{200d}';
    }
    if text.contains('\x1b') {
        out.push_str("\x1b[0m");
    }
    out
}

pub(crate) fn fit(text: &str, width: usize) -> String {
    let width = width.max(1);
    let mut out = truncate_visible(text, width);
    let used = visible_width(&out);
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Char(char),
    Up,
    Down,
    Left,
    Right,
    Tab,
    BackTab,
    Esc,
    Enter,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ScrollUp,
    ScrollDown,
    Ctrl(char),
    CtrlC,
    Unknown,
}

#[cfg(unix)]
pub(crate) fn draw_frame(lines: &[String]) -> io::Result<()> {
    // Address each row absolutely instead of relying on '\n': a line that
    // fills the last column leaves the cursor in the wrap-pending state,
    // and a following newline then skips a row on some terminals.
    let mut out = String::from("\x1b[H");
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push_str(&format!("\x1b[{};1H", index + 1));
        }
        out.push_str(line);
        out.push_str("\x1b[K");
    }
    let mut stdout = io::stdout().lock();
    stdout.write_all(out.as_bytes())?;
    stdout.flush()
}

#[cfg(not(unix))]
pub(crate) fn draw_frame(lines: &[String]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    for line in lines {
        writeln!(stdout, "{line}")?;
    }
    stdout.flush()
}

#[cfg(unix)]
pub(crate) fn read_key(timeout_ms: i32) -> io::Result<Option<Key>> {
    let Some(first) = poll_read_byte(timeout_ms)? else {
        return Ok(None);
    };
    if first == 0x1b {
        return parse_escape();
    }
    decode_first_byte(first).map(Some)
}

#[cfg(unix)]
fn parse_escape() -> io::Result<Option<Key>> {
    let Some(second) = poll_read_byte(20)? else {
        return Ok(Some(Key::Esc));
    };
    match second {
        b'[' => {
            let mut sequence = Vec::new();
            while sequence.len() < 12 {
                let Some(byte) = poll_read_byte(20)? else {
                    break;
                };
                sequence.push(byte);
                if byte.is_ascii_alphabetic() || byte == b'~' {
                    break;
                }
            }
            Ok(Some(parse_csi(&sequence)))
        }
        b'O' => {
            let Some(third) = poll_read_byte(20)? else {
                return Ok(Some(Key::Esc));
            };
            Ok(Some(match third {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                _ => Key::Unknown,
            }))
        }
        _ => Ok(Some(Key::Esc)),
    }
}

#[cfg(unix)]
fn parse_csi(sequence: &[u8]) -> Key {
    // SGR mouse reports look like CSI < b ; x ; y M (press) or m (release).
    // Wheel buttons are 64 (up) and 65 (down), plus 4/8/16 for Shift/Alt/Ctrl.
    if sequence.first() == Some(&b'<') {
        if sequence.last() != Some(&b'M') {
            return Key::Unknown;
        }
        let body = &sequence[1..sequence.len().saturating_sub(1)];
        let button: u32 = body
            .split(|b| *b == b';')
            .next()
            .map(|digits| {
                digits
                    .iter()
                    .fold(0u32, |n, b| n * 10 + u32::from(b.wrapping_sub(b'0')))
            })
            .unwrap_or(0);
        return match button & !0b11100 {
            64 => Key::ScrollUp,
            65 => Key::ScrollDown,
            _ => Key::Unknown,
        };
    }
    match sequence.last().copied() {
        Some(b'A') => Key::Up,
        Some(b'B') => Key::Down,
        Some(b'C') => Key::Right,
        Some(b'D') => Key::Left,
        Some(b'H') => Key::Home,
        Some(b'F') => Key::End,
        Some(b'Z') => Key::BackTab,
        Some(b'~') => match &sequence[..sequence.len().saturating_sub(1)] {
            b"1" | b"7" => Key::Home,
            b"4" | b"8" => Key::End,
            b"3" => Key::Delete,
            b"5" => Key::PageUp,
            b"6" => Key::PageDown,
            _ => Key::Unknown,
        },
        _ => Key::Unknown,
    }
}

#[cfg(unix)]
fn decode_first_byte(first: u8) -> io::Result<Key> {
    match first {
        3 => Ok(Key::CtrlC),
        b'\t' => Ok(Key::Tab),
        b'\r' | b'\n' => Ok(Key::Enter),
        127 | 8 => Ok(Key::Backspace),
        1..=26 => {
            let letter = (b'a' + first - 1) as char;
            Ok(Key::Ctrl(letter))
        }
        32..=126 => Ok(Key::Char(first as char)),
        0 => Ok(Key::Unknown),
        _ => {
            let expected = utf8_len(first);
            let mut bytes = vec![first];
            for _ in 1..expected {
                let Some(byte) = poll_read_byte(20)? else {
                    break;
                };
                bytes.push(byte);
            }
            let text = String::from_utf8_lossy(&bytes);
            Ok(Key::Char(text.chars().next().unwrap_or('\u{fffd}')))
        }
    }
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

#[cfg(not(unix))]
fn read_key(timeout_ms: i32) -> io::Result<Option<Key>> {
    std::thread::sleep(Duration::from_millis(timeout_ms as u64));
    Ok(None)
}

#[cfg(unix)]
fn poll_read_byte(timeout_ms: i32) -> io::Result<Option<u8>> {
    loop {
        let mut descriptor = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            return Ok(None);
        }
        break;
    }

    let mut byte = 0u8;
    let read = unsafe { libc::read(libc::STDIN_FILENO, (&mut byte as *mut u8).cast(), 1) };
    if read < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(None);
        }
        return Err(error);
    }
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "stdin closed while the dashboard was open",
        ));
    }
    Ok(Some(byte))
}

#[cfg(unix)]
pub(crate) fn terminal_size() -> (usize, usize) {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
    if result == 0 && size.ws_col > 0 && size.ws_row > 0 {
        (size.ws_col as usize, size.ws_row as usize)
    } else {
        (100, 30)
    }
}

#[cfg(not(unix))]
pub(crate) fn terminal_size() -> (usize, usize) {
    let width = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    let height = std::env::var("LINES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(30);
    (width, height)
}

#[cfg(unix)]
pub(crate) struct RawTerminal {
    original: libc::termios,
}

#[cfg(unix)]
impl RawTerminal {
    pub(crate) fn enter() -> io::Result<Self> {
        let mut original: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = original;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL | libc::BRKINT | libc::INPCK | libc::ISTRIP);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        print!("\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H");
        io::stdout().flush()?;
        Ok(Self { original })
    }
}

#[cfg(unix)]
impl Drop for RawTerminal {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &self.original);
        }
        print!("\x1b[?25h\x1b[?1049l");
        let _ = io::stdout().flush();
    }
}

/// Ask the terminal for SGR mouse reports so wheel events arrive as input
/// instead of cursor keys. Pair with `disable_mouse_reporting` on exit.
#[cfg(unix)]
pub(crate) fn enable_mouse_reporting() {
    print!("\x1b[?1000h\x1b[?1006h");
    let _ = io::stdout().flush();
}

#[cfg(unix)]
pub(crate) fn disable_mouse_reporting() {
    print!("\x1b[?1006l\x1b[?1000l");
    let _ = io::stdout().flush();
}

#[cfg(not(unix))]
pub(crate) fn enable_mouse_reporting() {}

#[cfg(not(unix))]
pub(crate) fn disable_mouse_reporting() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ensure_home;

    fn temp_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "miniagi-dashboard-{}-{}",
            std::process::id(),
            crate::utils::random_u32()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        ensure_home(&dir, false).unwrap();
        dir
    }

    #[test]
    fn fit_pads_and_truncates_visible_width() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 4), "abcd");
        let colored = "\x1b[31mred\x1b[0m";
        assert_eq!(visible_width(colored), 3);
        assert_eq!(visible_width(&fit(colored, 5)), 5);
    }

    #[test]
    fn snapshot_reads_seeded_home() {
        let home = temp_home();
        let snapshot = Snapshot::load(&home);
        assert!(snapshot.skills.len() >= 7);
        assert!(snapshot.tools.len() >= 48);
        assert!(snapshot.connectors.is_empty());
        assert_eq!(snapshot.due_triggers(), 0);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn frame_is_bounded_and_navigable() {
        let home = temp_home();
        let mut dashboard = Dashboard::new(&home, &home, 3);
        dashboard.color = false;
        let frame = dashboard.frame(100, 30);
        assert_eq!(frame.len(), 30);
        assert!(frame.iter().all(|line| visible_width(line) <= 100));
        assert!(frame[0].starts_with('┌'));
        assert!(frame[0].contains("MiniAGI Dashboard"), "{}", frame[0]);
        assert!(frame[29].starts_with('└'));

        assert!(dashboard.handle_key(Key::Char('3')));
        assert_eq!(dashboard.tab, 2);
        assert!(dashboard.handle_key(Key::Char('?')));
        assert!(dashboard.show_help);
        assert!(!dashboard.handle_key(Key::Char('q')));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn tiny_frames_do_not_panic_or_overflow() {
        let home = temp_home();
        let mut dashboard = Dashboard::new(&home, &home, 3);
        dashboard.color = false;
        let frame = dashboard.frame(40, 10);
        assert!(frame.len() <= 10);
        assert!(frame.iter().all(|line| visible_width(line) <= 40));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn sgr_mouse_wheel_reports_scroll_keys() {
        assert_eq!(parse_csi(b"<64;10;5M"), Key::ScrollUp);
        assert_eq!(parse_csi(b"<65;10;5M"), Key::ScrollDown);
        // Shift+wheel carries the Shift modifier bit (4).
        assert_eq!(parse_csi(b"<68;10;5M"), Key::ScrollUp);
        // Release events and plain clicks are not scroll keys.
        assert_eq!(parse_csi(b"<64;10;5m"), Key::Unknown);
        assert_eq!(parse_csi(b"<0;10;5M"), Key::Unknown);
        // Ordinary keys are unaffected.
        assert_eq!(parse_csi(b"5~"), Key::PageUp);
        assert_eq!(parse_csi(b"A"), Key::Up);
    }

    #[test]
    fn visible_width_is_cell_aware() {
        assert_eq!(visible_width("hello"), 5);
        // CJK ideographs occupy two terminal cells each.
        assert_eq!(visible_width("a你好b"), 6);
        assert_eq!(visible_width("😀"), 2);
        // Combining marks are zero-width.
        assert_eq!(visible_width("e\u{301}"), 1);
        // Tabs expand to the same 4 cells truncate_visible emits.
        assert_eq!(visible_width("a\tb"), 6);
        // ANSI styling does not count.
        assert_eq!(visible_width("\x1b[31m你好\x1b[0m"), 4);
        // ZWJ emoji sequences and flag pairs render as one glyph.
        assert_eq!(
            visible_width("\u{1F468}\u{200d}\u{1F469}\u{200d}\u{1F467}"),
            2
        );
        assert_eq!(visible_width("\u{1F1FA}\u{1F1F8}"), 2);
        // Skin-tone modifiers add no width.
        assert_eq!(visible_width("\u{1F44D}\u{1F3FD}"), 2);
    }

    #[test]
    fn truncate_visible_never_splits_a_wide_char() {
        assert_eq!(truncate_visible("ab你c", 3), "ab");
        assert_eq!(truncate_visible("ab你c", 4), "ab你");
        assert_eq!(truncate_visible("ab你c", 5), "ab你c");
        assert_eq!(fit("a你", 4), "a你 ");
        assert_eq!(
            truncate_visible("\x1b[31mab你c\x1b[0m", 3),
            "\x1b[31mab\x1b[0m"
        );
    }
}
