//! Canonical provider catalog.
//!
//! MiniAGI speaks a small number of wire protocols (OpenAI chat completions,
//! Anthropic messages, and the OpenAI Responses protocol used by ChatGPT/Codex)
//! but exposes a much larger catalog of providers, aliases, environment
//! variables, and model fallbacks. Keeping that metadata in one place means the
//! CLI, onboarding wizard, model sync, and provider factory always agree.

/// How a provider speaks to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// OpenAI `/chat/completions` (used by most aggregators and local servers).
    OpenAiChat,
    /// Anthropic `/messages`.
    AnthropicMessages,
    /// OpenAI Responses API with server-sent events (ChatGPT/Codex, xAI OAuth).
    CodexResponses,
    /// AWS Bedrock's native Converse API (not yet implemented natively).
    Bedrock,
}

impl Transport {
    pub fn label(self) -> &'static str {
        match self {
            Transport::OpenAiChat => "openai-chat",
            Transport::AnthropicMessages => "anthropic-messages",
            Transport::CodexResponses => "codex-responses",
            Transport::Bedrock => "bedrock-converse",
        }
    }
}

/// Where credentials normally come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    ApiKey,
    OAuth,
    Aws,
    Vertex,
    None,
}

impl AuthKind {
    pub fn label(self) -> &'static str {
        match self {
            AuthKind::ApiKey => "api-key",
            AuthKind::OAuth => "oauth/imported-token",
            AuthKind::Aws => "aws-credentials",
            AuthKind::Vertex => "google-credentials",
            AuthKind::None => "none",
        }
    }
}

/// How to enumerate the provider's models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelsSource {
    /// `GET {base}/models` with bearer auth.
    OpenAi,
    /// `GET {base}/models` with `x-api-key` + `anthropic-version`.
    Anthropic,
    /// `GET https://generativelanguage.googleapis.com/v1beta/models`.
    Gemini,
    /// `GET {host}/api/tags`.
    Ollama,
    /// No live endpoint; use the static fallback list.
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderDef {
    pub id: &'static str,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
    pub transport: Transport,
    pub auth: AuthKind,
    /// Whether a credential is mandatory (local servers may accept none).
    pub key_required: bool,
    /// Environment/secrets-file variables checked in order.
    pub env_vars: &'static [&'static str],
    pub base_url: &'static str,
    /// Environment variables that override the base URL, in order.
    pub base_url_env: &'static [&'static str],
    pub models_source: ModelsSource,
    pub default_model: &'static str,
    pub fallback_models: &'static [&'static str],
    /// Header used for API-key auth. `Authorization` is the norm; Azure uses `api-key`.
    pub auth_header: &'static str,
    pub note: &'static str,
}

impl ProviderDef {
    pub fn needs_key(&self) -> bool {
        self.key_required && !matches!(self.auth, AuthKind::None)
    }

    pub fn env_label(&self) -> String {
        if self.env_vars.is_empty() {
            "no key required".to_string()
        } else {
            self.env_vars.join(" / ")
        }
    }
}

macro_rules! p {
    (
        id: $id:expr, label: $label:expr, aliases: $aliases:expr,
        transport: $transport:expr, auth: $auth:expr, required: $required:expr,
        env: $env:expr, base: $base:expr, base_env: $base_env:expr,
        models: $models:expr, default: $default:expr, fallback: $fallback:expr
        $(, header: $header:expr)? $(, note: $note:expr)?
    ) => {
        ProviderDef {
            id: $id,
            label: $label,
            aliases: $aliases,
            transport: $transport,
            auth: $auth,
            key_required: $required,
            env_vars: $env,
            base_url: $base,
            base_url_env: $base_env,
            models_source: $models,
            default_model: $default,
            fallback_models: $fallback,
            auth_header: {
                #[allow(unused_mut, unused_assignments)]
                let mut header = "Authorization";
                $(header = $header;)?
                header
            },
            note: {
                #[allow(unused_mut, unused_assignments)]
                let mut note = "";
                $(note = $note;)?
                note
            },
        }
    };
}

/// The catalog. Order matters for `auto` detection: the first provider with a
/// configured credential wins.
pub static PROVIDERS: &[ProviderDef] = &[
    p!(
        id: "openai", label: "OpenAI API", aliases: &["openai-api", "gpt", "openai-compatible"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["OPENAI_API_KEY"], base: "https://api.openai.com/v1",
        base_env: &["OPENAI_BASE_URL"], models: ModelsSource::OpenAi,
        default: "gpt-4.1-mini",
        fallback: &["gpt-4.1", "gpt-4.1-mini", "gpt-4.1-nano", "gpt-4o", "gpt-4o-mini", "o3", "o4-mini"]
    ),
    p!(
        id: "anthropic", label: "Anthropic Claude", aliases: &["claude", "claude-code"],
        transport: Transport::AnthropicMessages, auth: AuthKind::ApiKey, required: true,
        env: &["ANTHROPIC_API_KEY", "ANTHROPIC_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"],
        base: "https://api.anthropic.com/v1", base_env: &["ANTHROPIC_BASE_URL"],
        models: ModelsSource::Anthropic, default: "claude-sonnet-4-5",
        fallback: &["claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5", "claude-sonnet-4-0", "claude-3-7-sonnet-latest"]
    ),
    p!(
        id: "gemini", label: "Google Gemini (AI Studio)", aliases: &["google", "gemini-api", "google-ai", "aistudio", "antigravity"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_GENAI_API_KEY"],
        base: "https://generativelanguage.googleapis.com/v1beta/openai",
        base_env: &["GEMINI_BASE_URL", "GOOGLE_GENAI_BASE_URL"], models: ModelsSource::Gemini,
        default: "gemini-3.5-flash-lite",
        fallback: &["gemini-3.5-flash-lite", "gemini-3.5-flash", "gemini-3.1-flash-lite", "gemini-3.6-flash", "gemini-flash-latest", "gemini-2.5-pro"]
    ),
    p!(
        id: "openai-codex", label: "ChatGPT / Codex (OAuth)", aliases: &["chatgpt", "chatgpt-codex", "codex"],
        transport: Transport::CodexResponses, auth: AuthKind::OAuth, required: true,
        env: &["OPENAI_ACCESS_TOKEN", "CODEX_ACCESS_TOKEN", "OPENAI_API_KEY"],
        base: "https://chatgpt.com/backend-api/codex", base_env: &["CODEX_BASE_URL"],
        models: ModelsSource::None, default: "gpt-5-codex",
        fallback: &["gpt-5-codex", "gpt-5.1-codex", "gpt-5", "gpt-5.1", "o4-mini"],
        note: "Imports ~/.codex/auth.json or accepts OPENAI_ACCESS_TOKEN. ChatGPT subscription required."
    ),
    p!(
        id: "openrouter", label: "OpenRouter", aliases: &["open-router"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["OPENROUTER_API_KEY"], base: "https://openrouter.ai/api/v1",
        base_env: &["OPENROUTER_BASE_URL"], models: ModelsSource::OpenAi,
        default: "openai/gpt-4.1-mini",
        fallback: &["openai/gpt-4.1-mini", "anthropic/claude-sonnet-4.5", "google/gemini-2.5-flash", "deepseek/deepseek-chat-v3.1"]
    ),
    p!(
        id: "xai", label: "xAI Grok", aliases: &["x-ai", "x.ai", "grok"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["XAI_API_KEY"], base: "https://api.x.ai/v1", base_env: &["XAI_BASE_URL"],
        models: ModelsSource::OpenAi, default: "grok-4",
        fallback: &["grok-4", "grok-3", "grok-3-mini", "grok-code-fast-1"]
    ),
    p!(
        id: "xai-oauth", label: "xAI Grok OAuth", aliases: &["grok-oauth", "xai-grok-oauth", "x-ai-oauth"],
        transport: Transport::CodexResponses, auth: AuthKind::OAuth, required: true,
        env: &["XAI_ACCESS_TOKEN"], base: "https://api.x.ai/v1", base_env: &["XAI_BASE_URL"],
        models: ModelsSource::OpenAi, default: "grok-4",
        fallback: &["grok-4", "grok-3", "grok-3-mini"]
    ),
    p!(
        id: "groq", label: "Groq", aliases: &["groq-cloud", "groq-lpu"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["GROQ_API_KEY"], base: "https://api.groq.com/openai/v1",
        base_env: &["GROQ_BASE_URL"], models: ModelsSource::OpenAi,
        default: "llama-3.3-70b-versatile",
        fallback: &["llama-3.3-70b-versatile", "openai/gpt-oss-120b", "qwen/qwen3-32b", "moonshotai/kimi-k2-instruct", "llama-3.1-8b-instant"],
        note: "Fast LPU inference. Model availability varies by account."
    ),
    p!(
        id: "mistral", label: "Mistral AI", aliases: &["mistral-ai", "la-plateforme"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["MISTRAL_API_KEY"], base: "https://api.mistral.ai/v1",
        base_env: &["MISTRAL_BASE_URL"], models: ModelsSource::OpenAi,
        default: "mistral-large-latest",
        fallback: &["mistral-large-latest", "mistral-medium-latest", "mistral-small-latest", "codestral-latest", "open-mistral-nemo"]
    ),
    p!(
        id: "together", label: "Together AI", aliases: &["together-ai", "togetherai"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["TOGETHER_API_KEY"], base: "https://api.together.xyz/v1",
        base_env: &["TOGETHER_BASE_URL"], models: ModelsSource::OpenAi,
        default: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        fallback: &["meta-llama/Llama-3.3-70B-Instruct-Turbo", "deepseek-ai/DeepSeek-V3", "Qwen/Qwen2.5-Coder-32B-Instruct", "meta-llama/Llama-4-Scout-17B-16E-Instruct"]
    ),
    p!(
        id: "cerebras", label: "Cerebras Inference", aliases: &["cerebras-ai", "cerebras-cloud"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["CEREBRAS_API_KEY"], base: "https://api.cerebras.ai/v1",
        base_env: &["CEREBRAS_BASE_URL"], models: ModelsSource::OpenAi,
        default: "llama-3.3-70b",
        fallback: &["llama-3.3-70b", "llama3.1-8b", "qwen-3-32b", "gpt-oss-120b"],
        note: "Very low-latency inference. Check which models your key can access."
    ),
    p!(
        id: "perplexity", label: "Perplexity", aliases: &["perplexity-ai", "pplx", "sonar"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["PERPLEXITY_API_KEY", "PPLX_API_KEY"], base: "https://api.perplexity.ai",
        base_env: &["PERPLEXITY_BASE_URL"], models: ModelsSource::OpenAi,
        default: "sonar-pro", fallback: &["sonar-pro", "sonar", "sonar-reasoning-pro"],
        note: "Search-grounded models. Tool calling support varies, so prefer them for research."
    ),
    p!(
        id: "cohere", label: "Cohere", aliases: &["cohere-ai", "command"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["COHERE_API_KEY"], base: "https://api.cohere.ai/compatibility/v1",
        base_env: &["COHERE_BASE_URL"], models: ModelsSource::OpenAi,
        default: "command-a-03-2025",
        fallback: &["command-a-03-2025", "command-r-plus-08-2024", "command-r7b-12-2024"]
    ),
    p!(
        id: "github-models", label: "GitHub Models", aliases: &["github-model", "gh-models"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["GITHUB_MODELS_TOKEN", "GITHUB_TOKEN"],
        base: "https://models.github.ai/inference",
        base_env: &["GITHUB_MODELS_BASE_URL"], models: ModelsSource::OpenAi,
        default: "openai/gpt-4.1-mini",
        fallback: &["openai/gpt-4.1-mini", "openai/gpt-4.1", "openai/gpt-4o-mini", "meta/Llama-4-Scout-17B-16E-Instruct"],
        note: "Uses a GitHub token with the models:read permission. Availability depends on your plan."
    ),
    p!(
        id: "deepseek", label: "DeepSeek", aliases: &["deep-seek"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["DEEPSEEK_API_KEY"], base: "https://api.deepseek.com/v1",
        base_env: &["DEEPSEEK_BASE_URL"], models: ModelsSource::OpenAi,
        default: "deepseek-chat", fallback: &["deepseek-chat", "deepseek-reasoner"]
    ),
    p!(
        id: "zai", label: "Z.AI / GLM", aliases: &["glm", "z-ai", "z.ai", "zhipu"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["GLM_API_KEY", "ZAI_API_KEY", "Z_AI_API_KEY"], base: "https://api.z.ai/api/paas/v4",
        base_env: &["GLM_BASE_URL", "ZAI_BASE_URL"], models: ModelsSource::OpenAi,
        default: "glm-4.6", fallback: &["glm-4.6", "glm-4.5", "glm-4.5-air", "glm-4-plus"]
    ),
    p!(
        id: "kimi", label: "Kimi / Moonshot", aliases: &["kimi-coding", "kimi-coding-cn", "moonshot", "kimi-for-coding"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["KIMI_API_KEY", "KIMI_CODING_API_KEY", "MOONSHOT_API_KEY"],
        base: "https://api.moonshot.ai/v1", base_env: &["KIMI_BASE_URL"],
        models: ModelsSource::OpenAi, default: "kimi-k2-0905-preview",
        fallback: &["kimi-k2-0905-preview", "kimi-k2-turbo-preview", "moonshot-v1-128k"]
    ),
    p!(
        id: "alibaba", label: "Qwen / Alibaba DashScope", aliases: &["dashscope", "qwen", "aliyun", "alibaba-cloud"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["DASHSCOPE_API_KEY", "ALIBABA_API_KEY"],
        base: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        base_env: &["DASHSCOPE_BASE_URL"], models: ModelsSource::OpenAi,
        default: "qwen3-coder-plus", fallback: &["qwen3-coder-plus", "qwen3-max", "qwen-plus", "qwen-turbo"]
    ),
    p!(
        id: "alibaba-coding-plan", label: "Alibaba Cloud Coding Plan", aliases: &["alibaba-coding"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["ALIBABA_CODING_PLAN_API_KEY", "DASHSCOPE_API_KEY"],
        base: "https://coding-intl.dashscope.aliyuncs.com/v1",
        base_env: &["ALIBABA_CODING_PLAN_BASE_URL"], models: ModelsSource::OpenAi,
        default: "qwen3-coder-plus", fallback: &["qwen3-coder-plus", "qwen3-max"]
    ),
    p!(
        id: "qwen-oauth", label: "Qwen OAuth", aliases: &["qwen-cli"],
        transport: Transport::OpenAiChat, auth: AuthKind::OAuth, required: true,
        env: &["QWEN_ACCESS_TOKEN"], base: "https://portal.qwen.ai/v1",
        base_env: &["QWEN_BASE_URL", "HERMES_QWEN_BASE_URL"], models: ModelsSource::OpenAi,
        default: "qwen3-coder-plus", fallback: &["qwen3-coder-plus", "qwen3-max"]
    ),
    p!(
        id: "minimax", label: "MiniMax", aliases: &["minimax-io"],
        transport: Transport::AnthropicMessages, auth: AuthKind::ApiKey, required: true,
        env: &["MINIMAX_API_KEY"], base: "https://api.minimax.io/anthropic",
        base_env: &["MINIMAX_BASE_URL"], models: ModelsSource::None,
        default: "MiniMax-M2", fallback: &["MiniMax-M2", "MiniMax-Text-01"]
    ),
    p!(
        id: "minimax-cn", label: "MiniMax (China)", aliases: &["minimax-china"],
        transport: Transport::AnthropicMessages, auth: AuthKind::ApiKey, required: true,
        env: &["MINIMAX_CN_API_KEY"], base: "https://api.minimaxi.com/anthropic",
        base_env: &["MINIMAX_CN_BASE_URL"], models: ModelsSource::None,
        default: "MiniMax-M2", fallback: &["MiniMax-M2"]
    ),
    p!(
        id: "stepfun", label: "StepFun Step Plan", aliases: &["step", "stepfun-coding-plan"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["STEPFUN_API_KEY"], base: "https://api.stepfun.ai/step_plan/v1",
        base_env: &["STEPFUN_BASE_URL"], models: ModelsSource::OpenAi,
        default: "step-2-16k", fallback: &["step-2-16k", "step-1-256k", "step-2-mini"]
    ),
    p!(
        id: "nvidia", label: "NVIDIA NIM", aliases: &["nim", "nvidia-nim", "build-nvidia", "nemotron"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["NVIDIA_API_KEY"], base: "https://integrate.api.nvidia.com/v1",
        base_env: &["NVIDIA_BASE_URL"], models: ModelsSource::OpenAi,
        default: "meta/llama-3.3-70b-instruct",
        fallback: &["meta/llama-3.3-70b-instruct", "nvidia/llama-3.3-nemotron-super-49b-v1", "deepseek-ai/deepseek-r1"]
    ),
    p!(
        id: "huggingface", label: "Hugging Face", aliases: &["hf", "hugging-face", "huggingface-hub"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["HF_TOKEN", "HUGGINGFACE_API_KEY"], base: "https://router.huggingface.co/v1",
        base_env: &["HF_BASE_URL"], models: ModelsSource::OpenAi,
        default: "meta-llama/Llama-3.3-70B-Instruct",
        fallback: &["meta-llama/Llama-3.3-70B-Instruct", "Qwen/Qwen3-Coder-480B-A35B-Instruct"]
    ),
    p!(
        id: "opencode-zen", label: "OpenCode Zen", aliases: &["opencode", "zen"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["OPENCODE_ZEN_API_KEY"], base: "https://opencode.ai/zen/v1",
        base_env: &["OPENCODE_ZEN_BASE_URL"], models: ModelsSource::OpenAi,
        default: "kimi-k2", fallback: &["kimi-k2", "grok-code-fast-1", "qwen3-coder", "claude-sonnet-4-5"]
    ),
    p!(
        id: "opencode-go", label: "OpenCode Go", aliases: &["opencode-go-sub", "go"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["OPENCODE_GO_API_KEY"], base: "https://opencode.ai/zen/go/v1",
        base_env: &["OPENCODE_GO_BASE_URL"], models: ModelsSource::OpenAi,
        default: "kimi-k2", fallback: &["kimi-k2", "glm-4.6", "qwen3-coder"]
    ),
    p!(
        id: "kilocode", label: "Kilo Code", aliases: &["kilo", "kilo-code", "kilo-gateway"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["KILOCODE_API_KEY"], base: "https://api.kilo.ai/api/gateway",
        base_env: &["KILOCODE_BASE_URL"], models: ModelsSource::OpenAi,
        default: "anthropic/claude-sonnet-4.5",
        fallback: &["anthropic/claude-sonnet-4.5", "openai/gpt-5", "google/gemini-2.5-pro"]
    ),
    p!(
        id: "vercel", label: "Vercel AI Gateway", aliases: &["ai-gateway", "aigateway", "vercel-ai-gateway"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["AI_GATEWAY_API_KEY"], base: "https://ai-gateway.vercel.sh/v1",
        base_env: &["AI_GATEWAY_BASE_URL"], models: ModelsSource::OpenAi,
        default: "openai/gpt-4.1-mini",
        fallback: &["openai/gpt-4.1-mini", "anthropic/claude-sonnet-4.5", "google/gemini-2.5-flash"]
    ),
    p!(
        id: "fireworks", label: "Fireworks AI", aliases: &["fireworks-ai", "fw"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["FIREWORKS_API_KEY"], base: "https://api.fireworks.ai/inference/v1",
        base_env: &["FIREWORKS_BASE_URL"], models: ModelsSource::OpenAi,
        default: "accounts/fireworks/models/llama-v3p3-70b-instruct",
        fallback: &["accounts/fireworks/models/llama-v3p3-70b-instruct", "accounts/fireworks/models/deepseek-v3"]
    ),
    p!(
        id: "novita", label: "Novita AI", aliases: &["novita-ai", "novitaai"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["NOVITA_API_KEY"], base: "https://api.novita.ai/v3/openai",
        base_env: &["NOVITA_BASE_URL"], models: ModelsSource::OpenAi,
        default: "deepseek/deepseek-v3.1",
        fallback: &["deepseek/deepseek-v3.1", "meta-llama/llama-3.3-70b-instruct"]
    ),
    p!(
        id: "nous", label: "Nous Portal", aliases: &["nous-portal", "nousresearch"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["NOUS_API_KEY"], base: "https://inference-api.nousresearch.com/v1",
        base_env: &["NOUS_BASE_URL"], models: ModelsSource::OpenAi,
        default: "Hermes-4-70B", fallback: &["Hermes-4-70B", "Hermes-4-405B"]
    ),
    p!(
        id: "xiaomi", label: "Xiaomi MiMo", aliases: &["mimo", "xiaomi-mimo"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["XIAOMI_API_KEY"], base: "https://api.xiaomimimo.com/v1",
        base_env: &["XIAOMI_BASE_URL"], models: ModelsSource::OpenAi,
        default: "mimo-v2-flash", fallback: &["mimo-v2-flash", "mimo-v2"]
    ),
    p!(
        id: "tencent-tokenhub", label: "Tencent TokenHub", aliases: &["tencent", "tokenhub", "tencent-cloud", "tencentmaas"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["TOKENHUB_API_KEY"], base: "https://tokenhub.tencentmaas.com/v1",
        base_env: &["TOKENHUB_BASE_URL"], models: ModelsSource::OpenAi,
        default: "deepseek-v3", fallback: &["deepseek-v3", "hunyuan-turbos-latest"]
    ),
    p!(
        id: "tencent-tokenplan", label: "Tencent TokenPlan", aliases: &["tokenplan", "tencent-lkeap"],
        transport: Transport::AnthropicMessages, auth: AuthKind::ApiKey, required: true,
        env: &["TOKENPLAN_API_KEY"], base: "https://api.lkeap.cloud.tencent.com/plan/anthropic",
        base_env: &["TOKENPLAN_BASE_URL"], models: ModelsSource::None,
        default: "deepseek-v3", fallback: &["deepseek-v3"]
    ),
    p!(
        id: "arcee", label: "Arcee AI", aliases: &["arcee-ai", "arceeai"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["ARCEEAI_API_KEY", "ARCEE_API_KEY"], base: "https://api.arcee.ai/api/v1",
        base_env: &["ARCEE_BASE_URL"], models: ModelsSource::OpenAi,
        default: "afm-4.5b", fallback: &["afm-4.5b"]
    ),
    p!(
        id: "gmi", label: "GMI Cloud", aliases: &["gmi-cloud", "gmicloud"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["GMI_API_KEY"], base: "https://api.gmi-serving.com/v1",
        base_env: &["GMI_BASE_URL"], models: ModelsSource::OpenAi,
        default: "deepseek-ai/DeepSeek-V3", fallback: &["deepseek-ai/DeepSeek-V3", "meta-llama/Llama-3.3-70B-Instruct"]
    ),
    p!(
        id: "nebius", label: "Nebius Token Factory", aliases: &["nebius-token-factory", "token-factory", "nebius-tf"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["NEBIUS_API_KEY", "NEBIUS_TOKEN_FACTORY_API_KEY"],
        base: "https://api.tokenfactory.nebius.com/v1", base_env: &["NEBIUS_BASE_URL"],
        models: ModelsSource::OpenAi, default: "deepseek-ai/DeepSeek-V3",
        fallback: &["deepseek-ai/DeepSeek-V3", "meta-llama/Llama-3.3-70B-Instruct"]
    ),
    p!(
        id: "upstage", label: "Upstage Solar", aliases: &["solar"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["UPSTAGE_API_KEY"], base: "https://api.upstage.ai/v1",
        base_env: &["UPSTAGE_BASE_URL"], models: ModelsSource::OpenAi,
        default: "solar-pro2", fallback: &["solar-pro2", "solar-mini"]
    ),
    p!(
        id: "actual", label: "Actual Computer", aliases: &["actual-computer", "actualcomputer", "aci"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["ACTUAL_API_KEY"], base: "https://api.actual.inc/v1",
        base_env: &["ACTUAL_BASE_URL"], models: ModelsSource::OpenAi,
        default: "actual-1", fallback: &["actual-1"]
    ),
    p!(
        id: "commandcode", label: "CommandCode", aliases: &["command-code"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["COMMANDCODE_API_KEY", "CMD_API_KEY"], base: "https://api.commandcode.ai/provider/v1",
        base_env: &["COMMANDCODE_BASE_URL"], models: ModelsSource::OpenAi,
        default: "commandcode-1", fallback: &["commandcode-1"]
    ),
    p!(
        id: "vertex", label: "Google Vertex AI", aliases: &["google-vertex", "vertex-ai"],
        transport: Transport::OpenAiChat, auth: AuthKind::Vertex, required: true,
        env: &["VERTEX_ACCESS_TOKEN", "GOOGLE_ACCESS_TOKEN"],
        base: "", base_env: &["VERTEX_BASE_URL", "GOOGLE_VERTEX_BASE_URL"],
        models: ModelsSource::OpenAi, default: "google/gemini-2.5-flash",
        fallback: &["google/gemini-2.5-flash", "google/gemini-2.5-pro"],
        note: "Requires VERTEX_BASE_URL (OpenAI-compatible Vertex endpoint) and an access token."
    ),
    p!(
        id: "azure", label: "Azure OpenAI / Foundry", aliases: &["azure-foundry", "azure-openai", "azure-ai"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["AZURE_OPENAI_API_KEY", "AZURE_FOUNDRY_API_KEY", "AZURE_API_KEY"],
        base: "", base_env: &["AZURE_OPENAI_BASE_URL", "AZURE_FOUNDRY_BASE_URL"],
        models: ModelsSource::OpenAi, default: "gpt-4.1-mini",
        fallback: &["gpt-4.1-mini", "gpt-4o", "gpt-4o-mini"],
        header: "api-key",
        note: "Set the Azure OpenAI v1 base URL, e.g. https://<resource>.openai.azure.com/openai/v1"
    ),
    p!(
        id: "bedrock", label: "AWS Bedrock", aliases: &["aws", "aws-bedrock", "amazon-bedrock", "amazon"],
        transport: Transport::Bedrock, auth: AuthKind::Aws, required: true,
        env: &["AWS_ACCESS_KEY_ID", "AWS_BEARER_TOKEN_BEDROCK"],
        base: "", base_env: &["BEDROCK_BASE_URL"],
        models: ModelsSource::None, default: "anthropic.claude-sonnet-4-5-20250929-v1:0",
        fallback: &["anthropic.claude-sonnet-4-5-20250929-v1:0", "anthropic.claude-3-5-sonnet-20241022-v2:0"],
        note: "Native SigV4 signing is not implemented yet; use an OpenAI-compatible gateway or set BEDROCK_BASE_URL."
    ),
    p!(
        id: "lmstudio", label: "LM Studio (local)", aliases: &["lm-studio"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: false,
        env: &["LM_API_KEY"], base: "http://127.0.0.1:1234/v1",
        base_env: &["LM_BASE_URL"], models: ModelsSource::OpenAi,
        default: "local-model", fallback: &["local-model"]
    ),
    p!(
        id: "ollama", label: "Ollama (local)", aliases: &["local-ollama"],
        transport: Transport::OpenAiChat, auth: AuthKind::None, required: false,
        env: &[], base: "http://localhost:11434/v1", base_env: &["OLLAMA_BASE_URL"],
        models: ModelsSource::Ollama, default: "llama3.2",
        fallback: &["llama3.2", "qwen3", "deepseek-r1", "gemma3"]
    ),
    p!(
        id: "ollama-cloud", label: "Ollama Cloud", aliases: &["ollama-cloud-api"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: true,
        env: &["OLLAMA_API_KEY"], base: "https://ollama.com/v1",
        base_env: &["OLLAMA_CLOUD_BASE_URL"], models: ModelsSource::OpenAi,
        default: "gpt-oss:120b", fallback: &["gpt-oss:120b", "qwen3-coder:480b", "deepseek-v3.1:671b"]
    ),
    p!(
        id: "custom", label: "Custom OpenAI-compatible endpoint", aliases: &["local", "vllm", "llamacpp", "llama-cpp"],
        transport: Transport::OpenAiChat, auth: AuthKind::ApiKey, required: false,
        env: &["MINIAGI_API_KEY"], base: "", base_env: &["MINIAGI_BASE_URL"],
        models: ModelsSource::OpenAi, default: "local-model",
        fallback: &["local-model"],
        note: "Set base_url (or --base-url) to your OpenAI-compatible server."
    ),
];

/// Normalize a user-supplied provider name: lowercase, underscores/spaces to `-`.
pub fn normalize(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .replace(['_', ' '], "-")
        .trim_matches('-')
        .to_string()
}

/// Resolve an id or alias to a catalog entry.
pub fn find(name: &str) -> Option<&'static ProviderDef> {
    let needle = normalize(name);
    if needle.is_empty() {
        return None;
    }
    PROVIDERS
        .iter()
        .find(|def| def.id == needle || def.aliases.iter().any(|alias| normalize(alias) == needle))
}

pub fn all() -> &'static [ProviderDef] {
    PROVIDERS
}

/// Find the first provider with a usable-looking credential in the secrets store.
pub fn detect_with_secrets(secrets: &crate::secrets::Secrets) -> Option<&'static ProviderDef> {
    PROVIDERS
        .iter()
        .filter(|def| def.needs_key())
        .find(|def| def.env_vars.iter().any(|key| secrets.has(key)))
}

/// Find the first provider whose credential can be imported from a local CLI
/// login (Codex, Gemini/Antigravity, Qwen, Claude Code, xAI).
pub fn detect_imported() -> Option<&'static ProviderDef> {
    PROVIDERS
        .iter()
        .find(|def| crate::auth::import(def).is_some())
}

/// Providers that make sense in the interactive picker: keyed remote providers first,
/// then local/custom endpoints.
pub fn picker_list() -> Vec<&'static ProviderDef> {
    let mut list: Vec<&'static ProviderDef> = PROVIDERS
        .iter()
        .filter(|def| !matches!(def.id, "bedrock"))
        .collect();
    // Keep local and custom endpoints at the end of the menu.
    list.sort_by_key(|def| match def.id {
        "custom" => 3,
        "lmstudio" | "ollama" => 2,
        _ => 1,
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_resolve() {
        assert_eq!(find("chatgpt").unwrap().id, "openai-codex");
        assert_eq!(find("kilo-code").unwrap().id, "kilocode");
        assert_eq!(find("opencode-zen").unwrap().id, "opencode-zen");
        assert_eq!(find("qwen").unwrap().id, "alibaba");
        assert_eq!(find("groq").unwrap().id, "groq");
        assert_eq!(find("togetherai").unwrap().id, "together");
        assert_eq!(find("pplx").unwrap().id, "perplexity");
        assert_eq!(find("gh-models").unwrap().id, "github-models");
        assert!(find("gemini-antigravity").is_none());
        assert_eq!(find("antigravity").unwrap().id, "gemini");
        assert_eq!(find("OLLAMA").unwrap().id, "ollama");
    }

    #[test]
    fn catalog_has_unique_ids_and_aliases() {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        for def in PROVIDERS {
            assert!(seen.insert(def.id.to_string()), "duplicate id {}", def.id);
            for alias in def.aliases {
                assert!(seen.insert(normalize(alias)), "duplicate alias {alias}");
            }
        }
    }
}
