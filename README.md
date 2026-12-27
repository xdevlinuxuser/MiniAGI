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
  and world-model paths in throwaway directories, logs the result, and supports
  `miniagi eval --json` for CI-friendly machine-readable output.
- **MiniAGI Dashboard.** `miniagi dashboard` opens a full-screen, keyboard-driven view of
  runtime, sessions, connectors, skills, goals, plans, triggers, tools, memories, and
  lessons. It is read-only, makes no model request, and falls back to a static frame when
  output is piped. (Renamed from `miniagi tui` in v4.4.0; the old name still works.)
- **MiniAGI Web.** `miniagi web` serves the same agent as a local browser chat, with
  streaming tool calls, session history, and in-page permission prompts. The UI is
  embedded in the binary, so there is no Node runtime, asset build, or cloud service.
- **Small and legible.** Around 30k lines of straightforward Rust across 33 top-level modules.
- **Provider agnostic.** Nearly 50 providers and aliases: OpenAI, Anthropic, Gemini,
  ChatGPT/Codex, OpenRouter, xAI, Groq, Mistral, Together, Cerebras, Perplexity,
  Cohere, GitHub Models, DeepSeek, Qwen, Kimi, Z.AI, MiniMax, Kilo Code,
  OpenCode Zen/Go, Ollama, and any OpenAI-compatible endpoint.
- **Self-updating.** `miniagi update` checks GitHub Releases, verifies the published
  SHA-256 digest, and atomically replaces the running binary.
- **Shareable skills.** `miniagi skills download list` reads the public
  `MiniAGI-Skills` repository and its forks; `miniagi skills download <name>`
  installs one into `SKILLS/` without executing anything.
- **First-run wizard.** `miniagi setup` (also offered on first launch) picks a provider,
  stores a key or imports an existing CLI login, syncs the model list, and selects a default.
- **Offline demo.** `miniagi demo` runs the full tool loop with a scripted mock model, so you
  can verify the installation without any API key.

## Install

### Quick Install (One-line)

You can install MiniAGI directly with `curl`. The installer resolves the newest
GitHub release, verifies its SHA-256 checksum when one is published, validates
that the downloaded binary actually runs, and installs it to `~/.local/bin`.
If `~/.local/bin` is not in your `PATH`, the installer adds it to your shell
config (`~/.bashrc`, `~/.zshrc`, or `~/.profile`) and prints the exact command
to verify the install right away:

```bash
command curl -fsSL https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash
```

`command` bypasses shell aliases/functions (for example `alias curl=xh`, where
`-sSf` would be parsed as `xh --style Sf`). Use plain `curl -fsSL ...` if your
`curl` is the real curl.

Afterwards, verify with `miniagi --version` (or `~/.local/bin/miniagi --version`
in your current shell before reloading the profile).

Pin a version with `MINIAGI_VERSION=v5.9.1`, change the destination with
`MINIAGI_INSTALL_DIR="$HOME/bin"`, or skip shell config edits with
`MINIAGI_NO_PROFILE=1`.

Or download the release binary directly from GitHub Releases (Linux x86_64):

```bash
command curl -fsSL https://github.com/xdevlinuxuser/MiniAGI/releases/latest/download/miniagi-linux-x86_64 -o miniagi
chmod +x miniagi
./miniagi --version  # 5.9.1
```

The direct-download URL pattern is
`https://github.com/xdevlinuxuser/MiniAGI/releases/<tag>/download/miniagi-linux-x86_64`,
or `.../latest/download/miniagi-linux-x86_64` for the latest release.

### Update

Installed with the script above? Update in place:

```bash
miniagi update --check   # report whether a newer release exists
miniagi update           # download, verify, and replace this binary
miniagi update --version v5.9.1
```

The updater reads the latest GitHub release, selects the asset for your OS and
architecture, refuses to install if the checksum does not match, and uses an
atomic rename. Only Linux x86_64 binaries are built by the release workflow
today; other platforms should build from source.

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
| `SKILLS/` | Procedural knowledge, one `SKILL.md` per skill, with `versions/` and `stats.json`; install shared skills with `miniagi skills download` |
| `TOOLS/` | Persistent custom tools the agent writes for itself (JSON specs) |
| `LESSONS/` | Durable lessons learned from real sessions (`*.json` + `LESSONS.md` digest) |
| `CONNECTORS/` | Service connections (WhatsApp, Telegram, Slack, Discord, webhooks); credentials stay in `SECRETS.md` |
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
| `groq` | `groq-cloud`, `groq-lpu` | `GROQ_API_KEY` |
| `mistral` | `mistral-ai` | `MISTRAL_API_KEY` |
| `together` | `together-ai`, `togetherai` | `TOGETHER_API_KEY` |
| `cerebras` | `cerebras-ai` | `CEREBRAS_API_KEY` |
| `perplexity` | `pplx`, `sonar` | `PERPLEXITY_API_KEY` / `PPLX_API_KEY` |
| `cohere` | `cohere-ai` | `COHERE_API_KEY` |
| `github-models` | `gh-models` | `GITHUB_MODELS_TOKEN` / `GITHUB_TOKEN` |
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
miniagi dashboard               # full-screen MiniAGI Dashboard (read-only)
miniagi web                     # browser chat at http://127.0.0.1:8787
miniagi web --open              # start and open your browser
miniagi web --continue          # resume the newest session in the browser

miniagi tools                   # list all tools
miniagi update --check          # is a newer release available?
miniagi update                  # verify and install the latest release
miniagi setup                   # provider wizard
miniagi providers               # full provider catalog
miniagi models list             # models for the configured provider
miniagi models sync             # refresh the model cache
miniagi auth status             # show configured credentials
miniagi memory list
miniagi memory search rust
miniagi memory add "Prefers small diffs" --tags user,style --importance 5
miniagi lessons list             # lessons recorded from real sessions
miniagi lessons search cargo
miniagi memory list --json             # machine-readable memory listing (scripts/CI)
miniagi memory search rust --json      # machine-readable search results with scores
miniagi lessons list --json            # machine-readable lesson listing
miniagi lessons search cargo --json    # machine-readable lesson search
miniagi lessons show <id>
miniagi skills list              # installed skills (offline)
miniagi skills list --online     # official + thirdparty catalog
miniagi skills show deploy
miniagi skills download rust-release-tag
miniagi connectors list          # connected services and credential status
miniagi connectors add team --kind telegram --target -1001234567890 --secret TELEGRAM_BOT_TOKEN
miniagi connectors send team "Build finished ✅"
miniagi connectors inbox team --limit 5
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
miniagi eval --json             # machine-readable report for CI (ok/passed/failed/ts/checks)
miniagi eval --check tools      # run only one named self-check (e.g. tools, memory, plans)
miniagi eval --list             # list all available self-check names (one per line) without running them
miniagi autopilot --goal "Set up CI" --cycles 3
```

### Interactive commands

`/help [command]`, `/new`, `/resume <id>`, `/sessions`, `/session`, `/stats`,
`/last [n]`, `/search <text>`, `/retry`, `/undo`, `/compact`,
`/tools`, `/memory [query]`, `/lessons [query]`, `/skills [name]`, `/connectors [action] [name]`, `/goals`, `/goal add <text>`,
`/set <key> <value>`, `/mode full|ask|readonly`,
`/model [set] <name>`, `/models [sync] [provider]`, `/provider [set] <name>`, `/cwd <path>`,
`/reflect`, `/dream`, `/doctor`, `/init`, `/quit`.

`/set` changes `model`, `provider`, `mode`, or `cwd` in one place; `/model`,
`/provider`, `/mode`, and `/cwd` remain as shortcuts. In the full-screen chat,
bare `/model` and `/provider` open arrow-key pickers. Run `/help <command>` for
usage details, or `/help` alone for the full list.

Press **Ctrl+C** while the model is responding to cancel that response and
return to the prompt. Press it twice while idle to exit the chat. Use the **up and
down arrow keys** at the prompt to walk through earlier inputs; history is saved in
`<home>/input_history.txt`.

### MiniAGI Dashboard

`miniagi dashboard` is a separate, full-screen view of the same home directory. It never
starts a chat or calls a provider, so it is safe to leave open and useful for
checking state at a glance. (Renamed from `miniagi tui` in v4.4.0; `miniagi tui` still
works as a hidden alias.)

| Key | Action |
| --- | --- |
| `1`–`7` | jump to a view |
| `Tab` / `→` / `l` | next view |
| `Shift-Tab` / `←` / `h` | previous view |
| `r` | reload stores immediately |
| `?` / `Esc` | toggle help |
| `q` / `Ctrl+C` | quit |

The seven views are **Overview** (runtime, activity, world model, recent sessions),
**Sessions**, **Connectors** (including credential readiness, never the secret value),
**Skills** (versions and measured reliability), **Work** (open goals, active plans, due
triggers), **Tools** (built-in and custom), and **Knowledge** (memories and lessons).
Data refreshes every three seconds by default; change that with `miniagi dashboard --refresh 10`.
If stdin or stdout is not a terminal, the command prints one static frame instead of
entering raw mode.

### MiniAGI Web

Restored in v5.5.0 after being removed in v5.4.0.

`miniagi web` serves the same agent as a local browser chat. The server, page, styles, and
client script are compiled into the binary, so there is no Node runtime, frontend build, or
cloud relay:

```bash
miniagi web                      # http://127.0.0.1:8787
miniagi web --open               # start and open your browser
miniagi web --port 9000          # choose another port
miniagi web --bind 0.0.0.0       # reachable on your LAN; token required
miniagi web --continue           # resume the newest session
```

The page shows the provider, model, permission mode, token usage, and recent sessions. Tool
calls appear as they happen, their output is collapsible, and agent events stream over
Server-Sent Events while the model works. Answers render as full Markdown — tables,
highlighted code blocks, and charts built from JSON or Mermaid (`pie` / `xychart-beta`)
fenced blocks. In `ask` mode, permission prompts appear in the
browser with **Allow once**, **Always allow**, and **Deny**; pressing **Stop** also denies a
prompt that is waiting.

v5.3 makes the portal feel like a grown-up chat app: cancelled and failed answers land on a
card with **Retry** and **Undo turn** buttons (with elapsed time), `Esc` stops a run, and
messages sent while MiniAGI is busy queue up and send automatically when it finishes. The
sidebar can switch provider and model, flip the permission mode (`full`/`ask`/`readonly`,
saved to `config.json`), and compact, clear, rename, export, or delete sessions. There is
also find-in-conversation, browser slash commands (`/retry`, `/undo`, `/export`, … typed in
the composer), per-session drafts that survive a reload, a light theme, text-size and
code-wrap toggles, keyboard shortcuts (`/`, `Ctrl/Cmd+N`, `Ctrl/Cmd+K`, `A`/`D` on permission
prompts), a help dialog, offline/online awareness, and a flashing tab title when an answer
finishes in the background.

Every run generates a random 64-character access token unless you pass `--token` or set
`MINIAGI_WEB_TOKEN`. The startup URL includes it, the page stores it, and API requests
require it as a header or cookie. The server binds to loopback by default and rejects
cross-origin requests. Treat `--bind 0.0.0.0` as exposing a powerful agent: only use it on a
trusted network.

Web sessions are ordinary sessions in `~/.miniagi/sessions/`, so work started in the
browser can be resumed with `miniagi chat --continue`, and vice versa. The terminal slash
commands remain terminal-only, but the browser understands its own small set (`/new`,
`/retry`, `/undo`, `/compact`, `/export`, `/copy`, `/clear`, `/stop`, `/help`) typed in the
composer.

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

### Shared skill catalog

The public [`xdevlinuxuser/MiniAGI-Skills`](https://github.com/xdevlinuxuser/MiniAGI-Skills)
repository carries a larger, curated set of procedures. Browse and install them
without cloning anything:

```bash
miniagi skills list --online          # official repo and thirdparty forks
miniagi skills list --offline         # skills already installed here
miniagi skills download rust-project-bootstrap
miniagi skills download linux-incident-triage
```

`list --online` reads `index.json` from the main repository **and from every fork
of it** that keeps a valid index on its default branch. Skills from the official
repository are marked `official`; skills from forks are marked `thirdparty` and
show their repository. A contributor can add a skill to their fork and it appears
in everyone's list; no central registry edit is needed. `miniagi skills download
list` is the same online catalog view. Downloads always use the network and stay
inside `SKILLS/<slug>/`, preserve any declared supporting files, and record
provenance in `.source.json`. Nothing is executed. Use `--force` to replace a
locally edited skill (the old body is archived under `versions/`), or
`--source owner/name` to browse another repository. Only
`xdevlinuxuser/MiniAGI-Skills` is marked `official`; every other repository,
including a custom `--source`, is marked `thirdparty`.

Point MiniAGI at a different catalog with `MINIAGI_SKILLS_REPO=owner/name` or
add comma-separated sources with `MINIAGI_SKILLS_SOURCES=owner/a,owner/b@main`.
`GITHUB_TOKEN` (or `GH_TOKEN`) raises the GitHub API rate limit for fork
discovery. The catalog owns no special privilege: it is ordinary `SKILL.md`
content, so review a skill before trusting it.

### Connectors

Connectors give the agent access to services you already use. Definitions live in
`~/.miniagi/CONNECTORS/connectors.json`; credentials are **never** stored there.
Each connector names a key in `SECRETS.md` (or the environment), and the value is
resolved only when a message is sent.

```bash
miniagi connectors add personal --kind whatsapp \
  --target 15551234567 --secret WHATSAPP_TOKEN \
  --set phone_number_id=1234567890

miniagi connectors add team --kind telegram \
  --target -1001234567890 --secret TELEGRAM_BOT_TOKEN

miniagi connectors add alerts --kind slack \
  --target '#builds' --secret SLACK_BOT_TOKEN

miniagi connectors add releases --kind discord \
  --secret DISCORD_WEBHOOK_URL

miniagi connectors add hook --kind webhook \
  --target https://example.test/miniagi --secret HOOK_TOKEN
```

Then add each named credential to `SECRETS.md`:

```text
WHATSAPP_TOKEN=EAAG...
TELEGRAM_BOT_TOKEN=123456:ABC...
SLACK_BOT_TOKEN=xoxb-...
DISCORD_WEBHOOK_URL=https://discord.com/api/webhooks/...
HOOK_TOKEN=...
```

| Kind | Can send | Can read | Notes |
| --- | --- | --- | --- |
| `whatsapp` | Yes | No | Meta Cloud API. Needs `--set phone_number_id=...`. Incoming messages require a public webhook endpoint, which the CLI does not host. |
| `telegram` | Yes | Yes | Bot API. Set `offset` to control where `inbox` polling starts. |
| `slack` | Yes | Yes | Bot must be in the channel and have `channels:history` for `inbox`. |
| `discord` | Yes | No | Uses a Discord webhook URL. |
| `webhook` | Yes | No | Generic JSON POST (or `--set method=PUT`), optional bearer token, optional `text_field`. |

Manage connectors with `miniagi connectors list|show|test|enable|disable|remove`.
Inside chat, `/connectors send <name> <text>` and `/connectors inbox <name>` do
the same, and the agent uses the `connector` tool. Connector actions are gated by
the permission mode like any other mutating tool; sending is mutating, while
listing, testing, and reading an inbox are not.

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
| `connector` | List, inspect, test, send through, or read inboxes from connected services |
| `remember` / `recall` / `forget` | Layered long-term memory management (episodic, semantic, procedural, reflective, working) |
| `skill` / `learn` | Load procedures, record measured outcomes, inspect versions; save skills, lessons, insights |
| `lesson` | List, search, add, or remove durable lessons in `LESSONS/` |
| `tool` | Create, update, test, list, or remove persistent custom tools in `TOOLS/` |
| `goal` | Read/update `GOALS.md` during autonomous work |
| `json` | Query and format JSON by dot path or JSON Pointer |
| `text` | Stats, transform, replace, sort, grep, head, and tail on text or files |
| `regex` | Test, capture, and replace with a real regex engine |
| `diff` | Unified diff between two files or inline texts |
| `hash` | SHA-256, SHA-1, or MD5 of text or a file |
| `encode` | Base64, hex, and URL encoding/decoding |
| `math` | Safe arithmetic evaluator with functions and constants |
| `random` | Secure tokens, UUIDs, numbers, choices, and shuffles |
| `process` / `kill` | Inspect processes and send a signal |
| `network` | Interfaces, listening ports, ping, DNS, and TCP checks |
| `package` | Detect and drive the system package manager |
| `archive` | List, create, and extract tar/zip archives |
| `clipboard` | Read or write the system clipboard |
| `notify` / `open` | Desktop notifications and opening files/URLs |
| `wait` | Sleep, wait for a file, or wait for a TCP port, with cancellation |
| `git` | Structured status, diff, log, branch, commit, push, pull, and stash |
| `document` | File facts, PDF text extraction, and image OCR |
| `http` / `download` | Method/header/body HTTP requests and streamed downloads |

Image files are read directly by `read`; screenshots use `grim` (Wayland) or
`scrot`/`gnome-screenshot`/`spectacle`/ImageMagick (X11) and `screencapture` on
macOS. `computer` uses `xdotool` on X11 or `ydotool` on Wayland. Install whichever
utility matches your session; missing utilities produce a clear error instead of
silently failing.

Tool output is truncated, non-image binary files are refused, and secret values are redacted before
anything is added to the transcript.

### Custom tools

The agent can write its own tools. A custom tool is a JSON spec in `~/.miniagi/TOOLS/`
with a name, description, JSON Schema, and a shell command template. Arguments are
available as `{{arg}}` placeholders (shell-quoted) and as `MINIAGI_ARG_*` /
`MINIAGI_ARGS` environment variables. The `tool` tool creates, updates, tests, lists,
and removes them; new tools are callable in the same run because tool schemas are
rebuilt on every step. Built-in names are reserved, and specs are validated before use.
Custom tools execute through `bash` with a timeout and are permission-gated like any
other mutating tool.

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

`miniagi eval --json` prints a flat JSON report (`ok`, `passed`, `failed`, `ts`, `checks`)
to stdout and exits non-zero when any check fails. Use it in CI or automation where a
machine-readable, stable summary beats the human-readable list. Add
`miniagi eval --check <name>` to run just one named check (such as `tools` or `memory`)
instead of the full suite, which is faster and more targeted for debugging and CI.
`miniagi eval --list` prints every available check name (one per line) without running
them, so CI can discover valid `--check` arguments; add `--list --ping` to also include
the provider check.
An unknown check name fails the run with a clear error.

`miniagi memory list --json`, `miniagi memory search <query> --json`,
`miniagi lessons list --json`, and `miniagi lessons search <query> --json` print a JSON
array (memory search returns `{score, memory}` objects) instead of text; `[]` when empty
and JSON is the only stdout output. Default text output and exit codes are unchanged.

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
2. **Always-on learning** — after every top-level session, a deterministic local pass
   inspects the real transcript: recovered tool failures, explicit user corrections, and
   reusable successes become lessons in `LESSONS/`. It needs no model call and runs even
   when reflection is disabled. Duplicate lessons are reinforced instead of repeated, and
   every pass appends a record to `LESSONS/sessions.jsonl`.
3. **Reflection** — when `auto_reflect` is on and the session used tools, a second model
   call extracts durable facts, lessons, at most one skill, and follow-up goals. Facts go
   to the semantic layer, lessons to both memory and `LESSONS/`; near-duplicates are
   merged. A summary is written to `logs/reflections.jsonl`.
4. **Dream** — `miniagi dream` reviews recent memories, finds non-obvious connections,
   writes insights, consolidates duplicates, prunes stale memories, and can create new skills.
5. **Autopilot** — `miniagi autopilot` picks the first open goal, resumes or creates its
   durable plan, runs a session with a larger step budget, and asks the agent to mark the
   goal done only after verifying it.
6. **Watch** — `miniagi watch` polls the trigger queue, runs due follow-ups, and optionally
   picks up open goals. The agent can enqueue its own follow-up with the `schedule` tool.
7. **Evaluation** — `miniagi eval` runs real round-trips through memory, plans, skills,
   lessons, the tool registry, and the world model. Failures are reported, never papered
   over. Add `--json` for a flat, CI-ready report (`ok`, `passed`, `failed`, `ts`, `checks`)
   with a non-zero exit when any check fails.
8. **Metabolism** — `SOUL.md`, `AGENTS.md`, lessons, memory, skills, goals, active plans, the
   world model, and the capability graph are injected into every session's system prompt.

Disable model reflection per run with `--no-reflect` or in `config.json` with
`"auto_reflect": false`. The deterministic always-on learning pass still runs and records
lessons when there is real evidence.

Inspect lessons with `miniagi lessons list`, `miniagi lessons search <query>`, and
`miniagi lessons show <id>`; add one manually with `miniagi lessons add "<title>" --body
"<rule>"`. The `lesson` tool offers the same operations to the agent.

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
| `auto_reflect` | `true` | Run model reflection after tool-using sessions (deterministic lessons always run) |
| `shell_timeout` | `120` | Default bash timeout in seconds |
| `max_tool_output` | `30000` | Tool output character cap |
| `http_timeout` | `120` | HTTP request timeout in seconds (model calls and web) |
| `websearch_provider` | `"auto"` | `auto`, `tavily`, `brave`, `serper`, `duckduckgo` |
| `autonomy_steps` | `20` | Steps per autopilot cycle |
| `world_ttl` | `300` | Seconds before the world model is recaptured automatically |

Environment overrides: `MINIAGI_HOME`, `MINIAGI_PROVIDER`, `MINIAGI_MODEL`,
`MINIAGI_BASE_URL`, `MINIAGI_SKILLS_REPO`, `MINIAGI_SKILLS_SOURCES`,
`MINIAGI_REPO`, `GITHUB_TOKEN`.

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
  prompt.rs       system prompt assembly, including lessons, world, plans, connectors, and capabilities
  lessons.rs      durable lesson store, dedupe/merge, relevance search, LESSONS.md digest
  tools/          base trait + bash/files/search/web/desktop/task/todo/memory/skill/lesson/goal/
                  world/plan/schedule/capability/connector/custom + data/system/http tool modules
  permissions.rs  modes, dangerous patterns, audit log
  world.rs        persistent environment snapshot, diffs, and prompt block
  capabilities.rs derived capability graph from tools, commands, and session type
  plan.rs         durable execution plans with per-step results and verification
  triggers.rs     durable follow-up queue with due times, retries, and quarantine
  evaluate.rs     isolated self-checks for memory, plans, skills, lessons, tools, and world
  memory.rs       layered JSONL store, near-duplicate merging, relevance scoring, MEMORY.md
  skills.rs       SKILL.md frontmatter, version archive, and measured reliability stats
  skill_hub.rs    remote skill catalog, fork discovery, safe download and install
  connectors.rs   service connectors, credential references, send/inbox/test actions
  update.rs       GitHub release lookup, checksum verification, atomic self-update
  goals.rs        GOALS.md checkbox parser/editor
  learning.rs     deterministic always-learn pass, model reflection, and dream consolidation
  session.rs      transcripts, metadata, todos, session store
  config.rs       config, home initialization, embedded templates
  secrets.rs      KEY=VALUE parsing, env exposure, redaction
  utils.rs        atomic writes, JSONL, paths, truncation, tokenization
  ui.rs           terminal output and event rendering
  dashboard.rs    full-screen read-only dashboard (alternate screen, raw keys)
  web.rs          MiniAGI Web server: token auth, SSE events, session API
  web_assets/     embedded browser UI (HTML, CSS, JS, favicon)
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
