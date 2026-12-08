# SECRETS

# Store credentials here as KEY=VALUE, one per line.
# MiniAGI loads this file at startup, exposes values to tools as environment
# variables, and redacts them from tool output before the model sees it.
# Permissions are set to 600 by `miniagi init`. Never paste values into chat.
#
# The easiest way to fill this in is the setup wizard:
#   miniagi setup
#   miniagi setup --provider gemini --api-key sk-...
#
# Existing CLI logins are imported automatically, so you may not need to add
# anything here: ~/.codex/auth.json, ~/.gemini/oauth_creds.json,
# ~/.qwen/oauth_creds.json, ~/.claude/.credentials.json, ~/.xai/auth.json,
# and ~/.hermes/auth.json (any provider Hermes already signed in).
#
# ---------------------------------------------------------------------------
# Model providers (uncomment the ones you use). `miniagi providers` lists all
# ids and aliases; `miniagi auth status` shows what is configured.
# ---------------------------------------------------------------------------
#
# OpenAI
# OPENAI_API_KEY=sk-...
#
# Anthropic Claude (API key or Claude Code OAuth token)
# ANTHROPIC_API_KEY=sk-ant-...
# CLAUDE_CODE_OAUTH_TOKEN=sk-ant-oat...
#
# Google Gemini / AI Studio (also covers "antigravity" alias)
# GEMINI_API_KEY=...
# GOOGLE_API_KEY=...
#
# ChatGPT / Codex uses an OAuth login, not an API key. Run `codex login` and
# MiniAGI imports ~/.codex/auth.json automatically. To supply it manually:
# OPENAI_ACCESS_TOKEN=...
#
# OpenRouter (aggregates OpenAI, Anthropic, Google, DeepSeek, ...)
# OPENROUTER_API_KEY=sk-or-...
#
# xAI Grok
# XAI_API_KEY=...
#
# DeepSeek
# DEEPSEEK_API_KEY=...
#
# Z.AI / GLM
# GLM_API_KEY=...
#
# Kimi / Moonshot
# KIMI_API_KEY=...
#
# Qwen / Alibaba DashScope
# DASHSCOPE_API_KEY=...
#
# MiniMax
# MINIMAX_API_KEY=...
#
# Kilo Code
# KILOCODE_API_KEY=...
#
# OpenCode Zen / Go
# OPENCODE_ZEN_API_KEY=...
# OPENCODE_GO_API_KEY=...
#
# NVIDIA NIM
# NVIDIA_API_KEY=...
#
# Hugging Face
# HF_TOKEN=hf_...
#
# Vercel AI Gateway
# AI_GATEWAY_API_KEY=...
#
# Fireworks / Novita / Nous / Arcee / Nebius / StepFun / Upstage / Tencent...
# FIREWORKS_API_KEY=...
# NOVITA_API_KEY=...
# NOUS_API_KEY=...
#
# Vertex AI needs an access token and a base URL (VERTEX_BASE_URL).
# VERTEX_ACCESS_TOKEN=...
#
# Azure OpenAI / Foundry
# AZURE_OPENAI_API_KEY=...
# AZURE_OPENAI_BASE_URL=https://<resource>.openai.azure.com/openai/v1
#
# Any custom OpenAI-compatible endpoint
# MINIAGI_API_KEY=...
#
# Or run a local model (no key needed):
#   ollama serve && ollama pull llama3.2
#   lmstudio (start the local server on 127.0.0.1:1234)
# then set "provider": "ollama" / "lmstudio" in config.json, or leave "auto".
#
# Optional web search backends (first one found is used):
# BRAVE_API_KEY=...
# TAVILY_API_KEY=...
# SERPER_API_KEY=...
#
# You can also use environment variables with the same names; env wins.
# Base-URL overrides live in matching *_BASE_URL variables, e.g. OPENAI_BASE_URL,
# GEMINI_BASE_URL, ANTHROPIC_BASE_URL, DEEPSEEK_BASE_URL, OLLAMA_BASE_URL,
# MINIAGI_BASE_URL.
