use serde_json::{json, Value};

use super::base::*;
use crate::connectors::{self, ConnectorStore};
use crate::utils::truncate;

pub struct ConnectorTool;

impl Tool for ConnectorTool {
    fn name(&self) -> &str {
        "connector"
    }

    fn description(&self) -> &str {
        "Use a connected service such as WhatsApp, Telegram, Slack, Discord, or a webhook. List or inspect connectors, send a message, read recent Telegram/Slack messages, or test credentials. Connectors are configured with `miniagi connectors` and reference credentials by name in SECRETS.md."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "show", "send", "inbox", "test"],
                    "description": "Default list."
                },
                "name": {"type": "string", "description": "Connector name for show/send/inbox/test."},
                "message": {"type": "string", "description": "Message text for send."},
                "limit": {"type": "integer", "description": "Maximum inbox messages. Default 10."},
                "timeout": {"type": "integer", "description": "Network timeout in seconds. Default config http_timeout."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        string_arg(args, "action")
            .unwrap_or_else(|| "list".to_string())
            .eq_ignore_ascii_case("send")
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let store = ConnectorStore::new(&ctx.app.home);
        let action = string_arg(args, "action")
            .unwrap_or_else(|| "list".to_string())
            .to_ascii_lowercase();
        let timeout = u64_arg(args, "timeout")
            .unwrap_or(ctx.app.config.http_timeout)
            .clamp(1, 300);
        let name = string_arg(args, "name").unwrap_or_default();

        match action.as_str() {
            "list" => {
                let connectors = match store.load() {
                    Ok(connectors) => connectors,
                    Err(error) => return ToolResult::fail(format!("Error: {error:#}")),
                };
                if connectors.is_empty() {
                    return ToolResult::ok(
                        "No connectors configured. Run `miniagi connectors add --help` to connect WhatsApp, Telegram, Slack, Discord, or a webhook.",
                    );
                }
                let mut out = format!("{} connector(s):\n", connectors.len());
                for connector in &connectors {
                    out.push_str(&format!("- {}\n", connector.summary(&ctx.app.secrets)));
                }
                ToolResult::ok(out)
            }
            "show" => {
                let connector = match lookup(&store, &name) {
                    Ok(connector) => connector,
                    Err(error) => return ToolResult::fail(format!("Error: {error}")),
                };
                let mut shown = connector.clone();
                shown.secret = if shown.secret.trim().is_empty() {
                    String::new()
                } else {
                    format!(
                        "{} ({})",
                        shown.secret.trim(),
                        if connector.credential_configured(&ctx.app.secrets) {
                            "set"
                        } else {
                            "missing"
                        }
                    )
                };
                match serde_json::to_string_pretty(&shown) {
                    Ok(text) => ToolResult::ok(text),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "send" => {
                let connector = match lookup(&store, &name) {
                    Ok(connector) => connector,
                    Err(error) => return ToolResult::fail(format!("Error: {error}")),
                };
                let Some(message) = string_arg(args, "message") else {
                    return ToolResult::fail("Error: send needs a message");
                };
                match connectors::send(&connector, &ctx.app.secrets, &message, timeout) {
                    Ok(result) => ToolResult::ok(result),
                    Err(error) => ToolResult::fail(format!("Error: {error:#}")),
                }
            }
            "inbox" => {
                let connector = match lookup(&store, &name) {
                    Ok(connector) => connector,
                    Err(error) => return ToolResult::fail(format!("Error: {error}")),
                };
                let limit = u64_arg(args, "limit").unwrap_or(10) as usize;
                match connectors::inbox(&connector, &ctx.app.secrets, limit, timeout) {
                    Ok(result) => ToolResult::ok(result),
                    Err(error) => ToolResult::fail(format!("Error: {error:#}")),
                }
            }
            "test" => {
                let connector = match lookup(&store, &name) {
                    Ok(connector) => connector,
                    Err(error) => return ToolResult::fail(format!("Error: {error}")),
                };
                match connectors::test(&connector, &ctx.app.secrets, timeout) {
                    Ok(result) => ToolResult::ok(result),
                    Err(error) => ToolResult::fail(format!("Error: {error:#}")),
                }
            }
            other => ToolResult::fail(format!(
                "Error: unknown connector action '{other}'; use list, show, send, inbox, or test"
            )),
        }
    }
}

fn lookup(store: &ConnectorStore, name: &str) -> Result<connectors::Connector, String> {
    if name.trim().is_empty() {
        return Err("this action needs a connector name".to_string());
    }
    match store.get(name) {
        Ok(Some(connector)) => Ok(connector),
        Ok(None) => Err(format!(
            "connector '{}' not found; use action=list",
            truncate(name, 80)
        )),
        Err(error) => Err(format!("{error:#}")),
    }
}
