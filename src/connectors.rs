//! Service connectors: WhatsApp, Telegram, Slack, Discord, Matrix, Mastodon, and webhooks.
//!
//! Connector definitions live in `<home>/CONNECTORS/connectors.json`. The file
//! never contains credentials: each connector names a key in `SECRETS.md` (or
//! the environment) and the value is resolved at send time.
//!
//! The supported actions are deliberately explicit. Telegram, Slack, and Matrix expose a
//! readable inbox; WhatsApp requires a webhook endpoint to receive messages, and Discord,
//! Mastodon, and generic webhooks are outbound. Unsupported actions fail with a
//! clear explanation instead of pretending to work.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::secrets::Secrets;
use crate::utils::{atomic_write, now_iso, slugify, truncate};

pub const CONNECTORS_README: &str = r#"# CONNECTORS

Connectors let the agent use services you already have, such as WhatsApp,
Telegram, Slack, Discord, or a generic webhook. Definitions live in
`connectors.json`; credentials stay in `../SECRETS.md`.

Create one from the CLI:

```bash
miniagi connectors add personal --kind whatsapp \
  --target 15551234567 --secret WHATSAPP_TOKEN \
  --set phone_number_id=1234567890

miniagi connectors add team --kind telegram \
  --target -1001234567890 --secret TELEGRAM_BOT_TOKEN
```

Then add the named credential to `../SECRETS.md`:

```text
WHATSAPP_TOKEN=EAAG...
TELEGRAM_BOT_TOKEN=123456:ABC...
```

Inspect and use connectors:

```bash
miniagi connectors list
miniagi connectors test personal
miniagi connectors send personal "Build finished ✅"
miniagi connectors inbox team --limit 5
```

The agent can use the same definitions through the `connector` tool. A
connector only names a secret key; secret values are resolved at call time and
are never written to `connectors.json` or shown to the model.

## Kinds

| Kind | Target | Secret | Extra settings |
| --- | --- | --- | --- |
| `whatsapp` | Recipient phone number in international format | Meta access token | `phone_number_id` (required), `api_version` |
| `telegram` | Chat id or `@channel` | Bot token | `offset` for inbox polling |
| `slack` | Channel id or `#channel` | Bot token | `thread_ts` |
| `discord` | — | Discord webhook URL | `username` |
| `matrix` | Room id (e.g. `!roomid:server`) | Access token | `room_id` (required), `homeserver` |
| `mastodon` | — | Personal access token | `instance` (default mastodon.social), `visibility` |
| `webhook` | URL (or `url` setting) | Optional bearer token | `url`, `method`, `text_field` |

WhatsApp sends through the Meta Cloud API and can verify the phone number with
`test`. Incoming WhatsApp messages are delivered by webhooks to a public
endpoint; this CLI does not host one, so `inbox` reports that honestly. Telegram
and Slack inboxes read recent messages the bot can already see. Matrix reads
recent room history through the server API. Mastodon posts through the instance
API and is outbound-only from this connector.

Review the service's own permissions and retention rules before connecting an
account. Messages sent by the agent leave this machine.
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectorKind {
    Whatsapp,
    Telegram,
    Slack,
    Discord,
    Matrix,
    Mastodon,
    Webhook,
}

impl ConnectorKind {
    pub fn parse(value: &str) -> Option<Self> {
        let normalized: String = value
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .collect();
        match normalized.as_str() {
            "whatsapp" | "wa" | "whatsappcloud" | "meta" => Some(Self::Whatsapp),
            "telegram" | "tg" => Some(Self::Telegram),
            "slack" => Some(Self::Slack),
            "discord" => Some(Self::Discord),
            "matrix" => Some(Self::Matrix),
            "mastodon" => Some(Self::Mastodon),
            "webhook" | "hook" | "generic" => Some(Self::Webhook),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Whatsapp => "whatsapp",
            Self::Telegram => "telegram",
            Self::Slack => "slack",
            Self::Discord => "discord",
            Self::Matrix => "matrix",
            Self::Mastodon => "mastodon",
            Self::Webhook => "webhook",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Whatsapp => "WhatsApp Cloud API",
            Self::Telegram => "Telegram Bot API",
            Self::Slack => "Slack Web API",
            Self::Discord => "Discord webhook",
            Self::Matrix => "Matrix server API",
            Self::Mastodon => "Mastodon API",
            Self::Webhook => "generic webhook",
        }
    }

    pub fn supports_inbox(self) -> bool {
        matches!(self, Self::Telegram | Self::Slack | Self::Matrix)
    }

    pub fn capabilities(self) -> &'static str {
        if self.supports_inbox() {
            "send, inbox, test"
        } else if matches!(self, Self::Webhook) {
            "send, validate"
        } else {
            "send, test"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connector {
    pub name: String,
    pub kind: ConnectorKind,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    /// Recipient, chat id, channel, or webhook URL depending on the kind.
    #[serde(default)]
    pub target: String,
    /// Name of a key in SECRETS.md or the environment. Never a secret value.
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
}

fn enabled_by_default() -> bool {
    true
}

impl Connector {
    pub fn new(name: &str, kind: ConnectorKind) -> Self {
        Self {
            name: name.trim().to_string(),
            kind,
            enabled: true,
            description: String::new(),
            target: String::new(),
            secret: String::new(),
            settings: BTreeMap::new(),
            created: String::new(),
            updated: String::new(),
        }
    }

    pub fn setting(&self, key: &str) -> Option<&str> {
        self.settings
            .get(key)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }

    pub fn credential_configured(&self, secrets: &Secrets) -> bool {
        !self.secret.trim().is_empty() && secrets.has(self.secret.trim())
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            bail!("connector name is required");
        }
        match self.kind {
            ConnectorKind::Whatsapp => {
                require_target(self)?;
                require_secret(self)?;
                if self.setting("phone_number_id").is_none() {
                    bail!(
                        "WhatsApp connectors need phone_number_id; pass --set phone_number_id=<id>"
                    );
                }
            }
            ConnectorKind::Telegram | ConnectorKind::Slack => {
                require_target(self)?;
                require_secret(self)?;
            }
            ConnectorKind::Discord => {
                require_secret(self)?;
            }
            ConnectorKind::Matrix => {
                require_target(self)?;
                require_secret(self)?;
                if self.setting("room_id").is_none() {
                    bail!("Matrix connectors need room_id; pass --set room_id=!roomid:server");
                }
            }
            ConnectorKind::Mastodon => {
                require_secret(self)?;
            }
            ConnectorKind::Webhook => {
                if self.target.trim().is_empty() && self.setting("url").is_none() {
                    bail!("webhook connectors need a target URL (or --set url=<url>)");
                }
            }
        }
        Ok(())
    }

    /// A short line safe for prompts and listings. Only the secret *name* is
    /// shown, never its value.
    pub fn summary(&self, secrets: &Secrets) -> String {
        let state = if self.enabled { "enabled" } else { "disabled" };
        let target = if self.target.trim().is_empty() {
            "no target".to_string()
        } else {
            format!("target {}", truncate(self.target.trim(), 80))
        };
        let credential = if self.secret.trim().is_empty() {
            "no credential".to_string()
        } else if self.credential_configured(secrets) {
            format!("credential {} (set)", self.secret.trim())
        } else {
            format!("credential {} (missing)", self.secret.trim())
        };
        let description = if self.description.trim().is_empty() {
            String::new()
        } else {
            format!(" · {}", truncate(self.description.trim(), 120))
        };
        format!(
            "{} [{}] {} · {} · {}{}",
            self.name,
            self.kind.id(),
            state,
            target,
            credential,
            description
        )
    }
}

fn require_target(connector: &Connector) -> Result<()> {
    if connector.target.trim().is_empty() {
        bail!(
            "connector '{}' has no target; pass --target <recipient/chat/channel>",
            connector.name
        );
    }
    Ok(())
}

fn require_secret(connector: &Connector) -> Result<()> {
    if connector.secret.trim().is_empty() {
        bail!(
            "connector '{}' has no secret; pass --secret <SECRET_NAME> and add it to SECRETS.md",
            connector.name
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ConnectorFile {
    #[serde(default)]
    connectors: Vec<Connector>,
}

#[derive(Debug, Clone)]
pub struct ConnectorStore {
    path: PathBuf,
}

impl ConnectorStore {
    pub fn new(home: &Path) -> Self {
        Self {
            path: home.join("CONNECTORS").join("connectors.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Vec<Connector>> {
        match fs::read_to_string(&self.path) {
            Ok(text) if text.trim().is_empty() => Ok(Vec::new()),
            Ok(text) => {
                let file: ConnectorFile = serde_json::from_str(&text)
                    .with_context(|| format!("invalid connectors file {}", self.path.display()))?;
                Ok(file.connectors)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error)
                .with_context(|| format!("cannot read connectors file {}", self.path.display())),
        }
    }

    pub fn save(&self, connectors: &[Connector]) -> Result<()> {
        let file = ConnectorFile {
            connectors: connectors.to_vec(),
        };
        let mut text = serde_json::to_string_pretty(&file)?;
        text.push('\n');
        atomic_write(&self.path, &text)?;
        set_private_permissions(&self.path);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Result<Option<Connector>> {
        let wanted = name.trim();
        Ok(self
            .load()?
            .into_iter()
            .find(|connector| connector.name.eq_ignore_ascii_case(wanted)))
    }

    pub fn upsert(&self, connector: Connector) -> Result<()> {
        let mut connectors = self.load()?;
        let now = now_iso();
        if let Some(existing) = connectors
            .iter_mut()
            .find(|existing| existing.name.eq_ignore_ascii_case(&connector.name))
        {
            let created = if existing.created.trim().is_empty() {
                now.clone()
            } else {
                existing.created.clone()
            };
            *existing = Connector {
                created,
                updated: now,
                ..connector
            };
        } else {
            connectors.push(Connector {
                created: now.clone(),
                updated: now,
                ..connector
            });
        }
        connectors.sort_by(|left, right| left.name.cmp(&right.name));
        self.save(&connectors)
    }

    pub fn remove(&self, name: &str) -> Result<bool> {
        let mut connectors = self.load()?;
        let before = connectors.len();
        connectors.retain(|connector| !connector.name.eq_ignore_ascii_case(name.trim()));
        if connectors.len() == before {
            return Ok(false);
        }
        self.save(&connectors)?;
        Ok(true)
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<bool> {
        let mut connectors = self.load()?;
        let mut changed = false;
        for connector in &mut connectors {
            if connector.name.eq_ignore_ascii_case(name.trim()) {
                connector.enabled = enabled;
                connector.updated = now_iso();
                changed = true;
            }
        }
        if changed {
            self.save(&connectors)?;
        }
        Ok(changed)
    }

    /// Prompt-sized overview of configured services. Secret values are never
    /// included; only the credential key names and whether they are present.
    pub fn prompt_block(&self, secrets: &Secrets) -> String {
        let connectors = match self.load() {
            Ok(connectors) => connectors,
            Err(error) => return format!("Connectors are unreadable: {error:#}"),
        };
        if connectors.is_empty() {
            return "No service connectors configured. Use `miniagi connectors add` or the connector tool to connect one.".to_string();
        }
        connectors
            .iter()
            .take(20)
            .map(|connector| format!("- {}", connector.summary(secrets)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn credential(connector: &Connector, secrets: &Secrets) -> Result<String> {
    let key = connector.secret.trim();
    if key.is_empty() {
        bail!(
            "connector '{}' has no secret; set one with `miniagi connectors add ... --secret <NAME>`",
            connector.name
        );
    }
    secrets.get(key).ok_or_else(|| {
        anyhow!("credential '{key}' is not set; add {key}=... to SECRETS.md or the environment")
    })
}

fn require_enabled(connector: &Connector) -> Result<()> {
    if !connector.enabled {
        bail!(
            "connector '{}' is disabled; enable it with `miniagi connectors enable {}`",
            connector.name,
            connector.name
        );
    }
    Ok(())
}

fn request_json(
    method: &str,
    url: &str,
    body: Option<&Value>,
    headers: &[(&str, String)],
    timeout: u64,
) -> Result<Value> {
    let mut request = ureq::request(method, url)
        .set(
            "User-Agent",
            &format!("MiniAGI/{}", env!("CARGO_PKG_VERSION")),
        )
        .set("Accept", "application/json")
        .timeout(Duration::from_secs(timeout.clamp(1, 300)));
    for (key, value) in headers {
        request = request.set(key, value);
    }

    let response = match body {
        Some(body) => request.send_json(body.clone()),
        None if method.eq_ignore_ascii_case("GET") => request.call(),
        None => request.send_string(""),
    };

    let response = match response {
        Ok(response) => response,
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            bail!("HTTP {code}: {}", truncate(body.trim(), 1200));
        }
        Err(ureq::Error::Transport(error)) => bail!("network error: {error}"),
    };

    let text = response.into_string().unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text)
        .with_context(|| format!("invalid JSON response: {}", truncate(&text, 600)))
}

fn ensure_api_ok(service: &str, value: &Value) -> Result<()> {
    if value.get("ok") == Some(&Value::Bool(false)) {
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        let detail = value
            .get("response_metadata")
            .and_then(|metadata| metadata.get("messages"))
            .and_then(Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|value| !value.is_empty());
        match detail {
            Some(detail) => bail!("{service} error: {error} ({detail})"),
            None => bail!("{service} error: {error}"),
        }
    }
    Ok(())
}

fn chat_id(value: &str) -> Value {
    match value.trim().parse::<i64>() {
        Ok(number) => json!(number),
        Err(_) => json!(value.trim()),
    }
}

fn whatsapp_payload(connector: &Connector, message: &str) -> Value {
    json!({
        "messaging_product": "whatsapp",
        "recipient_type": "individual",
        "to": connector.target.trim(),
        "type": "text",
        "text": {"preview_url": false, "body": message}
    })
}

fn telegram_payload(connector: &Connector, message: &str) -> Value {
    json!({
        "chat_id": chat_id(&connector.target),
        "text": message,
        "disable_web_page_preview": true
    })
}

fn slack_payload(connector: &Connector, message: &str) -> Value {
    let mut payload = json!({
        "channel": connector.target.trim(),
        "text": message,
        "unfurl_links": false,
        "unfurl_media": false
    });
    if let Some(thread) = connector.setting("thread_ts") {
        payload["thread_ts"] = json!(thread);
    }
    payload
}

fn webhook_payload(connector: &Connector, message: &str) -> Value {
    match connector.setting("text_field") {
        Some(field) => json!({ field: message }),
        None => json!({
            "text": message,
            "message": message,
            "connector": connector.name,
            "timestamp": now_iso()
        }),
    }
}

fn webhook_url(connector: &Connector) -> Result<&str> {
    connector
        .setting("url")
        .or_else(|| {
            let target = connector.target.trim();
            (!target.is_empty()).then_some(target)
        })
        .ok_or_else(|| anyhow!("connector '{}' has no webhook URL", connector.name))
}

pub fn send(
    connector: &Connector,
    secrets: &Secrets,
    message: &str,
    timeout: u64,
) -> Result<String> {
    require_enabled(connector)?;
    if message.trim().is_empty() {
        bail!("message is empty");
    }
    connector.validate()?;
    let message = message.trim();

    match connector.kind {
        ConnectorKind::Whatsapp => {
            let token = credential(connector, secrets)?;
            let phone_number_id = connector
                .setting("phone_number_id")
                .expect("validated WhatsApp connector");
            let api_version = connector.setting("api_version").unwrap_or("v20.0");
            let url =
                format!("https://graph.facebook.com/{api_version}/{phone_number_id}/messages");
            let response = request_json(
                "POST",
                &url,
                Some(&whatsapp_payload(connector, message)),
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            let id = response
                .pointer("/messages/0/id")
                .and_then(Value::as_str)
                .unwrap_or("accepted");
            Ok(format!(
                "WhatsApp message accepted ({id}) for {}",
                truncate(connector.target.trim(), 80)
            ))
        }
        ConnectorKind::Telegram => {
            let token = credential(connector, secrets)?;
            let url = format!("https://api.telegram.org/bot{token}/sendMessage");
            let response = request_json(
                "POST",
                &url,
                Some(&telegram_payload(connector, message)),
                &[],
                timeout,
            )?;
            ensure_api_ok("Telegram", &response)?;
            let id = response
                .pointer("/result/message_id")
                .and_then(Value::as_i64)
                .map(|id| id.to_string())
                .unwrap_or_else(|| "sent".to_string());
            Ok(format!(
                "Telegram message sent ({id}) to {}",
                truncate(connector.target.trim(), 80)
            ))
        }
        ConnectorKind::Slack => {
            let token = credential(connector, secrets)?;
            let response = request_json(
                "POST",
                "https://slack.com/api/chat.postMessage",
                Some(&slack_payload(connector, message)),
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            ensure_api_ok("Slack", &response)?;
            let ts = response.get("ts").and_then(Value::as_str).unwrap_or("sent");
            Ok(format!(
                "Slack message sent ({ts}) to {}",
                truncate(connector.target.trim(), 80)
            ))
        }
        ConnectorKind::Discord => {
            let webhook = credential(connector, secrets)?;
            let mut payload = json!({"content": message});
            if let Some(username) = connector.setting("username") {
                payload["username"] = json!(username);
            }
            request_json("POST", &webhook, Some(&payload), &[], timeout)?;
            Ok("Discord webhook message sent".to_string())
        }
        ConnectorKind::Matrix => {
            let token = credential(connector, secrets)?;
            let room_id = connector
                .setting("room_id")
                .expect("validated Matrix connector");
            let homeserver = connector
                .setting("homeserver")
                .unwrap_or("https://matrix.org");
            let homeserver = homeserver.trim_end_matches('/');
            let url = format!(
                "{homeserver}/_matrix/client/r0/rooms/{room_id}/send/m.room.text",
                room_id = urlencoding::encode(room_id)
            );
            let txn_id = format!("miniagi-{}", now_iso());
            let payload = json!({
                "msgtype": "m.text",
                "body": message,
            });
            let response = request_json(
                "PUT",
                &format!("{url}?txnId={txn_id}"),
                Some(&payload),
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            let event_id = response
                .pointer("/event_id")
                .and_then(Value::as_str)
                .unwrap_or("accepted");
            Ok(format!(
                "Matrix message sent ({event_id}) to {}",
                truncate(room_id, 80)
            ))
        }
        ConnectorKind::Mastodon => {
            let token = credential(connector, secrets)?;
            let instance = connector.setting("instance").unwrap_or("mastodon.social");
            let instance = instance.trim_end_matches('/');
            let url = format!("{instance}/api/v1/statuses");
            let payload = json!({
                "status": message,
                "visibility": connector.setting("visibility").unwrap_or("public"),
            });
            let response = request_json(
                "POST",
                &url,
                Some(&payload),
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            let id = response
                .pointer("/id")
                .and_then(Value::as_str)
                .unwrap_or("accepted");
            Ok(format!(
                "Mastodon post created ({id}) on {}",
                truncate(instance, 80)
            ))
        }
        ConnectorKind::Webhook => {
            let url = webhook_url(connector)?;
            let method = connector.setting("method").unwrap_or("POST");
            let mut headers = Vec::new();
            if !connector.secret.trim().is_empty() {
                let token = credential(connector, secrets)?;
                headers.push(("Authorization", format!("Bearer {token}")));
            }
            let body = if method.eq_ignore_ascii_case("GET") {
                None
            } else {
                Some(webhook_payload(connector, message))
            };
            let response = request_json(method, url, body.as_ref(), &headers, timeout)?;
            let preview = if response.is_null() {
                String::new()
            } else {
                format!(" · {}", truncate(&response.to_string(), 300))
            };
            Ok(format!(
                "webhook {method} accepted by {}{preview}",
                truncate(url, 120)
            ))
        }
    }
}

pub fn test(connector: &Connector, secrets: &Secrets, timeout: u64) -> Result<String> {
    connector.validate()?;
    match connector.kind {
        ConnectorKind::Whatsapp => {
            let token = credential(connector, secrets)?;
            let phone_number_id = connector
                .setting("phone_number_id")
                .expect("validated WhatsApp connector");
            let api_version = connector.setting("api_version").unwrap_or("v20.0");
            let url = format!(
                "https://graph.facebook.com/{api_version}/{phone_number_id}?fields=display_phone_number,verified_name,quality_rating"
            );
            let response = request_json(
                "GET",
                &url,
                None,
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            let name = response
                .get("verified_name")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let number = response
                .get("display_phone_number")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Ok(format!("WhatsApp credentials work: {name} ({number})"))
        }
        ConnectorKind::Telegram => {
            let token = credential(connector, secrets)?;
            let url = format!("https://api.telegram.org/bot{token}/getMe");
            let response = request_json("GET", &url, None, &[], timeout)?;
            ensure_api_ok("Telegram", &response)?;
            let username = response
                .pointer("/result/username")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Ok(format!("Telegram bot credentials work: @{username}"))
        }
        ConnectorKind::Slack => {
            let token = credential(connector, secrets)?;
            let response = request_json(
                "POST",
                "https://slack.com/api/auth.test",
                None,
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            ensure_api_ok("Slack", &response)?;
            let team = response
                .get("team")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let user = response
                .get("user")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Ok(format!("Slack credentials work: {user} in {team}"))
        }
        ConnectorKind::Discord => {
            let webhook = credential(connector, secrets)?;
            let response = request_json("GET", &webhook, None, &[], timeout)?;
            let name = response
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("webhook");
            let channel = response
                .get("channel_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown channel");
            Ok(format!("Discord webhook is reachable: {name} ({channel})"))
        }
        ConnectorKind::Matrix => {
            let token = credential(connector, secrets)?;
            let room_id = connector
                .setting("room_id")
                .expect("validated Matrix connector");
            let homeserver = connector
                .setting("homeserver")
                .unwrap_or("https://matrix.org");
            let homeserver = homeserver.trim_end_matches('/');
            let url = format!(
                "{homeserver}/_matrix/client/r0/rooms/{room_id}/state/m.room.name",
                room_id = urlencoding::encode(room_id)
            );
            let response = request_json(
                "GET",
                &url,
                None,
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            let name = response
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("room");
            Ok(format!("Matrix credentials work: room '{name}'"))
        }
        ConnectorKind::Mastodon => {
            let token = credential(connector, secrets)?;
            let instance = connector.setting("instance").unwrap_or("mastodon.social");
            let instance = instance.trim_end_matches('/');
            let url = format!("{instance}/api/v1/accounts/verify_credentials");
            let response = request_json(
                "GET",
                &url,
                None,
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            let username = response
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let domain = response
                .get("domain")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Ok(format!("Mastodon credentials work: @{username}@{domain}"))
        }
        ConnectorKind::Webhook => {
            let url = webhook_url(connector)?;
            if !url.starts_with("http://") && !url.starts_with("https://") {
                bail!("webhook URL must start with http:// or https://");
            }
            if !connector.secret.trim().is_empty() && !connector.credential_configured(secrets) {
                bail!(
                    "credential '{}' is not set in SECRETS.md or the environment",
                    connector.secret.trim()
                );
            }
            Ok(format!(
                "webhook configuration looks valid for {}; send a message to verify the endpoint",
                truncate(url, 120)
            ))
        }
    }
}

pub fn inbox(
    connector: &Connector,
    secrets: &Secrets,
    limit: usize,
    timeout: u64,
) -> Result<String> {
    require_enabled(connector)?;
    connector.validate()?;
    let limit = limit.clamp(1, 100);
    match connector.kind {
        ConnectorKind::Telegram => {
            let token = credential(connector, secrets)?;
            let mut url = format!(
                "https://api.telegram.org/bot{token}/getUpdates?limit={limit}&allowed_updates=%5B%22message%22%2C%22edited_message%22%2C%22channel_post%22%5D"
            );
            if let Some(offset) = connector.setting("offset") {
                url.push_str(&format!("&offset={}", encode_query(offset)));
            }
            let response = request_json("GET", &url, None, &[], timeout)?;
            ensure_api_ok("Telegram", &response)?;
            let updates = response
                .get("result")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(render_telegram_updates(&updates, &connector.target, limit))
        }
        ConnectorKind::Matrix => {
            let token = credential(connector, secrets)?;
            let room_id = connector
                .setting("room_id")
                .expect("validated Matrix connector");
            let homeserver = connector.setting("homeserver").unwrap_or("https://matrix.org");
            let homeserver = homeserver.trim_end_matches('/');
            let url = format!(
                "{homeserver}/_matrix/client/r0/rooms/{room_id}/messages?dir=b&limit={limit}",
                room_id = urlencoding::encode(room_id)
            );
            let response = request_json(
                "GET",
                &url,
                None,
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            ensure_api_ok("Matrix", &response)?;
            let chunk = response
                .get("chunk")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(render_matrix_messages(&chunk, limit))
        }
        ConnectorKind::Slack => {
            let token = credential(connector, secrets)?;
            let url = format!(
                "https://slack.com/api/conversations.history?channel={}&limit={limit}",
                encode_query(connector.target.trim())
            );
            let response = request_json(
                "GET",
                &url,
                None,
                &[("Authorization", format!("Bearer {token}"))],
                timeout,
            )?;
            ensure_api_ok("Slack", &response)?;
            let messages = response
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(render_slack_messages(&messages, limit))
        }
        ConnectorKind::Whatsapp => bail!(
            "WhatsApp Cloud API delivers incoming messages through a webhook, not a polling API. This CLI does not host a public webhook endpoint; use the WhatsApp app or forward webhooks to a service you run."
        ),
        ConnectorKind::Discord => bail!(
            "Discord webhooks are outbound only. Use a Discord bot with the Gateway API if you need to read messages."
        ),
        ConnectorKind::Mastodon => bail!(
            "Mastodon posts are outbound only through this connector; use the API directly for a timeline."
        ),
        ConnectorKind::Webhook => bail!(
            "generic webhooks are outbound only; use the http tool for an inbound endpoint you control"
        ),
    }
}

fn render_telegram_updates(updates: &[Value], target: &str, limit: usize) -> String {
    let wanted = target.trim();
    let mut lines = Vec::new();
    for update in updates {
        let message = update
            .get("message")
            .or_else(|| update.get("edited_message"))
            .or_else(|| update.get("channel_post"))
            .or_else(|| update.get("edited_channel_post"));
        let Some(message) = message else {
            continue;
        };
        let chat_id = message
            .pointer("/chat/id")
            .and_then(Value::as_i64)
            .map(|id| id.to_string())
            .unwrap_or_default();
        let chat_name = message
            .pointer("/chat/username")
            .and_then(Value::as_str)
            .or_else(|| message.pointer("/chat/title").and_then(Value::as_str))
            .unwrap_or("chat");
        if !wanted.is_empty() && !wanted.eq_ignore_ascii_case(&chat_id) && !wanted.eq(chat_name) {
            continue;
        }
        let from = message
            .pointer("/from/username")
            .and_then(Value::as_str)
            .or_else(|| message.pointer("/from/first_name").and_then(Value::as_str))
            .unwrap_or("unknown");
        let text = message
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| message.get("caption").and_then(Value::as_str))
            .unwrap_or("[non-text message]");
        let date = message
            .get("date")
            .and_then(Value::as_i64)
            .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
            .map(|date| date.with_timezone(&chrono::Local).to_rfc3339())
            .unwrap_or_else(|| "unknown time".to_string());
        lines.push(format!(
            "[{date}] {chat_name} ({chat_id}) @{from}: {}",
            truncate(text.replace('\n', " ").trim(), 400)
        ));
        if lines.len() >= limit {
            break;
        }
    }
    if lines.is_empty() {
        "No pending messages for this connector. Telegram only returns updates the bot has not confirmed yet; set an `offset` setting to choose where polling starts.".to_string()
    } else {
        lines.join("\n")
    }
}

fn render_slack_messages(messages: &[Value], limit: usize) -> String {
    let mut lines = Vec::new();
    for message in messages {
        let user = message
            .get("user")
            .and_then(Value::as_str)
            .or_else(|| message.get("bot_id").and_then(Value::as_str))
            .unwrap_or("unknown");
        let text = message
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("[non-text message]");
        let ts = message
            .get("ts")
            .and_then(Value::as_str)
            .unwrap_or("unknown time");
        lines.push(format!(
            "[{ts}] {user}: {}",
            truncate(text.replace('\n', " ").trim(), 400)
        ));
        if lines.len() >= limit {
            break;
        }
    }
    if lines.is_empty() {
        "No recent messages visible to this Slack token. Check that the bot is in the channel and has the channels:history scope.".to_string()
    } else {
        lines.join("\n")
    }
}

fn render_matrix_messages(chunk: &[Value], limit: usize) -> String {
    let mut lines = Vec::new();
    for event in chunk {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        if event_type != "m.room.message" {
            continue;
        }
        let content = event.get("content").unwrap_or(&Value::Null);
        let sender = event
            .get("sender")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let text = content
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("[non-text message]");
        let origin_server_ts = event.get("origin_server_ts").and_then(Value::as_i64);
        let date = origin_server_ts
            .and_then(|millis| chrono::DateTime::from_timestamp(millis / 1000, 0))
            .map(|date| date.with_timezone(&chrono::Local).to_rfc3339())
            .unwrap_or_else(|| "unknown time".to_string());
        lines.push(format!(
            "[{date}] {}: {}",
            truncate(sender, 80),
            truncate(text.replace('\n', " ").trim(), 400)
        ));
        if lines.len() >= limit {
            break;
        }
    }
    if lines.is_empty() {
        "No recent messages visible in this Matrix room. Make sure the access token can read the room history.".to_string()
    } else {
        lines.join("\n")
    }
}

fn encode_query(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b'@' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Normalize a user-supplied connector name to a stable slug.
pub fn normalize_name(value: &str) -> String {
    let slug = slugify(value, 48);
    if slug.is_empty() {
        "connector".to_string()
    } else {
        slug
    }
}

fn set_private_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn temp_store() -> (std::path::PathBuf, ConnectorStore) {
        let dir = std::env::temp_dir().join(format!(
            "miniagi-connectors-{}-{}",
            std::process::id(),
            crate::utils::random_u32()
        ));
        fs::create_dir_all(&dir).unwrap();
        let store = ConnectorStore::new(&dir);
        (dir, store)
    }

    fn secret_map(pairs: &[(&str, &str)]) -> Secrets {
        Secrets {
            values: pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<HashMap<_, _>>(),
            path: None,
        }
    }

    #[test]
    fn kinds_parse_aliases_and_capabilities() {
        assert_eq!(
            ConnectorKind::parse("WhatsApp"),
            Some(ConnectorKind::Whatsapp)
        );
        assert_eq!(ConnectorKind::parse("tg"), Some(ConnectorKind::Telegram));
        assert_eq!(ConnectorKind::parse("slack"), Some(ConnectorKind::Slack));
        assert_eq!(
            ConnectorKind::parse("discord"),
            Some(ConnectorKind::Discord)
        );
        assert_eq!(
            ConnectorKind::parse("generic"),
            Some(ConnectorKind::Webhook)
        );
        assert_eq!(ConnectorKind::parse("nope"), None);
        assert!(ConnectorKind::Telegram.supports_inbox());
        assert!(!ConnectorKind::Whatsapp.supports_inbox());
    }

    #[test]
    fn store_roundtrip_enable_and_remove() {
        let (dir, store) = temp_store();
        let mut connector = Connector::new("Personal", ConnectorKind::Telegram);
        connector.target = "123".to_string();
        connector.secret = "TELEGRAM_BOT_TOKEN".to_string();
        store.upsert(connector).unwrap();

        let saved = store.get("personal").unwrap().expect("saved connector");
        assert_eq!(saved.name, "Personal");
        assert!(saved.enabled);
        assert!(!saved.created.is_empty());

        assert!(store.set_enabled("personal", false).unwrap());
        assert!(!store.get("personal").unwrap().unwrap().enabled);
        assert!(store.remove("personal").unwrap());
        assert!(!store.remove("personal").unwrap());
        assert!(store.load().unwrap().is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validation_requires_service_fields() {
        let mut whatsapp = Connector::new("wa", ConnectorKind::Whatsapp);
        whatsapp.target = "15551234567".to_string();
        whatsapp.secret = "WA_TOKEN".to_string();
        assert!(whatsapp.validate().is_err());
        whatsapp
            .settings
            .insert("phone_number_id".to_string(), "123".to_string());
        assert!(whatsapp.validate().is_ok());

        let mut webhook = Connector::new("hook", ConnectorKind::Webhook);
        assert!(webhook.validate().is_err());
        webhook.target = "https://example.test/hook".to_string();
        assert!(webhook.validate().is_ok());
    }

    #[test]
    fn prompt_block_never_leaks_secret_values() {
        let (dir, store) = temp_store();
        let mut connector = Connector::new("personal", ConnectorKind::Whatsapp);
        connector.target = "15551234567".to_string();
        connector.secret = "WHATSAPP_TOKEN".to_string();
        connector
            .settings
            .insert("phone_number_id".to_string(), "123".to_string());
        store.upsert(connector).unwrap();

        let secrets = secret_map(&[("WHATSAPP_TOKEN", "super-secret-value")]);
        let block = store.prompt_block(&secrets);
        assert!(block.contains("WHATSAPP_TOKEN (set)"));
        assert!(!block.contains("super-secret-value"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn payloads_target_the_configured_recipient() {
        let mut connector = Connector::new("personal", ConnectorKind::Whatsapp);
        connector.target = "15551234567".to_string();
        connector.secret = "WA".to_string();
        connector
            .settings
            .insert("phone_number_id".to_string(), "999".to_string());
        let payload = whatsapp_payload(&connector, "hello");
        assert_eq!(payload["to"], "15551234567");
        assert_eq!(payload["text"]["body"], "hello");

        connector.kind = ConnectorKind::Telegram;
        connector.target = "-100123".to_string();
        let payload = telegram_payload(&connector, "hi");
        assert_eq!(payload["chat_id"], -100123);
        assert_eq!(payload["text"], "hi");

        connector.kind = ConnectorKind::Slack;
        connector.target = "#builds".to_string();
        let payload = slack_payload(&connector, "done");
        assert_eq!(payload["channel"], "#builds");
        assert_eq!(payload["text"], "done");
    }

    #[test]
    fn inbox_rendering_is_bounded_and_filtered() {
        let updates = vec![
            json!({"message": {"chat": {"id": 1, "username": "one"}, "from": {"username": "alice"}, "text": "hi", "date": 0}}),
            json!({"message": {"chat": {"id": 2, "username": "two"}, "from": {"username": "bob"}, "text": "other", "date": 0}}),
        ];
        let rendered = render_telegram_updates(&updates, "1", 10);
        assert!(rendered.contains("alice"));
        assert!(!rendered.contains("bob"));

        let messages = vec![
            json!({"user": "U1", "text": "first", "ts": "1.0"}),
            json!({"user": "U2", "text": "second", "ts": "2.0"}),
        ];
        let rendered = render_slack_messages(&messages, 1);
        assert!(rendered.contains("first"));
        assert!(!rendered.contains("second"));
    }
}
