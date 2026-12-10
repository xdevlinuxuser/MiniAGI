//! Event-driven autonomy: a durable queue of triggers.
//!
//! A trigger is a prompt with an optional due time. `miniagi watch` drains the
//! queue, running each prompt in a fresh session. Any process can enqueue work
//! by writing a file through the `schedule` tool or by asking the agent to
//! schedule a follow-up, and the queue survives restarts.

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, Local, NaiveDateTime, SecondsFormat, TimeZone};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::utils::{append_jsonl, atomic_write, now_iso, stamp_id, truncate};

const MAX_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trigger {
    pub id: String,
    pub prompt: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub last_error: String,
}

impl Trigger {
    pub fn is_due(&self) -> bool {
        match &self.due {
            None => true,
            Some(raw) => match DateTime::parse_from_rfc3339(raw) {
                Ok(due) => due.with_timezone(&Local) <= Local::now(),
                Err(_) => true,
            },
        }
    }

    pub fn when(&self) -> &str {
        self.due.as_deref().unwrap_or("as soon as possible")
    }
}

pub struct TriggerQueue {
    pub home: PathBuf,
    dir: PathBuf,
    failed_dir: PathBuf,
    log_path: PathBuf,
}

impl TriggerQueue {
    pub fn new(home: &Path) -> Self {
        let state = home.join("state");
        Self {
            home: home.to_path_buf(),
            dir: state.join("triggers"),
            failed_dir: state.join("triggers").join("failed"),
            log_path: home.join("logs").join("triggers.jsonl"),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn add(&self, prompt: &str, source: &str, due: Option<String>) -> Result<Trigger> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            bail!("trigger prompt is empty");
        }
        let due = match due {
            Some(raw) if !raw.trim().is_empty() => Some(parse_due(raw.trim())?),
            _ => None,
        };
        let trigger = Trigger {
            id: format!("t-{}", stamp_id()),
            prompt,
            source: source.trim().to_string(),
            created: now_iso(),
            due,
            attempts: 0,
            last_error: String::new(),
        };
        self.save(&trigger)?;
        self.log("added", &trigger, "");
        Ok(trigger)
    }

    pub fn add_delay(&self, prompt: &str, source: &str, seconds: i64) -> Result<Trigger> {
        let due = Local::now() + Duration::seconds(seconds.max(0));
        self.add(
            prompt,
            source,
            Some(due.to_rfc3339_opts(SecondsFormat::Secs, false)),
        )
    }

    fn save(&self, trigger: &Trigger) -> Result<()> {
        atomic_write(
            &self.path(&trigger.id),
            &(serde_json::to_string_pretty(trigger)? + "\n"),
        )
        .with_context(|| format!("saving trigger {}", trigger.id))
    }

    pub fn get(&self, id: &str) -> Option<Trigger> {
        let id = id.trim();
        let text = fs::read_to_string(self.path(id)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn list(&self) -> Vec<Trigger> {
        let mut triggers = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|value| value.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(text) = fs::read_to_string(&path) {
                    if let Ok(trigger) = serde_json::from_str::<Trigger>(&text) {
                        triggers.push(trigger);
                    }
                }
            }
        }
        triggers.sort_by(|a, b| {
            let a_key = a.due.clone().unwrap_or_else(|| a.created.clone());
            let b_key = b.due.clone().unwrap_or_else(|| b.created.clone());
            a_key.cmp(&b_key)
        });
        triggers
    }

    /// Triggers that are due now and still have retry budget.
    pub fn due(&self) -> Vec<Trigger> {
        self.list()
            .into_iter()
            .filter(|trigger| trigger.attempts < MAX_ATTEMPTS && trigger.is_due())
            .collect()
    }

    pub fn pending(&self) -> usize {
        self.list()
            .iter()
            .filter(|trigger| trigger.attempts < MAX_ATTEMPTS)
            .count()
    }

    pub fn complete(&self, id: &str) -> Result<bool> {
        let path = self.path(id.trim());
        if !path.exists() {
            return Ok(false);
        }
        if let Some(trigger) = self.get(id) {
            self.log("done", &trigger, "");
        }
        fs::remove_file(&path).with_context(|| format!("removing trigger {id}"))?;
        Ok(true)
    }

    pub fn cancel(&self, id: &str) -> Result<bool> {
        let id = id.trim();
        let Some(trigger) = self.get(id) else {
            return Ok(false);
        };
        self.log("cancelled", &trigger, "");
        fs::remove_file(self.path(id))?;
        Ok(true)
    }

    /// Record a failed run. The trigger is retried until MAX_ATTEMPTS, then
    /// moved to `state/triggers/failed/` so it cannot spin forever.
    pub fn fail(&self, id: &str, error: &str) -> Result<()> {
        let Some(mut trigger) = self.get(id) else {
            return Ok(());
        };
        trigger.attempts = trigger.attempts.saturating_add(1);
        trigger.last_error = truncate(error, 2000);
        if trigger.attempts >= MAX_ATTEMPTS {
            fs::create_dir_all(&self.failed_dir)?;
            atomic_write(
                &self.failed_dir.join(format!("{}.json", trigger.id)),
                &(serde_json::to_string_pretty(&trigger)? + "\n"),
            )?;
            let _ = fs::remove_file(self.path(&trigger.id));
            self.log("failed", &trigger, &trigger.last_error);
        } else {
            self.save(&trigger)?;
            self.log("retry", &trigger, &trigger.last_error);
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<usize> {
        let mut removed = 0;
        for trigger in self.list() {
            if self.cancel(&trigger.id)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn log(&self, action: &str, trigger: &Trigger, error: &str) {
        let _ = append_jsonl(
            &self.log_path,
            &serde_json::json!({
                "ts": now_iso(),
                "action": action,
                "id": trigger.id,
                "prompt": trigger.prompt,
                "due": trigger.due,
                "attempts": trigger.attempts,
                "error": error,
            }),
        );
    }
}

fn parse_due(raw: &str) -> Result<String> {
    if let Ok(value) = DateTime::parse_from_rfc3339(raw) {
        return Ok(value
            .with_timezone(&Local)
            .to_rfc3339_opts(SecondsFormat::Secs, false));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(raw, format) {
            if let Some(value) = Local.from_local_datetime(&naive).single() {
                return Ok(value.to_rfc3339_opts(SecondsFormat::Secs, false));
            }
        }
    }
    bail!("invalid time '{raw}'; use RFC3339 or YYYY-MM-DDTHH:MM:SS")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_queue(label: &str) -> (PathBuf, TriggerQueue) {
        let dir = std::env::temp_dir().join(format!(
            "miniagi-triggers-{label}-{}",
            crate::utils::random_u32()
        ));
        fs::create_dir_all(&dir).unwrap();
        let queue = TriggerQueue::new(&dir);
        (dir, queue)
    }

    #[test]
    fn triggers_persist_and_respect_due_time() {
        let (dir, queue) = temp_queue("persist");
        let now = queue.add("do it now", "test", None).unwrap();
        let later = queue.add_delay("later", "test", 3600).unwrap();
        assert_eq!(queue.list().len(), 2);
        let due = queue.due();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, now.id);
        assert!(!later.is_due());

        let reloaded = TriggerQueue::new(&dir);
        assert_eq!(reloaded.list().len(), 2);
        assert!(reloaded.complete(&now.id).unwrap());
        assert_eq!(reloaded.list().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_triggers_are_retried_then_quarantined() {
        let (dir, queue) = temp_queue("failure");
        let trigger = queue.add("try", "test", None).unwrap();
        for _ in 0..MAX_ATTEMPTS {
            queue.fail(&trigger.id, "boom").unwrap();
        }
        assert!(queue.get(&trigger.id).is_none());
        assert!(queue
            .failed_dir
            .join(format!("{}.json", trigger.id))
            .exists());
        assert!(queue.due().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn due_time_accepts_local_and_offset_formats() {
        assert!(parse_due("2030-01-02T03:04:05").is_ok());
        assert!(parse_due("2030-01-02T03:04:05+02:00").is_ok());
        assert!(parse_due("not a time").is_err());
    }
}
