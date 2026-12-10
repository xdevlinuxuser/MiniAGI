//! Persistent internal model of the computer environment.
//!
//! The world model is captured from cheap, local system queries and cached in
//! `<home>/state/world.json`. It gives the agent a stable picture of the machine
//! (hardware, processes, services, network, files, tools) so it can reason about
//! the consequences of an action instead of blindly running commands.
//!
//! Capture is best-effort: every probe degrades to `None`/empty when a utility
//! is missing. Nothing here requires elevated privileges and nothing leaves the
//! machine.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use crate::utils::{now_iso, truncate};

pub const WORLD_DIR: &str = "state";
pub const WORLD_FILE: &str = "world.json";

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct DiskInfo {
    #[serde(default)]
    pub mount: String,
    #[serde(default)]
    pub total_kb: u64,
    #[serde(default)]
    pub used_kb: u64,
    #[serde(default)]
    pub available_kb: u64,
    #[serde(default)]
    pub use_percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ProcessInfo {
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cpu: f64,
    #[serde(default)]
    pub memory: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ServiceInfo {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct NetworkInfo {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub interfaces: Vec<String>,
    #[serde(default)]
    pub default_gateway: String,
    #[serde(default)]
    pub dns_servers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct GitInfo {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub dirty_files: u32,
}

/// A point-in-time picture of the machine MiniAGI is running on.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct WorldSnapshot {
    pub captured_at: String,
    pub host: String,
    pub os: String,
    pub arch: String,
    pub user: String,
    pub cwd: String,
    pub home: String,
    pub uptime_secs: Option<u64>,
    pub cpu_count: Option<usize>,
    pub load_average: Option<Vec<f64>>,
    pub memory_total_kb: Option<u64>,
    pub memory_available_kb: Option<u64>,
    pub disks: Vec<DiskInfo>,
    pub processes: Vec<ProcessInfo>,
    pub network: NetworkInfo,
    pub services: Vec<ServiceInfo>,
    /// Known local executables and whether they are on PATH.
    pub applications: BTreeMap<String, bool>,
    pub cwd_entries: Vec<String>,
    pub git: Option<GitInfo>,
    pub notes: Vec<String>,
}

impl WorldSnapshot {
    pub fn capture(home: &Path, cwd: &Path) -> Self {
        let mut snapshot = Self {
            captured_at: now_iso(),
            host: hostname(),
            os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            arch: std::env::consts::ARCH.to_string(),
            user: std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .unwrap_or_else(|_| "unknown".to_string()),
            cwd: cwd.display().to_string(),
            home: home.display().to_string(),
            ..Self::default()
        };

        snapshot.cpu_count = cpu_count();
        snapshot.load_average = load_average();
        snapshot.uptime_secs = uptime_secs();
        let (total, available) = memory_kb();
        snapshot.memory_total_kb = total;
        snapshot.memory_available_kb = available;
        snapshot.disks = disks(cwd);
        snapshot.processes = processes();
        snapshot.network = network();
        snapshot.services = services();
        snapshot.applications = applications();
        snapshot.cwd_entries = directory_entries(cwd, 48);
        snapshot.git = git_info(cwd);

        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            snapshot
                .notes
                .push("graphical session: wayland".to_string());
        } else if std::env::var_os("DISPLAY").is_some() {
            snapshot.notes.push("graphical session: x11".to_string());
        } else {
            snapshot
                .notes
                .push("no graphical session detected".to_string());
        }
        if snapshot.applications.get("xdotool").copied() != Some(true)
            && snapshot.applications.get("ydotool").copied() != Some(true)
        {
            snapshot
                .notes
                .push("no mouse/keyboard utility (install xdotool or ydotool)".to_string());
        }
        if snapshot.applications.get("git").copied() == Some(true) && snapshot.git.is_none() {
            snapshot
                .notes
                .push("cwd is not inside a git repository".to_string());
        }
        snapshot
    }

    pub fn from_file(home: &Path) -> Option<Self> {
        let path = world_path(home);
        let text = fs::read_to_string(path).ok()?;
        serde_json::from_str::<WorldSnapshot>(&text).ok()
    }

    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        let path = world_path(home);
        let text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        crate::utils::atomic_write(&path, &(text + "\n"))
    }

    pub fn age_secs(&self) -> i64 {
        chrono::DateTime::parse_from_rfc3339(&self.captured_at)
            .map(|ts| (chrono::Utc::now() - ts.with_timezone(&chrono::Utc)).num_seconds())
            .unwrap_or(i64::MAX)
    }

    /// Human-readable changes between an older snapshot and this one.
    pub fn diff(&self, previous: &WorldSnapshot) -> Vec<String> {
        let mut changes = Vec::new();
        if self.cwd != previous.cwd {
            changes.push(format!("working directory changed to {}", self.cwd));
        }
        let added: Vec<&String> = self
            .cwd_entries
            .iter()
            .filter(|entry| !previous.cwd_entries.contains(entry))
            .collect();
        let removed: Vec<&String> = previous
            .cwd_entries
            .iter()
            .filter(|entry| !self.cwd_entries.contains(entry))
            .collect();
        if !added.is_empty() {
            changes.push(format!(
                "new in cwd: {}",
                added
                    .iter()
                    .take(8)
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !removed.is_empty() {
            changes.push(format!(
                "removed from cwd: {}",
                removed
                    .iter()
                    .take(8)
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        let old_services: Vec<String> = previous
            .services
            .iter()
            .map(|service| format!("{} {}", service.protocol, service.address))
            .collect();
        for service in &self.services {
            let item = format!("{} {}", service.protocol, service.address);
            if !old_services.contains(&item) {
                changes.push(format!("new listening service: {item}"));
            }
        }

        match (&previous.git, &self.git) {
            (Some(old), Some(new)) if old.branch != new.branch || old.head != new.head => {
                changes.push(format!(
                    "git moved from {}@{} to {}@{}",
                    old.branch, old.head, new.branch, new.head
                ));
            }
            (None, Some(new)) => changes.push(format!("now inside git repository {new:?}")),
            (Some(_), None) => changes.push("left the git repository".to_string()),
            _ => {}
        }

        for (name, present) in &self.applications {
            if !previous.applications.get(name).copied().unwrap_or(false) && *present {
                changes.push(format!("tool became available: {name}"));
            }
        }

        if let (Some(old), Some(new)) = (previous.memory_available_kb, self.memory_available_kb) {
            if new + 262_144 < old {
                changes.push(format!(
                    "available memory dropped from {} MB to {} MB",
                    old / 1024,
                    new / 1024
                ));
            }
        }
        changes
    }

    /// Compact block injected into the system prompt. Kept small on purpose:
    /// the full snapshot stays on disk for tools that need detail.
    pub fn prompt_block(&self, max_chars: usize) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "- Host: {} ({}) · user {} · {}",
            self.host, self.os, self.user, self.captured_at
        ));
        let mut hardware = Vec::new();
        if let Some(cpus) = self.cpu_count {
            hardware.push(format!("{cpus} cpus"));
        }
        if let (Some(total), Some(available)) = (self.memory_total_kb, self.memory_available_kb) {
            hardware.push(format!(
                "ram {} MB free / {} MB",
                available / 1024,
                total / 1024
            ));
        }
        if let Some(load) = self.load_average.as_ref().and_then(|load| load.first()) {
            hardware.push(format!("load {load:.2}"));
        }
        if !hardware.is_empty() {
            lines.push(format!("- Resources: {}", hardware.join(" · ")));
        }
        if let Some(disk) = self.disks.first() {
            lines.push(format!(
                "- Disk {}: {:.1} GB free of {:.1} GB ({}% used)",
                disk.mount,
                disk.available_kb as f64 / 1_048_576.0,
                disk.total_kb as f64 / 1_048_576.0,
                disk.use_percent
            ));
        }
        lines.push(format!("- Working directory: {}", self.cwd));
        if !self.cwd_entries.is_empty() {
            lines.push(format!(
                "- cwd contents ({}): {}",
                self.cwd_entries.len(),
                self.cwd_entries
                    .iter()
                    .take(24)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(git) = &self.git {
            lines.push(format!(
                "- Git: {} @ {} · {} dirty file(s)",
                git.branch, git.head, git.dirty_files
            ));
        }
        if !self.processes.is_empty() {
            let top: Vec<String> = self
                .processes
                .iter()
                .take(6)
                .map(|proc| format!("{} ({:.0}% cpu)", proc.name, proc.cpu))
                .collect();
            lines.push(format!("- Busy processes: {}", top.join(", ")));
        }
        if !self.network.interfaces.is_empty() {
            lines.push(format!(
                "- Network: host {} · {} · gateway {}",
                self.network.hostname,
                truncate(&self.network.interfaces.join(" | "), 260),
                if self.network.default_gateway.is_empty() {
                    "?"
                } else {
                    &self.network.default_gateway
                }
            ));
        }
        if !self.services.is_empty() {
            let ports: Vec<&str> = self
                .services
                .iter()
                .map(|service| service.address.as_str())
                .take(10)
                .collect();
            lines.push(format!("- Listening services: {}", ports.join(", ")));
        }
        let present: Vec<&str> = self
            .applications
            .iter()
            .filter(|(_, present)| **present)
            .map(|(name, _)| name.as_str())
            .collect();
        if !present.is_empty() {
            lines.push(format!("- Local tools: {}", present.join(", ")));
        }
        let missing: Vec<&str> = self
            .applications
            .iter()
            .filter(|(_, present)| !**present)
            .map(|(name, _)| name.as_str())
            .collect();
        if !missing.is_empty() {
            lines.push(format!("- Missing tools: {}", missing.join(", ")));
        }
        if !self.notes.is_empty() {
            lines.push(format!("- Notes: {}", self.notes.join("; ")));
        }
        truncate(&lines.join("\n"), max_chars)
    }
}

pub fn world_dir(home: &Path) -> PathBuf {
    home.join(WORLD_DIR)
}

pub fn world_path(home: &Path) -> PathBuf {
    world_dir(home).join(WORLD_FILE)
}

/// Interior-mutable cache around [`WorldSnapshot`]. One instance lives on the
/// `App`, so every prompt in a run sees the same environment picture.
pub struct WorldModel {
    home: PathBuf,
    cache: Mutex<Option<WorldSnapshot>>,
}

impl WorldModel {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            cache: Mutex::new(None),
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Cached snapshot, loading from disk if needed.
    pub fn current(&self) -> Option<WorldSnapshot> {
        if let Some(snapshot) = self.cache.lock().unwrap().clone() {
            return Some(snapshot);
        }
        let snapshot = WorldSnapshot::from_file(&self.home)?;
        *self.cache.lock().unwrap() = Some(snapshot.clone());
        Some(snapshot)
    }

    /// Return a snapshot no older than `max_age_secs`, capturing if necessary.
    pub fn ensure_fresh(&self, cwd: &Path, max_age_secs: u64) -> WorldSnapshot {
        if let Some(snapshot) = self.current() {
            if snapshot.age_secs() <= max_age_secs as i64 {
                return snapshot;
            }
        }
        self.refresh(cwd).0
    }

    /// Capture a new snapshot, persist it, and report what changed since the
    /// last one. Never fails: probe errors degrade to an empty field.
    pub fn refresh(&self, cwd: &Path) -> (WorldSnapshot, Vec<String>) {
        let previous = self.current();
        let snapshot = WorldSnapshot::capture(&self.home, cwd);
        let changes = previous
            .as_ref()
            .map(|old| snapshot.diff(old))
            .unwrap_or_default();
        let _ = snapshot.save(&self.home);
        *self.cache.lock().unwrap() = Some(snapshot.clone());
        (snapshot, changes)
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() && output.stdout.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

fn cpu_count() -> Option<usize> {
    std::thread::available_parallelism()
        .ok()
        .map(|value| value.get())
}

fn load_average() -> Option<Vec<f64>> {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|text| {
            let values: Vec<f64> = text
                .split_whitespace()
                .take(3)
                .filter_map(|value| value.parse().ok())
                .collect();
            (!values.is_empty()).then_some(values)
        })
        .or_else(|| {
            command_output("sysctl", &["-n", "vm.loadavg"]).and_then(|text| {
                let values: Vec<f64> = text
                    .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
                    .filter(|part| !part.is_empty())
                    .filter_map(|value| value.parse().ok())
                    .collect();
                (!values.is_empty()).then_some(values)
            })
        })
}

fn uptime_secs() -> Option<u64> {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .map(|value| value as u64)
        .or_else(|| {
            command_output("sysctl", &["-n", "kern.boottime"]).and_then(|text| {
                let seconds = text
                    .split(|ch: char| !ch.is_ascii_digit())
                    .filter(|part| !part.is_empty())
                    .filter_map(|value| value.parse::<u64>().ok())
                    .next()?;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs();
                Some(now.saturating_sub(seconds))
            })
        })
}

fn memory_kb() -> (Option<u64>, Option<u64>) {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("MemTotal:") => total = parts.next().and_then(|value| value.parse().ok()),
            Some("MemAvailable:") => available = parts.next().and_then(|value| value.parse().ok()),
            _ => {}
        }
    }
    (total, available)
}

fn disks(cwd: &Path) -> Vec<DiskInfo> {
    let output = command_output("df", &["-kP", &cwd.display().to_string()])
        .or_else(|| command_output("df", &["-k"]));
    let Some(output) = output else {
        return Vec::new();
    };
    let mut disks = Vec::new();
    for line in output.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 {
            continue;
        }
        let mount = fields[5..].join(" ");
        let total_kb = fields[1].parse::<u64>().unwrap_or(0);
        let used_kb = fields[2].parse::<u64>().unwrap_or(0);
        let available_kb = fields[3].parse::<u64>().unwrap_or(0);
        let use_percent = fields[4].trim_end_matches('%').parse::<u8>().unwrap_or(0);
        if total_kb == 0 {
            continue;
        }
        disks.push(DiskInfo {
            mount,
            total_kb,
            used_kb,
            available_kb,
            use_percent,
        });
        if disks.len() >= 8 {
            break;
        }
    }
    disks
}

fn processes() -> Vec<ProcessInfo> {
    let output = command_output("ps", &["-eo", "pid,comm,pcpu,pmem", "--sort=-pcpu"])
        .or_else(|| command_output("ps", &["-eo", "pid,comm,pcpu,pmem"]));
    let Some(output) = output else {
        return Vec::new();
    };
    let mut processes = Vec::new();
    for line in output.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let Ok(pid) = fields[0].parse::<u32>() else {
            continue;
        };
        let cpu = fields[2].parse::<f64>().unwrap_or(0.0);
        let memory = fields[3].parse::<f64>().unwrap_or(0.0);
        processes.push(ProcessInfo {
            pid,
            name: fields[1].to_string(),
            cpu,
            memory,
        });
        if processes.len() >= 12 {
            break;
        }
    }
    processes
}

fn network() -> NetworkInfo {
    let mut info = NetworkInfo {
        hostname: hostname(),
        ..NetworkInfo::default()
    };
    let interfaces =
        command_output("ip", &["-brief", "addr"]).or_else(|| command_output("ifconfig", &[]));
    if let Some(text) = interfaces {
        for line in text.lines().filter(|line| !line.trim().is_empty()).take(12) {
            info.interfaces.push(line.trim().to_string());
        }
    }
    info.default_gateway = command_output("ip", &["route", "show", "default"])
        .or_else(|| command_output("route", &["-n", "get", "default"]))
        .map(|text| text.lines().next().unwrap_or("").trim().to_string())
        .unwrap_or_default();
    if let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") {
        info.dns_servers = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("nameserver "))
            .map(|value| value.trim().to_string())
            .take(4)
            .collect();
    }
    info
}

fn services() -> Vec<ServiceInfo> {
    let output = command_output("ss", &["-ltnp"])
        .or_else(|| command_output("ss", &["-ltn"]))
        .or_else(|| command_output("netstat", &["-ltn"]));
    let Some(output) = output else {
        return Vec::new();
    };
    let mut services = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in output.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let protocol = fields[0].trim_start_matches("LISTEN").to_string();
        let address = fields[3].to_string();
        if address.is_empty() || !seen.insert(address.clone()) {
            continue;
        }
        services.push(ServiceInfo { protocol, address });
        if services.len() >= 16 {
            break;
        }
    }
    services
}

fn applications() -> BTreeMap<String, bool> {
    const KNOWN: &[&str] = &[
        "bash",
        "git",
        "gh",
        "cargo",
        "rustc",
        "node",
        "npm",
        "python3",
        "pip3",
        "curl",
        "wget",
        "rg",
        "docker",
        "podman",
        "systemctl",
        "journalctl",
        "xdotool",
        "ydotool",
        "grim",
        "scrot",
        "gnome-screenshot",
        "spectacle",
        "maim",
        "import",
        "code",
        "firefox",
        "chromium",
        "google-chrome",
        "ffmpeg",
        "tar",
        "unzip",
        "zip",
        "apt",
        "apt-get",
        "dnf",
        "pacman",
        "brew",
        "ssh",
        "rsync",
        "make",
        "cmake",
        "gcc",
        "clang",
    ];
    KNOWN
        .iter()
        .map(|name| ((*name).to_string(), which(name).is_some()))
        .collect()
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn directory_entries(path: &Path, limit: usize) -> Vec<String> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    let mut items: Vec<(bool, String)> = entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            (path.is_dir(), name)
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    items
        .into_iter()
        .take(limit)
        .map(|(is_dir, name)| if is_dir { format!("{name}/") } else { name })
        .collect()
}

fn git_info(cwd: &Path) -> Option<GitInfo> {
    let root = command_output(
        "git",
        &[
            "-C",
            &cwd.display().to_string(),
            "rev-parse",
            "--show-toplevel",
        ],
    )?;
    let root = root.trim().to_string();
    if root.is_empty() {
        return None;
    }
    let branch = command_output("git", &["-C", &root, "rev-parse", "--abbrev-ref", "HEAD"])
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let head = command_output("git", &["-C", &root, "rev-parse", "--short", "HEAD"])
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let dirty = command_output("git", &["-C", &root, "status", "--porcelain"])
        .map(|value| value.lines().filter(|line| !line.trim().is_empty()).count() as u32)
        .unwrap_or(0);
    Some(GitInfo {
        root,
        branch,
        head,
        dirty_files: dirty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_has_identity_and_prompt() {
        let dir =
            std::env::temp_dir().join(format!("miniagi-world-{}", crate::utils::random_u32()));
        fs::create_dir_all(dir.join("work")).unwrap();
        fs::write(dir.join("work/hello.txt"), "hi").unwrap();
        let snapshot = WorldSnapshot::capture(&dir, &dir.join("work"));
        assert!(!snapshot.os.is_empty());
        assert_eq!(snapshot.cwd, dir.join("work").display().to_string());
        assert!(snapshot.cwd_entries.contains(&"hello.txt".to_string()));
        let prompt = snapshot.prompt_block(4000);
        assert!(prompt.contains("Working directory"));
        assert!(prompt.contains("hello.txt"));
        snapshot.save(&dir).unwrap();
        let loaded = WorldSnapshot::from_file(&dir).unwrap();
        assert_eq!(loaded.cwd, snapshot.cwd);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn diff_reports_new_files_and_tools() {
        let old = WorldSnapshot {
            cwd_entries: vec!["old.txt".to_string()],
            ..WorldSnapshot::default()
        };
        let mut new = old.clone();
        new.cwd_entries = vec!["old.txt".to_string(), "new.txt".to_string()];
        new.applications.insert("newtool".to_string(), true);
        let changes = new.diff(&old);
        assert!(changes.iter().any(|change| change.contains("new.txt")));
        assert!(changes.iter().any(|change| change.contains("newtool")));
    }

    #[test]
    fn world_model_roundtrips_and_refreshes() {
        let dir = std::env::temp_dir().join(format!(
            "miniagi-world-model-{}",
            crate::utils::random_u32()
        ));
        fs::create_dir_all(dir.join("work")).unwrap();
        let model = WorldModel::new(&dir);
        let (first, changes) = model.refresh(&dir.join("work"));
        assert!(changes.is_empty());
        assert!(model.current().is_some());
        fs::write(dir.join("work/created.txt"), "x").unwrap();
        let (_, changes) = model.refresh(&dir.join("work"));
        assert!(changes.iter().any(|change| change.contains("created.txt")));
        assert_eq!(first.cwd, model.current().unwrap().cwd);
        fs::remove_dir_all(&dir).ok();
    }
}
