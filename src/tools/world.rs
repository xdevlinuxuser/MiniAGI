use serde_json::{json, Value};

use super::base::*;
use crate::world;

fn section(title: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        format!("{title}: _none detected_")
    } else {
        format!("{}\n{}", title, lines.join("\n"))
    }
}

pub struct WorldTool;

impl Tool for WorldTool {
    fn name(&self) -> &str {
        "world"
    }

    fn description(&self) -> &str {
        "Inspect or refresh MiniAGI's model of this machine: hardware, disks, processes, network, listening services, installed tools, git state, and the working directory. Use it to reason about the environment before acting."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["summary", "refresh", "processes", "disks", "network", "services", "tools", "git", "dir", "json", "check"],
                    "description": "Default summary. refresh recaptures the snapshot and reports changes."
                },
                "name": {
                    "type": "string",
                    "description": "Command to look up for action=check. Comma-separate several names."
                }
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "summary".to_string());
        let cwd = ctx.app.cwd();
        match action.as_str() {
            "refresh" => {
                let (snapshot, changes) = ctx.app.world.refresh(&cwd);
                let mut out = snapshot.prompt_block(4000);
                if !changes.is_empty() {
                    out.push_str("\n\nChanges since last snapshot:\n");
                    for change in changes {
                        out.push_str(&format!("- {change}\n"));
                    }
                } else {
                    out.push_str("\n\nNo changes detected since the last snapshot.");
                }
                ToolResult::ok(out)
            }
            "check" => {
                let names = string_arg(args, "name").unwrap_or_default();
                let names: Vec<&str> = names
                    .split(',')
                    .map(|name| name.trim())
                    .filter(|name| !name.is_empty())
                    .collect();
                if names.is_empty() {
                    return ToolResult::fail("Error: provide 'name' for action=check.");
                }
                let lines: Vec<String> = names
                    .iter()
                    .map(|name| match world::which(name) {
                        Some(path) => format!("- {name}: {}", path.display()),
                        None => format!("- {name}: not found on PATH"),
                    })
                    .collect();
                ToolResult::ok(lines.join("\n"))
            }
            "summary" | "json" => {
                let snapshot = ctx.app.world.ensure_fresh(&cwd, ctx.app.config.world_ttl);
                if action == "json" {
                    ToolResult::ok(
                        serde_json::to_string_pretty(&snapshot)
                            .unwrap_or_else(|_| "{}".to_string()),
                    )
                } else {
                    ToolResult::ok(snapshot.prompt_block(6000))
                }
            }
            _ => {
                let snapshot = ctx.app.world.ensure_fresh(&cwd, ctx.app.config.world_ttl);
                let body = match action.as_str() {
                    "processes" => section(
                        "Processes (top CPU)",
                        &snapshot
                            .processes
                            .iter()
                            .map(|process| {
                                format!(
                                    "- pid {} {} · {:.1}% cpu · {:.1}% mem",
                                    process.pid, process.name, process.cpu, process.memory
                                )
                            })
                            .collect::<Vec<_>>(),
                    ),
                    "disks" => section(
                        "Disks",
                        &snapshot
                            .disks
                            .iter()
                            .map(|disk| {
                                format!(
                                    "- {} {:.1} GB free / {:.1} GB ({}% used)",
                                    disk.mount,
                                    disk.available_kb as f64 / 1_048_576.0,
                                    disk.total_kb as f64 / 1_048_576.0,
                                    disk.use_percent
                                )
                            })
                            .collect::<Vec<_>>(),
                    ),
                    "network" => {
                        let mut lines = vec![format!("- hostname: {}", snapshot.network.hostname)];
                        if !snapshot.network.default_gateway.is_empty() {
                            lines.push(format!(
                                "- default gateway: {}",
                                snapshot.network.default_gateway
                            ));
                        }
                        if !snapshot.network.dns_servers.is_empty() {
                            lines.push(format!(
                                "- dns: {}",
                                snapshot.network.dns_servers.join(", ")
                            ));
                        }
                        lines.extend(
                            snapshot
                                .network
                                .interfaces
                                .iter()
                                .map(|interface| format!("- {interface}")),
                        );
                        section("Network", &lines)
                    }
                    "services" => section(
                        "Listening services",
                        &snapshot
                            .services
                            .iter()
                            .map(|service| format!("- {} {}", service.protocol, service.address))
                            .collect::<Vec<_>>(),
                    ),
                    "tools" => {
                        let present: Vec<String> = snapshot
                            .applications
                            .iter()
                            .filter(|(_, present)| **present)
                            .map(|(name, _)| format!("- {name}"))
                            .collect();
                        let missing: Vec<String> = snapshot
                            .applications
                            .iter()
                            .filter(|(_, present)| !**present)
                            .map(|(name, _)| format!("- {name}"))
                            .collect();
                        format!(
                            "{}\n\n{}",
                            section("Available tools", &present),
                            section("Missing tools", &missing)
                        )
                    }
                    "git" => match &snapshot.git {
                        Some(git) => format!(
                            "- root: {}\n- branch: {}\n- head: {}\n- dirty files: {}",
                            git.root, git.branch, git.head, git.dirty_files
                        ),
                        None => "Not inside a git repository.".to_string(),
                    },
                    "dir" => section(
                        &format!("Working directory: {}", snapshot.cwd),
                        &snapshot.cwd_entries,
                    ),
                    other => {
                        return ToolResult::fail(format!("Error: unknown world action '{other}'."))
                    }
                };
                ToolResult::ok(format!("Captured {}.\n{body}", snapshot.captured_at))
            }
        }
    }
}
