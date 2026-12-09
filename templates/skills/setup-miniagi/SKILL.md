---
name: setup-miniagi
description: Set up MiniAGI from scratch or fix its configuration. Use when the user asks you to set yourself up, connect a model or provider, add credentials, or troubleshoot first-run setup.
---

# Set up MiniAGI

## When to use

The user says "set yourself up", "get started", "connect to a provider", "add an API key", "why can't you answer", or MiniAGI is running without a working model.

## Steps

1. Check what already exists with `miniagi --version`, `miniagi doctor`, and `ls ~/.miniagi`. Do not print secret values.
2. If the home is missing, run `miniagi init`. This creates `SOUL.md`, `AGENTS.md`, `SECRETS.md`, `config.json`, `MEMORY.md`, `GOALS.md`, and `SKILLS/`.
3. Ask which provider and model the user wants if it is not already configured. Good defaults are OpenAI, Anthropic, Gemini, OpenRouter, or a local Ollama endpoint.
4. Put credentials in `~/.miniagi/SECRETS.md` as `NAME=value`, or export them in the environment. Never echo the value, commit it, or paste it into chat.
5. Configure with `miniagi setup` (interactive) or with `miniagi config set provider <id>` and `miniagi config set model <model>`.
6. Verify with `miniagi models list` and a short `miniagi chat` turn. For a credential-free check, run `miniagi demo`.
7. If auth fails, run `miniagi doctor`, confirm the provider id and environment variable name, and try `miniagi models sync <provider>`.

## Notes

- Gemini CLI auth lives in `~/.gemini/oauth_creds.json`; Antigravity uses its own token paths. `miniagi auth status` shows what is available.
- Do not run `miniagi init --force` on an existing home without asking. It refreshes config and may overwrite settings.
- Keep provider details out of the startup banner. Use `/models` when the user wants to inspect them.
