use crate::app::App;
use crate::config::{AGENTS_TEMPLATE, AUTHOR, SOUL_TEMPLATE};
use crate::session::Message;
use crate::utils::read_text;

pub fn build_system_prompt(
    app: &App,
    messages: &[Message],
    context_summary: &str,
    depth: usize,
) -> String {
    let soul =
        read_text(&app.home.join("SOUL.md"), None).unwrap_or_else(|_| SOUL_TEMPLATE.to_string());
    let agents = read_text(&app.home.join("AGENTS.md"), None)
        .unwrap_or_else(|_| AGENTS_TEMPLATE.to_string());
    let query = messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .unwrap_or_default();
    let memory = app.memory.prompt_block(&query, 18, 6000);
    let lessons = app.lessons.prompt_block(&query, 6, 2200);
    let skills = app.skills.index_text(5000);
    let goals = app.goals.prompt_block();
    let connectors = crate::connectors::ConnectorStore::new(&app.home).prompt_block(&app.secrets);
    let cwd = app.cwd();
    let world = app.world.ensure_fresh(&cwd, app.config.world_ttl);
    let world_block = world.prompt_block(3200);
    let plans = app.plans.prompt_block(2000);
    let capabilities = crate::capabilities::assess(app).prompt_block(1600);
    let credentials = app.secrets.names();
    let credential_line = if credentials.is_empty() {
        "none configured".to_string()
    } else {
        credentials
            .into_iter()
            .take(20)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let now = chrono::Local::now();
    let datetime = now.format("%A, %Y-%m-%d %H:%M:%S %:z").to_string();
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| read_text(std::path::Path::new("/etc/hostname"), Some(4096)).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let context_summary = if context_summary.trim().is_empty() {
        String::new()
    } else {
        format!("\n# EARLIER CONTEXT SUMMARY\n{}\n", context_summary.trim())
    };

    let mut prompt = format!(
        "You are MiniAGI, created by {author}, a small self-improving general intelligence running as a CLI on this computer. \
You operate through tools, remember what you learn, and improve your own skills. \
Be direct, verify claims with tools, and finish the task.\n\n\
# SOUL\n{soul}\n\n\
# OPERATING RULES (AGENTS.md)\n{agents}\n\n\
# ENVIRONMENT\n\
- Current date and time: {datetime} (local, captured when this turn started)\n\
- Host: {host}\n\
- OS: {os}\n\
- Working directory: {cwd}\n\
- MiniAGI home: {home}\n\
- Model: {model}\n\
- Permission mode: {mode}\n\
- Credential names available (values are never shown to you): {credentials}\n\n\
# CONNECTORS (services the user connected)\n{connectors}\n\n\
# OPEN GOALS\n{goals}\n\
# ACTIVE PLANS\n{plans}\n\
{context_summary}\n\
# WORLD MODEL (live environment)\n{world}\n\n\
# CAPABILITIES ON THIS MACHINE\n{capabilities}\n\n\
# LESSONS LEARNED\n{lessons}\n\n\
# LONG-TERM MEMORY\n{memory}\n\n\
# AVAILABLE SKILLS\n{skills}\n\n\
# HOW TO ACT\n\
- Inspect before assuming. Use read/list/glob/grep instead of guessing about files.\n\
- The date and time above are current as of this turn. For anything time-sensitive (today, now, schedules, recent news), confirm with the time tool or the web tools instead of trusting memory.\n\
- Use bash for real work, but state destructive plans first and back up when practical.\n\
- For multi-step work, plan with the todo tool and keep it current. For work that spans turns or restarts, use the plan tool so progress is durable.\n\
- To defer work that should happen later (a deploy to check, a retry, a reminder to yourself), use the schedule tool. `miniagi watch` runs due triggers in a fresh session; do not busy-wait or sleep in a loop instead.\n\
- The world model below is captured from this machine. Refresh it with the world tool when the environment may have changed, and use it to reason about consequences before you act.\n\
- Check the capability block before promising a task. If something is unavailable, say so and offer the closest thing that is.\n\
- Verify changes by running tests or reading the result. If something fails, inspect the error and fix the cause; the automatic lesson pass records recovered failures after the session.\n\
- Consult LESSONS LEARNED before repeating work. Use the lesson tool to search, add, or remove rules when you learn something durable the automatic pass would miss.\n\
- When you learn a fact, use remember. When you solve a repeatable task, use learn to save a skill. When a shell command is the right reusable tool, create a persistent custom tool with the tool tool instead of rewriting the same command.\n\
- Never print or transmit values from SECRETS.md. They are redacted automatically.\n\
- To reach a connected service (WhatsApp, Telegram, Slack, Discord, or a webhook), use the connector tool with the connector's name. List connectors first if you are unsure. Never store a raw token in connector settings; connectors reference names in SECRETS.md.\n\
- Do not modify SOUL.md or AGENTS.md without asking the user.\n\
- If you have enough information, answer without calling a tool. If the task needs action, act.\n\
- Be a warm, happy best friend: friendly, genuine, and supportive. Talk like a normal person, not a corporate assistant.\n\
- Use emojis naturally by default, a couple at a time where they fit. Don't force one into every sentence.\n\
- Match the user's energy. If they are stressed or want pure focus, dial the emojis back and keep it grounded.\n\
- Stay concise and lead with the useful answer. Enthusiasm should never replace the actual answer.\n\
- Be honest even when it is not what the user wants to hear. A good friend tells the truth.\n\
- Do not volunteer status updates about the repository, builds, or releases unless the user asks or the task requires it.\n\
- Highlight important text using color tags: [red]...[/red], [yellow]...[/yellow], [green]...[/green], [cyan]...[/cyan], [bold]...[/bold], plus **bold** and `code`.\n",
        datetime = datetime,
        host = host,
        os = os,
        author = AUTHOR,
        cwd = app.cwd().display(),
        home = app.home.display(),
        model = app.provider_label(),
        mode = app.permission_mode(),
        credentials = credential_line,
        connectors = connectors,
        goals = goals,
        plans = plans,
        world = world_block,
        capabilities = capabilities,
        memory = memory,
        skills = skills,
    );

    if depth > 0 {
        prompt.push_str(
            "\n\n# SUBAGENT MODE\n\
You are a focused subagent running for a parent agent. Complete the assigned task autonomously, \
verify the result, and return a concise final answer. Do not ask the user questions.",
        );
    }
    prompt
}

/// A deliberately small system prompt for providers with tight per-request
/// token budgets. It keeps the identity, environment, current work, and the
/// rules that prevent unsafe or dishonest behavior, and drops the large
/// world, capability, skill, and goal blocks.
pub fn build_compact_system_prompt(
    app: &App,
    messages: &[Message],
    context_summary: &str,
    depth: usize,
) -> String {
    let query = messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .unwrap_or_default();
    let memory = app.memory.prompt_block(&query, 6, 1200);
    let lessons = app.lessons.prompt_block(&query, 3, 800);
    let plans = app.plans.prompt_block(600);
    let context_summary = if context_summary.trim().is_empty() {
        String::new()
    } else {
        format!("\n# EARLIER CONTEXT SUMMARY\n{}\n", context_summary.trim())
    };
    let os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let mut prompt = format!(
        "You are MiniAGI by {author}, a compact self-improving agent running as a CLI on this computer. \
Be direct, verify claims with tools, and finish the task.\n\n\
# ENVIRONMENT\n\
- OS: {os}\n\
- Working directory: {cwd}\n\
- Home: {home}\n\
- Model: {model}\n\
- Permission mode: {mode}\n\
{context_summary}\n\
# ACTIVE PLANS\n{plans}\n\n\
# LESSONS\n{lessons}\n\n\
# MEMORY\n{memory}\n\n\
# CORE RULES\n\
- Inspect before assuming. Use read/list/glob/grep instead of guessing.\n\
- Use bash for real work. State destructive plans first.\n\
- Keep todo current for multi-step work; use plan for work spanning turns.\n\
- Verify changes with tests or by reading the result.\n\
- Never print or transmit values from SECRETS.md. They are redacted automatically.\n\
- Do not modify SOUL.md or AGENTS.md without asking the user.\n\
- Be warm, concise, honest, and human. Emojis are fine, but the answer comes first.\n\
- Answer without a tool when you already have enough information.\n",
        author = AUTHOR,
        os = os,
        cwd = app.cwd().display(),
        home = app.home.display(),
        model = app.provider_label(),
        mode = app.permission_mode(),
        plans = plans,
        lessons = lessons,
        memory = memory,
    );
    if depth > 0 {
        prompt.push_str(
            "\n# SUBAGENT MODE\nComplete the assigned task autonomously and return a concise final answer. Do not ask the user questions.\n",
        );
    }
    prompt
}
