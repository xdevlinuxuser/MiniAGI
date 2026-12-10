# MiniAGI

**By XDev (formerly known as Nivein Amarakoon).**

A minimal, self-improving personal AI agent with **full access to your computer**, written in Rust.

MiniAGI is an operator: it reads and writes files, runs shell
commands, searches the web, **sees images and screenshots**, controls the mouse and
keyboard, delegates subtasks, remembers durable facts, writes its own
skills, and works autonomously toward goals. It is kept deliberately compact and
dependency-light.

```
you> profile this machine, install ripgrep if missing, and save what you learned

→ bash       uname -a && nproc && free -h
  ✓ bash     exit_code: 0
→ read       /etc/os-release
  ✓ read     File: /etc/os-release (12 lines, 378 B)
→ bash       command -v rg || sudo apt-get install -y ripgrep
  ✓ bash     exit_code: 0
→ remember   {"text":"Host: Ubuntu 24.04, 16 cores, 32 GB RAM. ripgrep at /usr/bin/rg.","tags":["machine"]}
  ✓ remember Remembered m-...
→ learn      {"kind":"skill","name":"profile-linux-host",...}
  ✓ learn    Saved skill 'profile-linux-host'

Done. This is an Ubuntu 24.04 host with 16 cores and 32 GB RAM. ripgrep was already installed.
```

## Why it is different

- **Rust, single binary.** No Python runtime, no virtualenv, no Node.
- **Full PC access.** The `bash` tool is not sandboxed. Permissions are configurable.
- **Eyes and hands.** It can open image files, capture the screen, and control the
  mouse and keyboard through the local desktop session.
- **Self-improving.** It writes long-term memory, goals, lessons, and reusable skills that
  are injected into future sessions. Reflection runs automatically after tool-using sessions.
  Memory is layered, skills are versioned with measured reliability, and reflection merges
  near-duplicates instead of piling them up.
- **Environment-aware.** A persistent world model records hardware, disks, processes,
  services, installed tools, git state, and the working directory. A capability graph turns
  that into an honest "can I actually do this?" report before work starts.
- **Durable plans.** Multi-turn work is tracked in `state/plans.json`, so an interrupted
  run resumes at the next verified step instead of starting over.
- **Background autonomy.** `miniagi watch` drains a durable trigger queue and open goals,
  so the agent can schedule follow-up work for later or react to prompts queued by other
  processes.
- **Honest self-evaluation.** `miniagi eval` exercises the real memory, plan, skill, tool,
  and world-model paths in throwaway directories and logs the result.
- **Small and legible.** Around 16k lines of straightforward Rust across 27 top-level modules.
- **Provider agnostic.** 40+ providers and aliases: OpenAI, Anthropic, Gemini,
  ChatGPT/Codex, OpenRouter, xAI, DeepSeek, Qwen, Kimi, Z.AI, MiniMax, Kilo Code,
  OpenCode Zen/Go, Ollama, and any OpenAI-compatible endpoint.
- **First-run wizard.** `miniagi setup` (also offered on first launch) picks a provider,
  stores a key or imports an existing CLI login, syncs the model list, and selects a default.
- **Offline demo.** `miniagi demo` runs the full tool loop with a scripted mock model, so you
  can verify the installation without any API key.

## Install

### Quick Install (One-line)

You can install MiniAGI directly with `curl`. The installer resolves the newest
GitHub release, verifies its SHA-256 checksum when one is published, and installs
the precompiled binary to `~/.local/bin`:

```bash
curl -sSf https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash
```

Pin a version with `MINIAGI_VERSION=v2.0.0` or change the destination with
`MINIAGI_INSTALL_DIR="$HOME/bin"`.

### Manual Install

Requires Rust 1.75+ and a C toolchain (`cc`, `ar`). On very small Linux images that ship
`llvm-ar` but not `ar`, this repository's `.cargo/config.toml` points `AR` at
`scripts/ar.sh`, which prefers GNU `ar` and falls back to `llvm-ar`.

```bash
git clone https://github.com/xdevlinuxuser/MiniAGI.git MiniAGI
cd MiniAGI
cargo build --release
install -m 755 target/release/miniagi ~/.local/bin/miniagi
```

Then initialize the agent home:

```bash
miniagi init
```

This creates `~/.miniagi`:

| Path | Purpose |
| --- | --- |
| `SOUL.md` | Identity, values, and style |
| `AGENTS.md` | Operational rules and safety discipline |
| `SECRETS.md` | Credentials (`KEY=VALUE`, `chmod 600`, never overwritten) |
| `MEMORY.md` + `memory.jsonl` | Long-term memory (human-readable + source of truth) |
| `GOALS.md` | Persistent goals used by autopilot |
| `SKILLS/` | Procedural knowledge, one `SKILL.md` per skill, with `versions/` and `stats.json` |
| `sessions/` | Full transcripts and metadata |
| `state/` | `world.json`, `plans.json`, and the `triggers/` queue |
| `screenshots/` | Screen captures requested by the model |
| `input_history.txt` | Up/down arrow history for the chat prompt |
| `logs/` | `audit.jsonl`, `reflections.jsonl`, `dreams.jsonl`, `skill_runs.jsonl`, `evaluations.jsonl`, `triggers.jsonl` |
| `config.json` | Runtime configuration |
| `DREAMS.md` | Consolidated insights from offline reflection |

Override the location with `--home <path>` or `MINIAGI_HOME=<path>`.

## Configure a model

The easiest path is the setup wizard. On a first `miniagi init` (or the first `miniagi`
when no provider is configured) MiniAGI offers the interactive wizard; you can also run it
explicitly:

```bash
miniagi setup                       # interactive picker
miniagi setup --provider gemini --api-key "$GEMINI_API_KEY"
miniagi setup --provider openai-codex   # imports ~/.codex/auth.json if present
miniagi setup --provider ollama --model llama3.2
```

The wizard:

1. lists providers and their credential variables,
2. accepts a key or imports a token from an existing CLI login,
3. discovers models (`/models`, Gemini, Anthropic, or Ollama) and caches them,
4. asks for the default model and writes `config.json`.

Every flag makes it scriptable, e.g. `miniagi setup --provider openrouter
--api-key "$OPENROUTER_API_KEY" --model openai/gpt-4.1-mini --no-sync`.

### Providers

`miniagi providers` prints the full catalog. A few highlights:

| Provider id | Aliases | Credential |
| --- | --- | --- |
| `openai` | `gpt` | `OPENAI_API_KEY` |
| `anthropic` | `claude`, `claude-code` | `ANTHROPIC_API_KEY` |
| `gemini` | `google`, `antigravity`, `aistudio` | `GEMINI_API_KEY` |
| `openai-codex` | `chatgpt`, `codex` | OAuth via `~/.codex/auth.json` |
| `openrouter` | — | `OPENROUTER_API_KEY` |
| `xai` | `grok` | `XAI_API_KEY` |
| `deepseek` | — | `DEEPSEEK_API_KEY` |
| `zai` | `glm`, `zhipu` | `GLM_API_KEY` / `ZAI_API_KEY` |
| `kimi` | `moonshot` | `KIMI_API_KEY` |
| `alibaba` | `qwen`, `dashscope` | `DASHSCOPE_API_KEY` |
| `minimax` | — | `MINIMAX_API_KEY` |
| `kilocode` | `kilo`, `kilo-code` | `KILOCODE_API_KEY` |
| `opencode-zen` | `opencode`, `zen` | `OPENCODE_ZEN_API_KEY` |
| `opencode-go` | `go` | `OPENCODE_GO_API_KEY` |
| `nvidia`, `huggingface`, `vercel`, `fireworks`, `novita`, `nous`, ... | see `miniagi providers` | provider-specific |
| `ollama`, `lmstudio` | — | none (local) |
| `custom` | `local`, `vllm`, `llamacpp` | optional `MINIAGI_API_KEY` |

You can still edit `~/.miniagi/SECRETS.md` directly and pass flags at any time:

```bash
miniagi --provider gemini --model gemini-3.5-flash-lite
miniagi --provider custom --base-url http://localhost:8000/v1 --model my-model
```

`auto` (the default) picks the first provider with a credential in `SECRETS.md`, then a
local Ollama or LM Studio.

### Models and auth

```bash
miniagi models list [provider]      # detailed model view (cached or fallback)
miniagi models sync [provider]      # fetch and cache from the provider
miniagi auth status                 # which providers have credentials
miniagi auth import openai-codex    # where a CLI token would be imported from
```

Model lists are cached in `~/.miniagi/models_cache.json`. When a list endpoint is absent
or unreachable, the catalog's static fallback is used, so offline use still works.
Inside chat, `/models` shows the same detailed view for the current provider, and
`/models sync` refreshes it.
Imported OAuth tokens are used as bearer tokens; MiniAGI does not run refresh flows — rerun
the official CLI (e.g. `codex login`) to refresh an expired token.

Credentials are also imported from existing CLI logins when present:

- `~/.codex/auth.json` (Codex/ChatGPT)
- `~/.gemini/oauth_creds.json` and Antigravity's `antigravity-oauth-token`
- `~/.qwen/oauth_creds.json`, `~/.claude/.credentials.json`, `~/.xai/auth.json`
- `~/.hermes/auth.json` (any provider Hermes already authenticated, e.g. Nous)

`auto` detection checks `SECRETS.md`/environment first, then these files, then local Ollama
or LM Studio. That means an existing Hermes or Codex login can be reused with no extra setup.

Verify everything with:

```bash
miniagi doctor
miniagi doctor --ping    # sends a tiny model request
```

No key yet? Run the offline demo:

```bash
miniagi demo
```

## Use

```bash
miniagi                         # interactive chat (default command)
miniagi run "summarize this repo and update README"
miniagi run - < prompt.md       # read the prompt from stdin
miniagi chat --continue         # resume the latest session
miniagi chat --session <id>     # resume a specific session

miniagi tools                   # list all tools
miniagi setup                   # provider wizard
miniagi providers               # full provider catalog
miniagi models list             # models for the configured provider
miniagi models sync             # refresh the model cache
miniagi auth status             # show configured credentials
miniagi memory list
miniagi memory search rust
miniagi memory add "Prefers small diffs" --tags user,style --importance 5
miniagi skills list
miniagi skills show deploy
miniagi goals add "Ship the v0.2 release"
miniagi goals list
miniagi world                    # environment snapshot
miniagi world refresh            # recapture and report changes
miniagi capabilities             # what this machine can actually do
miniagi plans list               # durable multi-turn plans
miniagi plans show <id>
miniagi triggers list            # queued follow-up work
miniagi triggers add "check the deploy" --in-seconds 600
miniagi watch --goals            # drain triggers and open goals
miniagi sessions list
miniagi sessions show <id>
miniagi config show
miniagi config set model gpt-4.1-mini
miniagi dream                   # consolidate memory into insights and skills
miniagi eval                    # honest self-checks in throwaway stores
miniagi eval --ping             # also test the model provider
miniagi autopilot --goal "Set up CI" --cycles 3
```

### Interactive commands

`/help [command]`, `/new`, `/resume <id>`, `/sessions`, `/session`, `/stats`,
`/last [n]`, `/search <text>`, `/retry`, `/undo`, `/compact`,
`/tools`, `/memory [query]`, `/skills [name]`, `/goals`, `/goal add <text>`,
`/set <key> <value>`, `/mode full|ask|readonly`,
`/model <name>`, `/models [sync] [provider]`, `/provider <name>`, `/cwd <path>`,
`/reflect`, `/dream`, `/doctor`, `/init`, `/quit`.

`/set` changes `model`, `provider`, `mode`, or `cwd` in one place; `/model`,
`/provider`, `/mode`, and `/cwd` remain as shortcuts. Run `/help <command>` for
usage details, or `/help` alone for the full list.

Press **Ctrl+C** while the model is responding to cancel that response and
return to the prompt. Press it twice while idle to exit the chat. Use the **up and
down arrow keys** at the prompt to walk through earlier inputs; history is saved in
`<home>/input_history.txt`.

### Default skills

New homes include starter skills. Existing homes get any that are missing, and
your edits are never overwritten.

| Skill | Use it for |
| --- | --- |
| `setup-miniagi` | Set itself up: provider, credentials, config, first run |
| `install-software` | Install packages with `moss`, `apt`, `dnf`, `pacman`, `zypper`, or `brew` |
| `system-diagnostics` | Check disk, memory, CPU, logs, services, and network health |
| `desktop-control` | Take screenshots and control the mouse and keyboard safely |
| `git-release` | Commit, tag, publish, and verify a GitHub release |
| `web-research` | Search current information, cross-check sources, and cite URLs |
| `build-and-test-rust` | Build, test, lint, and ship a Rust project |

## Tools

| Tool | What it does |
| --- | --- |
| `bash` | Run a shell command with a timeout and captured output |
| `read` | Read files with line numbers, list directories, or attach an image (PNG/JPEG/WEBP/GIF/BMP) for vision models |
| `write` | Write a file and create parent directories |
| `edit` | Exact-text replacement with ambiguity protection |
| `list` | Directory listing with sizes |
| `glob` | Find files by pattern, newest first |
| `grep` | Regex/literal content search with include filters |
| `screenshot` | Capture the screen and attach it to the conversation |
| `computer` | Move/click/scroll the mouse and type or press keys |
| `webfetch` | Fetch a URL and convert HTML to readable text |
| `websearch` | Tavily, Brave, Serper, or DuckDuckGo fallback |
| `task` | Delegate one subtask, or run up to eight role-scoped subtasks in parallel |
| `todo` | Maintain a working plan for the session |
| `plan` | Create and resume durable plans that survive restarts |
| `schedule` | Queue prompt-driven follow-up work for `miniagi watch` |
| `world` | Inspect or refresh the hardware, process, network, service, git, and directory model |
| `capability` | Report which capabilities are actually available on this machine |
| `remember` / `recall` / `forget` | Layered long-term memory management (episodic, semantic, procedural, reflective, working) |
| `skill` / `learn` | Load procedures, record measured outcomes, inspect versions; save skills, lessons, insights |
| `goal` | Read/update `GOALS.md` during autonomous work |

Image files are read directly by `read`; screenshots use `grim` (Wayland) or
`scrot`/`gnome-screenshot`/`spectacle`/ImageMagick (X11) and `screencapture` on
macOS. `computer` uses `xdotool` on X11 or `ydotool` on Wayland. Install whichever
utility matches your session; missing utilities produce a clear error instead of
silently failing.

Tool output is truncated, non-image binary files are refused, and secret values are redacted before
anything is added to the transcript.

## World model, capabilities, and plans

The world model is a cached snapshot of the machine: host and OS, CPU and memory, disks,
top processes, network interfaces, listening services, installed tools, git branch and
dirty state, and the current directory contents. It is captured from local commands,
stored in `state/world.json`, refreshed when older than `world_ttl`, and diffed on refresh
so the agent can notice what changed. The `world` tool exposes focused views and an
explicit `refresh`.

The capability graph combines the tool registry, the world snapshot, and whether a
graphical session exists. A capability is only "available" when every required piece is
present, so the agent can say "no desktop control here because `xdotool` is missing"
instead of discovering that halfway through a task. Inspect it with `miniagi capabilities`
or the `capability` tool.

Durable plans live in `state/plans.json`. A plan has an objective, ordered steps, each
step's status, result, verification evidence, and attempt count. `miniagi plans` and the
`plan` tool create, resume, update, pause, and close them. Autopilot reuses the open plan
for a goal, which makes interrupted autonomous work resumable rather than restartable.

Scheduled work lives in `state/triggers/`. The `schedule` tool and `miniagi triggers` queue
a prompt with an optional due time; `miniagi watch` runs each due prompt in a fresh session
and removes it on success. Failed triggers are retried up to three times and then moved to
`state/triggers/failed/`, so a broken trigger cannot spin forever. With `--goals`, watch
also works on open `GOALS.md` goals when no trigger is due. Run it under `nohup`, systemd,
or a terminal multiplexer for long-lived background autonomy.

`miniagi eval` runs the real stores in temporary directories, checks the tool registry and
world model, and appends a JSON record to `logs/evaluations.jsonl`. It exits nonzero when
a check fails, so it is safe to use in CI. It runs offline without a configured provider;
`--ping` additionally sends a tiny model request.

## Permissions and safety

MiniAGI has real access to your machine. Choose the mode deliberately:

- `full` (default): all tools run without prompting.
- `ask`: mutating tools prompt `y` / `n` / `always`; dangerous patterns are highlighted.
- `readonly`: mutating tools are blocked entirely.

Dangerous command patterns (`rm -rf`, `mkfs`, `dd of=/dev/...`, shutdown, fork bombs,
`curl | sh`, `git reset --hard`, ...) are detected and highlighted. Every tool call is
appended to `~/.miniagi/logs/audit.jsonl` with timestamp, mode, arguments preview, and
allow/deny result. `SECRETS.md` is forced to `0600`; values are exposed to tool
subprocesses as environment variables and redacted from tool output and model input.

None of this is a sandbox. Review `AGENTS.md`, use `ask` mode for unfamiliar work, and
back up important data.

## Self-improvement loop

1. **Session** — the agent plans with `todo`, acts with tools, and verifies results.
   Long-running work also gets a durable `plan` with per-step results and verification.
2. **Reflection** — after a session that used tools, a second model call extracts durable
   facts, lessons, at most one skill, and follow-up goals. Facts go to the semantic layer,
   lessons to the reflective layer; near-duplicates are merged. A summary is written to
   `logs/reflections.jsonl`.
3. **Dream** — `miniagi dream` reviews recent memories, finds non-obvious connections,
   writes insights, consolidates duplicates, prunes stale memories, and can create new skills.
4. **Autopilot** — `miniagi autopilot` picks the first open goal, resumes or creates its
   durable plan, runs a session with a larger step budget, and asks the agent to mark the
   goal done only after verifying it.
5. **Watch** — `miniagi watch` polls the trigger queue, runs due follow-ups, and optionally
   picks up open goals. The agent can enqueue its own follow-up with the `schedule` tool.
6. **Evaluation** — `miniagi eval` runs real round-trips through memory, plans, skills, the
   tool registry, and the world model. Failures are reported, never papered over.
7. **Metabolism** — `SOUL.md`, `AGENTS.md`, memory, skills, goals, active plans, the world
   model, and the capability graph are injected into every session's system prompt.

Disable step 2 per run with `--no-reflect` or in `config.json` with `"auto_reflect": false`.

## Configuration

`~/.miniagi/config.json` (all keys optional):

| Key | Default | Meaning |
| --- | --- | --- |
| `provider` | `"auto"` | `auto`, or any provider id from `miniagi providers` |
| `model` | `null` | Model name override |
| `base_url` | `null` | OpenAI-compatible base URL |
| `temperature` | `0.7` | Sampling temperature (advisory) |
| `max_tokens` | `4096` | Default completion budget |
| `max_steps` | `40` | Tool/model steps per request |
| `max_context_messages` | `60` | Transcript compaction threshold |
| `permission_mode` | `"full"` | `full`, `ask`, `readonly` |
| `auto_reflect` | `true` | Learn after tool-using sessions |
| `shell_timeout` | `120` | Default bash timeout in seconds |
| `max_tool_output` | `30000` | Tool output character cap |
| `http_timeout` | `120` | HTTP request timeout in seconds (model calls and web) |
| `websearch_provider` | `"auto"` | `auto`, `tavily`, `brave`, `serper`, `duckduckgo` |
| `autonomy_steps` | `20` | Steps per autopilot cycle |
| `world_ttl` | `300` | Seconds before the world model is recaptured automatically |

Environment overrides: `MINIAGI_HOME`, `MINIAGI_PROVIDER`, `MINIAGI_MODEL`,
`MINIAGI_BASE_URL`.

## Architecture

```
src/
  main.rs         thin entry point
  cli.rs          clap commands, chat loop, autopilot, watch, demo
  app.rs          shared runtime state
  agent.rs        model/tool loop, events, compaction, reflection hook
  llm.rs          Provider trait, OpenAI-compatible, Anthropic, Codex Responses, Mock, detection
  providers.rs    canonical provider catalog: ids, aliases, transports, env vars, models
  auth.rs         credential resolution and CLI token imports
  models.rs       model discovery, static fallbacks, cache
  onboarding.rs   first-run wizard and scripted setup
  prompt.rs       system prompt assembly, including world, plans, and capabilities
  tools/          base trait + bash/files/search/web/desktop/task/todo/memory/skill/goal/world/plan/schedule/capability
  permissions.rs  modes, dangerous patterns, audit log
  world.rs        persistent environment snapshot, diffs, and prompt block
  capabilities.rs derived capability graph from tools, commands, and session type
  plan.rs         durable execution plans with per-step results and verification
  triggers.rs     durable follow-up queue with due times, retries, and quarantine
  evaluate.rs     isolated self-checks for memory, plans, skills, tools, and world
  memory.rs       layered JSONL store, near-duplicate merging, relevance scoring, MEMORY.md
  skills.rs       SKILL.md frontmatter, version archive, and measured reliability stats
  goals.rs        GOALS.md checkbox parser/editor
  learning.rs     reflection and dream consolidation
  session.rs      transcripts, metadata, todos, session store
  config.rs       config, home initialization, embedded templates
  secrets.rs      KEY=VALUE parsing, env exposure, redaction
  utils.rs        atomic writes, JSONL, paths, truncation, tokenization
  ui.rs           terminal output and event rendering
tests/agent.rs    integration tests for the loop, tools, permissions, persistence
```

The `task` tool spawns child `Agent`s with ephemeral sessions and the same tools, memory,
and skills. Pass one `prompt` or a `tasks` array to run up to eight children in parallel.
Each child can take a role — `explore`, `implement`, `review`, or `verify` — that adds
focused instructions. Depth is capped to prevent runaway delegation.

## Development

```bash
cargo fmt
cargo test
cargo build --release
cargo run -- demo
```

The demo uses `MockProvider`, so it needs no network or credentials.

## License

MIT
