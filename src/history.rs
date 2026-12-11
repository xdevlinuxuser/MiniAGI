use chrono::{DateTime, Local};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use crate::session::Session;
use crate::utils::{atomic_write, human_size};

pub const HISTORY_DIR: &str = "history";

pub fn history_dir(home: &Path) -> PathBuf {
    home.join(HISTORY_DIR)
}

pub fn ensure_dir(home: &Path) -> io::Result<PathBuf> {
    let dir = history_dir(home);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// `chat-<HHMMSS>-<YYYY-MM-DD>.txt`, with `-2`, `-3`, ... on collisions.
pub fn unique_transcript_name(home: &Path, created: &str) -> String {
    let base = base_transcript_name(created);
    let dir = history_dir(home);
    if !dir.join(&base).exists() {
        return base;
    }
    let stem = base.strip_suffix(".txt").unwrap_or(&base).to_string();
    for counter in 2..10_000 {
        let candidate = format!("{stem}-{counter}.txt");
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{stem}-{}.txt", crate::utils::random_u32())
}

fn base_transcript_name(created: &str) -> String {
    let stamp = DateTime::parse_from_rfc3339(created)
        .map(|time| {
            (
                time.format("%H%M%S").to_string(),
                time.format("%Y-%m-%d").to_string(),
            )
        })
        .unwrap_or_else(|_| {
            let now = Local::now();
            (
                now.format("%H%M%S").to_string(),
                now.format("%Y-%m-%d").to_string(),
            )
        });
    format!("chat-{}-{}.txt", stamp.0, stamp.1)
}

pub fn sync(home: &Path, session: &mut Session) -> io::Result<PathBuf> {
    let dir = ensure_dir(home)?;
    let name = match session.meta.history_file.as_deref() {
        Some(name) if !name.trim().is_empty() => name.to_string(),
        _ => {
            let name = unique_transcript_name(home, &session.meta.created);
            session.meta.history_file = Some(name.clone());
            let _ = session.save_meta();
            name
        }
    };
    let path = dir.join(name);
    atomic_write(&path, &render(session))?;
    Ok(path)
}

pub fn render(session: &Session) -> String {
    let mut out = String::new();
    out.push_str("MiniAGI chat transcript\n");
    out.push_str(&format!("Session:  {}\n", session.id));
    out.push_str(&format!("Title:    {}\n", session.meta.title));
    out.push_str(&format!("Created:  {}\n", session.meta.created));
    out.push_str(&format!("Updated:  {}\n", session.meta.updated));
    out.push_str(&format!(
        "Provider: {}:{}\n",
        session.meta.provider, session.meta.model
    ));
    out.push_str(&format!(
        "Tokens:   prompt {} · completion {} · total {}\n",
        session.meta.usage.prompt_tokens,
        session.meta.usage.completion_tokens,
        session.meta.usage.total_tokens
    ));
    if !session.meta.context_summary.trim().is_empty() {
        out.push_str("\nEarlier context summary:\n");
        out.push_str(session.meta.context_summary.trim());
        out.push('\n');
    }
    out.push_str(&format!("{}\n\n", "=".repeat(78)));

    for (index, message) in session.messages.iter().enumerate() {
        let label = match message.role.as_str() {
            "user" => "user".to_string(),
            "assistant" => "assistant".to_string(),
            "tool" => format!(
                "tool {}",
                message.name.clone().unwrap_or_else(|| "?".to_string())
            ),
            other => other.to_string(),
        };
        let stamp = if message.ts.trim().is_empty() {
            String::new()
        } else {
            format!("{} ", message.ts)
        };
        out.push_str(&format!("[{:03}] {}{}\n", index + 1, stamp, label));
        if !message.content.trim().is_empty() {
            out.push_str(message.content.trim_end());
            out.push('\n');
        }
        for call in &message.tool_calls {
            let arguments =
                serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".to_string());
            out.push_str(&format!(
                "  -> {} {}\n",
                call.name,
                truncate_line(&arguments, 1200)
            ));
        }
        out.push('\n');
    }
    out
}

fn truncate_line(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        text.chars().take(limit).collect::<String>() + "…"
    }
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub modified: String,
}

pub fn list(home: &Path) -> Vec<HistoryEntry> {
    let dir = history_dir(home);
    let mut rows: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file()
                || path.extension().map(|ext| ext != "txt").unwrap_or(true)
                || !path
                    .file_name()
                    .map(|name| name.to_string_lossy().starts_with("chat-"))
                    .unwrap_or(false)
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            rows.push((
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
                meta.len(),
            ));
        }
    }
    rows.sort_by_key(|a| std::cmp::Reverse(a.0));
    rows.into_iter()
        .map(|(modified, path, size)| HistoryEntry {
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default(),
            path,
            size,
            modified: DateTime::<Local>::from(modified)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        })
        .collect()
}

pub fn resolve(home: &Path, needle: &str) -> Option<PathBuf> {
    let needle = needle.trim();
    if needle.is_empty() || needle.eq_ignore_ascii_case("latest") {
        return list(home).into_iter().next().map(|entry| entry.path);
    }
    let direct = PathBuf::from(needle);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct);
    }
    let dir = history_dir(home);
    let candidate = dir.join(needle);
    if candidate.is_file() {
        return Some(candidate);
    }
    let with_ext = dir.join(format!("{needle}.txt"));
    if with_ext.is_file() {
        return Some(with_ext);
    }
    list(home)
        .into_iter()
        .find(|entry| entry.name.starts_with(needle) || entry.name.contains(needle))
        .map(|entry| entry.path)
}

/// Open the history folder in the platform file manager.
pub fn open_dir(home: &Path) -> io::Result<PathBuf> {
    let dir = ensure_dir(home)?;

    #[cfg(target_os = "linux")]
    let candidates: &[(&str, &[&str])] = &[
        ("xdg-open", &[]),
        ("gio", &["open"]),
        ("nautilus", &[]),
        ("dolphin", &[]),
        ("thunar", &[]),
    ];
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("open", &[])];
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, &[&str])] = &[("explorer", &[])];
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let candidates: &[(&str, &[&str])] = &[];

    for (program, args) in candidates {
        if Command::new(program)
            .args(*args)
            .arg(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(dir);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no file manager opener found (open the folder manually)",
    ))
}

pub fn describe(entry: &HistoryEntry) -> String {
    format!(
        "{}  {:>8}  {}",
        entry.name,
        human_size(entry.size),
        entry.modified
    )
}
