use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::base::*;
use super::custom::shell_quote;
use super::exec::{self, Captured};
use crate::utils::{resolve_path, truncate};

fn env(ctx: &ToolContext) -> HashMap<String, String> {
    ctx.app.secrets.env_for_tools()
}

fn from_capture(captured: Captured) -> ToolResult {
    let output = captured.combined(30_000);
    if captured.ok {
        ToolResult::ok(output)
    } else {
        ToolResult::fail(output)
    }
}

fn which(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

fn ps_command() -> &'static str {
    if cfg!(target_os = "macos") {
        "ps -Ao pid,ppid,pcpu,pmem,etime,args"
    } else {
        "ps -eo pid,ppid,pcpu,pmem,etime,args --sort=-pcpu 2>/dev/null || ps aux"
    }
}

pub struct ProcessTool;

impl Tool for ProcessTool {
    fn name(&self) -> &str {
        "process"
    }

    fn description(&self) -> &str {
        "Inspect processes: list top processes, find by name or argument, or show details for one pid. Read-only; use kill to signal a process."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "find", "info"], "description": "Default list."},
                "filter": {"type": "string", "description": "Substring for list/find."},
                "pid": {"type": "integer", "description": "Process id for action=info."},
                "limit": {"type": "integer", "description": "Maximum rows for list. Default 20."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "list".to_string());
        let cwd = ctx.app.cwd();
        let env = env(ctx);
        match action.as_str() {
            "list" => {
                let limit = u64_arg(args, "limit").unwrap_or(20).clamp(1, 200) as usize;
                let filter = string_arg(args, "filter").unwrap_or_default();
                let captured = match exec::capture(ps_command(), &cwd, 20, &env, None) {
                    Ok(captured) => captured,
                    Err(error) => return ToolResult::fail(format!("Error: {error}")),
                };
                if !captured.ok {
                    return ToolResult::fail(captured.combined(4000));
                }
                let needle = filter.to_lowercase();
                let mut lines = captured.stdout.lines();
                let header = lines.next().unwrap_or("");
                let rows: Vec<&str> = lines
                    .filter(|line| needle.is_empty() || line.to_lowercase().contains(&needle))
                    .take(limit)
                    .collect();
                ToolResult::ok(format!("{header}\n{}", rows.join("\n")))
            }
            "find" => {
                let filter = match required_string(args, "filter") {
                    Ok(value) => value,
                    Err(error) => return error,
                };
                let command = format!(
                    "{} | grep -i -- {} | grep -v grep",
                    ps_command(),
                    shell_quote(&filter)
                );
                match exec::capture(&command, &cwd, 20, &env, None) {
                    Ok(captured) if captured.ok => {
                        ToolResult::ok(truncate(captured.stdout.trim_end(), 30_000))
                    }
                    Ok(captured) if captured.code == Some(1) => {
                        ToolResult::ok(format!("no processes matching '{filter}'"))
                    }
                    Ok(captured) => ToolResult::fail(captured.combined(4000)),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "info" => {
                let pid = match i64_arg(args, "pid") {
                    Some(pid) if pid > 0 => pid,
                    _ => return ToolResult::fail("Error: action=info needs a positive pid."),
                };
                let proc_dir = PathBuf::from(format!("/proc/{pid}"));
                if proc_dir.exists() {
                    let mut out = Vec::new();
                    if let Ok(status) = fs::read_to_string(proc_dir.join("status")) {
                        let interesting: Vec<&str> = status
                            .lines()
                            .filter(|line| {
                                line.starts_with("Name:")
                                    || line.starts_with("State:")
                                    || line.starts_with("PPid:")
                                    || line.starts_with("Threads:")
                                    || line.starts_with("VmRSS:")
                            })
                            .collect();
                        out.push(interesting.join("\n"));
                    }
                    if let Ok(cmdline) = fs::read(proc_dir.join("cmdline")) {
                        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
                        out.push(format!("cmdline: {}", text.trim()));
                    }
                    if let Ok(cwd) = fs::read_link(proc_dir.join("cwd")) {
                        out.push(format!("cwd: {}", cwd.display()));
                    }
                    if let Ok(exe) = fs::read_link(proc_dir.join("exe")) {
                        out.push(format!("exe: {}", exe.display()));
                    }
                    ToolResult::ok(out.join("\n"))
                } else {
                    let command = format!("ps -p {pid} -o pid,ppid,pcpu,pmem,etime,args");
                    match exec::capture(&command, &cwd, 20, &env, None) {
                        Ok(captured) => from_capture(captured),
                        Err(error) => ToolResult::fail(format!("Error: {error}")),
                    }
                }
            }
            other => ToolResult::fail(format!("Error: unknown process action '{other}'.")),
        }
    }
}

pub struct KillTool;

impl Tool for KillTool {
    fn name(&self) -> &str {
        "kill"
    }

    fn description(&self) -> &str {
        "Send a signal to a process by pid. Default TERM. Refuses pid 0 and 1. Use process info first to verify the target."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pid": {"type": "integer", "description": "Process id."},
                "signal": {"type": "string", "description": "TERM, KILL, HUP, INT, QUIT, or a number. Default TERM."}
            },
            "required": ["pid"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, _ctx: &ToolContext) -> ToolResult {
        let pid = match i64_arg(args, "pid") {
            Some(pid) if pid > 1 && pid <= i32::MAX as i64 => pid as i32,
            _ => return ToolResult::fail("Error: pid must be greater than 1."),
        };
        let signal_name = string_arg(args, "signal").unwrap_or_else(|| "TERM".to_string());
        let signal = match signal_name.to_ascii_uppercase().as_str() {
            "TERM" | "15" => 15,
            "KILL" | "9" => 9,
            "HUP" | "1" => 1,
            "INT" | "2" => 2,
            "QUIT" | "3" => 3,
            other => match other.parse::<i32>() {
                Ok(value) if (1..=64).contains(&value) => value,
                _ => return ToolResult::fail(format!("Error: unknown signal '{signal_name}'.")),
            },
        };
        #[cfg(unix)]
        {
            let result = unsafe { libc::kill(pid, signal) };
            if result == 0 {
                ToolResult::ok(format!("sent signal {signal} to pid {pid}"))
            } else {
                ToolResult::fail(format!(
                    "Error: could not signal pid {pid}: {}",
                    std::io::Error::last_os_error()
                ))
            }
        }
        #[cfg(not(unix))]
        {
            let _ = signal;
            let captured = Command::new("taskkill")
                .arg("/PID")
                .arg(pid.to_string())
                .arg("/F")
                .output();
            match captured {
                Ok(output) if output.status.success() => {
                    ToolResult::ok(format!("terminated pid {pid}"))
                }
                Ok(output) => ToolResult::fail(format!(
                    "Error: taskkill failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                )),
                Err(error) => ToolResult::fail(format!("Error: {error}")),
            }
        }
        #[cfg(not(unix))]
        let _ = _ctx;
    }
}

pub struct NetworkTool;

impl Tool for NetworkTool {
    fn name(&self) -> &str {
        "network"
    }

    fn description(&self) -> &str {
        "Network diagnostics: interfaces, listening ports, ping, DNS lookup, and TCP port checks. Read-only."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["interfaces", "listening", "ping", "dns", "check"], "description": "Default interfaces."},
                "host": {"type": "string", "description": "Hostname for ping/dns/check. Default 127.0.0.1 for check."},
                "port": {"type": "integer", "description": "Port for action=check."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "interfaces".to_string());
        let cwd = ctx.app.cwd();
        let env = env(ctx);
        match action.as_str() {
            "interfaces" => {
                let command = "ip -brief addr 2>/dev/null || ifconfig 2>/dev/null || ipconfig";
                match exec::capture(command, &cwd, 20, &env, None) {
                    Ok(captured) => from_capture(captured),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "listening" => {
                let command =
                    "ss -tulpn 2>/dev/null || netstat -tulpn 2>/dev/null || lsof -i -P -n | head -100";
                match exec::capture(command, &cwd, 20, &env, None) {
                    Ok(captured) => from_capture(captured),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "ping" => {
                let host = match required_string(args, "host") {
                    Ok(value) => value,
                    Err(error) => return error,
                };
                let command = format!(
                    "ping -c 3 -W 2 {} 2>/dev/null || ping -c 3 -t 3 {}",
                    shell_quote(&host),
                    shell_quote(&host)
                );
                match exec::capture(&command, &cwd, 20, &env, None) {
                    Ok(captured) => from_capture(captured),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "dns" => {
                let host = match required_string(args, "host") {
                    Ok(value) => value,
                    Err(error) => return error,
                };
                let command = format!(
                    "getent hosts {} 2>/dev/null || nslookup {} 2>/dev/null || dig +short {}",
                    shell_quote(&host),
                    shell_quote(&host),
                    shell_quote(&host)
                );
                match exec::capture(&command, &cwd, 20, &env, None) {
                    Ok(captured) => from_capture(captured),
                    Err(error) => ToolResult::fail(format!("Error: {error}")),
                }
            }
            "check" => {
                let host = string_arg(args, "host").unwrap_or_else(|| "127.0.0.1".to_string());
                let Some(port) = u64_arg(args, "port") else {
                    return ToolResult::fail("Error: action=check needs a port.");
                };
                if port == 0 || port > 65535 {
                    return ToolResult::fail("Error: port must be 1-65535.");
                }
                let address = format!("{host}:{port}");
                let Ok(mut addresses) = address.to_socket_addrs() else {
                    return ToolResult::fail(format!("Error: could not resolve {address}"));
                };
                let Some(address) = addresses.next() else {
                    return ToolResult::fail(format!("Error: no addresses for {address}"));
                };
                let start = Instant::now();
                match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
                    Ok(_) => ToolResult::ok(format!(
                        "{address} is open ({} ms)",
                        start.elapsed().as_millis()
                    )),
                    Err(error) => {
                        ToolResult::ok(format!("{address} is closed or unreachable: {error}"))
                    }
                }
            }
            other => ToolResult::fail(format!("Error: unknown network action '{other}'.")),
        }
    }
}

struct Manager {
    id: &'static str,
    binary: &'static str,
    install: &'static str,
    remove: &'static str,
    update: &'static str,
    search: &'static str,
    info: &'static str,
    list: &'static str,
}

const MANAGERS: &[Manager] = &[
    Manager {
        id: "xbps",
        binary: "xbps-install",
        install: "xbps-install -y",
        remove: "xbps-remove -y",
        update: "xbps-install -Syu",
        search: "xbps-query -Rs",
        info: "xbps-query -R",
        list: "xbps-query -l",
    },
    Manager {
        id: "apt",
        binary: "apt-get",
        install: "apt-get install -y",
        remove: "apt-get remove -y",
        update: "apt-get update && apt-get upgrade -y",
        search: "apt-cache search",
        info: "apt-cache show",
        list: "dpkg-query -W",
    },
    Manager {
        id: "dnf",
        binary: "dnf",
        install: "dnf install -y",
        remove: "dnf remove -y",
        update: "dnf upgrade -y",
        search: "dnf search",
        info: "dnf info",
        list: "dnf list installed",
    },
    Manager {
        id: "pacman",
        binary: "pacman",
        install: "pacman -S --noconfirm",
        remove: "pacman -Rns --noconfirm",
        update: "pacman -Syu --noconfirm",
        search: "pacman -Ss",
        info: "pacman -Si",
        list: "pacman -Q",
    },
    Manager {
        id: "zypper",
        binary: "zypper",
        install: "zypper --non-interactive install",
        remove: "zypper --non-interactive remove",
        update: "zypper --non-interactive update",
        search: "zypper search",
        info: "zypper info",
        list: "zypper packages --installed-only",
    },
    Manager {
        id: "apk",
        binary: "apk",
        install: "apk add",
        remove: "apk del",
        update: "apk upgrade --available",
        search: "apk search",
        info: "apk info",
        list: "apk info -v",
    },
    Manager {
        id: "brew",
        binary: "brew",
        install: "brew install",
        remove: "brew uninstall",
        update: "brew upgrade",
        search: "brew search",
        info: "brew info",
        list: "brew list --versions",
    },
];

fn detect_managers() -> Vec<&'static Manager> {
    MANAGERS
        .iter()
        .filter(|manager| which(manager.binary))
        .collect()
}

pub struct PackageTool;

impl Tool for PackageTool {
    fn name(&self) -> &str {
        "package"
    }

    fn description(&self) -> &str {
        "Work with the system package manager: detect, search, info, list, install, remove, update. Does not add sudo; if elevation is required the command fails and shows why. Mutating actions are permission-gated."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["detect", "search", "info", "list", "install", "remove", "update"], "description": "Default detect."},
                "package": {"type": "string", "description": "Package name for search/info/install/remove."},
                "manager": {"type": "string", "description": "Force a manager id: xbps, apt, dnf, pacman, zypper, apk, brew."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        matches!(
            string_arg(args, "action").as_deref(),
            Some("install" | "remove" | "update")
        )
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "detect".to_string());
        let managers = detect_managers();
        if action == "detect" {
            if managers.is_empty() {
                return ToolResult::fail("Error: no known package manager found on PATH.");
            }
            return ToolResult::ok(format!(
                "detected: {}",
                managers
                    .iter()
                    .map(|manager| manager.id)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let forced = string_arg(args, "manager");
        let manager = if let Some(forced) = forced {
            match MANAGERS.iter().find(|manager| manager.id == forced) {
                Some(manager) if which(manager.binary) => manager,
                Some(manager) => {
                    return ToolResult::fail(format!(
                        "Error: manager '{}' is not installed ({} missing).",
                        manager.id, manager.binary
                    ))
                }
                None => return ToolResult::fail(format!("Error: unknown manager '{forced}'.")),
            }
        } else {
            match managers.first() {
                Some(manager) => *manager,
                None => return ToolResult::fail("Error: no known package manager found on PATH."),
            }
        };
        let package = string_arg(args, "package").unwrap_or_default();
        let template = match action.as_str() {
            "search" => manager.search,
            "info" => manager.info,
            "list" => manager.list,
            "install" => manager.install,
            "remove" => manager.remove,
            "update" => manager.update,
            other => return ToolResult::fail(format!("Error: unknown package action '{other}'.")),
        };
        if matches!(action.as_str(), "search" | "info" | "install" | "remove")
            && package.trim().is_empty()
        {
            return ToolResult::fail(format!("Error: action={action} needs a package name."));
        }
        let command = if package.trim().is_empty() {
            format!("{template} 2>&1")
        } else {
            format!("{template} {} 2>&1", shell_quote(package.trim()))
        };
        match exec::capture(&command, &ctx.app.cwd(), 600, &env(ctx), None) {
            Ok(captured) => {
                let mut output = format!("manager: {}\ncommand: {command}\n", manager.id);
                output.push_str(&captured.combined(30_000));
                if captured.ok {
                    ToolResult::ok(output)
                } else {
                    ToolResult::fail(output)
                }
            }
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

fn archive_kind(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some("tar.gz")
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        Some("tar.xz")
    } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") {
        Some("tar.bz2")
    } else if name.ends_with(".tar") {
        Some("tar")
    } else if name.ends_with(".zip") {
        Some("zip")
    } else {
        None
    }
}

pub struct ArchiveTool;

impl Tool for ArchiveTool {
    fn name(&self) -> &str {
        "archive"
    }

    fn description(&self) -> &str {
        "List, create, or extract tar/tar.gz/tar.xz/tar.bz2/zip archives using the system tar, zip, and unzip commands."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "create", "extract"], "description": "Default list."},
                "archive": {"type": "string", "description": "Archive path."},
                "files": {"type": "array", "items": {"type": "string"}, "description": "Files/directories to add for action=create."},
                "destination": {"type": "string", "description": "Extract destination directory. Default current directory."}
            },
            "required": ["archive"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        !matches!(string_arg(args, "action").as_deref(), Some("list") | None)
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "list".to_string());
        let archive = match required_string(args, "archive") {
            Ok(value) => resolve_path(&ctx.app.cwd(), &value),
            Err(error) => return error,
        };
        let kind = match archive_kind(&archive) {
            Some(kind) => kind,
            None => {
                return ToolResult::fail(
                    "Error: archive must end in .tar, .tar.gz/.tgz, .tar.xz/.txz, .tar.bz2/.tbz2, or .zip.",
                )
            }
        };
        let quoted_archive = shell_quote(&archive.display().to_string());
        let command = match action.as_str() {
            "list" => {
                if kind == "zip" {
                    format!("unzip -l {quoted_archive}")
                } else {
                    format!("tar -tf {quoted_archive}")
                }
            }
            "create" => {
                let files = array_arg(args, "files");
                if files.is_empty() {
                    return ToolResult::fail("Error: action=create needs a non-empty files array.");
                }
                let quoted_files: Vec<String> = files
                    .iter()
                    .filter_map(Value::as_str)
                    .map(shell_quote)
                    .collect();
                if kind == "zip" {
                    format!("zip -r {quoted_archive} {}", quoted_files.join(" "))
                } else {
                    let flag = match kind {
                        "tar.gz" => "-czf",
                        "tar.xz" => "-cJf",
                        "tar.bz2" => "-cjf",
                        _ => "-cf",
                    };
                    format!("tar {flag} {quoted_archive} {}", quoted_files.join(" "))
                }
            }
            "extract" => {
                let destination = string_arg(args, "destination")
                    .map(|value| resolve_path(&ctx.app.cwd(), &value))
                    .unwrap_or_else(|| ctx.app.cwd());
                if let Err(error) = fs::create_dir_all(&destination) {
                    return ToolResult::fail(format!("Error: cannot create destination: {error}"));
                }
                let quoted_destination = shell_quote(&destination.display().to_string());
                if kind == "zip" {
                    format!("unzip -o {quoted_archive} -d {quoted_destination}")
                } else {
                    format!("tar -xf {quoted_archive} -C {quoted_destination}")
                }
            }
            other => return ToolResult::fail(format!("Error: unknown archive action '{other}'.")),
        };
        match exec::capture(&command, &ctx.app.cwd(), 600, &env(ctx), None) {
            Ok(captured) => {
                let mut output = format!("command: {command}\n");
                output.push_str(&captured.combined(30_000));
                if captured.ok {
                    ToolResult::ok(output)
                } else {
                    ToolResult::fail(output)
                }
            }
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

fn clipboard_commands() -> Vec<&'static str> {
    vec![
        "wl-paste --no-newline 2>/dev/null",
        "xclip -selection clipboard -o 2>/dev/null",
        "xsel --clipboard --output 2>/dev/null",
        "pbpaste 2>/dev/null",
    ]
}

pub struct ClipboardTool;

impl Tool for ClipboardTool {
    fn name(&self) -> &str {
        "clipboard"
    }

    fn description(&self) -> &str {
        "Read from or write to the system clipboard. Actions: get, set, clear. Uses wl-paste/wl-copy, xclip, xsel, or pbpaste/pbcopy."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["get", "set", "clear"], "description": "Default get."},
                "text": {"type": "string", "description": "Text to place on the clipboard for action=set."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        !matches!(string_arg(args, "action").as_deref(), Some("get") | None)
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "get".to_string());
        let cwd = ctx.app.cwd();
        let env = env(ctx);
        match action.as_str() {
            "get" => {
                for command in clipboard_commands() {
                    if let Ok(captured) = exec::capture(command, &cwd, 10, &env, None) {
                        if captured.ok {
                            return ToolResult::ok(captured.stdout);
                        }
                    }
                }
                ToolResult::fail(
                    "Error: no clipboard reader worked (wl-paste, xclip, xsel, pbpaste).",
                )
            }
            "set" | "clear" => {
                let text = if action == "clear" {
                    String::new()
                } else {
                    match required_string(args, "text") {
                        Ok(value) => value,
                        Err(error) => return error,
                    }
                };
                let commands = [
                    "wl-copy",
                    "xclip -selection clipboard",
                    "xsel --clipboard --input",
                    "pbcopy",
                ];
                let mut errors = Vec::new();
                for command in commands {
                    match exec::capture(command, &cwd, 10, &env, Some(text.as_bytes())) {
                        Ok(captured) if captured.ok => {
                            return ToolResult::ok(format!(
                                "clipboard updated ({} bytes)",
                                text.len()
                            ))
                        }
                        Ok(captured) => {
                            errors.push(format!("{command}: {}", captured.combined(300)))
                        }
                        Err(error) => errors.push(format!("{command}: {error}")),
                    }
                }
                ToolResult::fail(format!(
                    "Error: no clipboard writer worked.\n{}",
                    errors.join("\n")
                ))
            }
            other => ToolResult::fail(format!("Error: unknown clipboard action '{other}'.")),
        }
    }
}

pub struct NotifyTool;

impl Tool for NotifyTool {
    fn name(&self) -> &str {
        "notify"
    }

    fn description(&self) -> &str {
        "Send a desktop notification with notify-send (Linux) or osascript (macOS)."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": {"type": "string", "description": "Notification title."},
                "body": {"type": "string", "description": "Optional body."}
            },
            "required": ["title"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, _ctx: &ToolContext) -> ToolResult {
        let title = match required_string(args, "title") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let body = string_arg(args, "body").unwrap_or_default();
        if which("notify-send") {
            match Command::new("notify-send").arg(&title).arg(&body).status() {
                Ok(status) if status.success() => return ToolResult::ok("notification sent"),
                Ok(status) => {
                    return ToolResult::fail(format!("Error: notify-send exited with {status}"))
                }
                Err(error) => return ToolResult::fail(format!("Error: {error}")),
            }
        }
        if which("osascript") {
            let escape = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
            let script = if body.trim().is_empty() {
                format!("display notification \"{}\"", escape(&title))
            } else {
                format!(
                    "display notification \"{}\" with title \"{}\"",
                    escape(&body),
                    escape(&title)
                )
            };
            match Command::new("osascript").arg("-e").arg(script).status() {
                Ok(status) if status.success() => return ToolResult::ok("notification sent"),
                Ok(status) => {
                    return ToolResult::fail(format!("Error: osascript exited with {status}"))
                }
                Err(error) => return ToolResult::fail(format!("Error: {error}")),
            }
        }
        ToolResult::fail("Error: notify-send or osascript is required for notifications.")
    }
}

pub struct OpenTool;

impl Tool for OpenTool {
    fn name(&self) -> &str {
        "open"
    }

    fn description(&self) -> &str {
        "Open a file, directory, or URL with the desktop's default application (xdg-open or open). Launches in the background."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "target": {"type": "string", "description": "Path or URL to open."}
            },
            "required": ["target"],
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let target = match required_string(args, "target") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let (program, extra) = if cfg!(target_os = "macos") {
            ("open", Vec::new())
        } else if cfg!(windows) {
            (
                "cmd",
                vec!["/C".to_string(), "start".to_string(), String::new()],
            )
        } else {
            ("xdg-open", Vec::new())
        };
        let mut command = Command::new(program);
        command.args(extra).arg(&target);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear()
            .envs(env(ctx));
        match command.spawn() {
            Ok(child) => ToolResult::ok(format!(
                "opened {target} with {program} (pid {})",
                child.id()
            )),
            Err(error) => ToolResult::fail(format!("Error: could not open {target}: {error}")),
        }
    }
}

pub struct WaitTool;

impl Tool for WaitTool {
    fn name(&self) -> &str {
        "wait"
    }

    fn description(&self) -> &str {
        "Wait without busy-looping: sleep for seconds, until a file exists/disappears, or until a TCP port opens. Cancellation is honored. Maximum wait is 900 seconds."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["sleep", "file", "port"], "description": "Default sleep."},
                "seconds": {"type": "integer", "description": "Seconds to sleep for action=sleep. Default 1, max 900."},
                "path": {"type": "string", "description": "File path for action=file."},
                "exists": {"type": "boolean", "description": "Wait for the file to exist (true, default) or disappear (false)."},
                "host": {"type": "string", "description": "Host for action=port. Default 127.0.0.1."},
                "port": {"type": "integer", "description": "Port for action=port."},
                "timeout": {"type": "integer", "description": "Maximum seconds for file/port waits. Default 60."}
            },
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "sleep".to_string());
        let deadline = |seconds: u64| Instant::now() + Duration::from_secs(seconds.clamp(1, 900));
        match action.as_str() {
            "sleep" => {
                let seconds = u64_arg(args, "seconds").unwrap_or(1).clamp(1, 900);
                let end = deadline(seconds);
                while Instant::now() < end {
                    if crate::interrupt::cancelled() {
                        return ToolResult::fail("Error: cancelled by user.");
                    }
                    std::thread::sleep(Duration::from_millis(100).min(end - Instant::now()));
                }
                ToolResult::ok(format!("slept {seconds}s"))
            }
            "file" => {
                let path = match required_string(args, "path") {
                    Ok(value) => resolve_path(&ctx.app.cwd(), &value),
                    Err(error) => return error,
                };
                let want_exists = bool_arg(args, "exists").unwrap_or(true);
                let timeout = u64_arg(args, "timeout").unwrap_or(60);
                let end = deadline(timeout);
                while Instant::now() < end {
                    if crate::interrupt::cancelled() {
                        return ToolResult::fail("Error: cancelled by user.");
                    }
                    if path.exists() == want_exists {
                        return ToolResult::ok(format!(
                            "{} is {} after {}s",
                            path.display(),
                            if want_exists { "present" } else { "gone" },
                            timeout.saturating_sub((end - Instant::now()).as_secs())
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                ToolResult::fail(format!(
                    "Error: timed out after {timeout}s waiting for {} to {}",
                    path.display(),
                    if want_exists { "exist" } else { "disappear" }
                ))
            }
            "port" => {
                let host = string_arg(args, "host").unwrap_or_else(|| "127.0.0.1".to_string());
                let Some(port) = u64_arg(args, "port") else {
                    return ToolResult::fail("Error: action=port needs a port.");
                };
                if port == 0 || port > 65535 {
                    return ToolResult::fail("Error: port must be 1-65535.");
                }
                let timeout = u64_arg(args, "timeout").unwrap_or(60);
                let end = deadline(timeout);
                let address = format!("{host}:{port}");
                while Instant::now() < end {
                    if crate::interrupt::cancelled() {
                        return ToolResult::fail("Error: cancelled by user.");
                    }
                    if let Ok(mut addresses) = address.to_socket_addrs() {
                        if let Some(address) = addresses.next() {
                            if TcpStream::connect_timeout(&address, Duration::from_millis(500))
                                .is_ok()
                            {
                                return ToolResult::ok(format!("{address} is open"));
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                ToolResult::fail(format!(
                    "Error: timed out after {timeout}s waiting for {address}"
                ))
            }
            other => ToolResult::fail(format!("Error: unknown wait action '{other}'.")),
        }
    }
}

pub struct GitTool;

impl Tool for GitTool {
    fn name(&self) -> &str {
        "git"
    }

    fn description(&self) -> &str {
        "Structured git operations in the current or specified repository: status, diff, log, branch, remote, show, add, commit, push, pull, stash. Read actions are permission-free; write actions are gated."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["status", "diff", "log", "branch", "remote", "show", "add", "commit", "push", "pull", "stash"], "description": "Default status."},
                "repo": {"type": "string", "description": "Repository directory. Default current directory."},
                "path": {"type": "string", "description": "Path filter for diff or add."},
                "paths": {"type": "array", "items": {"type": "string"}, "description": "Paths for action=add."},
                "message": {"type": "string", "description": "Commit message or stash message."},
                "staged": {"type": "boolean", "description": "Use the staged diff."},
                "all": {"type": "boolean", "description": "Stage tracked changes for commit (-a)."},
                "ref": {"type": "string", "description": "Ref for show. Default HEAD."},
                "limit": {"type": "integer", "description": "Log entries. Default 10."},
                "remote": {"type": "string", "description": "Remote for push/pull. Default origin."},
                "branch": {"type": "string", "description": "Branch for push/pull."}
            },
            "additionalProperties": false
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    fn mutating_for(&self, args: &Value) -> bool {
        matches!(
            string_arg(args, "action").as_deref(),
            Some("add" | "commit" | "push" | "pull" | "stash")
        )
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "status".to_string());
        let cwd = string_arg(args, "repo")
            .map(|value| resolve_path(&ctx.app.cwd(), &value))
            .unwrap_or_else(|| ctx.app.cwd());
        if !cwd.exists() {
            return ToolResult::fail(format!("Error: repo does not exist: {}", cwd.display()));
        }
        let command = match action.as_str() {
            "status" => "git status --short --branch".to_string(),
            "diff" => {
                let staged = bool_arg(args, "staged").unwrap_or(false);
                let path = string_arg(args, "path")
                    .map(|value| format!(" -- {}", shell_quote(&value)))
                    .unwrap_or_default();
                format!("git diff{}{path}", if staged { " --staged" } else { "" })
            }
            "log" => {
                let limit = u64_arg(args, "limit").unwrap_or(10).clamp(1, 200);
                format!("git log --oneline --decorate -n {limit}")
            }
            "branch" => "git branch --show-current; echo '---'; git branch --list".to_string(),
            "remote" => "git remote -v".to_string(),
            "show" => {
                let reference = string_arg(args, "ref").unwrap_or_else(|| "HEAD".to_string());
                format!("git show --stat --oneline {}", shell_quote(&reference))
            }
            "add" => {
                let mut paths: Vec<String> = array_arg(args, "paths")
                    .iter()
                    .filter_map(Value::as_str)
                    .map(shell_quote)
                    .collect();
                if let Some(path) = string_arg(args, "path") {
                    paths.push(shell_quote(&path));
                }
                if paths.is_empty() {
                    paths.push(".".to_string());
                }
                format!("git add -- {}", paths.join(" "))
            }
            "commit" => {
                let message = match required_string(args, "message") {
                    Ok(value) => value,
                    Err(error) => return error,
                };
                format!(
                    "git commit{} -m {}",
                    if bool_arg(args, "all").unwrap_or(false) {
                        " -a"
                    } else {
                        ""
                    },
                    shell_quote(&message)
                )
            }
            "push" => {
                let remote = string_arg(args, "remote").unwrap_or_else(|| "origin".to_string());
                let branch = string_arg(args, "branch").unwrap_or_default();
                if branch.is_empty() {
                    format!("git push {}", shell_quote(&remote))
                } else {
                    format!("git push {} {}", shell_quote(&remote), shell_quote(&branch))
                }
            }
            "pull" => {
                let remote = string_arg(args, "remote").unwrap_or_else(|| "origin".to_string());
                let branch = string_arg(args, "branch").unwrap_or_default();
                if branch.is_empty() {
                    format!("git pull --ff-only {}", shell_quote(&remote))
                } else {
                    format!(
                        "git pull --ff-only {} {}",
                        shell_quote(&remote),
                        shell_quote(&branch)
                    )
                }
            }
            "stash" => {
                if let Some(message) = string_arg(args, "message") {
                    format!("git stash push -m {}", shell_quote(&message))
                } else {
                    "git stash".to_string()
                }
            }
            other => return ToolResult::fail(format!("Error: unknown git action '{other}'.")),
        };
        match exec::capture(&command, &cwd, 300, &env(ctx), None) {
            Ok(captured) => {
                let mut output = format!("command: {command}\n");
                output.push_str(&captured.combined(30_000));
                if captured.ok {
                    ToolResult::ok(output)
                } else {
                    ToolResult::fail(output)
                }
            }
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

pub struct DocumentTool;

impl Tool for DocumentTool {
    fn name(&self) -> &str {
        "document"
    }

    fn description(&self) -> &str {
        "Inspect documents: file info, extract text from PDFs with pdftotext, or OCR images with tesseract. Read-only."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["info", "pdf_text", "ocr"], "description": "Default info."},
                "path": {"type": "string", "description": "Document or image path."},
                "language": {"type": "string", "description": "OCR language for tesseract. Default eng."}
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let action = string_arg(args, "action").unwrap_or_else(|| "info".to_string());
        let path = match required_string(args, "path") {
            Ok(value) => resolve_path(&ctx.app.cwd(), &value),
            Err(error) => return error,
        };
        if !path.exists() {
            return ToolResult::fail(format!("Error: file does not exist: {}", path.display()));
        }
        let quoted = shell_quote(&path.display().to_string());
        let command = match action.as_str() {
            "info" => format!(
                "file {quoted} 2>/dev/null; stat -c '%s bytes' {quoted} 2>/dev/null || stat -f '%z bytes' {quoted} 2>/dev/null"
            ),
            "pdf_text" => {
                if !which("pdftotext") {
                    return ToolResult::fail("Error: pdftotext is not installed.");
                }
                format!("pdftotext -layout {quoted} -")
            }
            "ocr" => {
                if !which("tesseract") {
                    return ToolResult::fail("Error: tesseract is not installed.");
                }
                let language = string_arg(args, "language").unwrap_or_else(|| "eng".to_string());
                format!("tesseract {quoted} stdout -l {}", shell_quote(&language))
            }
            other => return ToolResult::fail(format!("Error: unknown document action '{other}'.")),
        };
        match exec::capture(&command, &ctx.app.cwd(), 300, &env(ctx), None) {
            Ok(captured) => from_capture(captured),
            Err(error) => ToolResult::fail(format!("Error: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_extensions_are_recognized() {
        assert_eq!(archive_kind(Path::new("a.tar.gz")), Some("tar.gz"));
        assert_eq!(archive_kind(Path::new("a.TGZ")), Some("tar.gz"));
        assert_eq!(archive_kind(Path::new("a.zip")), Some("zip"));
        assert_eq!(archive_kind(Path::new("a.txt")), None);
    }

    #[test]
    fn manager_table_is_internally_consistent() {
        for manager in MANAGERS {
            assert!(!manager.id.is_empty());
            assert!(!manager.binary.is_empty());
            for template in [
                manager.install,
                manager.remove,
                manager.update,
                manager.search,
                manager.info,
                manager.list,
            ] {
                assert!(!template.trim().is_empty(), "{}", manager.id);
            }
        }
    }

    #[test]
    fn shell_quote_is_used_for_package_names() {
        assert_eq!(shell_quote("pkg; rm -rf /"), "'pkg; rm -rf /'");
    }

    #[test]
    fn which_finds_a_known_command_or_none_cleanly() {
        let _ = which("sh");
        let _ = which("definitely-not-a-real-command-xyz");
    }
}
